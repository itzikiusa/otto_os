import {test, describe} from 'node:test';
import assert from 'node:assert/strict';
import {randomUUID} from 'node:crypto';
import { deferred, transpileFileCached } from './sourceHarness.ts';
import { apiClientParts } from './apiClientParts.ts';
import { strictRequire } from './strictRequire.ts';
import * as loadError from '../src/lib/loadError.ts';
import { HistoryRefresh, HistoryDetail } from '../src/lib/stores/apiHistory.ts';
import * as scriptRuntime from '../src/lib/api/scripts.ts';
import * as graphqlVars from '../src/lib/api/graphqlVars.ts';
import * as secretShapes from '../src/lib/api/apiSecretShapes.ts';

// The suite runs concurrently. Give this store its own virtual clock rather
// than timing wall-clock stalls from unrelated tests or mocking global timers.
function progressClock() {
  let now = 1000, next = 0;
  const pending = new Map<number, { at: number; fire: () => void }>();
  const settle = () => new Promise<void>(resolve => setImmediate(resolve));
  return {
    globals: {
      performance: { now: () => now },
      setTimeout(fire: () => void, delay: number) {
        pending.set(++next, { at: now + delay, fire });
        return next;
      },
      clearTimeout(id: number) { pending.delete(id); },
    },
    settle,
    async advance(ms: number) {
      const end = now + ms;
      while (pending.size) {
        const [id, timer] = [...pending].sort((a, b) => a[1].at - b[1].at)[0];
        if (timer.at > end) break;
        pending.delete(id);
        now = timer.at;
        timer.fire();
        await settle();
      }
      now = end;
    },
  };
}

function setup(overrides: Record<string, unknown> = {}, runScript?: (...args: any[]) => Promise<any>, clock?: ReturnType<typeof progressClock>) {
  // The store names its home workspace, not the active one, so a switch
  // leaves it alone; these race tests move the HOME (a removed home falls
  // back to the active workspace), which is what `ws.currentId = …` does here.
  let store: any = null, active: string | null = 'A';
  const ws = {get currentId(): any { return active; }, set currentId(id: string | null) { active = id; if (store) store.home.saved = id; }};
  const notices: string[] = [];
  const api: Record<string, any> = {get: async () => [], patch: async () => ({}), post: async () => ({}), ...overrides};
  // The API client's "Send" rides the long lane (`api.long.post`).
  api.long = {post: (...args: unknown[]) => api.post(...args), get: (...args: unknown[]) => api.get(...args)};
  const parts = apiClientParts();
  const context = {exports: {} as Record<string, any>,
    $state: Object.assign((v: unknown) => v, {snapshot: (v: unknown) => v, raw: (v: unknown) => v}), $derived: (v: unknown) => v,
    crypto: {randomUUID}, URL, URLSearchParams, AbortController, DOMException, setTimeout, clearTimeout, performance, encodeURIComponent, ...clock?.globals,
    localStorage: {getItem() {return null;},setItem() {}},
    require: strictRequire([
      ...parts.entries,
      ['/announce.svelte', { announce() {} }],
      ['/api/client', {api, isAbortError: () => false, newHostConfirmHost: () => null}],
      ['/workspace.svelte', {ws}],
      ['/toast.svelte', {toasts: {error: (message: string) => { notices.push(message); },success() {},info() {}}}],
      // No flow here confirms; a call would be an untested path, so fail loudly.
      ['/confirm.svelte', {confirmer: new Proxy({}, {get: (_t, k) => () => { throw new Error(`unexpected confirmer.${String(k)}`); }})}],
      ['/apiHistory', {HistoryRefresh, HistoryDetail}],
      ['/apiSecretShapes', secretShapes],
      ['/scriptRunner', {runScript}],
      ['/graphqlVars', graphqlVars],
      ['/lazyModule', {announceModule() {}}],
      ['/plural', {plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`}],
      ['/api/scripts', scriptRuntime],
      ['/importers', {
        isImportedEnvironment: (d: any) => d.format === 'postman-env',
        detectAndParse: (raw: any) => {
          const obj = typeof raw === 'string' ? JSON.parse(raw) : raw;
          if (obj.values) return { format: 'postman-env', name: obj.name ?? 'Env', variables: {} };
          return { format: 'postman', name: obj.info?.name ?? 'Col', requests: [] };
        },
        environmentUpsertFor: (env: any) => ({ name: env.name, variables: env.variables ?? {}, secret_keys: [], secret_values: {} }),
        collectionToPostman: (id: string) => ({ info: { name: id }, item: [] }),
      }],
      ['/api/types', {isSecretRef: (v: any) => !!v?.$secret}],
      ['/loadError', loadError],
    ]),
  };
  parts.load(context);
  transpileFileCached(new URL('../src/lib/stores/apiClient.svelte.ts', import.meta.url)).runInNewContext(context);
  store = context.exports.apiClient;
  return {v: context.exports.apiClient, ws, notices, appLive: parts.appLive, extras: context.exports.draftToExtras};
}

describe('apiClientOwnership', { concurrency: 6 }, () => {

test('save completion belongs to the initiating tab, never the newly active tab', async () => {
  let resolve!: (v: unknown) => void;
  const pending = new Promise(r => {resolve = r;});
  const {v} = setup({post: () => pending});
  v.draft = {...v.draft, url: 'https://a.test',name:'A'};
  const saving = v.saveDraft('A',null);
  v.newDraft(); v.draft = {...v.draft,url:'https://b.test',name:'B'};
  resolve({id:'saved-a',name:'A',auth:{type:'bearer',token:{$secret:'a-secret'}}});
  await saving;
  assert.equal(v.draft.url,'https://b.test'); assert.equal(v.draft.requestId,null);
  assert.equal(v.tabs[0].requestId,'saved-a');
});

test('runtime variables are scoped to the restored workspace', () => {
  const {v,ws} = setup(); v.restoreTabs('A');
  v.setRuntimeVar('token','token-A');
  ws.currentId='B';v.restoreTabs('B');
  assert.equal(v.runtimeVars.token,undefined);
  v.setRuntimeVar('token','token-B');
  ws.currentId='A';v.restoreTabs('A');
  assert.equal(v.runtimeVars.token,'token-A');
});

test('cleared extras serialize explicitly, and gRPC schema/method round trip', () => {
  const {v,extras} = setup();
  assert.equal(JSON.stringify(extras(v.draft)), '{"v":1}');
  const proto = 'syntax = "proto3"; service Test { rpc Read(Input) returns (Output); }';
  v.draft = {...v.draft,kind:'grpc',proto,grpc_method:'Test/Read'};
  const savedExtras = extras(v.draft);
  v.loadRequestIntoDraft({id:'grpc',name:'gRPC',method:'POST',url:'localhost:50051',headers:[],query:[],body_mode:'json',body:'{}',auth:{type:'none'},extras:savedExtras});
  assert.equal(v.draft.proto,proto); assert.equal(v.draft.grpc_method,'Test/Read');
});

test('OAuth completion updates originating inactive tab and keeps later auth edits', () => {
  const {v}=setup();v.restoreTabs('A');
  const original={type:'oauth2',access_token:''};
  v.draft={...v.draft,requestId:'oauth',auth:original};
  v.newDraft();const current=v.draft.tabId;
  v.applySavedAuth('A',{id:'oauth',auth:{type:'oauth2',access_token:{$secret:'stored'}}},original);
  assert.equal(v.draft.tabId,current);assert.equal(v.tabs[0].auth.access_token.$secret,'stored');
  v.tabs[0].auth={type:'bearer',token:'user-edit'};
  v.applySavedAuth('A',{id:'oauth',auth:{type:'oauth2',access_token:{$secret:'new'}}},original);
  assert.equal(v.tabs[0].auth.token,'user-edit');
});


test('cancel during asynchronous pre-script prevents HTTP and clears sending', async () => {
  let sent=0, release!: (value: unknown) => void;
  const script=new Promise(r=>{release=r;});
  const {v}=setup({post:async()=>{sent++;return {headers:[],status:200};}},()=>script);
  v.draft={...v.draft,url:'https://example.test',pre_request_script:'console.log(1)'};
  const pending=v.execute();
  assert.equal(v.sending,true);assert.equal(sent,0);
  v.cancelExecute();assert.equal(v.sending,false);
  release({run:{logs:[],tests:[]},request:{method:'GET',url:'https://example.test',headers:[],body:''},vars:{late:'no'}});
  await pending;assert.equal(sent,0);assert.equal(v.runtimeVars.late,undefined);
});

test('closing the initiating tab cancels a pending pre-script', async () => {
  let signal: AbortSignal | undefined;
  const {v}=setup({},(_input,s)=>{signal=s;return new Promise((_resolve,reject)=>s.addEventListener('abort',()=>reject(new DOMException('canceled','AbortError'))));});
  v.draft={...v.draft,url:'https://example.test',pre_request_script:'while(true){}'};
  const pending=v.execute();v.closeTab(0);
  assert.equal(signal?.aborted,true);await pending;assert.equal(v.sending,false);
});

test('replaced execution ignores late pre-script even with the same tab identity', async () => {
  let release!: (value: unknown) => void;let sent=0;
  const slow=new Promise(r=>{release=r;});let scripts=0;
  const {v}=setup({post:async()=>{sent++;return {headers:[],status:200};}},async input=>++scripts===1?slow:{run:{logs:[],tests:[],writes:{current:'yes'}},request:input.request,vars:{current:'yes'}});
  v.draft={...v.draft,url:'https://example.test',pre_request_script:'console.log(1)'};
  const first=v.execute();await v.execute();
  release({run:{logs:[],tests:[]},request:{method:'GET',url:'https://old.test',headers:[],body:''},vars:{old:'no'}});
  await first;assert.equal(sent,1);assert.equal(v.runtimeVars.old,undefined);assert.equal(v.runtimeVars.current,'yes');
});


test('environment stays with the execution snapshot while pre-script is pending', async () => {
  let release!: (value: unknown) => void;
  const script = new Promise(r => { release = r; });
  let dispatched: any;
  const {v} = setup({post: async (_url: string, body: any) => { dispatched = body; return {headers:[],status:200}; }}, () => script);
  v.activeEnv = {id:'env-a'};
  v.draft = {...v.draft,url:'https://example.test',pre_request_script:'console.log(1)'};
  const pending = v.execute();
  v.activeEnv = {id:'env-b'};
  release({run:{logs:[],tests:[]},request:{method:'GET',url:'https://example.test',headers:[],body:''},vars:{}});
  await pending;
  assert.equal(dispatched.environment_id, 'env-a');
});

const savedReq = (id: string, url: string, auth: unknown = {type:'none'}) =>
  ({id,name:id,method:'GET',url,headers:[],query:[],body_mode:'none',body:'',auth,extras:null});

test('curl import cannot land in a different workspace after parsing', async () => {
  const parsed = deferred<any>();
  const {v, ws} = setup({post: () => parsed.promise});
  v.restoreTabs('A');
  const pending = v.importCurl('curl https://a.test');
  ws.currentId = 'B'; v.restoreTabs('B');
  const tabId = v.draft.tabId;
  parsed.resolve(savedReq('unused', 'https://a.test'));
  assert.equal(await pending, false);
  assert.equal(v.draft.tabId, tabId);
  assert.equal(v.draft.url, '');
});

test('file import retains its workspace while the file is being read', async () => {
  const content = deferred<string>();
  const {v, ws} = setup();
  v.restoreTabs('A');
  let imports = 0;
  v.importParsed = async () => { imports++; };
  const pending = v.importFile({name: 'collection.json', text: () => content.promise});
  ws.currentId = 'B'; v.restoreTabs('B');
  content.resolve('{}');
  await pending;
  assert.equal(imports, 0);
});

test('an automation start response cannot publish into the next workspace', async () => {
  const started = deferred<any>();
  const {v, ws} = setup({post: () => started.promise});
  v.restoreTabs('A');
  const pending = v.runAutomation('auto-a');
  ws.currentId = 'B'; v.restoreTabs('B');
  started.resolve({id:'run-a',status:'passed',report:{steps:[],passed:true}});
  await pending;
  assert.equal(v.currentRun, null);
  assert.equal(v.lastRun, null);
});

test('GraphQL introspection cannot publish another tab or edited endpoint schema', async () => {
  for (const switchTab of [true, false]) {
    const reply = deferred<any>();
    const {v} = setup({post: () => reply.promise});
    v.draft = {...v.draft, url: 'https://a.test/graphql'};
    const pending = v.graphqlIntrospect();
    if (switchTab) v.newDraft();
    v.draft = {...v.draft, url: 'https://b.test/graphql'};
    reply.resolve({body: JSON.stringify({data: {__schema: {types: [{name: 'OnlyA',kind: 'OBJECT'}]}}})});
    await pending;
    assert.equal(v.graphqlSchema, null);
    assert.equal(v.graphqlIntrospecting, false);
  }
});

test('a loaded GraphQL schema is visible only for the request that owns it', async () => {
  const {v} = setup({post: async () => ({body: JSON.stringify({data:{__schema:{types:[{name:'OnlyA',kind:'OBJECT'}]}}})})});
  v.draft = {...v.draft, url:'https://a.test/graphql'};
  await v.graphqlIntrospect();
  assert.equal(v.graphqlSchema[0].name, 'OnlyA');
  v.newDraft();
  assert.equal(v.graphqlSchema, null);
  v.switchTab(0);
  assert.equal(v.graphqlSchema[0].name, 'OnlyA');
  v.draft = {...v.draft,url:'https://b.test/graphql'};
  assert.equal(v.graphqlSchema, null);
});

test('opening a saved request never replaces unsaved edits in the active tab', () => {
  const {v} = setup();
  v.draft = {...v.draft, url: 'https://edit.test/x', body: 'typed'};
  v.loadRequestIntoDraft(savedReq('r1','https://r1.test'));
  assert.equal(v.tabs.length, 2, 'opened in a new tab');
  assert.equal(v.tabs[0].body, 'typed', 'unsaved edits kept');
  assert.equal(v.draft.requestId, 'r1');
  // Opening it again focuses the existing tab instead of duplicating it.
  v.switchTab(0);
  v.loadRequestIntoDraft(savedReq('r1','https://r1.test'));
  assert.equal(v.tabs.length, 2);
  assert.equal(v.activeTab, 1);
});

test('a pristine blank tab is reused when opening a saved request', () => {
  const {v} = setup();
  v.loadRequestIntoDraft(savedReq('r1','https://r1.test'));
  assert.equal(v.tabs.length, 1);
  assert.equal(v.draft.requestId, 'r1');
});

test('history replay rehydrates masked credentials from the saved request, never sends ***', async () => {
  const marker = {$secret:'otto.api.request.r1'};
  const full = savedReq('r1','https://r1.test/x',{type:'bearer',token:marker});
  const gets: string[] = [];
  // The tree holds summaries; the full row (with the auth marker) is fetched.
  const {v} = setup({get: async (url: string) => { gets.push(url); return full; }});
  v.requests = [{id:'r1',name:'r1',method:'GET',url:'https://r1.test/x',collection_id:null,workspace_id:'A',position:0}];
  await v.loadHistoryIntoDraft({id:'h1',method:'GET',url:'https://r1.test/x',
    request:{request_id:'r1',method:'GET',url:'https://r1.test/x',headers:[],query:[],auth:{type:'bearer',token:'***'}}});
  assert.deepEqual(v.draft.auth, {type:'bearer',token:marker});
  assert.deepEqual(gets, ['/workspaces/A/api-client/requests/r1']);
  // Unknown origin: blanked instead of replaying the mask.
  v.newDraft();
  await v.loadHistoryIntoDraft({id:'h2',method:'GET',url:'https://other.test/',
    request:{method:'GET',url:'https://other.test/',headers:[{key:'Authorization',value:'***',enabled:true}],query:[],auth:{type:'bearer',token:'***'}}});
  assert.deepEqual(v.draft.auth, {type:'bearer',token:''});
  assert.equal(v.draft.headers[0].value, '');
  assert.equal(v.draft.headers[0].enabled, false);
});

test('automation runs poll deltas and append only the new steps', async () => {
  const gets: string[] = [];
  const step = (name: string) => ({request_id:'r',name,status:200,duration_ms:1,ok:true,assertions:[],error:null});
  const run = {id:'run1',workspace_id:'A',automation_id:'auto',environment_id:null,created_by:'u',created_at:'',finished_at:null,stop_on_failure:false,dataset_rows:1,error:null};
  const {v} = setup({
    post: async () => ({...run,status:'running',snapshot:[{request_id:'r'}],report:{automation_id:'auto',steps:[step('one')],passed:false},result_rows:[0],result_ids:['s1']}),
    get: async (url: string) => {
      if (!url.includes('/automation-runs/run1')) return [];
      gets.push(url);
      return {...run,status:'passed',snapshot:null,report:{automation_id:'auto',steps:[step('two')],passed:true},result_rows:[0],result_ids:['s2']};
    },
  });
  const report = await v.runAutomation('auto');
  assert.equal(gets.length, 1);
  assert.match(gets[0], /\/automation-runs\/run1\?after=1$/);
  // Values come from the store's vm realm: compare as JSON.
  assert.equal(JSON.stringify(report.steps.map((s: any) => s.name)), '["one","two"]');
  assert.equal(report.passed, true);
  assert.equal(JSON.stringify(v.currentRun.result_ids), '["s1","s2"]');
  assert.equal(JSON.stringify(v.currentRun.snapshot), '[{"request_id":"r"}]');
});

test('import creates every item in order and reloads the lists once', async () => {
  const posts: string[] = [];
  const gets: string[] = [];
  let n = 0;
  const {v} = setup({
    post: async (url: string, body: any) => { posts.push(`${url.split('/api-client')[1]}:${body.name}`); return {id:`id-${n++}`,name:body.name,position:0}; },
    get: async (url: string) => { gets.push(url.split('/api-client')[1] ?? url); return []; },
  });
  const req = (name: string, folderPath: string[]) => ({name,method:'GET',url:'https://x.test',folderPath,headers:[],query:[],body_mode:'none',body:'',auth:{type:'none'}});
  await v.importParsed({name:'Imported',format:'postman',requests:[req('a',['F']),req('b',['F']),req('c',[])]}, true);
  assert.deepEqual(posts, ['/collections:Imported','/collections:F','/requests:a','/requests:b','/requests:c']);
  assert.equal(gets.filter((g) => g === '/requests/summaries').length, 1);
  assert.equal(gets.filter((g) => g === '/requests').length, 0, 'never the full rows');
  assert.equal(gets.filter((g) => g === '/collections').length, 1);
});

// ── perf2 N1: summaries in the tree, the full row on open ──────────────────

test('opening a saved request fetches its full row once and reuses it', async () => {
  const gets: string[] = [];
  const full = {...savedReq('r1','https://r1.test/full'), body: 'big body', headers: [{key:'X',value:'1',enabled:true}]};
  const {v} = setup({get: async (url: string) => { gets.push(url); return full; }});
  v.requests = [{id:'r1',name:'r1',method:'GET',url:'https://r1.test/full',collection_id:null,workspace_id:'A',position:0}];
  const [a, b] = await Promise.all([v.ensureRequest('r1'), v.ensureRequest('r1')]);
  assert.equal(a, b);
  assert.equal(gets.length, 1, 'concurrent opens share one GET');
  assert.equal(await v.openRequest('r1'), true);
  assert.equal(v.draft.body, 'big body');
  assert.equal(v.isDirty(v.draft), false);
  await v.openRequest('r1'); // already open: focused, no refetch
  assert.equal(gets.length, 1);
});

test('a restored tab whose saved row is not loaded yet is never repurposed', () => {
  const {v} = setup();
  v.requests = [{id:'r9',name:'r9',method:'GET',url:'https://r9.test',collection_id:null,workspace_id:'A',position:0}];
  v.draft = {...v.draft, requestId: 'r9', url: 'https://r9.test/edited'};
  assert.equal(v.isDirty(v.draft), false, 'no dirty dot while unknown');
  const before = v.tabs.length;
  v.loadRequestIntoDraft(savedReq('r1','https://r1.test'));
  assert.equal(v.tabs.length, before + 1, 'opened beside, not over, the unknown tab');
});

// ── perf2 N3: coalesced, latched run-progress wakes ──────────────────────────

test('a final run_progress during an in-flight delta GET is latched, not dropped', async () => {
  const step = (name: string) => ({request_id:'r',name,status:200,duration_ms:1,ok:true,assertions:[],error:null});
  const run = {id:'run1',workspace_id:'A',automation_id:'auto',environment_id:null,created_by:'u',created_at:'',finished_at:null,stop_on_failure:false,dataset_rows:1,error:null,snapshot:null,result_rows:[],result_ids:[]};
  const clock = progressClock();
  let calls = 0;
  let v: any;
  ({v} = setup({
    post: async () => ({...run,status:'running',report:{automation_id:'auto',steps:[],passed:false}}),
    get: async (url: string) => {
      if (!url.includes('/automation-runs/run1')) return [];
      calls++;
      if (calls === 1) {
        // The run finishes while this GET is in flight: no waiter is armed.
        v.noteRunProgress('run1', 'passed');
        return {...run,status:'running',report:{automation_id:'auto',steps:[step('one')],passed:false}};
      }
      return {...run,status:'passed',report:{automation_id:'auto',steps:[step('two')],passed:true}};
    },
  }, undefined, clock));
  const result = v.runAutomation('auto');
  await clock.settle();
  v.noteRunProgress('run1', 'running');
  await clock.settle();
  // Neither the 250 ms minimum gap nor the 2 s fallback has elapsed.
  assert.equal(calls, 2);
  const report = await result;
  assert.equal(JSON.stringify(report.steps.map((s: any) => s.name)), '["one","two"]');
});

test('run_progress wakes are coalesced to one delta GET per 250 ms', async () => {
  const run = {id:'run1',workspace_id:'A',automation_id:'auto',environment_id:null,created_by:'u',created_at:'',finished_at:null,stop_on_failure:false,dataset_rows:1,error:null,snapshot:null,result_rows:[],result_ids:[]};
  const clock = progressClock();
  let calls = 0;
  let finished = false;
  const {v} = setup({
    post: async () => ({...run,status:'running',report:{automation_id:'auto',steps:[],passed:false}}),
    get: async (url: string) => {
      if (!url.includes('/automation-runs/run1')) return [];
      calls++;
      return {...run,status:finished ? 'passed' : 'running',report:{automation_id:'auto',steps:[],passed:finished}};
    },
  }, undefined, clock);
  const result = v.runAutomation('auto');
  await clock.settle();
  // A burst of wakes in every window must never trigger an early delta.
  for (let window = 1; window <= 3; window++) {
    v.noteRunProgress('run1', 'running');
    await clock.settle();
    for (let i = 0; i < 100; i++) v.noteRunProgress('run1', 'running');
    await clock.settle();
    await clock.advance(249);
    assert.equal(calls, window);
    await clock.advance(1);
    assert.equal(calls, window + 1);
  }
  v.noteRunProgress('run1', 'running');
  await clock.settle();
  await clock.advance(50);
  finished = true;
  v.noteRunProgress('run1', 'passed');
  await clock.settle();
  assert.equal(calls, 5, 'a terminal wake cuts the last gap short');
  assert.equal((await result).passed, true);
});

// ── perf2 N4: api_client_changed keeps the reuse window honest ──────────────

test('api_client_changed patches the loaded workspace and expires others', async () => {
  const gets: string[] = [];
  const full = {...savedReq('r2','https://agent.test'), name: 'Agent made', workspace_id: 'A', updated_at: 't2', position: 3};
  const {v, ws} = setup({get: async (url: string) => {
    gets.push(url);
    if (url.endsWith('/requests/r2')) return full;
    return [];
  }});
  await v.loadAll();
  assert.equal(v.requests.length, 0);
  v.noteClientChanged({workspace_id:'A',kind:'request',id:'r2',deleted:false});
  v.noteClientChanged({workspace_id:'A',kind:'request',id:'r2',deleted:false});
  await new Promise((r) => setTimeout(r, 400));
  assert.equal(gets.filter((g) => g.endsWith('/requests/r2')).length, 1, 'coalesced');
  assert.equal(JSON.stringify(v.requests.map((r: any) => [r.id, r.name, r.position])), '[["r2","Agent made",3]]');
  v.noteClientChanged({workspace_id:'A',kind:'request',id:'r2',deleted:true});
  await new Promise((r) => setTimeout(r, 400));
  assert.equal(v.requests.length, 0);
  // The lists hold every workspace's rows: a change made in another
  // workspace patches them just the same.
  ws.currentId = 'B';
  await v.loadAll();
  v.noteClientChanged({workspace_id:'A',kind:'request',id:'r3',deleted:false});
  await new Promise((r) => setTimeout(r, 400));
  assert.equal(gets.filter((g) => g.endsWith('/workspaces/B/api-client/requests/r3')).length, 1);
});

// ── Per-tab response slots ─────────────────────────────────────────────────

const okResp = (status: number, body = '') => ({status,status_text:'',headers:[],body,body_base64:'',truncated:false,too_large:false,duration_ms:1,size_bytes:body.length,content_type:null,trace:[]});

test('switching tabs keeps each tab its own response', async () => {
  let n = 0;
  const {v} = setup({post: async () => okResp(200 + n++)});
  v.draft = {...v.draft, url: 'https://a.test'};
  await v.execute();
  const first = v.draft.tabId;
  assert.equal(v.lastResponse.status, 200);
  v.openTab({...v.draft, url: 'https://b.test'});
  assert.equal(v.lastResponse, null, 'a new tab starts empty');
  await v.execute();
  assert.equal(v.lastResponse.status, 201);
  v.switchTab(0);
  assert.equal(v.draft.tabId, first);
  assert.equal(v.lastResponse.status, 200, 'switching back shows tab A’s response again');
  assert.equal(v.tabStatus(first), 'ok');
});

test('two tabs send concurrently; a background tab’s response is kept, never cancelled', async () => {
  const pending: Record<string, (r: unknown) => void> = {};
  const {v} = setup({post: (_u: string, body: any) => new Promise(r => { pending[body.url] = r; })});
  v.draft = {...v.draft, url: 'https://a.test'};
  const a = v.execute();
  const tabA = v.draft.tabId;
  v.openTab({...v.draft, url: 'https://b.test'});
  const b = v.execute();
  assert.equal(v.tabStatus(tabA), 'sending', 'sending in B did not cancel A');
  assert.equal(v.sending, true);
  pending['https://a.test'](okResp(404));   // A lands while B is in front
  await a;
  assert.equal(v.responses.get(tabA).resp.status, 404, 'background response kept');
  assert.equal(v.tabStatus(tabA), 'fail');
  pending['https://b.test'](okResp(200));
  await b;
  assert.equal(v.lastResponse.status, 200);
  v.switchTab(0);
  assert.equal(v.lastResponse.status, 404);
});

test('cancel only stops the active tab’s send', async () => {
  const signals: AbortSignal[] = [];
  const {v} = setup({post: (_u: string, _b: unknown, s: AbortSignal) => { signals.push(s); return new Promise(() => {}); }});
  v.draft = {...v.draft, url: 'https://a.test'};
  void v.execute();
  const tabA = v.draft.tabId;
  v.openTab({...v.draft, url: 'https://b.test'});
  void v.execute();
  await Promise.resolve();
  v.cancelExecute();
  assert.equal(v.sending, false);
  assert.equal(v.tabStatus(tabA), 'sending');
  assert.equal(signals[0].aborted, false);
});

test('opening a history entry shows its stored response, flagged as from history', () => {
  const {v} = setup();
  v.loadHistoryIntoDraft({id:'h1',method:'POST',url:'https://r.test/x',status:201,duration_ms:12,executed_at:'2026-10-01T10:00:00Z',
    request:{method:'POST',url:'https://r.test/x',headers:[],query:[],auth:{type:'none'}},
    response:{status:201,status_text:'Created',headers:[{key:'Content-Type',value:'application/json'}],body:'{"id":1}',truncated:true,body_id:'stale'}});
  assert.equal(v.lastResponse.status, 201);
  assert.equal(v.lastResponse.body, '{"id":1}');
  assert.equal(v.lastResponse.body_id, null, 'the expired raw-body id is not reused');
  assert.equal(v.lastResponse.content_type, 'application/json');
  assert.equal(v.responseFromHistory.at, '2026-10-01T10:00:00Z');
  assert.equal(v.responseFromHistory.truncated, true);
});

test('api_history_appended refetches only a history list someone asked for (perf H1)', async () => {
  const gets: string[] = [];
  const {v} = setup({get: async (url: string) => { gets.push(url); return []; }});
  const summaries = () => gets.filter((g) => g.includes('/history/summaries')).length;
  // Loaded by another surface (⌘K, an agent UI command): no list on screen.
  for (const id of ['h1', 'h2', 'h3']) v.noteHistoryAppended('A', id);
  await new Promise((r) => setTimeout(r, 250));
  assert.equal(summaries(), 0, 'an automation run must not refetch history per step');
  await v.loadHistory();
  assert.equal(summaries(), 1);
  v.noteHistoryAppended('A', 'h4');
  await new Promise((r) => setTimeout(r, 250));
  assert.equal(summaries(), 2, 'the History list stays live once loaded');
});

for (const code of ["console.log('done')", "pm.variables.set('a','one')", "pm.variables.unset('remove')"]) {
  test(`concurrent script writes preserve newer unrelated variables: ${code}`, async () => {
    let release!: () => void;
    const pending = new Promise<void>(r => {release=r;});
    const {v} = setup({post:async()=>({headers:[],status:200,status_text:'OK',body:'',duration_ms:1})}, async input => {
      if (input.code === code) await pending;
      const run = scriptRuntime.runPostResponse(input.code,input.response,input.vars);
      return {run,vars:input.vars};
    });
    v.setRuntimeVar('token','old');v.setRuntimeVar('remove','yes');
    v.draft={...v.draft,url:'https://slow.test',post_response_script:code};
    const slow=v.execute();
    v.newDraft();v.draft={...v.draft,url:'https://fast.test',post_response_script:"pm.variables.set('token','new'); pm.variables.set('b','two')"};
    await v.execute();v.setRuntimeVar('manual','kept');release();await slow;
    assert.equal(v.runtimeVars.token,'new');assert.equal(v.runtimeVars.b,'two');assert.equal(v.runtimeVars.manual,'kept');
    if(code.includes('unset')) assert.equal(v.runtimeVars.remove,undefined);
    if(code.includes("set('a'")) assert.equal(v.runtimeVars.a,'one');
  });
}

// Iteration 4: late publication belongs to one workspace visit, including an
// A -> B -> A round trip. The real restore/load methods advance ownership.
const workspaceLists = [
  { field: 'collections', route: 'collections', load: 'loadCollections', save: 'saveCollection', del: 'deleteCollection' },
  { field: 'environments', route: 'environments', load: 'loadEnvironments', save: 'saveEnvironment', del: 'deleteEnvironment' },
  { field: 'automations', route: 'automations', load: 'loadAutomations', save: 'saveAutomation', del: 'deleteAutomation' },
];
function ownedRow(workspace: string, suffix = '') {
  return { id: `${workspace}${suffix}`, workspace_id: workspace, name: `${workspace}${suffix}`, variables: {}, secret_keys: [], is_active: true, position: 0, steps: [] };
}

for (const list of workspaceLists) {
  for (const roundtrip of [false, true]) {
    test(`${list.load}: late response cannot overwrite ${roundtrip ? 'a new A visit' : 'workspace B'}`, async () => {
      const delayed = deferred<any>(); let intercept = false;
      const { v, ws } = setup({ get: async (url: string) => {
        if (intercept && url === `/workspaces/A/api-client/${list.route}`) { intercept = false; return delayed.promise; }
        if (url.endsWith(`/${list.route}`)) return [ownedRow(ws.currentId, '-current')];
        return [];
      } });
      await v.loadAll(); intercept = true;
      const old = v[list.load]({ force: true });
      ws.currentId = 'B'; await v.loadAll(); await v.loadAutomations({ force: true });
      if (roundtrip) { ws.currentId = 'A'; await v.loadAll({ force: true }); await v.loadAutomations({ force: true }); }
      delayed.resolve([ownedRow('A', '-stale')]); await old;
      assert.equal(v[list.field][0]?.id, `${ws.currentId}-current`);
    });

    test(`${list.save}: completed write returns to caller but cannot publish into ${roundtrip ? 'a new A visit' : 'workspace B'}`, async () => {
      const delayed = deferred<any>();
      const { v, ws } = setup({
        post: () => delayed.promise,
        get: async (url: string) => url.endsWith(`/${list.route}`) ? [ownedRow(ws.currentId, '-current')] : [],
      });
      await v.loadAll();
      const old = v[list.save]({ name: 'new' });
      ws.currentId = 'B'; await v.loadAll(); await v.loadAutomations({ force: true });
      if (roundtrip) { ws.currentId = 'A'; await v.loadAll({ force: true }); await v.loadAutomations({ force: true }); }
      const saved = ownedRow('A', '-saved');
      delayed.resolve(saved); assert.equal(await old, saved, 'server result still belongs to its caller');
      assert.equal(JSON.stringify(v[list.field].map((row: any) => row.id)), JSON.stringify([`${ws.currentId}-current`]));
    });
  }

  test(`${list.save}: stale failure does not toast over the new workspace`, async () => {
    const delayed = deferred<any>();
    const { v, ws, notices } = setup({ post: () => delayed.promise });
    await v.loadAll(); const old = v[list.save]({ name: 'new' });
    ws.currentId = 'B'; await v.loadAll();
    delayed.reject(Error('A mutation failed')); await old;
    assert.deepEqual(notices, []);
  });
}

for (const [method, route, errorField] of [
  ['loadCollections', 'collections', 'requestsLoadError'],
  ['loadRequests', 'requests/summaries', 'requestsLoadError'],
  ['loadEnvironments', 'environments', 'envLoadError'],
]) {
  test(`${method}: stale error cannot mark a successfully loaded empty workspace as failed`, async () => {
    const delayed = deferred<any>(); let intercept = false;
    const { v, ws, notices } = setup({ get: async (url: string) => {
      if (intercept && url.endsWith(`/${route}`)) { intercept = false; return delayed.promise; }
      return [];
    } });
    await v.loadAll(); intercept = true; const old = v[method]();
    ws.currentId = 'B'; await v.loadAll();
    delayed.reject(Error('A refresh failed')); await old;
    assert.equal(v[errorField], null); assert.deepEqual(notices, []);
  });
}

test('late activation cannot clear the new workspace active environment or change its next Send', async () => {
  const delayed = deferred<any>(); const sent: any[] = [];
  const { v, ws } = setup({
    get: async (url: string) => url.endsWith('/environments') ? [ownedRow(ws.currentId)] : [],
    post: async (url: string, body: any) => {
      if (url.endsWith('/activate')) return delayed.promise;
      sent.push({ url, body }); return okResp(200);
    },
  });
  // Identity-rune harness: preserve the production derived selection semantics.
  Object.defineProperty(v, 'activeEnv', { get: () => v.environments.find((e: any) => e.is_active) ?? null });
  await v.loadAll(); const old = v.activateEnvironment('A');
  ws.currentId = 'B'; await v.loadAll(); delayed.resolve({}); await old;
  assert.equal(v.activeEnv?.id, 'B');
  v.draft = { ...v.draft, url: 'https://example.test' }; await v.execute();
  assert.equal(sent[0].body.environment_id, 'B');
  assert.ok(sent[0].url.startsWith('/workspaces/B/'));
});

test('loadAll: old A success cannot overwrite the fresh A visit after A-B-A', async () => {
  const delayed = deferred<any>(); let intercept = true;
  const { v, ws } = setup({ get: async (url: string) => {
    if (intercept && url.endsWith('/environments')) { intercept = false; return delayed.promise; }
    return url.endsWith('/environments') ? [ownedRow(ws.currentId, '-current')] : [];
  } });
  const old = v.loadAll(); ws.currentId = 'B'; await v.loadAll();
  ws.currentId = 'A'; await v.loadAll({ force: true });
  delayed.resolve([ownedRow('A', '-stale')]); await old;
  assert.equal(v.environments[0]?.id, 'A-current');
});

test('loadAll: obsolete A failure cannot clear the loading state of a newer A visit', async () => {
  const oldResponse = deferred<any>(), currentResponse = deferred<any>(); let generation = 0;
  const { v, ws } = setup({ get: async (url: string) => {
    if (url === '/workspaces/A/api-client/environments') return ++generation === 1 ? oldResponse.promise : currentResponse.promise;
    return [];
  } });
  const old = v.loadAll(); ws.currentId = 'B'; await v.loadAll();
  ws.currentId = 'A'; const current = v.loadAll({ force: true });
  oldResponse.reject(Error('old visit failed')); await old;
  try {
    assert.equal(v.loading, true); assert.equal(v.envLoadError, null); assert.equal(v.requestsLoadError, null);
  } finally {
    currentResponse.resolve([ownedRow('A', '-current')]); await current;
  }
  assert.equal(v.loading, false); assert.equal(v.environments[0]?.id, 'A-current');
});

test('lists stay pending until this workspace settles once — a refetch never re-enters "not loaded"', async () => {
  let release!: () => void;
  const gate = new Promise<void>(r => {release = r;});
  let held = true;
  const {v,ws} = setup({get: async () => { if (held) await gate; return []; }});
  // Before the page's effect starts loadAll, `loading` is still false; the store
  // must not read as "loaded and empty" (that flashed onboarding).
  assert.equal(v.loading, false);
  assert.equal(v.listsPending, true);
  const first = v.loadAll();
  assert.equal(v.listsPending, true);
  release(); await first;
  assert.equal(v.listsPending, false);
  held = false;
  await v.loadAll({force: true});
  assert.equal(v.listsPending, false);
  // Another workspace has not settled yet.
  ws.currentId = 'B';
  assert.equal(v.listsPending, true);
});

test('interactive scripts read captured plain environment values without persisting them as runtime overrides', async () => {
  const seen: any[] = [], sent: any[] = [];
  const {v} = setup({post: async (_url: string, body: any) => {sent.push(body); return okResp(200);}}, async (input: any) => {
    seen.push(input);
    if (input.kind === 'pre') return {request: input.request, vars: {...input.vars, next:'42'}, run:{logs:[],tests:[],writes:{next:'42'}}};
    return {vars:input.vars,run:{logs:[],tests:[],writes:{}}};
  });
  v.activeEnv = {id:'env',variables:{tenant:'abc',priority:'env'},secret_keys:['token']};
  v.runtimeVars = {priority:'runtime'};
  v.draft = {...v.draft,url:'https://example.test',pre_request_script:'read env',post_response_script:'read env'};
  await v.execute();
  assert.equal(seen[0].vars.tenant,'abc'); assert.equal(seen[0].vars.priority,'runtime');
  assert.equal(seen[1].vars.tenant,'abc'); assert.equal(seen[1].vars.next,'42');
  assert.equal(sent[0].vars.tenant,undefined);
  assert.deepEqual({...v.runtimeVars},{priority:'runtime',next:'42'});
});

test('gRPC replacement owns result, cancel, and environment snapshot', async () => {
  const a = deferred<any>(), b = deferred<any>(); const calls: any[] = [];
  const {v} = setup({post: (url: string, body: any, signal: AbortSignal) => {calls.push({url,body,signal});return calls.length === 1 ? a.promise : b.promise;}});
  v.activeEnv = {id:'env-a',variables:{},secret_keys:[]};
  v.runtimeVars = {tenant:'abc'};
  v.draft = {...v.draft,kind:'grpc',url:'{{base_url}}',grpc_method:'/Test/Read',body:'{}'};
  const first = v.executeGrpc(); const second = v.executeGrpc();
  assert.equal(calls[0].signal.aborted,true); assert.equal(v.sending,true);
  assert.equal(calls[1].body.environment_id,'env-a'); assert.equal(calls[1].body.vars.tenant,'abc');
  b.resolve(okResp(200,'new')); await second;
  a.resolve(okResp(200,'old')); await first;
  assert.equal(v.lastResponse.body,'new'); assert.equal(v.sending,false);
  const third = v.executeGrpc(); v.cancelExecute(); await third;
  assert.equal(v.lastResponse.body,'new');
});

test('stripped multipart history cannot send until the file is reselected', async () => {
  let sends = 0;
  const {v} = setup({post:async () => {sends++;return okResp(200);}});
  const body = JSON.stringify([{key:'file',type:'file',filename:'hello.txt',value:'',size:6}]);
  await v.loadHistoryIntoDraft({id:'h',method:'POST',url:'https://upload.test',request:{body_mode:'multipart',body},response:{}});
  await v.execute(); assert.equal(sends,0);
  v.draft = {...v.draft,body:JSON.stringify([{key:'file',type:'file',filename:'hello.txt',value:'aGVsbG8='}])};
  await v.execute(); assert.equal(sends,1);
});

test('truncated history cannot send or save the retained prefix', async () => {
  let writes = 0;
  const {v} = setup({post:async () => {writes++;return okResp(200);}});
  await v.loadHistoryIntoDraft({id:'h',method:'POST',url:'https://example.test',request:{body_mode:'raw',body:'prefix',request_truncated:true},response:{}});
  await v.execute(); await v.saveDraft('incomplete',null); assert.equal(writes,0);
  v.draft = {...v.draft,body:'complete replacement'};
  await v.execute(); assert.equal(writes,1);
});

test('metadata-only automation history cannot silently replay as an empty POST', async () => {
  let sends = 0;
  const {v} = setup({post:async () => {sends++;return okResp(200);}});
  await v.loadHistoryIntoDraft({id:'h',method:'POST',url:'https://example.test',request:{source:'automation_run',request_id:'deleted'},response:{}});
  await v.execute(); await v.saveDraft('bad replay',null); assert.equal(sends,0);
});

test('gRPC background tab retains its own result and closing a tab aborts its call', async () => {
  const pending = deferred<any>(); let signal!: AbortSignal;
  const {v} = setup({post: (_url: string,_body: any,s: AbortSignal) => {signal=s;return pending.promise;}});
  v.draft = {...v.draft,kind:'grpc',url:'https://example.test',grpc_method:'/Test/Read'};
  const owner = v.draft.tabId; const run = v.executeGrpc();
  v.newDraft();
  pending.resolve(okResp(200,'background')); await run;
  assert.equal(v.lastResponse,null); assert.equal(v.responses.get(owner).resp.body,'background');
  v.switchTab(v.tabs.findIndex((t: any) => t.tabId === owner));
  const again = v.executeGrpc(); v.closeTab(v.activeTab); await again;
  assert.equal(signal.aborted,true); assert.equal(v.responses.has(owner),false);
});

test('truncated multipart JSON remains blocked, while a deliberately empty selected file is valid', async () => {
  let sends = 0;
  const {v} = setup({post:async () => {sends++;return okResp(200);}});
  await v.loadHistoryIntoDraft({id:'h',method:'POST',url:'https://example.test',request:{body_mode:'multipart',body:'[{"key":"fi',request_truncated:true},response:{}});
  await v.execute(); assert.equal(sends,0);
  v.draft = {...v.draft,body:JSON.stringify([{key:'file',type:'file',filename:'empty.txt',value:''}])};
  await v.execute(); assert.equal(sends,1);
});

test('metadata-only history opens the current saved request only through an explicit action', async () => {
  const full = {...savedReq('r1','https://example.test'),method:'POST',body_mode:'json',body:'{"name":"alice"}',headers:[{key:'X-Tenant',value:'abc'}],query:[]};
  const {v} = setup({get:async () => full});
  v.requests = [{...full,workspace_id:'A'}];
  await v.loadHistoryIntoDraft({id:'h',method:'POST',url:full.url,request:{source:'automation_run',request_id:'r1'},response:{}});
  assert.ok(v.replayIssue());
  await v.openHistorySavedRequest();
  assert.equal(v.replayIssue(),null); assert.equal(v.draft.body,full.body); assert.equal(v.draft.requestId,'r1');
  assert.equal(v.responseFromHistory,null);
});

test('gRPC preserves transport failure detail and accepts application failure responses', async () => {
  const {v} = setup({post:async () => {throw Error('connection refused');}});
  v.draft = {...v.draft,kind:'grpc',url:'https://example.test',grpc_method:'/Test/Read'};
  await v.executeGrpc(); assert.match(v.lastError,/connection refused$/); assert.equal(v.sending,false);
  const {v:w} = setup({post:async () => okResp(500,'grpc status 7')});
  w.draft = {...w.draft,kind:'grpc',url:'https://example.test',grpc_method:'/Test/Read'};
  await w.executeGrpc(); assert.equal(w.lastResponse.status,500); assert.equal(w.lastError,null);
});

test('deleted automation request does not offer an unrelated same-URL request as its saved origin', async () => {
  const {v} = setup();
  v.requests = [{id:'other',method:'POST',url:'https://example.test',name:'unrelated'}];
  await v.loadHistoryIntoDraft({id:'h',method:'POST',url:'https://example.test',request:{source:'automation_run',request_id:'deleted'},response:{}});
  assert.equal(v.draft.historyReplay.requestId,undefined);
  assert.ok(v.replayIssue());
});

test('loadAll settles essentials without blocking on slow history or fetching SSH connections (perf A13)', async () => {
  const slowHistory = deferred<any[]>();
  const gets: string[] = [];
  const {v} = setup({
    get: async (url: string) => {
      gets.push(url);
      if (url.endsWith('/history/summaries')) return slowHistory.promise;
      if (url.endsWith('/collections')) return [{id:'c1',name:'Core'}];
      return [];
    },
  });
  await Promise.all([v.loadAll(), v.loadAll()]);
  assert.equal(v.loading, false);
  assert.equal(v.collections.length, 1);
  assert.equal(gets.filter((u) => u.endsWith('/collections')).length, 1, 'coalesced concurrent loadAll');
  assert.equal(gets.filter((u) => u.endsWith('/connections')).length, 0, 'SSH connections deferred until Settings');
  slowHistory.resolve([{id:'h1',method:'GET',url:'https://a.test',executed_at:'t1'}]);
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(v.history.length, 1);
});

test('api_client_changed skips own echoes and avoids downloading unopened bodies on batch (perf A14)', async () => {
  const gets: string[] = [];
  const {v} = setup({
    get: async (url: string) => {
      gets.push(url);
      if (url.endsWith('/requests/summaries')) {
        return [
          {id:'r-open',name:'Open',method:'GET',url:'https://open.test',updated_at:'t2'},
          {id:'r-closed-1',name:'C1',method:'GET',url:'https://c1.test',updated_at:'t2'},
          {id:'r-closed-2',name:'C2',method:'GET',url:'https://c2.test',updated_at:'t2'},
        ];
      }
      if (url.endsWith('/requests/r-open')) return {...savedReq('r-open','https://open.test'),updated_at:'t2'};
      return [];
    },
    patch: async () => ({...savedReq('r-own','https://own.test'),updated_at:'t1'}),
  });
  await v.loadAll();
  v.draft = {...v.draft, requestId: 'r-open'};
  await v.saveRequest({name:'Own',method:'GET',url:'https://own.test',headers:[],query:[],body_mode:'none',body:'',auth:{type:'none'}}, 'r-own');
  const before = gets.length;
  // Own save echo is ignored with zero network traffic.
  v.noteClientChanged({workspace_id:'A',kind:'request',id:'r-own',deleted:false});
  await new Promise((r) => setTimeout(r, 350));
  assert.equal(gets.length, before, 'own echo skipped');

  // Batch of 3 changed requests: 1 summaries GET + 1 GET for open tab ONLY (0 GETs for unopened).
  v.noteClientChanged({workspace_id:'A',kind:'request',id:'r-open',deleted:false});
  v.noteClientChanged({workspace_id:'A',kind:'request',id:'r-closed-1',deleted:false});
  v.noteClientChanged({workspace_id:'A',kind:'request',id:'r-closed-2',deleted:false});
  await new Promise((r) => setTimeout(r, 350));
  const after = gets.slice(before);
  assert.equal(after.filter((u) => u.endsWith('/requests/summaries')).length, 1);
  assert.equal(after.filter((u) => u.endsWith('/requests/r-open')).length, 1);
  assert.equal(after.filter((u) => u.includes('/requests/r-closed')).length, 0);
});

test('postman sync and git pull stay pinned to targetWorkspaceId after workspace switch (UX #69/#70)', async () => {
  const pullGate = deferred<any>();
  const syncGate = deferred<any>();
  const posts: string[] = [];
  const {v, ws} = setup({
    post: async (url: string, body: any) => {
      posts.push(url);
      if (url.endsWith('/api-collections/pull')) return pullGate.promise;
      if (url.endsWith('/postman/sync')) return syncGate.promise;
      return {id: 'id-' + posts.length, name: body?.name ?? 'x'};
    },
  });
  // Start both Postman sync and Git pull while workspace A is active.
  const pendingPull = v.gitPullCollections('repo-1', 'A');
  const pendingSync = v.postmanSyncDetailed('key', false, 'A');
  // Switch active workspace to B before either finishes.
  ws.currentId = 'B';
  pullGate.resolve({files: [{name: 'a.json', content: JSON.stringify({info: {name: 'GitCol'}, item: []})}]});
  syncGate.resolve({
    collections: [{info: {name: 'PmCol'}, item: []}],
    environments: [{name: 'PmEnv', values: []}],
    failed: [],
  });
  await Promise.all([pendingPull, pendingSync]);
  // Every single write went to workspace A, NEVER workspace B!
  assert.ok(posts.includes('/workspaces/A/api-client/collections'));
  assert.ok(posts.includes('/workspaces/A/api-client/environments'));
  assert.equal(posts.some((u) => u.startsWith('/workspaces/B/')), false, `unexpected write to B: ${posts.join(', ')}`);
  assert.equal(v.collections.length, 0, 'workspace B collections unaffected');
  assert.equal(v.environments.length, 0, 'workspace B environments unaffected');
});

test('deleteEnvironment returns false on failure and true on success (UX #71)', async () => {
  let shouldFail = true;
  const {v} = setup({
    del: async () => { if (shouldFail) throw new Error('boom'); },
  });
  v.environments = [{id: 'e1', name: 'Staging', variables: {}, secret_keys: [], is_active: false}];
  assert.equal(await v.deleteEnvironment('e1'), false);
  assert.equal(v.environments.length, 1);
  shouldFail = false;
  assert.equal(await v.deleteEnvironment('e1'), true);
  assert.equal(v.environments.length, 0);
});

test('loadOlderAutomationRuns distinguishes fetch failure from end of history (UX #72)', async () => {
  let fail = true;
  const {v} = setup({
    get: async () => { if (fail) throw new Error('offline'); return []; },
  });
  const errRes = await v.loadOlderAutomationRuns('auto-1', 'run-50');
  assert.equal(errRes.ok, false);
  assert.match(errRes.error ?? '', /offline/);
  fail = false;
  const okRes = await v.loadOlderAutomationRuns('auto-1', 'run-50');
  assert.equal(okRes.ok, true);
  assert.equal(okRes.count, 0);
  assert.equal(okRes.error, null);
});

test('GraphQL introspection error response preserves existing schema and reports failure (UX #73)', async () => {
  let replyBody = JSON.stringify({data: {__schema: {types: [{name: 'User', kind: 'OBJECT', fields: [{name: 'id'}]}]}}});
  const {v, notices} = setup({
    post: async () => okResp(200, replyBody),
  });
  v.draft = {...v.draft, url: 'https://gql.test/graphql'};
  await v.graphqlIntrospect();
  assert.equal(v.graphqlSchema?.length, 1);
  assert.equal(v.graphqlSchema?.[0].name, 'User');

  // HTTP 200 with GraphQL errors must NOT wipe existing schema or toast success.
  replyBody = JSON.stringify({data: null, errors: [{message: 'Introspection disabled'}]});
  await v.graphqlIntrospect();
  assert.equal(v.graphqlSchema?.length, 1, 'existing schema preserved on GraphQL error');
  assert.ok(notices.some((n) => /Couldn’t introspect/.test(n)));
});

test('GraphQL history replay unwraps JSON envelope into query and variables without double-wrapping (UX #77)', async () => {
  const sent: any[] = [];
  const {v} = setup({
    post: async (_url: string, body: any) => { sent.push(body); return okResp(200); },
  });
  await v.loadHistoryIntoDraft({
    id: 'h-gql',
    method: 'POST',
    url: 'https://gql.test/graphql',
    executed_at: '2026-01-01T00:00:00Z',
    request: {
      method: 'POST',
      url: 'https://gql.test/graphql',
      body_mode: 'graphql',
      body: JSON.stringify({query: 'query($id: ID!) { user(id: $id) { name } }', variables: {id: '42'}}),
      headers: [],
      query: [],
      auth: {type: 'none'},
    },
    response: {},
  });
  assert.equal(v.draft.body_mode, 'graphql');
  assert.equal(v.draft.body, 'query($id: ID!) { user(id: $id) { name } }');
  assert.deepEqual(JSON.parse(v.draft.graphql_variables), {id: '42'});

  await v.execute();
  assert.equal(sent.length, 1);
  assert.deepEqual(JSON.parse(sent[0].body), {
    query: 'query($id: ID!) { user(id: $id) { name } }',
    variables: {id: '42'},
  });
});

test('gitPushCollections cleanly retries when local branch/commit already succeeded (UX #78)', async () => {
  const calls: {url: string; body: any}[] = [];
  const {v} = setup({
    get: async () => [],
    post: async (url: string, body: any) => {
      calls.push({url, body});
      if (url.endsWith('/api-collections/push') && body.branch === 'feat-api') {
        throw new Error("fatal: a branch named 'feat-api' already exists");
      }
      if (url.endsWith('/api-collections/push') && body.branch === null) {
        throw new Error('nothing to commit, working tree clean');
      }
      return {};
    },
  });
  v.collections = [{id: 'c1', name: 'Core', parent_id: null}];
  // Minimal mock for collectionToPostman in importers require:
  const ok = await v.gitPushCollections('repo-1', 'Sync', 'feat-api', 'A');
  assert.equal(ok, true);
  assert.deepEqual(calls.map((c) => c.url), [
    '/repos/repo-1/api-collections/push',
    '/repos/repo-1/checkout',
    '/repos/repo-1/api-collections/push',
    '/repos/repo-1/push',
  ]);
});

test('WS disconnect re-enables direct-send history refresh and reconnect reconciles history', async () => {
  const historyGets: string[] = [];
  const {v, appLive} = setup({
    get: async (url: string) => {
      if (url.endsWith('/history/summaries')) {
        historyGets.push(url);
        return [{id: `h-${historyGets.length}`, method: 'GET', url: 'https://a.test', executed_at: 't1'}];
      }
      return [];
    },
    post: async () => ({
      status: 200,
      status_text: 'OK',
      headers: [],
      body: 'ok',
      body_base64: '',
      truncated: false,
      too_large: false,
      duration_ms: 5,
      size_bytes: 2,
      content_type: 'text/plain',
      trace: [],
    }),
  });
  await v.loadAll();
  await new Promise((r) => setTimeout(r, 30));
  appLive.setConnected(true);
  v.noteHistoryAppended('A', 'h-ws');
  await new Promise((r) => setTimeout(r, 320));
  assert.equal(v.isHistoryWsLive(), true);

  // While connected and live, direct send skips redundant immediate history fetch.
  const countBeforeLiveSend = historyGets.length;
  v.draft = {...v.draft, url: 'https://a.test'};
  await v.execute();
  await new Promise((r) => setTimeout(r, 320));
  assert.equal(historyGets.length, countBeforeLiveSend, 'live WS skips redundant direct-send history GET');

  // Once the socket drops, direct send MUST refresh history again.
  appLive.setConnected(false);
  assert.equal(v.isHistoryWsLive(), false);
  await v.execute();
  await new Promise((r) => setTimeout(r, 320));
  assert.equal(historyGets.length, countBeforeLiveSend + 1, 'disconnected send refreshes history directly');

  // Reconnect triggers a resync reconciling history.
  const countBeforeResync = historyGets.length;
  appLive.setConnected(true);
  appLive.resync();
  await new Promise((r) => setTimeout(r, 320));
  assert.equal(historyGets.length, countBeforeResync + 1, 'reconnect resync reconciles history');
});

test('import in workspace A never suppresses events in workspace B, and own-write echoes are scoped by workspace + mutation', async () => {
  const reqGate = deferred<any>();
  const gets: string[] = [];
  const {v, ws} = setup({
    get: async (url: string) => {
      gets.push(url);
      if (url.endsWith('/requests/summaries')) {
        return [{id: 'r1', name: 'R1', method: 'GET', url: 'https://b.test', updated_at: 't2'}];
      }
      return [];
    },
    post: async (url: string, body: any) => {
      if (url.includes('/workspaces/A/api-client/requests')) return reqGate.promise;
      return {id: 'col-a', name: body?.name ?? 'Col', parent_id: null};
    },
    patch: async () => ({...savedReq('r1', 'https://a.test'), updated_at: 't1'}),
  });

  // Start an import in workspace A (paused mid-import).
  const importingA = v.importParsed(
    {format: 'postman', name: 'ImportA', requests: [{name: 'Req1', folderPath: [], method: 'GET', url: 'https://a.test', headers: [], query: [], body_mode: 'none', body: '', auth: {type: 'none'}}]} as any,
    true,
    'A',
  );
  await new Promise((r) => setTimeout(r, 15));

  // Switch to workspace B and load it.
  ws.currentId = 'B';
  await v.loadAll();
  const beforeB = gets.length;

  // A change event in workspace B must NOT be suppressed by workspace A's ongoing import.
  v.noteClientChanged({workspace_id: 'B', kind: 'request', id: 'r1', deleted: false});
  await new Promise((r) => setTimeout(r, 350));
  assert.ok(
    gets.slice(beforeB).some((u) => u.includes('/workspaces/B/api-client/requests/summaries')),
    'workspace B updates must not be suppressed by an import in workspace A',
  );

  // Own save echo for (B, r1, deleted=false) must NOT swallow another writer's DELETE (B, r1, deleted=true).
  await v.saveRequest({name: 'R1', method: 'GET', url: 'https://b.test', headers: [], query: [], body_mode: 'none', body: '', auth: {type: 'none'}}, 'r1');
  assert.equal(v.requests.some((r: any) => r.id === 'r1'), true);
  v.noteClientChanged({workspace_id: 'B', kind: 'request', id: 'r1', deleted: true});
  await new Promise((r) => setTimeout(r, 350));
  assert.equal(
    v.requests.some((r: any) => r.id === 'r1'),
    false,
    'save echo (deleted=false) must not swallow a delete event (deleted=true)',
  );

  reqGate.resolve(savedReq('ra1', 'https://a.test'));
  await importingA;
});
});
