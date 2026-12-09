// The shared connection list (lib/stores/connectionList.svelte.ts): a re-read
// asked for while one is on the wire is not folded into it, a workspace switch
// mid-read never hangs the new one and a change during the first load is read
// (R1-046), a saved
// edit forgets the old health verdict (R1-034).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

function store(ws = { currentId: 'w1' }) {
  const calls: { path: string; opts?: { noDedupe?: boolean }; response: ReturnType<typeof deferred<any>> }[] = [];
  const get = (path: string, _signal?: AbortSignal, opts?: { noDedupe?: boolean }) => { const response = deferred<any>(); calls.push({ path, opts, response }); return response.promise; };
  const { connectionList } = loadSource(new URL('../src/lib/stores/connectionList.svelte.ts', import.meta.url), {
    '../api/client': { api: { get } },
    './workspace.svelte': { ws },
    '../live': { appLive: { on() {}, onResync() {} } },
    '../storage': { lsGet: () => null, lsSet() {} },
  });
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
    '../live': { appLive: { on() {}, onResync() {} } },
    '../storage': { lsGet: () => null, lsSet() {} },
  }, { localStorage: local, sessionStorage: session });
  connectionList.remove('c1');
  assert.deepEqual([...local.m.keys()], ['otto_db_tabs:c12', 'otto_db_open', 'other:c1']);
  assert.equal(session.m.size, 0);
});
