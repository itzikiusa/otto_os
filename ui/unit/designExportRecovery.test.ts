import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const url=(name:string)=>new URL('../src/modules/design-hall/studio3d/'+name,import.meta.url);
function sheet() {
  const gate=deferred<{path:string}>();
  let closed=0;
  const writes:any[]=[];
  const state=componentFunctions(url('WorkspaceExportModal.svelte'),['submit','editPath','cancel'],{
    relativePath:'first.glb',busy:false,overwrite:true,conflictExists:true,error:'conflict',
    onexport:(path:string,overwrite:boolean)=>{writes.push({path,overwrite});return gate.promise;},
    onclose:()=>closed++, onexported:undefined,toasts:{success(){}},
  });
  return {state,writes,gate,closed:()=>closed};
}
test('editing the export target clears consent and conflict for the previous path',async()=>{
  const {state,writes,gate}=sheet();
  if(state.editPath) state.editPath('second.glb'); else state.relativePath='second.glb';
  const pending=state.submit();
  gate.resolve({path:'second.glb'}); await pending;
  assert.deepEqual(writes,[{path:'second.glb',overwrite:false}]);
  assert.equal(state.conflictExists,false);
});
test('an in-flight export cannot close the next sheet through Cancel then success',async()=>{
  const {state,closed,gate}=sheet();
  const pending=state.submit();
  (state.cancel??state.onclose)();
  assert.equal(closed(),0);
  gate.resolve({path:'first.glb'}); await pending;
  assert.equal(closed(),1);
});
test('saving an optimized GLB cannot dismiss the next optimization',async()=>{
  const gate=deferred<any>();
  const s=componentFunctions(url('Studio3D.svelte'),['saveOptimized','closeOptimize'],{
    dapi:{createArtifact:()=>gate.promise},toasts:{success(){}},bytesToB64:()=>'', head:{id:'v1',seq:1},
    artifact:{workspace_id:'w',id:'design',title:'Design'},opt:{result:{bytes:[],compression:'meshopt'}},
    optAbort:null,savingGlb:false,
  });
  const pending=s.saveOptimized();
  s.closeOptimize();
  const next={phase:'running'};
  s.opt=next;
  gate.resolve({artifact:{id:'saved',title:'Saved'}}); await pending;
  assert.equal(s.opt,next);
});
