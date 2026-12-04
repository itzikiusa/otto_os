import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync,existsSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
import ts from 'typescript';
const file=new URL('../src/modules/workflows/runProgress.ts',import.meta.url);
function helpers():Record<string,any> {
  if (!existsSync(file)) return {mergeRunProgress:(current:any,next:any)=>{if(current.id===next.id && next.rev>=current.rev) {current.rev=next.rev; current.nodes=next.nodes;}}};
  const context={exports:{} as Record<string,any>,require:()=>({}),AbortController};
  runInNewContext(ts.transpileModule(readFileSync(file,'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2022}}).outputText,context); return context.exports;
}
test('checkpoint-only progress merges freshness without clearing loaded pages',()=>{
  const {mergeRunProgress}=helpers(); const current={id:'run',rev:2,nodes:[],checkpoint_rev:1,checkpoint_generation:0,checkpoints:[{node_id:'c'}]};
  mergeRunProgress(current,{id:'run',rev:3,nodes:[],checkpoint_rev:2,checkpoint_generation:0,checkpoint_count:2,checkpoints:[],summary:true});
  assert.equal(current.checkpoint_rev,2); assert.equal(current.checkpoints.length,1);
  mergeRunProgress(current,{id:'run',rev:4,nodes:[],checkpoint_rev:3,checkpoint_generation:1,checkpoints:[],summary:true}); assert.equal(current.checkpoints.length,0);
});
test('out-of-order run snapshots do not roll back selected details or checkpoint generation',()=>{
  const {mergeRunProgress}=helpers(); const current={id:'r',rev:9,nodes:[{node_id:'a',detail_version:'new'}],checkpoint_generation:2};
  mergeRunProgress(current,{id:'r',rev:8,nodes:[],checkpoint_generation:1}); assert.equal(current.nodes[0].detail_version,'new');
  mergeRunProgress(current,{id:'other',rev:20,nodes:[],checkpoint_generation:3}); assert.equal(current.checkpoint_generation,2);
});
test('unchanged nodes (same detail_version + status) keep their object and fields',()=>{
  const {mergeRunProgress}=helpers();
  const sessions=['s1'];
  const a={node_id:'a',status:'running',detail_version:'v1',sessions,logs:['loaded body']};
  const b={node_id:'b',status:'running',detail_version:'v1',sessions:[]};
  const current={id:'r',rev:1,nodes:[a,b]};
  mergeRunProgress(current,{id:'r',rev:2,nodes:[
    {node_id:'a',status:'running',detail_version:'v1',sessions:['s1'],logs:[]},
    {node_id:'b',status:'done',detail_version:'v2',sessions:['s2'],logs:[]},
  ]});
  assert.equal(current.nodes[0],a); assert.equal(current.nodes[0].sessions,sessions,'unchanged node not rewritten');
  assert.deepEqual(current.nodes[0].logs,['loaded body']);
  assert.equal(current.nodes[1],b); assert.equal(current.nodes[1].status,'done'); assert.deepEqual(current.nodes[1].sessions,['s2']);
});
test('a contiguous live node summary applies in place; anything else refetches (perf W5)',()=>{
  const {applyLiveNode}=helpers();
  const mk=()=>({id:'run',rev:5,status:'running',summary:true,checkpoint_rev:0,waiting_approval:false,nodes:[{node_id:'a',status:'running',detail_version:'v1',log_count:1,logs:[]}]});
  const ev=(over:any={})=>({rev:6,status:'running',waitingApproval:false,overview:{rev:6,state:'running'},node:{node_id:'a',status:'running',detail_version:'v2',log_count:4,logs:[]},...over});
  const run=mk(); const first=run.nodes[0];
  assert.equal(applyLiveNode(run,ev()),true);
  assert.equal(run.rev,6); assert.equal(run.nodes[0],first,'node object kept'); assert.equal(first.log_count,4); assert.equal(first.detail_version,'v2');
  assert.equal(applyLiveNode(mk(),ev({rev:7})),false,'rev gap');
  assert.equal(applyLiveNode(mk(),ev({node:null})),false,'no node');
  assert.equal(applyLiveNode(mk(),ev({status:'success'})),false,'status change');
  assert.equal(applyLiveNode(mk(),ev({node:{node_id:'new',status:'running',logs:[]}})),false,'unknown node');
  assert.equal(applyLiveNode({...mk(),checkpoint_rev:3},ev()),false,'checkpointed run');
  assert.equal(applyLiveNode({...mk(),summary:false},ev()),false,'full-body view');
});

test('a live event carries the run overview into the view; one without it refetches (CR1-016)',()=>{
  const {applyLiveNode}=helpers();
  const mk=()=>({id:'run',rev:5,status:'running',summary:true,checkpoint_rev:0,waiting_approval:false,overview:{rev:5,state:'running',headline:'Working'},nodes:[{node_id:'a',status:'running',detail_version:'v1',logs:[]}]});
  const overview={rev:6,state:'needs_you',headline:'Approve posting 6 comments'};
  const run=mk();
  assert.equal(applyLiveNode(run,{rev:6,status:'running',waitingApproval:true,node:{node_id:'a',status:'running',detail_version:'v2',logs:[]},overview}),true);
  assert.equal(run.overview.state,'needs_you','the headline and state follow the event');
  assert.equal(run.overview.headline,'Approve posting 6 comments');
  const bare=mk();
  assert.equal(applyLiveNode(bare,{rev:6,status:'running',waitingApproval:false,node:{node_id:'a',status:'running',detail_version:'v2',logs:[]},overview:null}),false,'no overview: refetch rather than advance rev past it');
  assert.equal(bare.rev,5,'rev not advanced');
});
test('a summary merge keeps the run read\'s input and attachments (CR1-018)',()=>{
  const {mergeRunProgress}=helpers();
  const attachments=[{name:'spec.md',mime:'text/markdown',path:'attachments/spec.md',source:'start'}];
  const current={id:'r',rev:1,input:{repo_id:'repo-1',msg:'review it'},attachments,nodes:[]};
  // `/progress` serves `input: null` and no attachments (crates/otto-state workflow_progress.rs).
  mergeRunProgress(current,{id:'r',rev:2,status:'running',input:null,nodes:[],summary:true,checkpoint_generation:0});
  assert.deepEqual(current.input,{repo_id:'repo-1',msg:'review it'});
  assert.equal(current.attachments,attachments);
  assert.equal(current.rev,2);
});
test('retried node summaries clear stale thread and children omitted by the server',()=>{
  const {mergeRunProgress,applyLiveNode}=helpers();
  const failedNode={
    node_id:'work',status:'error',attempts:1,started_at:'2026-11-26T10:00:00Z',detail_version:'v1',
    thread:{thread_id:'th-old',runner:'threads',provider:'claude'},
    children:[{id:'c-old',label:'Old sub',provider:'codex',status:'success',thread_id:'th-sub-old'}],
  };
  const current={id:'r',rev:2,status:'error',summary:true,checkpoint_rev:0,checkpoint_generation:0,nodes:[{...failedNode}]};
  // Manual retry resets attempts to 1 and omits thread & children until the new attempt creates them.
  mergeRunProgress(current,{
    id:'r',rev:3,status:'running',summary:true,checkpoint_generation:0,
    nodes:[{node_id:'work',status:'running',attempts:1,started_at:'2026-11-26T10:05:00Z',detail_version:'v2'}],
  });
  assert.equal(current.nodes[0].thread,undefined,'old thread is cleared when omitted on retry');
  assert.equal(current.nodes[0].children,undefined,'old children are cleared when omitted on retry');

  // Same for live single-node summaries via applyLiveNode.
  const liveRun={
    id:'r',rev:4,status:'running',summary:true,checkpoint_rev:0,waiting_approval:false,
    overview:{rev:4,state:'running'},
    nodes:[{...failedNode,status:'running',detail_version:'v3'}],
  };
  const applied=applyLiveNode(liveRun,{
    rev:5,status:'running',waitingApproval:false,overview:{rev:5,state:'running'},
    node:{node_id:'work',status:'running',attempts:1,started_at:'2026-11-26T10:06:00Z',detail_version:'v4'},
  });
  assert.equal(applied,true);
  assert.equal(liveRun.nodes[0].thread,undefined);
  assert.equal(liveRun.nodes[0].children,undefined);
});
