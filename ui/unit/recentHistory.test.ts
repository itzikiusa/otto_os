import { test } from 'node:test';
import assert from 'node:assert/strict';
import { clearRecent, readHistory, recentKey, rememberVisit, removeRecent, type Visit } from '../src/lib/recentHistory.ts';
import { taskStorageKey, type WorkspaceTask } from '../src/lib/workspaceTasks.ts';
import { recentRows } from '../src/modules/home/recentRows.ts';

const scope = { user: 'u', workspace: 'w' };
const file = { kind: 'ide', project: null, root: '/project', file: '/project/index.ts', label: 'index.ts', line: 1, col: 1 } as const;
const task = { id: 'task', name: 'Index', links: [{ ...file, uid: 'link' }] } satisfies WorkspaceTask;

function fixture(run: (data: Record<string, string>) => void) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const data = Object.create({
    setItem: (k: string, v: string) => { data[k] = v; },
    getItem: (k: string) => data[k] ?? null,
    removeItem: (k: string) => { delete data[k]; },
  });
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: data });
  try { run(data); } finally {
    if (previous) Object.defineProperty(globalThis, 'localStorage', previous);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  }
}

test('Recent stores references only and rejects malformed and executable destinations', () => fixture(data => {
  const query = { kind: 'database', id: 'qs', label: 'Orders', connection: 'db', environment: 'dev',
    statement: 'SELECT private', headers: { private: 'contents' } } as const;
  const saved = { kind: 'task', uid: 'link', label: 'private', body: 'private' } as const;
  const profile = { kind: 'connection', id: 'db', label: 'Profile', params: { host: 'private' } } as const;
  for (const target of [query, saved, profile]) assert.ok(rememberVisit(scope, target));
  for (const bad of [{ kind: 'api', id: 'request', label: 'private' }, { ...query, id: '../escape' },
    { ...file, file: '/outside/x' }, { kind: 'exec', command: 'private' }]) {
    assert.equal(rememberVisit(scope, bad as Visit), false);
  }
  assert.doesNotMatch(data[recentKey(scope)], /private|statement|headers|params|body/);
  assert.equal(readHistory(scope).entries.length, 3);
  data[recentKey(scope)] = 'broken';
  assert.deepEqual(readHistory(scope).entries, []);
}));

test('task and file visits appear once, keep the latest task association, and can be removed without editing either task', () => fixture(data => {
  const second = { ...task, id: 't2', name: 'Second', links: [{ ...file, uid: 'new' }] };
  const tasks = [task, second];
  const original = JSON.stringify(tasks);
  data[taskStorageKey(scope)] = original;
  const rows = () => recentRows(readHistory(scope), tasks, [], []);
  rememberVisit(scope, { kind: 'task', uid: 'link' }, 100);
  rememberVisit(scope, { kind: 'task', uid: 'new' }, 200);
  rememberVisit(scope, file, 300);
  assert.equal(rememberVisit(scope, file, 290), false);
  assert.equal(rows().length, 1);
  const row = rows()[0];
  assert.equal(row.task, 'Second');
  assert.equal(row.at, 300);
  assert.ok(removeRecent(scope, row.ids, row.keys, row.at));
  assert.deepEqual(rows(), []);
  assert.equal(data[taskStorageKey(scope)], original);
  assert.ok(rememberVisit(scope, { kind: 'task', uid: 'link' }, Date.now() + 5));
  assert.equal(rows()[0].task, 'Index');
}));

test('workspace and device clears isolate accounts, block late writes and preserve originals', () => fixture(data => {
  const next = { ...scope, workspace: 'w2' }, other = { ...scope, user: 'u2' };
  data[taskStorageKey(scope)] = JSON.stringify([task]);
  data.otto_home_views = 'custom';
  for (const target of [scope, next, other]) rememberVisit(target, file, 100);
  assert.ok(clearRecent(scope, false));
  assert.equal(readHistory(scope).entries.length, 0);
  assert.equal(readHistory(next).entries.length, 1);
  assert.equal(rememberVisit(scope, file, 150), false);
  assert.ok(clearRecent(scope, true));
  assert.equal(data[recentKey(next)], undefined);
  assert.equal(readHistory(other).entries.length, 1);
  assert.equal(data[taskStorageKey(scope)], JSON.stringify([task]));
  assert.equal(data.otto_home_views, 'custom');
  assert.equal(rememberVisit(next, file, 110), false);
  assert.equal(rememberVisit(next, file, Date.now() + 2), true);
}));

test('hiding a design or finished session hides its current revision only', () => fixture(() => {
  const design = { id: 'd', title: 'Doc', studio: 'canvas', updated_at: new Date(1000).toISOString() };
  const session = { id: 's', kind: 'agents' as const, title: 'Session', at: new Date(2000).toISOString() };
  const rows = () => recentRows(readHistory(scope), [], [design], [session]);
  assert.deepEqual(rows().map(row => row.kindName), ['Finished', 'Design']);
  for (const row of rows()) assert.ok(removeRecent(scope, row.ids, row.keys, row.at));
  assert.deepEqual(rows(), []);
  design.updated_at = new Date(Date.now() + 500).toISOString();
  assert.equal(rows()[0].title, 'Doc');
}));

test('distinct PRs keep distinct destinations, stale selections cannot remove newer visits and duplicate IDs are dropped', () => fixture(data => {
  const pr = { kind: 'git', repo: 'r', path: '/repo', tab: 'pr', ref: '1', label: 'Review' } as const;
  rememberVisit(scope, pr, 10);
  const stale = readHistory(scope).entries[0];
  rememberVisit(scope, pr, 20);
  rememberVisit(scope, { ...pr, ref: '2' }, 30);
  assert.ok(removeRecent(scope, [stale.id], [], stale.at));
  const snapshot = readHistory(scope);
  assert.equal(snapshot.entries.length, 2);
  snapshot.entries[0].id = stale.id;
  data[recentKey(scope)] = JSON.stringify(snapshot);
  assert.equal(readHistory(scope).entries.length, 1);
}));
