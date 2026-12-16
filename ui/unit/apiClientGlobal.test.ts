// The API client is app-wide: its lists hold every workspace's rows, so
// switching the active workspace must neither refetch nor clear anything —
// the page left on workspace A is exactly the page back on A, and on B.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { transpileFileCached } from './sourceHarness.ts';
import { apiClientParts } from './apiClientParts.ts';
import { strictRequire } from './strictRequire.ts';
import * as loadError from '../src/lib/loadError.ts';
import { HistoryRefresh, HistoryDetail } from '../src/lib/stores/apiHistory.ts';
import * as scriptRuntime from '../src/lib/api/scripts.ts';
import * as graphqlVars from '../src/lib/api/graphqlVars.ts';
import * as secretShapes from '../src/lib/api/apiSecretShapes.ts';

function memoryStorage(seed: Record<string, string> = {}) {
  const m = new Map(Object.entries(seed));
  return {
    m,
    get length() { return m.size; },
    key: (i: number) => [...m.keys()][i] ?? null,
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => { m.set(k, String(v)); },
    removeItem: (k: string) => { m.delete(k); },
  };
}

function setup(storage = memoryStorage()) {
  const ws = {
    currentId: 'A', listSettled: true, myRole: 'editor',
    workspaces: [{ id: 'A', name: 'Acme', my_role: 'editor', settings: {} }, { id: 'B', name: 'Shop', my_role: 'editor', settings: {} }],
  };
  const gets: string[] = [];
  const rows: Record<string, unknown[]> = {
    collections: [{ id: 'c1', workspace_id: 'A', name: 'Shop', parent_id: null, position: 0 }, { id: 'c2', workspace_id: 'B', name: 'Shop', parent_id: null, position: 0 }],
    'requests/summaries': [{ id: 'r1', workspace_id: 'B', collection_id: 'c2', name: 'List items', method: 'GET', url: 'https://example.com/items', position: 0 }],
    environments: [{ id: 'e1', workspace_id: 'B', name: 'dev', variables: {}, secret_keys: [], is_active: true }],
  };
  const api: Record<string, any> = {
    get: async (path: string) => { gets.push(path); return rows[path.replace(/^\/workspaces\/[^/]+\/api-client\//, '')] ?? []; },
    patch: async () => ({}), post: async () => ({}),
  };
  api.long = { post: api.post, get: api.get };
  const parts = apiClientParts();
  const context = {
    exports: {} as Record<string, any>,
    $state: Object.assign((v: unknown) => v, { snapshot: (v: unknown) => v, raw: (v: unknown) => v }), $derived: (v: unknown) => v,
    crypto: { randomUUID }, URL, URLSearchParams, AbortController, DOMException, setTimeout, clearTimeout, performance, encodeURIComponent,
    localStorage: storage,
    require: strictRequire([
      ...parts.entries,
      ['/announce.svelte', { announce() {} }],
      ['/api/client', { api, isAbortError: () => false, newHostConfirmHost: () => null }],
      ['/workspace.svelte', { ws }],
      ['/toast.svelte', { toasts: { error() {}, success() {}, info() {} } }],
      ['/confirm.svelte', { confirmer: {} }],
      ['/apiHistory', { HistoryRefresh, HistoryDetail }],
      ['/apiSecretShapes', secretShapes],
      ['/scriptRunner', { runScript: async () => ({}) }],
      ['/graphqlVars', graphqlVars],
      ['/lazyModule', { announceModule() {} }],
      ['/plural', { plural: (n: number, w: string) => `${n} ${w}` }],
      ['/api/scripts', scriptRuntime],
      ['/importers', {}],
      ['/api/types', { isSecretRef: (v: any) => !!v?.$secret }],
      ['/loadError', loadError],
    ]),
  };
  parts.load(context);
  transpileFileCached(new URL('../src/lib/stores/apiClient.svelte.ts', import.meta.url)).runInNewContext(context);
  return { v: context.exports.apiClient, ws, gets, storage };
}

const settle = () => new Promise((r) => setTimeout(r, 10));

test('leaving workspace A for B and back neither refetches nor clears the API client', async () => {
  const { v, ws, gets } = setup();
  await v.loadAll(); await settle();
  assert.deepEqual(v.collections.map((c: any) => c.id), ['c1', 'c2'], 'both workspaces\' rows');
  v.draft = { ...v.draft, url: 'https://example.com/draft' };
  const tabs = v.tabs, draft = v.draft, fetched = gets.length;

  ws.currentId = 'B';
  await v.loadAll(); await settle(); // the page remounting on B
  assert.equal(v.wsId(), 'A', 'calls keep naming the home workspace');
  assert.equal(v.base(), '/workspaces/A/api-client');
  assert.equal(gets.length, fetched, 'no refetch on the switch');
  assert.equal(v.tabs, tabs); assert.equal(v.draft, draft);
  assert.equal(v.collections.length, 2); assert.equal(v.requests.length, 1); assert.equal(v.environments.length, 1);

  ws.currentId = 'A';
  await v.loadAll(); await settle();
  assert.equal(gets.length, fetched, 'no refetch on the way back');
  assert.equal(v.draft.url, 'https://example.com/draft');
});

test('the home survives a restart and falls back when its workspace is gone', () => {
  const storage = memoryStorage({ otto_api_home_v1: 'B' });
  const { v, ws } = setup(storage);
  assert.equal(v.wsId(), 'B', 'the saved home, not the active workspace');
  ws.workspaces = ws.workspaces.filter((w) => w.id !== 'B');
  assert.equal(v.wsId(), 'A', 'gone: the active workspace');
});

test('removing the home workspace carries its open tabs to the next home', async () => {
  const tab = (tabId: string, requestId: string) => ({ tabId, requestId, url: '', name: requestId });
  const storage = memoryStorage({
    otto_api_home_v1: 'B',
    'otto_api_tabs_v1:B': JSON.stringify({ tabs: [tab('t1', 'r-b')], active: 0 }),
    'otto_api_tabs_v1:C': JSON.stringify({ tabs: [tab('t9', 'r-c')], active: 0 }),
  });
  const { v, ws } = setup(storage);
  ws.workspaces = ws.workspaces.filter((w) => w.id !== 'B'); // B was removed
  await v.loadAll(); await settle();
  assert.equal(v.wsId(), 'A');
  assert.deepEqual(JSON.parse(storage.getItem('otto_api_tabs_v1:A')!).tabs.map((t: any) => t.tabId), ['t1'], 'only the old home joins');
  assert.equal(storage.getItem('otto_api_home_v1'), 'A');
});

test('with Scratch active the API client still loads: first workspace, else the Scratch path', async () => {
  const first = setup();
  first.ws.currentId = null as any; // "No workspace" (Scratch) active
  assert.equal(first.v.wsId(), 'A');
  await first.v.loadAll(); await settle();
  assert.equal(first.v.collections.length, 2);

  const none = setup();
  none.ws.currentId = null as any; none.ws.workspaces = [];
  assert.equal(none.v.wsId(), 'scratch');
  await none.v.loadAll(); await settle();
  assert.ok(none.gets.every((g) => g.startsWith('/workspaces/scratch/api-client/')), none.gets.join());
  assert.deepEqual(none.v.collections.map((c: any) => c.id), ['c1', 'c2'], 'the daemon serves the whole reach there');

  const homed = setup(memoryStorage({ otto_api_home_v1: 'B' }));
  homed.ws.currentId = null as any;
  assert.equal(homed.v.wsId(), 'B', 'a kept home stays while Scratch is active');
});

test('a change in another workspace refreshes the shared lists', async () => {
  const { v, gets } = setup();
  await v.loadAll(); await settle();
  const before = gets.filter((g) => g.endsWith('/collections')).length;
  v.noteClientChanged({ workspace_id: 'B', kind: 'collection', id: 'c2', deleted: false });
  await new Promise((r) => setTimeout(r, 350));
  assert.equal(gets.filter((g) => g.endsWith('/collections')).length, before + 1);
});

test('upgrading keeps every workspace\'s open tabs and folded folders', async () => {
  const tab = (tabId: string, requestId: string | null, url = '') => ({ tabId, requestId, url, name: requestId ?? '' });
  const storage = memoryStorage({
    'otto_api_tabs_v1:A': JSON.stringify({ tabs: [tab('t1', 'r-a')], active: 0 }),
    'otto_api_tabs_v1:B': JSON.stringify({ tabs: [tab('t2', 'r-b'), tab('t3', null), tab('t4', 'r-a')], active: 1 }),
    'otto_api_col_collapsed:A': JSON.stringify({ c1: true }),
    'otto_api_col_collapsed:B': JSON.stringify({ c1: false, c2: true }),
  });
  const { v } = setup(storage);
  await v.loadAll(); await settle();
  const merged = JSON.parse(storage.getItem('otto_api_tabs_v1:A')!);
  assert.deepEqual(merged.tabs.map((t: any) => t.tabId), ['t1', 't2'], 'blank and repeated tabs dropped');
  assert.equal(merged.active, 0);
  assert.deepEqual(JSON.parse(storage.getItem('otto_api_col_collapsed:A')!), { c1: true, c2: true }, 'the home\'s own folds win');
  assert.ok(storage.getItem('otto_api_tabs_v1:B'), 'old slots stay for a rollback');
  assert.equal(storage.getItem('otto_api_home_v1'), 'A');
});

test('only colliding names carry an origin label', () => {
  const { v } = setup();
  const labels = v.home.origins([
    { id: 'c1', workspace_id: 'A', name: 'Shop' }, { id: 'c2', workspace_id: 'B', name: 'shop ' },
    { id: 'c3', workspace_id: 'B', name: 'Billing' }, { id: 'c4', workspace_id: 'A', name: 'Dup' }, { id: 'c5', workspace_id: 'A', name: 'Dup' },
  ]);
  assert.equal(JSON.stringify([...labels]), JSON.stringify([['c1', 'Acme'], ['c2', 'Shop']]));
});

test('home migration keeps drafts with only a body, header, script or method', async () => {
  const edits = [{name:'Untitled'},{body:'payload'},{headers:[{key:'X',value:'1'}]},{pre_request_script:'test()'},{method:'PUT'}];
  const storage = memoryStorage({'otto_api_tabs_v1:B':JSON.stringify({tabs:edits.map((edit,i) => ({tabId:String(i),url:'',...edit}))})});
  const {v} = setup(storage);
  await v.loadAll();
  assert.deepEqual(Array.from(v.tabs,(d:any) => d.tabId), ['0','1','2','3','4']);
});

test('removing the home before the debounce flush keeps the last edit', async () => {
  const {v,ws} = setup();
  await v.loadAll();
  v.draft = {...v.draft,url:'https://api.test',body:'initial'};
  v.tabSet.flush();
  v.draft = {...v.draft,body:'latest'};
  ws.currentId = 'B';
  ws.workspaces = ws.workspaces.filter(w => w.id !== 'A');
  await v.loadAll();
  assert.equal(v.draft.body,'latest');
});

test('first open leaves the saved-tab slot absent for most-recent request selection', async () => {
  const {v,storage} = setup();
  await v.loadAll();
  assert.equal(storage.getItem('otto_api_tabs_v1:A'),null);
  v.tabSet.flush();
  assert.equal(JSON.parse(storage.getItem('otto_api_tabs_v1:A')!).tabs.length,1);
});

test('adopting a new home retains large unsaved bodies for the session', async () => {
  const {v,ws} = setup();
  await v.loadAll();
  v.draft = {...v.draft,url:'https://api.test',body_mode:'raw',body:'x'.repeat(210000)};
  ws.currentId = 'B';
  ws.workspaces = ws.workspaces.filter(w => w.id !== 'A');
  await v.loadAll();
  assert.equal(v.draft.body.length,210000);
  assert.equal(v.replayIssue(),null);
});

test('a malformed legacy slot cannot suppress later valid workspace tabs', async () => {
  const storage = memoryStorage({'otto_api_tabs_v1:B':'{',
    'otto_api_tabs_v1:C':JSON.stringify({tabs:[{tabId:'keep',url:'https://api.test'}]})});
  const {v} = setup(storage);
  await v.loadAll();
  assert.equal(v.draft.tabId,'keep');
});

test('moving the API home back to a legacy slot preserves the current edit and active tab', async () => {
  const storage = memoryStorage({'otto_api_tabs_v1:B':JSON.stringify({tabs:[{tabId:'old',body:'original'}]})});
  const {v,ws} = setup(storage);
  await v.loadAll();
  v.draft = {...v.draft,body:'latest'};
  v.newDraft();
  v.draft = {...v.draft,body:'active'};
  ws.currentId = 'B'; ws.workspaces = ws.workspaces.filter(w => w.id !== 'A');
  await v.loadAll();
  assert.equal(v.tabs[0].body,'latest');
  assert.equal(v.draft.body,'active');
});

test('same-slot duplicate legacy ids still restore independent response slots', async () => {
  const storage = memoryStorage({'otto_api_tabs_v1:B':JSON.stringify({tabs:[{tabId:'same',body:'one'},{tabId:'same',body:'two'}]})});
  const {v} = setup(storage);
  await v.loadAll();
  assert.equal(v.tabs.length,2);
  v.lastResponse = {status:200};
  v.switchTab(1);
  assert.equal(v.draft.body,'two');
  assert.equal(v.lastResponse,null);
});
