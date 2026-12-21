import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { parseBatch } from '../src/modules/api/automationBatch.ts';
import { savedSteps } from '../src/modules/api/automationInput.ts';

function editor(apiClient: Record<string, unknown>) {
  return componentFunctions(new URL('../src/modules/api/AutomationEditor.svelte',import.meta.url),
    ['run','startRun','save','remove'], {
      apiClient,automation:{id:'a',name:'A'},automationId:'a',canEdit:true,
      steps:[{request_id:'r',extract:[],assertions:[]}],dirty:true,savedSteps,
      preparing:false,disposed:false,validateExtractions:()=>true,blocked:false,batch:parseBatch('', 'json', 1),
      toasts:{success(){}},datasetText:'',datasetError:'',environmentId:'',
      stopOnFailure:false,NO_ENV_SENTINEL:'none',req:()=>({url:'https://test.invalid'}),
      resolveTemplateUrl:(s:string)=>s,isProdApiEnv:()=>false,isProdApiUrl:()=>false,
      historyRunGen:0,historyRun:null,showReport(){},confirmer:{ask:async()=>true},
    });
}

test('two Run clicks during an automation save dispatch only one run',async()=>{
  const save = deferred<any>();
  let dispatches = 0;
  const view = editor({saveAutomation:()=>save.promise,runAutomation:async()=>{dispatches++;}});
  const a = view.run(), b = view.run();
  save.resolve({name:'A'});
  await Promise.all([a,b]);
  assert.equal(dispatches,1);
});

test('leaving the editor during pre-run save cancels pending dispatch',async()=>{
  const save = deferred<any>();
  let dispatches = 0;
  const view = editor({saveAutomation:()=>save.promise,runAutomation:async()=>{dispatches++;}});
  const a = view.run();
  view.disposed = true;
  save.resolve({name:'A'});
  await a;
  assert.equal(dispatches,0);
});

test('automation deletion leaves only after success and retires the deleted draft',async()=>{
  for (const ok of [false,true]) {
    const view = editor({deleteAutomation:async()=>ok});
    let left = false;
    view.ondeleted = ()=>{left=true;};
    await view.remove();
    assert.equal(left,ok);
    assert.equal(view.dirty,!ok);
  }
});
