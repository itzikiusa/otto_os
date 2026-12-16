import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred,loadSource } from './sourceHarness.ts';
import * as helpers from '../src/modules/design-hall/versionRows.ts';

const version = (seq:number) => ({id:'v'+seq,seq});
const page = (total:number,...versions:number[]) => new Response(JSON.stringify(versions.map(version)),
  {headers:{'X-Total-Count':String(total)}});
function list(read:()=>Promise<Response>, recent?:()=>Promise<unknown[]>) {
  const { VersionList } = loadSource(new URL('../src/modules/design-hall/versionList.svelte.ts',import.meta.url),{
    '../../lib/api/client':{authedResponse:read},'../../lib/api/design':{qs:()=>'',listVersions:recent},'./versionRows':helpers,
  });
  const state = new VersionList();
  state.reset('design');
  return state;
}

test('an initial version list overlapping save keeps the new head and remaining history exactly once',async()=>{
  for(const included of [false,true]) {
    const gate=deferred<Response>(), s=list(()=>gate.promise);
    const pending=s.load(); s.prepend(version(3));
    gate.resolve(included?page(3,3,2,1):page(2,2,1)); await pending;
    assert.deepEqual(Array.from(s.items,(v:any)=>v.seq),[3,2,1]);
    assert.equal(s.total,3);
  }
});

test('an older page in flight across save cannot hide the final page',async()=>{
  const gate=deferred<Response>(), s=list(()=>gate.promise);
  s.prepend(version(3)); s.total=3;
  const pending=s.loadOlder(); s.prepend(version(4));
  gate.resolve(page(3,2)); await pending;
  assert.equal(s.hasOlder,true); assert.equal(s.total,4);
});

test('a stale older page cannot replace history after a concurrent full refresh',async()=>{
  const gate=deferred<Response>(), old=deferred<Response>();
  let calls=0;
  const s=list(()=>++calls === 1 ? gate.promise : old.promise);
  s.prepend(version(3)); s.total=3;
  const refresh=s.load();
  const older=s.loadOlder();
  gate.resolve(page(4,4,3)); await refresh;
  if (calls > 1) old.reject(Error('old failure'));
  await older;
  assert.equal(s.error,null);
  assert.deepEqual(Array.from(s.items,(v:any)=>v.seq),[4,3]);
});

import { componentFunctions } from './componentFunctions.ts';
import { pendingSourceVersion } from '../src/modules/design-hall/mirrorSync.ts';

test('reconnect on a clean adopted design discovers a side sync without moving the main head',async()=>{
  const row={...version(2),branch:'variant/sync-2026/1',kind:'sync'};
  const versions=list(async()=>new Response(JSON.stringify([row,version(1)])));
  versions.prepend(version(1));
  let refreshed=0;
  const view = componentFunctions(new URL('../src/modules/design-hall/ArtifactView.svelte',import.meta.url),['resync'],{
    dirty:false,vlist:versions,id:'design',load:()=>refreshed++,loadLinks(){},
  });
  view.resync();
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(refreshed,1);
  assert.equal(pendingSourceVersion(versions.items,{source_kind:'canvas_scene',meta:{adopted:true}})?.id,'v2');
});

test('a live event after a local save during initial load still permits paging into older history',async()=>{
  const gate=deferred<Response>();
  let calls=0;
  const s=list(()=>++calls===1?gate.promise:Promise.resolve(page(301,301,300,299)),async()=>[301,300,299].map(version));
  const initial=s.load();
  s.prepend(version(301));
  await s.loadNew();
  gate.resolve(page(300,300,299)); await initial;
  assert.equal(s.total,301);
  assert.equal(s.hasOlder,true);
  assert.equal(s.loading,false);
});

test('a reconnect with overlapping history retains previously paged older versions',async()=>{
  let calls=0;
  const s=list(async()=>[page(5,5,4),page(5,3,2),page(6,6,5),page(6,1)][calls++]);
  await s.load(); await s.loadOlder(); await s.load();
  assert.deepEqual(Array.from(s.items,(v:any)=>v.seq),[6,5,4,3,2]);
  await s.loadOlder(); assert.equal(s.hasOlder,false);
});

test('a new event cannot bridge a gap using only a locally prepended row',async()=>{
  let calls=0;
  const s=list(async()=>++calls===1?page(3,3,2,1):page(14,14,13,12,11,10,9,8,7,6,5,4,3,2,1),
    async()=>[14,13,12,11,10,9,8,7,6,5].map(version));
  await s.load(); s.prepend(version(14)); await s.loadNew();
  assert.equal(s.items.some((v:any)=>v.seq===4),true);
  assert.equal(s.total,14);
});

test('loading older after autosave pruning does not leave an endless Load older button',async()=>{
  let calls=0;
  const s=list(async()=>++calls===1?page(4,4,3,2):page(3));
  await s.load(); await s.loadOlder();
  assert.equal(s.hasOlder,false);
});

test('a full refresh after autosave pruning does not reinsert missing history',async()=>{
  let calls=0;
  const s=list(async()=>++calls===1?page(4,4,3,2,1):page(3,4,3,1));
  await s.load(); await s.load();
  assert.deepEqual(Array.from(s.items,(v:any)=>v.seq),[4,3,1]);
});
