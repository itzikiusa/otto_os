import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { WorkflowGraph, WorkflowRun, WorkflowRunQueue } from '../src/lib/api/types';
import { editableTransformFields, checkoutRevisions, checkouts, dependencyPath, divergentStep, identicalResults, queueForecast, retryScope, retryTimings, scriptSources, usageRows } from '../src/modules/workflows/runs/runEvidence.ts';
import { groupChanges } from '../src/modules/workflows/optimize/optimizeView.ts';
import { at, node } from './workflowRunFixtures.ts';

const graph: WorkflowGraph = {
  nodes: ['input', 'a', 'b', 'join', 'untouched', 'publish', 'skip'].map((id, i) => ({
    id, name: id, x: 0, y: 0, kind: ['git_checkout', 'script', 'agent_prompt', 'condition', 'script', 'git_pr', 'script'][i],
    params: { command: '  test -e "$OTTO_OUT"\n', open: true },
  })),
  edges: [['input','a'],['input','b'],['a','join'],['b','join'],['join','publish'],['join','skip']]
    .map(([source,target], i) => ({id:String(i), source, target})),
};
const run: WorkflowRun = {
  id:'r', workspace_id:'ws', workflow_id:'wf', workflow_version:3, status:'error', input:{}, started_at:at(0),
  nodes: [
    node('input','success',0,15,{output:{rows:[
      {repo:'one',head:'c'.repeat(40),merge_base:'b'.repeat(40)},
      {repo:'two',head:'d'.repeat(40)}, {repo:'bad',head:'main'},
    ]}}),
    node('a','success',1,50,{output:{ok:true, count:1}}),
    node('b','success',1,80,{attempts:2, phases:[{phase:'queued',at:at(1),note:'attempt 2 of 3 in 22500ms, 21000ms active time left — overloaded'}]}),
    node('join','success',2,5,{logs:['edge → skip not taken (ok)']}),
    node('untouched','success',0,60),
    node('publish','error',3,10,{deliverables:[{label:'PR',state:'done',url:'https://forge.test/pr/2'}]}),
    node('skip','skipped',null,null),
  ],
};

test('a shared correction recomputes the diamond and only one recorded delivery is on the chosen path', () => {
  assert.deepEqual(retryScope(graph, 'input'), {retry:['input','a','b','join','publish','skip'],keep:['untouched']});
  assert.deepEqual(retryScope(graph, 'b').keep, ['input','a','untouched']);
  const path = dependencyPath(graph, run.nodes);
  assert.deepEqual(path, {ids:['input','b','join','publish'],ms:110});
  assert.equal(run.nodes.filter(n => path.ids.includes(n.node_id)).flatMap(n => n.deliverables ?? []).length,1);
  assert.deepEqual(retryTimings(run.nodes), [{id:'b',attempt:2,max:3,delay:22500,remaining:21000}]);
});

test('parallel collapse only hides successful steps with identical outputs and no separate activity', () => {
  const a = run.nodes[1];
  const b = {...a, node_id:'b', output:{count:1,ok:true}};
  assert.ok(identicalResults([a,b]));
  for (const delta of [{attempts:2},{output:{ok:true}},{output:undefined},{deliverables:[{label:'sent', state:'done' as const}]}]) {
    assert.equal(identicalResults([a,{...b,...delta}]),false);
  }
});

test('comparison reports first divergent step in dependency order and tolerates key order', () => {
  const other = structuredClone(run);
  other.nodes[1].output = {count:1,ok:true};
  other.nodes.reverse();
  assert.equal(divergentStep(graph,run,other),null);
  other.nodes.find(n => n.node_id === 'publish')!.error = 'different';
  other.nodes.find(n => n.node_id === 'b')!.attempts = 1;
  assert.equal(divergentStep(graph,run,other)?.id,'b');
});

test('checkout revisions are recorded per repo and script commands are from executed definitions', () => {
  assert.deepEqual(checkouts(graph,run).map(c=>[c.repo,c.head]),[['one','c'.repeat(40)],['two','d'.repeat(40)]]);
  assert.deepEqual(scriptSources(graph,run).map(s=>s.id),['a','untouched']);
  assert.equal(scriptSources(graph,run)[0].command,'test -e "$OTTO_OUT"');
});

test('queue ranks only within a lane and occupancy changes delay without inventing missing data', () => {
  const queue: WorkflowRunQueue = {max_parallel_runs:1,busy_parallel_runs:1,max_long_runs:2,busy_long_runs:2,
    queued:[{run_id:'r',position:3,lane:'long'}]};
  assert.deepEqual(queueForecast(queue,'r',60000),{long:true,cap:2,busy:2,ahead:2,wait:90000});
  queue.busy_long_runs = 1;
  assert.equal(queueForecast(queue,'r',60000)?.wait,60000);
  assert.equal(queueForecast(queue,'r')?.wait,null);
  assert.equal(queueForecast(queue,'missing'),null);
});

test('retry and duplicate active child are counted once, with price absence distinct from zero', () => {
  const usage = {input_tokens:7,output_tokens:3,cost_usd:0.05};
  const thread = {thread_id:'t',runner:'threads' as const,provider:'sample',turns:1,usage};
  const child = {id:'t',thread_id:'t',provider:'sample',status:'success' as const,label:'Agent',usage};
  const totals = usageRows([
    {...run.nodes[2],thread,children:[child,{...child,id:'prior',thread_id:'prior',turns:2}]},
    {...run.nodes[1],thread:{...thread,thread_id:'u',usage:{input_tokens:4,output_tokens:1}}},
    {...run.nodes[3],thread:{...thread,thread_id:'free',usage:{...usage,cost_usd:0}}},
  ]);
  assert.equal(totals[0].turns,3);
  assert.deepEqual(totals.map(t=>[t.id,t.tokens,t.cost,t.unpriced]),[['b',20,0.1,0],['a',5,null,1],['join',10,0,0]]);
});

test('optimization groups rank recorded excess above baseline before missing evidence', () => {
  const changes = [undefined, 1100, 60000].map((excess_ms, i) => ({
    id:String(i), rule:'parallel' as const, effect:'same_contract' as const, title:'', why:'', preselected:false, nodes:['a'], excess_ms,
  }));
  assert.deepEqual(groupChanges(changes)[0].changes.map(c=>c.id),['2','1','0']);
});

test('corrections edit only declared scalar fields and never bypass approval', () => {
  const g = structuredClone(graph);
  const data = {label:'new',count:2,live:false,token:'secret',url:'destination',nested:{},changedType:'x'};
  g.nodes[1].kind = 'transform';
  g.nodes[1].params = {json:{...data,count:1,changedType:2}};
  assert.deepEqual(editableTransformFields(g,'a',{...data,inherited:true}),{label:'new',count:2,live:false});
  g.nodes[0].kind = 'human_approval';
  assert.deepEqual(editableTransformFields(g,'a',data),{});
});

test('only loop scripts with a recorded attempt appear in run evidence', () => {
  const loop = structuredClone(graph);
  loop.nodes[1].kind = 'loop';
  loop.nodes[1].params = {steps:['first','second'].map(command => ({kind:'script',params:{command}}))};
  const record = {node_id:'a#1.0',loop_id:'a',iteration:1,step_index:0,kind:'script',name:'First',
    status:'success' as const,attempts:1,input:{},output:null,logs:[],updated_at:at(1)};
  assert.deepEqual(scriptSources(loop,{...run,checkpoints:[record]}).filter(s => s.id === 'a'),
    [{id:'a',command:'first',inner:1}]);
});

test('checkout export loads paginated loop details and refuses a generation change', async () => {
  const loop = structuredClone(graph);
  loop.nodes[1].kind = 'loop';
  const record = {node_id:'a#1.0',loop_id:'a',iteration:1,step_index:0,kind:'git_checkout',name:'Checkout',
    status:'success' as const,attempts:1,input:{},output:null,logs:[],updated_at:at(1),detail_version:'v1'};
  const full = {...run,checkpoints:[record],checkpoint_generation:3};
  const page = async (_id:string, cursor?:string) => ({generation:3,checkpoint_rev:10,
    items:cursor ? [record] : [{...record,kind:'agent_prompt'}],next_cursor:cursor ? null : 'second'});
  const detail = async () => ({rev:10,detail_version:'v1',body:{...record,output:{rows:[{repo:'third',head:'a'.repeat(40)}]}}});
  assert.deepEqual((await checkoutRevisions(loop,full,page,detail)).map(c => c.repo),['one','two','third']);
  await assert.rejects(checkoutRevisions(loop,{...full,checkpoint_generation:4},page,detail),/run changed/);
});

test('usage adds separate reasoning for OpenCode and keeps Codex reasoning within output', () => {
  const thread = {runner:'threads' as const,turns:1,usage:{input_tokens:10,output_tokens:4,reasoning_tokens:2}};
  const rows = usageRows(['opencode','codex'].map((provider,i) =>
    ({...run.nodes[i],thread:{...thread,thread_id:provider,provider}})));
  assert.deepEqual(rows.map(row=>row.tokens),[16,14]);
});

test('empty review and retry usage never labels a priced run unpriced', () => {
  const usage = {input_tokens:0, output_tokens:0, reasoning_tokens:0, cached_input_tokens:0, cache_write_tokens:0};
  const review = {id:'c',thread_id:'c',label:'Review',provider:'codex',status:'success' as const,usage};
  const thread = {thread_id:'t',provider:'codex',runner:'threads' as const,turns:1,usage:{...usage,output_tokens:5,cost_usd:0.2}};
  const [row] = usageRows([{...run.nodes[2],thread,children:[review,{...review,id:'prior',thread_id:'r',turns:0}]}]);
  assert.deepEqual([row.cost,row.unpriced,row.turns,row.children,row.tokens],[0.2,0,1,0,5]);
  assert.deepEqual(usageRows([{...run.nodes[2],thread:{...thread,usage},children:[review]}]),[]);
  for (const reported of [{cost_usd:0},{unreported:'both' as const},{cached_input_tokens:2},{cache_write_tokens:3},{reasoning_tokens:1}]) {
    const [observed] = usageRows([{...run.nodes[1],children:[{...review,usage:{...usage,...reported}}]}]);
    assert.equal(observed.unpriced,'cost_usd' in reported ? 0 : 1);
  }
});
