import test from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { titleFromPrompt } from '../src/modules/design-hall/model.ts';

const file = (name: string) => new URL('../src/modules/design-hall/' + name, import.meta.url);

function lobby() {
  const routes: string[] = [];
  const prompt = componentFunctions(file('LobbyPrompt.svelte'), ['workspace','generate','draftOnly','loadRefs'], {
    prompt:'old brief', ready:true, creating:false, ws:{currentId:'w'}, studio:'frames', projectId:'',
    variants:1, useRefs:true, refCtl:null, refHits:[], AbortController, titleFromPrompt,
    studioInfo:()=>({formats:['html']}), router:{go:(route:string)=>routes.push(route)}, referenceOf:(hit:any)=>hit.id,
    alive:true, isPageActive:()=>true, toastError:(_:string,e:unknown)=>{throw e;},
  });
  return {prompt,routes};
}

for (const action of ['draftOnly','generate']) {
  test('Design ' + action + ' leaves the next brief editable when its POST finishes',async()=>{
    const {prompt,routes} = lobby();
    const gate=deferred<unknown>();
    prompt.generateFromBrief=prompt.createDesign=()=>gate.promise;
    const run = prompt[action]();
    prompt.prompt='next brief';
    gate.resolve(action==='draftOnly' ? 'A' : {artifactId:'A'});
    await run;
    assert.equal(prompt.prompt,'next brief');
    assert.deepEqual(routes,[]);
    assert.equal(prompt.creating,false);
  });
}

test('Design reference lookup cannot attach results from a previous brief during debounce',async()=>{
  const {prompt} = lobby();
  const gate = deferred<unknown>();
  prompt.suggestReferences=()=>gate.promise;
  const request=prompt.loadRefs(prompt.prompt,'w');
  prompt.prompt='another subject';
  gate.resolve([{id:'stale'}]);
  await request;
  assert.equal(prompt.refHits.length,0);
});

test('New design ignores Enter while creating and cannot open over another sheet after teardown',async()=>{
  let created=0, opened=0;
  const gate=deferred<string>();
  const s=componentFunctions(file('NewDesignModal.svelte'),['create'],{
    busy:false, alive:true, ws:{currentId:'w'}, title:'Design', templateId:'', studio:'frames', format:'html',
    projectId:'', storyId:'', error:null, toasts:{success(){}}, isPageActive:()=>true,
    createDesign:()=>{created++;return gate.promise;},oncreated:()=>{opened++;},
  });
  const first=s.create(), second=s.create();
  s.alive=false;
  gate.resolve('new');
  await Promise.all([first,second]);
  assert.equal(created,1);
  assert.equal(opened,0);
});

test('Design prompt title and brief boundaries preserve Unicode scalar values',async()=>{
  const text = 'x'.repeat(58)+'🌍'+'x'.repeat(3939)+'🌍end';
  let submitted:any;
  const s=componentFunctions(file('create.ts'),['createDesign'],{
    starterContent:()=>'', design:{createArtifact:async(body:any)=>{submitted=body;return {artifact:{id:'A'}};}},
  });
  await s.createDesign({workspaceId:'w',studio:'frames',format:'html',title:titleFromPrompt(text),brief:text});
  assert.equal(submitted.title,'X'+'x'.repeat(57)+'🌍…');
  assert.equal(submitted.meta.brief,Array.from(text).slice(0,4000).join(''));
});
