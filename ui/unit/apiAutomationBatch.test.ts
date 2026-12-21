import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { editableSteps, savedSteps } from '../src/modules/api/automationInput.ts';
import { parseBatch, requestVariables, orderConflicts, retryRows, suggestedTimeout, timeoutHints } from '../src/modules/api/automationBatch.ts';
import { plural } from '../src/lib/plural.ts';
import { extractUrlHost, isProdApiEnv, isProdApiUrl, resolveTemplateUrl } from '../src/modules/api/prodGuard.ts';
import type { ApiAutomationRun, ApiEnvironment } from '../src/lib/api/types.ts';

const environments: ApiEnvironment[] = [
  {id: 'west', name:'Test west', variables:{host:'west.test'},secret_keys:[]},
  {id: 'east', name:'Test east', variables:{host:'east.test'},secret_keys:['token']},
].map(env => ({...env,workspace_id:'w',created_at:'',is_active:false}));
const steps = [
  {request_id:'issue', assertions:[], extract:[{path:'$.id', var:'token',protected:true}]},
  {request_id:'read', assertions:[], extract:[]},
];

test('blank runs once, [] and header-only CSV stay empty', () => {
  assert.deepEqual(parseBatch('  ', 'json', 2), {count:2,error:''});
  for (const plan of [parseBatch('[]','json',2),parseBatch('id,name\n','csv',2)]) {
    assert.equal(plan.count,0);
    assert.deepEqual(plan.dataset,[]);
    assert.match(plan.error,/Empty batch/);
  }
  assert.match(parseBatch('[false]', 'json', 1).error, /array/);
  assert.match(parseBatch(JSON.stringify([{a:'ø'.repeat(600000)}]),'json',1).error,/1 MiB/);
});

test('CSV typing preserves leading zeros, quoted commas, escaped quotes and line endings', () => {
  const batch = parseBatch('\uFEFFid,name,flag,rate,qty,note\r\n007,"A, ""B""",false,1.5,"3","a\r\nb"\r\n','csv',2);
  assert.deepEqual(batch,{count:2,error:'',dataset:[{id:'007',name:'A, "B"',flag:false,rate:1.5,qty:'3',note:'a\r\nb'}]});
  assert.match(parseBatch('foo, foo\nx,y','csv',1).error,/Duplicate/);
  assert.match(parseBatch('foo,name\nx,"oops','csv',1).error,/Unclosed/);
  assert.match(parseBatch('foo,name\nx','csv',1).error,/columns/);
  assert.equal(parseBatch('id\n'+'1\n'.repeat(500),'csv',2).count,1000);
  const over = parseBatch('id\n'+'1\n'.repeat(501),'csv',2);
  assert.equal(over.count,1002);
  assert.match(over.error,/1,000/);
});

test('a moved producer blocks exactly its consumer until every row or environment supplies a value', () => {
  const vars = requestVariables({
    url: 'https://{{host}}', headers:[{key:'Accept',value:'{{ token }}'},{key:'X', value:'{{ignore}}',enabled:false}],
    body_mode:'form', body:'v=%7B%7Bvalue%7D%7D'
  });
  assert.deepEqual(vars,['host','token','value']);
  const inputs = new Map([['read',vars]]);
  const moved = [steps[1],steps[0]];
  assert.equal(orderConflicts(steps,inputs,environments[0]).size,0);
  assert.deepEqual(orderConflicts(moved,inputs,environments[0],[{token:'x'},{}]).get(0),['token']);
  assert.equal(orderConflicts(moved,inputs,environments[1]).size,0);
  assert.equal(orderConflicts(moved,inputs,environments[0],[{token:'x'},{token:'y'}]).size,0);
});

const report = {
  automation_id:'a',environment_id:'west',status:'failed',result_ids:['a','b','c','d'],result_rows:[0,0,1,1],
  snapshot:[{request_id:'issue'},{request_id:'read',recover_ids:['id']}],
  report:{steps:['issue','read','issue','read'].map((request_id,i) => ({
    request_id,ok:i!==3,status:i===3 ? 500 : 200,duration_ms:i===3 ? 8200 : 15,
  }))},
} as unknown as ApiAutomationRun;

test('resume uses only a failed result with a verified prefix and no later attempt', () => {
  assert.deepEqual(retryRows(report), [{id:'d',environment:'west',row:1,step:1,names:['id'],count:1}]);
  const copy = structuredClone(report);
  copy.report.steps[2].status = 500;
  assert.deepEqual(retryRows(copy),[]);
  assert.deepEqual(retryRows({...report,snapshot:null}),[]);
  assert.deepEqual(retryRows({...report,finished_at:new Date(0).toISOString()}, 15 * 60_000),[]);
});

test('timeout suggested for failed request only in the observed environment and saved per step', () => {
  assert.equal(timeoutHints(report,'east').size,0);
  const hints = timeoutHints(report,'west');
  assert.deepEqual([...hints],[['read',8200]]);
  const edits = editableSteps(steps);
  edits[1].timeout_ms = suggestedTimeout(hints.get('read')!);
  const saved = savedSteps(edits);
  assert.equal(saved[1].timeout_ms,13000);
  assert.equal(saved[0].extract[0].protected,true);
  assert.equal(steps[1].request_id, 'read');
  assert.equal(editableSteps(saved)[1].timeout_ms,13000);
});

function editor(batch: ReturnType<typeof parseBatch>) {
  const calls: any[] = [];
  const view = componentFunctions(new URL('../src/modules/api/AutomationEditor.svelte',import.meta.url),
    ['run','startRun','save'], {
      apiClient:{environments,activeEnv:environments[1],saveAutomation:async()=>{calls.push('save');return {name:'Fixture'};},
        runAutomation:async(id:string,options:unknown)=>calls.push({id,options})},
      automation:{id:'a',name:'Fixture'},automationId:'a',canEdit:true,steps:editableSteps(steps),dirty:true,savedSteps,
      preparing:false,disposed:false,validateExtractions:()=>true,blocked:!!batch.error,batch,
      toasts:{success(){},error(){}},environmentId:'west',stopOnFailure:false,NO_ENV_SENTINEL:'none',
      req:()=>({url:'https://{{host}}/check'}),resolveTemplateUrl,extractUrlHost,isProdApiEnv,isProdApiUrl,plural,
      historyRunGen:0,historyRun:null,showReport(){},confirmer:{ask:async()=>true},
    });
  return {view,calls};
}

test('empty and over-limit input block both save and dispatch, blank omits dataset',async()=>{
  for (const plan of [parseBatch('[]','json',2),parseBatch('id\n'+'1\n'.repeat(501),'csv',2)]) {
    const {view,calls}=editor(plan);
    await view.run();
    assert.equal(calls.length,0);
  }
  const {view,calls}=editor(parseBatch('','json',2));
  await view.run();
  assert.deepEqual(JSON.parse(JSON.stringify(calls)),['save',{id:'a',options:{environment_id:'west',stop_on_failure:false}}]);
});

test('resume submits once to selected environment, mismatched environment and cancellation send nothing',async()=>{
  const {view,calls}=editor(parseBatch('id\n001\n002','csv',2));
  view.dirty=false;
  const retry = retryRows(report)[0];
  view.environmentId='east';
  await view.run(retry);
  view.environmentId='west';
  view.confirmer.ask=async()=>false;
  await view.run(retry);
  assert.equal(calls.length,0);
  view.confirmer.ask=async()=>true;
  await view.run(retry);
  assert.deepEqual(JSON.parse(JSON.stringify(calls)),[{id:'a',options:{
    environment_id:'west',stop_on_failure:true,dataset:[{id:'001'},{id:'002'}],resume_result_id:'d',
  }}]);
});

test('a production override in a later row requires confirmation and keeps paths private',async()=>{
  const {view,calls}=editor(parseBatch('[{},{"host":"api.prod.example.com/private"}]','json',2));
  view.dirty=false;
  let where = '';
  view.confirmProd = async (opts: {where: string}) => {where = opts.where; return false;};
  await view.run();
  assert.equal(where,'Production · api.prod.example.com');
  assert.equal(calls.length,0);
});
