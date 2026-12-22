// The shared connection list (lib/stores/connectionList.svelte.ts): a re-read
// asked for while one is on the wire is not folded into it, a workspace switch
// mid-read never hangs the new one and a change during the first load is read
// (R1-046), a saved
// edit forgets the old health verdict (R1-034).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

function store(ws = { currentId: 'w1' }, saved = new Map<string, string>()) {
  const calls: { path: string; opts?: { noDedupe?: boolean }; response: ReturnType<typeof deferred<any>> }[] = [];
  const get = (path: string, _signal?: AbortSignal, opts?: { noDedupe?: boolean }) => { if (path === '/connections/checks') return Promise.resolve([]); const response = deferred<any>(); calls.push({ path, opts, response }); return response.promise; };
  const { connectionList } = loadSource(new URL('../src/lib/stores/connectionList.svelte.ts', import.meta.url), {
    '../api/client': { api: { get } },
    './workspace.svelte': { ws },
    '../rememberWork': { rememberWork() {} },
    '../live': { appLive: { on() {}, onResync() {} } },
    '../storage': { lsGet: (key: string) => saved.get(key) ?? null, lsSet: (key: string, value: string) => saved.set(key, value) },
  }, {localStorage: { length: 0 }, sessionStorage: { length: 0 }});
  return { connectionList, calls };
}
const tick = () => new Promise((r) => setImmediate(r));
const conn = (id: string) => ({ id, name: id, kind: 'mysql', params: {} });

test('a refresh asked for during an in-flight read reads again, and the older answer never erases a saved row', async () => {
  const { connectionList, calls } = store();
  const seen: string[][] = [];
  connectionList.onRefreshed((rows: { id: string }[]) => seen.push(rows.map((r) => r.id)));
  void connectionList.refresh();
  const rows = () => calls.filter((c) => c.path.endsWith('/connections'));
  assert.equal(rows().length, 1);
  // Saved while the first read is on the wire (onSaved: upsert, then refresh).
  connectionList.upsert(conn('new'));
  const second = connectionList.refresh();
  calls[0].response.resolve([conn('old')]);
  calls[1].response.resolve([]);
  await tick();
  assert.deepEqual(Array.from(connectionList.rows, (r: { id: string }) => r.id), ['new'], 'the pre-save answer is not applied');
  assert.equal(rows().length, 2, 'a second read follows the first');
  calls[2].response.resolve([conn('old'), conn('new')]);
  calls[3].response.resolve([]);
  await second;
  assert.deepEqual(Array.from(connectionList.rows, (r: { id: string }) => r.id), ['old', 'new']);
  assert.ok(seen.every((ids) => ids.includes('new')), 'no listener ever saw the list without the saved row');
});

test('a re-read never joins a GET already on the wire (the client coalesces identical GETs), so an import or save is always read', async () => {
  const { connectionList, calls } = store();
  void connectionList.refresh();
  void connectionList.refresh();
  assert.ok(calls.length > 0 && calls.every((c) => c.opts?.noDedupe === true), 'every list read opts out of GET coalescing');
});

test('a saved edit drops the connection\'s old health verdict; a move keeps it', () => {
  const { connectionList } = store();
  connectionList.recordCheck('a', { ok: false, message: 'Access denied' });
  connectionList.upsert(conn('a'));
  assert.equal(connectionList.checks.a?.ok, false, 'a move/stamp keeps what is known');
  connectionList.upsert(conn('a'), true);
  assert.equal(connectionList.checks.a, undefined);
});

test('a workspace switch while W1 has a re-read queued shows W2 at once and never reads W2 twice', async () => {
  const ws = { currentId: 'w1' };
  const { connectionList, calls } = store(ws);
  const rows = () => calls.filter((c) => c.path.endsWith('/connections'));
  void connectionList.refresh();
  void connectionList.refresh(); // a re-read asked for during W1's read
  ws.currentId = 'w2';
  void connectionList.refresh();
  const w2 = rows().find((c) => c.path.includes('/w2/'))!;
  const w2Sections = calls.find((c) => c.path === '/workspaces/w2/connection-sections')!;
  w2.response.resolve([conn('two')]);
  w2Sections.response.resolve([]);
  await tick();
  assert.deepEqual(Array.from(connectionList.rows, (r: { id: string }) => r.id), ['two']);
  assert.equal(connectionList.loaded, true);
  assert.equal(connectionList.loading, false);
  for (const c of calls.filter((c) => c.path.includes('/w1/'))) c.response.resolve([conn('one')]);
  await tick();
  assert.deepEqual(Array.from(connectionList.rows, (r: { id: string }) => r.id), ['two'], 'W1\'s late answer is not applied');
  assert.equal(rows().filter((c) => c.path.includes('/w2/')).length, 1, 'no spurious W2 re-read');
});

test('a change announced during the first load is read', async () => {
  const { connectionList, calls } = store();
  const rows = () => calls.filter((c) => c.path.endsWith('/connections'));
  void connectionList.refresh();
  connectionList.invalidate(); // a resync (first open) is no change: no second read
  assert.equal(rows().length, 1);
  connectionList.invalidate(true); // connections_changed before the first answer
  assert.equal(rows().length, 2, 'the change starts another read');
  calls[0].response.resolve([conn('old')]);
  calls[1].response.resolve([]);
  await tick();
  assert.equal(connectionList.loaded, false, 'the older answer is not taken as the load');
  calls[2].response.resolve([conn('old'), conn('new')]);
  calls[3].response.resolve([]);
  await tick();
  assert.deepEqual(Array.from(connectionList.rows, (r: { id: string }) => r.id), ['old', 'new']);
});

test('only an access change that can touch connections re-reads the list', () => {
  const { changesConnectionList } = loadSource(new URL('../src/lib/stores/connectionList.svelte.ts', import.meta.url), {
    '../api/client': { api: { get() {} } },
    './workspace.svelte': { ws: { currentId: 'w1' } },
    '../rememberWork': { rememberWork() {} },
    '../live': { appLive: { on() {}, onResync() {} } },
    '../storage': { lsGet: () => null, lsSet() {} },
  });
  assert.equal(changesConnectionList({ type: 'connections_changed' }), true);
  assert.equal(changesConnectionList({ type: 'resource_access_changed', kind: 'connection', resource_id: 'c1' }), true);
  assert.equal(changesConnectionList({ type: 'resource_access_changed' }), true, 'a group/role/grant change');
  assert.equal(changesConnectionList({ type: 'resource_access_changed', kind: 'mcp_server', resource_id: 'm1' }), false);
});

test('stampOpened records last_opened_at even before rows load and survives a refresh with null server timestamp', async () => {
  const { connectionList, calls } = store();
  connectionList.stampOpened('a');
  const p = connectionList.refresh();
  calls[0].response.resolve([{ ...conn('a'), last_opened_at: null }, { ...conn('b'), last_opened_at: null }]);
  calls[1].response.resolve([]);
  await p;
  assert.ok(connectionList.rows.find((r: { id: string; last_opened_at?: string | null }) => r.id === 'a')?.last_opened_at, 'stamped before load survives refresh');
  assert.equal(connectionList.rows.find((r: { id: string; last_opened_at?: string | null }) => r.id === 'b')?.last_opened_at, null);
});

// C-130: deleting a connection removes its drafts from both storages.
test('removing a connection drops every draft key of that connection only', () => {
  const fake = (keys: string[]) => {
    const m = new Map(keys.map((k) => [k, 'x']));
    return { m, get length() { return m.size; }, key: (i: number) => [...m.keys()][i] ?? null, removeItem: (k: string) => m.delete(k) };
  };
  const local = fake(['otto_db_tabs:c1', 'otto_db_tabs:user:u1:c1', 'otto_db_view:w1:c1', 'otto_db_pipeline:c1', 'otto_db_tabs:c12', 'otto_db_open', 'other:c1']);
  const session = fake(['otto_db_tabs:c1']);
  const { connectionList } = loadSource(new URL('../src/lib/stores/connectionList.svelte.ts', import.meta.url), {
    '../api/client': { api: {} },
    './workspace.svelte': { ws: { currentId: 'w1' } },
    '../rememberWork': { rememberWork() {} },
    '../live': { appLive: { on() {}, onResync() {} } },
    '../storage': { lsGet: () => null, lsSet() {} },
  }, { localStorage: local, sessionStorage: session });
  connectionList.remove('c1');
  assert.deepEqual([...local.m.keys()], ['otto_db_tabs:c12', 'otto_db_open', 'other:c1']);
  assert.equal(session.m.size, 0);
});

test('late host A, old credentials and removed targets never restore a check, including after reload', async () => {
  const cache = new Map<string, string>();
  const { connectionList, calls } = store(undefined, cache);
  const a = { ...conn('same'), params: { host: 'host-a' } };
  const b = { ...conn('same'), params: { host: 'host-b' } };
  const first = connectionList.refresh();
  calls[0].response.resolve([a]);
  calls[1].response.resolve([]);
  await first;
  const oldHost = connectionList.captureRevision(a);
  connectionList.upsert({ ...a, name: 'moved' });
  assert.equal(oldHost(), true);
  connectionList.upsert(b, true);
  assert.equal(oldHost(), false);
  const oldPassword = connectionList.captureRevision(b);
  connectionList.upsert(b, true);
  assert.equal(oldPassword(), false);
  const beforeRefresh = connectionList.captureRevision(b);
  connectionList.recordCheck(b.id, { ok: true });
  const pending = connectionList.refresh();
  calls[2].response.resolve([a]);
  calls[3].response.resolve([]);
  await pending;
  assert.equal(beforeRefresh(), false);
  assert.equal(oldHost(), false);
  assert.equal(connectionList.checks[a.id], undefined);
  const removed = connectionList.captureRevision(a);
  connectionList.recordCheck(a.id, { ok: true });
  assert.equal(store(undefined, cache).connectionList.checks[a.id].ok, true);
  connectionList.remove(a.id);
  assert.equal(removed(), false);
  assert.equal(store(undefined, cache).connectionList.checks[a.id], undefined);
});

for (const action of ['renameEntry', 'deleteEntry']) test(action + ' binds the full host and path, even with an identical basename after moving', async () => {
  const view = { cwd: '/first' };
  const seen: string[] = [];
  const requests: string[] = [];
  const prompt = deferred<void>();
  const sftp = {
    state: () => view,
    childPath: (_: string, name: string) => view.cwd + '/' + name,
    rename: (_: string, path: string) => requests.push(path),
    remove: (_: string, path: string) => requests.push(path),
  };
  const { sftpEntryActions } = loadSource(new URL('../src/modules/connections/sftpEntryActions.ts', import.meta.url), {
    '../../lib/stores/connectionList.svelte': { connectionList: { captureRevision: () => () => true } },
    '../../lib/stores/sftp.svelte': { sftp },
    '../../lib/toastError': { toastError: (msg: string) => assert.fail(msg) },
    '../../lib/confirm.svelte': { confirmer: { promptText: async (m: string) => { seen.push(m); await prompt.promise; return 'renamed'; } } },
    '../../lib/confirmProd': { isProdEnv: () => false, confirmProd: async (o: { where: string }) => { seen.push(o.where); await prompt.promise; return true; } },
  }, {}, { relative: true });
  const profile = { id: 'test', name: 'Bastion', params: { host: 'sftp.internal', port: 2222 }, environment: 'dev' };
  const actions = sftpEntryActions(() => profile, () => true, async () => {});
  const entry = { name: 'export.csv', kind: 'file' };
  const pending = actions[action](entry);
  assert.match(seen[0], /sftp\.internal:2222/);
  assert.match(seen[0], /\/first\/export\.csv/);
  view.cwd = '/second';
  prompt.resolve();
  await pending;
  assert.deepEqual(requests, []);
  await actions[action](entry);
  assert.deepEqual(requests, ['/second/export.csv']);
});

for (const first of ['superseded', 'current']) {
  test(`a deep-link waiter sees only the accepted library when the ${first} response finishes first`, async () => {
    const { connectionList, calls } = store();
    let ready = false;
    const initial = connectionList.ensure().then(() => { ready = true; });
    connectionList.invalidate(true);
    const joined = connectionList.ensure();
    const deliver = (offset: number, name: string) => {
      calls[offset].response.resolve([conn(name)]);
      calls[offset + 1].response.resolve([]);
    };
    if (first === 'superseded') {
      deliver(0, 'stale');
      await tick();
      assert.equal(ready, false, 'an obsolete response cannot trigger empty-workbench routing');
    }
    deliver(2, 'target');
    await tick();
    assert.equal(ready, true, 'the accepted response releases every waiter without waiting for stale requests');
    await Promise.all([initial, joined]);
    if (first === 'current') deliver(0, 'stale');
    await tick();
    assert.equal(connectionList.rows[0].id, 'target');
    assert.equal(calls.length, 4, 'two reads of rows and sections');
  });
}
