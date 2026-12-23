import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const detail = (id:string, status = 'running') => ({analysis:{id,status}});
function tab(getAnalysis: (id:string)=>Promise<unknown>) {
  const product = {selectedId:'S', getAnalysis, captureSelection:()=>()=>true,
    analyze:async()=>({id:'new'}), loadAnalyses:async()=>{}, analyses:[{id:'old'}]};
  return componentFunctions(new URL('../src/modules/product/AnalysisTab.svelte',import.meta.url),
    ['pollOnce','clearPoll','isTerminal','selectRun','startPolling','runAnalysis','loadHistory'], {
      activeId:'old',picked:false,newerId:null,activeDetail:detail('old','done'),detailLoading:false,detailError:null,viewGeneration:0,
      readSequence:0, pollTimer:null,polling:false,pollStartedAt:0,pollFailures:0,lastPollError:null,pollStopped:null,
      newestRun:(rows:unknown[])=>rows[0], POLL_INTERVAL_MS:3000,POLL_MAX_MS:300000, liveQuery(){return {stop(){}};}, pageLiveQuery(){return {stop(){}};}, isPageActive:()=>true,
      running:false,canRun:true,lenses:[],focusText:'',summarizerProvider:'model', product, loadErrorText:String,
      historyLoaded:false,loadingHistory:false,historyError:null,toastError:(_:string,e:unknown)=>{throw e;},
    });
}

test('new analysis cannot display the prior summary or agent actions before first poll', async () => {
  const s = tab(async id=>detail(id));
  await s.runAnalysis();
  assert.equal(s.activeId, 'new');
  const beforePoll = s.activeDetail;
  assert.equal(beforePoll, null);
  await s.pollOnce();
  assert.equal(s.activeDetail.analysis.id, 'new');
});

test('a stale forbidden poll cannot stop a newer healthy poll', async () => {
  const first = deferred<unknown>();
  let n = 0;
  const s = tab(async id=>++n===1 ? first.promise : detail(id));
  s.startPolling('new');
  const pending = s.pollOnce(); await s.pollOnce();
  first.reject({status:403}); await pending;
  assert.equal(s.polling,true); assert.equal(s.pollStopped,null); assert.equal(s.pollFailures,0);
});

test('a progress event during initial selection cannot strand a running analysis without polling', async () => {
  const first = deferred<unknown>();
  let n = 0;
  const s = tab(async id=>++n===1 ? first.promise : detail(id));
  const pending = s.selectRun('other'); await s.pollOnce();
  first.resolve(detail('other')); await pending;
  assert.equal(s.polling,true); assert.equal(s.detailLoading,false);
});

test('history arriving during Start does not select an older run over the requested one', async () => {
  const gate = deferred<unknown>();
  const s = tab(async id=>detail(id,'done'));
  s.activeId = null; s.activeDetail = null;
  s.product.analyze = ()=>gate.promise;
  const pending = s.runAnalysis(); await s.loadHistory();
  gate.resolve({id:'new'}); await pending;
  assert.equal(s.activeId,'new');
});

test('a later successful progress event clears the earlier stopped warning', async () => {
  let failed = true;
  const s = tab(async id=>{if (failed) throw {status:404}; return detail(id,'done');});
  s.startPolling('new'); await s.pollOnce(); assert.ok(s.pollStopped);
  failed = false; await s.pollOnce(); assert.equal(s.pollStopped,null);
});

test('completed progress is reflected in the history selector', async () => {
  const s = tab(async id=>detail(id,'done'));
  s.product.analyses = [{id:'old',status:'running'}];
  s.startPolling('old'); await s.pollOnce();
  assert.equal(s.product.analyses[0].status,'done');
});
