import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  attachLinks, cleanTaskLink, linkIdentity, readTasks, taskRoute, writeTasks,
  type TaskLink, type WorkspaceTask,
} from '../src/lib/workspaceTasks.ts';

function withStorage(run: (data: Map<string, string>) => void) {
  const data = new Map<string, string>();
  const prev = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => data.set(key, value),
    },
  });
  try { run(data); } finally {
    if (prev) Object.defineProperty(globalThis, 'localStorage', prev);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  }
}

test('B1: two tasks share one repo across branches and worktrees, and two workspaces share one ticket label with zero mixing', () => withStorage(() => {
  const wsA = { user: 'u1', workspace: 'ws-alpha' };
  const wsB = { user: 'u1', workspace: 'ws-beta' };

  const mainGraph: TaskLink = { kind: 'git', repo: 'repo-shared', path: '/repos/app', tab: 'graph', ref: 'main', label: 'app · main' };
  const worktreeBranch: TaskLink = { kind: 'git', repo: 'repo-shared', path: '/repos/app-wt', tab: 'graph', ref: 'feat/billing', label: 'app · feat/billing' };
  const prLink: TaskLink = { kind: 'git', repo: 'repo-shared', path: '/repos/app', tab: 'pr', ref: '77', label: 'app · PR #77' };
  const issueA: TaskLink = { kind: 'product', id: 'story-a', label: 'PROJ-101 · Alpha story' };
  const issueB: TaskLink = { kind: 'product', id: 'story-b', label: 'PROJ-101 · Beta story' };

  const taskA1 = attachLinks({ id: 'task-a1', name: 'PROJ-101', links: [] }, [mainGraph, issueA]);
  const taskA2 = attachLinks({ id: 'task-a2', name: 'PROJ-101 worktree', links: [] }, [worktreeBranch, prLink]);
  const savedA = writeTasks(wsA, readTasks(wsA)!, [taskA1, taskA2]);
  assert.ok(savedA);

  const taskB1 = attachLinks({ id: 'task-b1', name: 'PROJ-101', links: [] }, [issueB]);
  const savedB = writeTasks(wsB, readTasks(wsB)!, [taskB1]);
  assert.ok(savedB);

  // Task membership edit on taskA2 leaves taskA1 and wsB completely untouched
  const editedA2: WorkspaceTask = { ...taskA2, links: taskA2.links.filter((l) => l.kind !== 'git' || l.tab !== 'pr') };
  const savedAEdited = writeTasks(wsA, savedA, [taskA1, editedA2]);
  assert.ok(savedAEdited);
  assert.equal(readTasks(wsA)!.tasks.find((t) => t.id === 'task-a1')!.links.length, 2);
  assert.equal(readTasks(wsA)!.tasks.find((t) => t.id === 'task-a2')!.links.length, 1);
  assert.deepEqual(readTasks(wsB)!.tasks.map((t) => t.id), ['task-b1']);

  // Stale snapshot from wsA cannot overwrite wsB
  assert.equal(writeTasks(wsB, savedA, []), null);
  assert.equal(readTasks(wsB)!.tasks.length, 1);

  // Worktree path and branch ref produce distinct identities and safe routes
  assert.notEqual(linkIdentity(mainGraph), linkIdentity(worktreeBranch));
  assert.equal(taskRoute(worktreeBranch), 'git/repo-shared/graph/feat%2Fbilling');
  assert.equal(taskRoute(prLink), 'git/repo-shared/pr/77');
}));

test('B2: multi-file cursor selection updates preserve uid and multi-provider sessions stay distinct without transient payloads', () => withStorage((data) => {
  const scope = { user: 'u1', workspace: 'ws-alpha' };
  const file1: TaskLink = { kind: 'ide', project: null, root: '/tmp/ws', file: '/tmp/ws/alpha.ts', line: 5, col: 4, label: 'alpha.ts' };
  const file2: TaskLink = { kind: 'ide', project: null, root: '/tmp/ws', file: '/tmp/ws/beta.ts', line: 1, col: 1, label: 'beta.ts' };
  const file3: TaskLink = { kind: 'ide', project: null, root: '/tmp/ws', file: '/tmp/ws/gamma.ts', line: 1, col: 1, label: 'gamma.ts' };
  const claudeSession = { kind: 'agents', id: 'sess-claude', label: 'Claude planner', env: 'secret', prompt: 'private' } as unknown as TaskLink;
  const codexSession = { kind: 'agents', id: 'sess-codex', label: 'Codex reviewer', token: 'secret-tok' } as unknown as TaskLink;

  const cleaned = [file1, file2, file3, claudeSession, codexSession].map(cleanTaskLink).filter((x): x is TaskLink => x !== null);
  assert.equal(cleaned.length, 5);

  const initial = attachLinks({ id: 'task-a', name: 'Task A', links: [] }, cleaned);
  const firstUid = initial.links.find((l) => l.kind === 'ide' && l.file === file1.file)!.uid;
  assert.ok(firstUid);

  // Moving cursor on alpha.ts updates line/col while keeping the exact same uid & route
  const updated = attachLinks(initial, [{ ...file1, line: 9, col: 12 }]);
  const updatedFile1 = updated.links.find((l) => l.kind === 'ide' && l.file === file1.file)!;
  assert.equal(updatedFile1.uid, firstUid);
  assert.equal(updatedFile1.kind === 'ide' ? updatedFile1.line : 0, 9);
  assert.equal(updatedFile1.kind === 'ide' ? updatedFile1.col : 0, 12);
  assert.equal(taskRoute(updatedFile1), `ide/task/${firstUid}`);

  const persisted = writeTasks(scope, readTasks(scope)!, [updated]);
  assert.ok(persisted);
  const raw = data.get(persisted.key) ?? '';
  assert.equal(raw.includes('secret'), false);
  assert.equal(raw.includes('private'), false);
  assert.equal(new Set(updated.links.map(linkIdentity)).size, 5);
}));
