import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { importRunes, svelteClient } from './runesHarness.ts';

test('persisting a tester draft does not repeatedly retrigger its own effect', async () => {
  const {mcpUiState} = await importRunes<any>(new URL('../src/modules/mcp/mcpUiState.svelte.ts',import.meta.url));
  const {effectRoot,effect,flushSync} = await svelteClient();
  let runs = 0;
  const stop = effectRoot(()=>effect(()=>{
    // Bound a broken self-triggering effect so the test can report the cycle.
    if (++runs < 8) mcpUiState.setTesterDraft('w','s',{toolName:'a',argsText:'{}',dryRun:true,testerOpen:true,result:null});
  }));
  try {
    flushSync();
    assert.equal(runs,1);
    assert.equal(mcpUiState.getTesterDraft('w','s').toolName,'a');
  } finally { stop(); }
});

/** `run` is the tester's; `discover` and `loadTools` are its parent's. */
function tester(file: string, names: string[]) {
  const reply = deferred<any>();
  const view = componentFunctions(new URL(`../src/modules/mcp/${file}`,import.meta.url), names,{
    mcpCpApi:{cpInvoke:()=>reply.promise,cpDiscover:()=>reply.promise,cpTools:async()=>[{name:'new'}]},
    toolsGeneration:0,loading:false,tools:[],loadError:null,toasts:{success(){}},ondiscovered:()=>{},
    wsId:'A',selectedServerId:'s',testToolName:'first',argsText:'{}',dryRun:true,can:()=>true,
    result:null,argError:null,running:false,
  });
  return {reply,view};
}

test('a tool invocation cannot show a previous approval against a changed tool or arguments', async () => {
  for (const change of [{testToolName:'second'},{argsText:'{"next":true}'},{dryRun:false}]) {
    const {view,reply} = tester('ToolTester.svelte',['run']);
    const pending = view.run();
    Object.assign(view,change);
    reply.resolve({decision:'pending_approval',approval_id:'previous'});
    await pending;
    assert.equal(view.result,null);
    assert.equal(view.running,false);
  }
});

test('a parent refresh supersedes a late tool discovery on the same server', async () => {
  const {view,reply} = tester('ToolsTab.svelte',['discover','loadTools']);
  const pending = view.discover();
  await view.loadTools();
  reply.resolve([{name:'stale'}]);
  await pending;
  assert.equal(view.tools[0].name,'new');
});
