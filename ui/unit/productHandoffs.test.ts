import test from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { buildStoryBodyFromNote } from '../src/modules/vault/noteToStory.ts';
import { buildOkfStoryNote, normalizeVaultNotePath } from '../src/modules/product/vaultPromote.ts';
import { consumeVaultDeepLink, parseVaultDeepLink } from '../src/modules/vault/ottoRefs.ts';

const file = (path: string) => new URL('../src/modules/' + path + '.svelte', import.meta.url);
const ws = {currentId:'w'};
const detail = {story: {id:'B', workspace_id:'w', title:'B'}};
function productWith(api: Record<string, unknown>) {
  return loadSource(new URL('../src/lib/stores/product.svelte.ts', import.meta.url), {
    '../api/client': { api }, '../loadError': { loadErrorText: String },
    './workspace.svelte': { ws }, '../lazyModule': { announceModule() {} }, '../labels': { NO_WORKSPACE: 'No workspace' },
  }).product;
}

function promote() {
  return componentFunctions(file('product/PromoteToVaultButton'), ['submit','loadVaults'], {
    ws, alive:true, saving:false, loadingVaults:false, vaultsError:null, loadSeq:0, open:true,
    selectedVaultId:1, vaults:[{id:1}], notePath:'spec.md', saveError:null,
    kind:'rfc', story:detail.story, bodyMd:'body', includePlan:false, normalizeVaultNotePath, buildOkfStoryNote,
    isPageActive:()=>true, toasts:{success(){}}, router:{go(){}}, loadErrorText:String, ApiError: Error,
    listVaults:async()=>{throw new Error('offline');},
  });
}

test('Promote to Vault must not replace an existing note and can retry a new name', async () => {
  const s = promote();
  const notes = new Map([['spec.md','hand written']]);
  s.writeVaultNote = async (_ws:string,_id:number, req:any) => {
    if (req.if_hash === '' && notes.has(req.path)) throw Object.assign(new Error('conflict'), {status:409});
    notes.set(req.path,req.content);
  };
  await s.submit();
  assert.equal(notes.get('spec.md'), 'hand written');
  assert.equal(s.open,true);
  assert.match(s.saveError,/another|different/i);
  s.notePath = 'new.md';
  await s.submit();
  assert.match(notes.get('new.md')!,/otto:\/\/story\/B/);
  assert.equal(s.open,false);
});

test('Promote after a failed list refresh cannot create in the old hidden destination',async()=>{
  const s = promote();
  let writes = 0;
  s.writeVaultNote = async()=>{writes++;};
  await s.loadVaults();
  await s.submit();
  assert.equal(writes,0);
});

test('Product route to a newly seeded Vault story populates the previously empty kept list',async()=>{
  const product = productWith({get:async()=>detail});
  await product.select('B');
  assert.equal(product.detail.story.id,'B');
  assert.equal(product.stories[0]?.id,'B');
  await product.loadDetail();
  assert.equal(product.stories.length,1);
});

test('Create story snapshots the submitted Vault note before waiting for the draft',async()=>{
  const first = deferred<unknown>();
  let body = '', route = '';
  const s = componentFunctions(file('vault/CreateStoryFromNoteButton'),['submit'],{
    ws, vaultId:7, notePath:'a.md', raw:'original', includeBody:true, title:'First',
    creating:false, error:null, alive:true, createdWsId:null, createdStoryId:null, open:true, buildStoryBodyFromNote,
    router:{go:(v:string)=>{route=v;}}, isPageActive:()=>true, toasts:{success(){}}, loadErrorText:String,
    api:{post:()=>first.promise, patch:async(_:string,req:any)=>{body=req.body_md; return detail;}},
  });
  const pending = s.submit();
  s.raw = 'replacement';
  first.resolve(detail);
  await pending;
  assert.match(body,/original/);
  assert.equal(route,'product/B');
});

test('Vault deep links preserve literal percent sequences already decoded by the router',()=>{
  for (const path of ['drafts/50%.md','drafts/%20.md']) {
    const parts = ['vault','3',encodeURIComponent(path)].map(decodeURIComponent);
    assert.equal(parseVaultDeepLink(parts)?.path,path);
  }
});

test('A declined Vault selection cannot open a namesake in the previous vault',async()=>{
  let opened = false;
  const consumed = await consumeVaultDeepLink(['vault','3','same.md'],{
    vaults:[{id:1},{id:3}], current:{id:1}, select:async()=>{}, open:async()=>{opened=true;},
  },{replace(){}});
  assert.equal(opened,false);
  assert.equal(consumed,false);
});

test('History from a prior story cannot cover the current story with a late error',async()=>{
  const old = deferred<unknown>();
  const product = productWith({get:(url:string)=>url.includes('/A/events') ? old.promise : url.includes('/events') ? [] : detail});
  product.selectedId = 'A';
  const s = componentFunctions(file('product/HistoryTab'),['doLoad'],{
    loaded:false, product, loadError:null, loadErrorText:String,
  });
  const pending = s.doLoad('all');
  await product.select('B');
  await s.doLoad('all');
  old.reject(new Error('offline'));
  await pending;
  assert.equal(s.loadError,null);
});

test('Import and reopen respect Keep editing on the current story without repeating import',async()=>{
  let imports=0, closed=0;
  const product = productWith({post:async()=>{imports++; return detail;},get:async()=>detail});
  product.selectedId='A';
  product.tab='notes';
  let allowed = false;
  product.registerDraftLeave(async()=>allowed);
  const s = componentFunctions(file('product/ImportDialog'),['openImportedStory','submit'],{
    formError:'', submitting:false, effectiveKey:'ABC-1', accountId:'acct', sourceKind:'jira',
    cwd:'', watchEnabled:false, importedStory:null, product, onimported:()=>{}, onclose:()=>{closed++;},
    loadErrorText:String, alive:true, isPageActive:()=>true,
  });
  await s.submit();
  assert.equal(product.tab,'notes');
  assert.equal(closed,0);
  await s.submit();
  assert.equal(product.tab,'notes');
  allowed=true;
  await s.submit();
  assert.equal(product.selectedId,'B');
  assert.equal(product.tab,'overview');
  assert.equal(imports,1);
  assert.equal(closed,1);
});
