import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  attachLinks, cleanTaskLink, linkIdentity, readTasks, taskRoute, taskStorageKey,
  withinTaskRoot, writeTasks, type TaskLink, type WorkspaceTask,
} from '../src/lib/workspaceTasks.ts';

const left = { user: 'u1', workspace: 'left' };
const right = { user: 'u1', workspace: 'right' };
const repo = {
  kind: 'git', repo: 'first', path: '/project/queue', tab: 'graph', ref: 'fix/jobs', label: 'Queue',
} as const;
const file = { kind: 'ide', project: null, root: '/tmp/first', file: '/tmp/first/a.ts', line: 5, col: 2, label: 'a.ts' } as const;
const task: WorkspaceTask = { id: 't-1', name: 'ABC-1', links: [repo] };

function withStorage(run: (data: Map<string, string>) => void) {
  const data = new Map<string, string>();
  const prev = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => data.set(key, value),
  } });
  try { run(data); } finally {
    if (prev) Object.defineProperty(globalThis, 'localStorage', prev);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  }
}

test('two tasks share a repository, and the same ticket label is independent per account and workspace', () => withStorage(() => {
  const first = readTasks(left)!;
  const next = writeTasks(left, first, [task, { ...task, name: 'ABC-2', id: 't-2' }])!;
  assert.deepEqual(readTasks(left), next);
  const other = { ...task, links: [{ ...repo, repo: 'second' }] };
  assert.ok(writeTasks(right, readTasks(right)!, [other]));
  assert.deepEqual(readTasks(right)!.tasks, [other]);
  assert.equal(readTasks(left)!.tasks.length, 2);
  assert.deepEqual(readTasks({ ...left, user: 'u2' })!.tasks, []);
  assert.equal(writeTasks(right, next, []), null);
  assert.equal(writeTasks(left, first, []), null);
  assert.deepEqual(readTasks(left), next);
}));

test('a stale or malformed copy cannot silently replace the last saved list', () => withStorage(data => {
  data.set(taskStorageKey(left), 'oops');
  assert.equal(readTasks(left), null);
  data.set(taskStorageKey(left), JSON.stringify([{ ...task, links: [{ kind: 'exec' }] }]));
  assert.equal(readTasks(left), null);
  assert.equal(writeTasks(right, readTasks(right)!, [task, task]), null);
}));

test('re-saving a file updates its cursor, while same-name worktrees, repositories and reviews stay distinct', () => {
  const links: TaskLink[] = [file, { ...repo, path: '/second/queue' }, { ...repo, repo: 'other' }, { ...repo, tab: 'pr', ref: '19' }];
  const t = attachLinks(task, [...links, repo]);
  const edited = attachLinks(t, [{ ...file, label: 'renamed', line: 12 }]);
  assert.equal(edited.links.length, 5);
  assert.deepEqual(edited.links[0], { ...file, label: 'renamed', line: 12, uid: t.links[0].uid });
  assert.match(taskRoute(edited.links[0]), /^ide\/task\/[0-9a-f-]+$/);
  assert.equal(taskRoute(edited.links[0]), taskRoute(t.links[0]));
  assert.equal(new Set(edited.links.map(linkIdentity)).size, 5);
  assert.equal(taskRoute(repo), 'git/first/graph/fix%2Fjobs');
  assert.equal(taskRoute(links[3]), 'git/first/pr/19');
});

test('only navigation identifiers survive persistence and a command cannot be encoded as a saved link', () => withStorage(data => {
  const api = { kind: 'api', id: 'r1', label: 'Example', body: 'excluded', url: 'excluded', authorization: 'excluded' } as const;
  const ci = { kind: 'ci', controller: 'c1', job: 'test/jobs', number: 3, label: 'Test', queue_id: 7, parameters: 'excluded' } as const;
  const query = { kind: 'database', id: 'q1', connection: 'db', environment: 'prod', label: 'Orders', statement: 'excluded', params: 'excluded' } as const;
  const saved = writeTasks(left, readTasks(left)!, [{ ...task, links: [api, ci, file, query] }])!;
  assert.equal(data.get(saved.key)?.includes('excluded'), false);
  assert.equal(data.get(saved.key)?.includes('queue_id'), false);
  assert.deepEqual(saved.tasks[0].links.map(taskRoute), ['api/r1', 'ci', 'ide', 'database']);
  assert.notEqual(linkIdentity(query), linkIdentity({ ...query, connection: 'other' }));
  assert.notEqual(linkIdentity(query), linkIdentity({ ...query, environment: 'dev' }));
  for (const x of [
    { ...api, id: 'automation' }, { ...api, id: '../req' }, { ...ci, number: 0 },
    { ...query, environment: ['prod'] }, { ...query, connection: '' }, { ...query, id: '../db' },
    { ...file, kind: 'ssh' }, { ...file, file: '/tmp/first/../two.ts' }, { ...file, file: '/tmp/first2/b.txt' },
    { ...repo, tab: 'pr', ref: '3?merge' }, { ...repo, tab: 'create' }, { kind: 'browser', label: 'Click', url: 'ignored' },
  ]) assert.equal(cleanTaskLink(x), null);
  assert.ok(withinTaskRoot('/private/tmp/first/δ & #.txt', '/tmp/first'));
}));
