// Connections pages follow changes made elsewhere: my tests and opens in every
// window, the SSH choices of a network profile, a folder on a remote host.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setImmediate as settle } from 'node:timers/promises';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const conn = (id: string) => ({ id, name: id, kind: 'mysql', params: {}, workspace_id: 'w1', last_opened_at: null });

function list(checks: () => Promise<unknown>) {
  const posts: string[] = [], kinds: any[] = [], saved = new Map<string, string>();
  const get = (path: string) => (path === '/connections/checks' ? checks() : Promise.resolve(path.endsWith('/connections') ? [conn('a'), conn('b')] : []));
  const { connectionList } = loadSource(new URL('../src/lib/stores/connectionList.svelte.ts', import.meta.url), {
    '../api/client': { api: { get, post: (path: string) => { posts.push(path); return Promise.reject(new Error('offline')); } } },
    './workspace.svelte': { ws: { currentId: 'w1' } },
    '../rememberWork': { rememberWork() {} },
    '../live': { appLive: { on() {}, onResync() {} } },
    '../resourceSync': { syncResource: (o: unknown) => kinds.push(o) },
    '../storage': { lsGet: (k: string) => saved.get(k) ?? null, lsSet: (k: string, v: string) => saved.set(k, v) },
  }, { window: {}, localStorage: { length: 0 }, sessionStorage: { length: 0 } });
  return { connectionList, posts, kinds };
}

test('a test run in another window shows here; an older one, or one from before an edit, does not', async () => {
  let answer: unknown = [];
  const { connectionList, kinds } = list(async () => answer);
  await connectionList.refresh();
  await settle();
  connectionList.recordCheck('b', { ok: true, at: Date.parse('2026-01-02T00:00:00Z') });
  answer = [
    { connection_id: 'a', ok: false, message: 'Access denied', checked_at: '2026-01-01T00:00:00Z' },
    { connection_id: 'b', ok: false, message: 'old', checked_at: '2026-01-01T00:00:00Z' },
  ];
  assert.deepEqual(Array.from(kinds[0].kinds), ['connection_check']);
  await kinds[0].refetch();
  assert.equal(connectionList.checks.a.message, 'Access denied');
  assert.equal(connectionList.checks.b.ok, true, 'the newer result stays');

  const slow = deferred<unknown>();
  answer = slow.promise;
  const pending = connectionList.loadChecks();
  connectionList.upsert(conn('a'), true);
  slow.resolve([{ connection_id: 'a', ok: false, message: 'Access denied', checked_at: '2026-01-03T00:00:00Z' }]);
  await pending;
  assert.equal(connectionList.checks.a, undefined, 'a verdict on the settings before the edit is not shown');
});

test('a failed read of the tests keeps what is known', async () => {
  const { connectionList } = list(async () => { throw new Error('offline'); });
  await connectionList.refresh();
  connectionList.recordCheck('a', { ok: true });
  await connectionList.loadChecks();
  assert.equal(connectionList.checks.a.ok, true);
});

test('an open is told to the daemon once a minute at most; an unknown connection is not', async () => {
  const { connectionList, posts } = list(async () => []);
  await connectionList.refresh();
  connectionList.stampOpened('a');
  connectionList.stampOpened('a');
  connectionList.stampOpened('zz');
  assert.deepEqual(posts, ['/connections/a/opened']);
});

test('a network profile form offers an SSH connection added elsewhere and keeps the list on failure', async () => {
  let answer: () => Promise<unknown> = async () => [{ id: 's1', kind: 'ssh' }, { id: 's2', kind: 'ssh' }, { id: 'm', kind: 'mysql' }];
  const view = componentFunctions(new URL('../src/modules/connections/NetworkProfiles.svelte', import.meta.url), ['refreshConnections'], {
    connectionsLoading: false, workspaceId: 'w', connectionsError: null, connections: [{ id: 's1', kind: 'ssh' }],
    api: { get: () => answer() }, encodeURIComponent,
  });
  assert.equal(await view.refreshConnections(), true);
  assert.deepEqual(Array.from(view.connections, (c: any) => c.id), ['s1', 's2']);
  answer = async () => { throw new Error('offline'); };
  assert.equal(await view.refreshConnections(), false, 'a poll backs off');
  assert.equal(view.connections.length, 2);
  assert.equal(view.connectionsError, null);
});

function sftpStore(get: (path: string) => Promise<unknown>) {
  const { sftp } = loadSource(new URL('../src/lib/stores/sftp.svelte.ts', import.meta.url), {
    'lib/api/client': { api: { get }, ApiError: class extends Error {} },
    'lib/toast.svelte': { toasts: { error() {}, success() {} } },
  }, {}, { relative: true });
  return sftp;
}
const entry = (name: string) => ({ name, kind: 'file', size: 1 });

test('sftp: a file added on the host appears; the same listing touches nothing', async () => {
  let entries = [entry('a')];
  const sftp = sftpStore(async () => ({ path: '/srv', entries: entries.map((e) => ({ ...e })), truncated: false }));
  await sftp.navigate('c', '/srv');
  const shown = sftp.state('c').entries;
  let swaps = 0;
  const swap = (fn: () => void) => { swaps++; fn(); };
  assert.equal(await sftp.refreshQuietly('c', swap), true);
  assert.equal(sftp.state('c').entries, shown, 'the rows are not even replaced');
  entries = [entry('a'), entry('new')];
  await sftp.refreshQuietly('c', swap);
  assert.deepEqual(Array.from(sftp.state('c').entries, (e: any) => e.name), ['a', 'new']);
  assert.equal(swaps, 1);
});

test('sftp: a failed read keeps the listing and says so to the poll; a folder opened meanwhile wins', async () => {
  let mode: 'ok' | 'fail' | 'slow' = 'ok';
  const slow = deferred<unknown>();
  const sftp = sftpStore((path) => {
    if (mode === 'fail') return Promise.reject(new Error('host down'));
    if (mode === 'slow' && path.includes('srv')) return slow.promise;
    return Promise.resolve({ path: path.includes('other') ? '/other' : '/srv', entries: [entry(path.includes('other') ? 'o' : 'a')], truncated: false });
  });
  await sftp.navigate('c', '/srv');
  mode = 'fail';
  assert.equal(await sftp.refreshQuietly('c'), false);
  assert.equal(sftp.state('c').error, '');
  assert.equal(sftp.state('c').entries[0].name, 'a');
  mode = 'slow';
  const pending = sftp.refreshQuietly('c');
  await sftp.navigate('c', '/other');
  slow.resolve({ path: '/srv', entries: [entry('late')], truncated: false });
  await pending;
  assert.equal(sftp.state('c').entries[0].name, 'o');
});

test('Recent: another device’s open moves up once the list is left alone; an open made here moves nothing', async () => {
  let effect!: () => void | (() => void);
  const on = new Map<string, () => void>();
  const el = { hover: true, matches: () => el.hover, contains: () => false, addEventListener: (k: string, f: () => void) => on.set(k, f), removeEventListener: (k: string) => on.delete(k) };
  let items = [{ id: 'a', name: 'a', lastOpened: '2026-01-02T00:00:00Z' }, { id: 'b', name: 'b', lastOpened: '2026-01-01T00:00:00Z' }];
  const stamp = (id: string, at: string) => { items = items.map((i) => (i.id === id ? { ...i, lastOpened: at } : i)); };
  let cleanup: void | (() => void);
  const run = () => { cleanup?.(); cleanup = effect(); };
  const { followRecent } = loadSource(new URL('../src/modules/connections/recentOrder.svelte.ts', import.meta.url), {
    svelte: { untrack: (f: () => unknown) => f() },
    'lib/contextmenu.svelte': { ctxMenu: { open: false } },
  }, { $effect: (f: typeof effect) => { effect = f; }, document: { activeElement: null } }, { relative: true });
  const order = followRecent({ active: () => true, items: () => items, list: () => el });
  order.take(['a', 'b']);

  order.opened('b');
  stamp('b', '2026-01-03T00:00:00Z');
  run();
  assert.deepEqual(Array.from(order.ids), ['a', 'b'], 'opened here: the row stays under the pointer');
  assert.equal(on.size, 0);

  order.take(['b', 'a']);
  stamp('a', '2026-01-04T00:00:00Z');
  run();
  assert.deepEqual(Array.from(order.ids), ['b', 'a'], 'held while the pointer is on the list');
  el.hover = false;
  on.get('pointerleave')!();
  await new Promise((r) => setTimeout(r, 5));
  assert.deepEqual(Array.from(order.ids), ['a', 'b']);
});
