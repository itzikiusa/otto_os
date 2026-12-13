// Threads sidebar membership (threadsHelpers.isThreadSession): the sidebar
// passes an id index so a delegated worker's parent lookup is O(1); the
// answer must be identical to the array scan.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as sessionBuckets from '../src/lib/stores/sessionBuckets.ts';

const helpers = loadSource(new URL('../src/modules/threads/threadsHelpers.ts', import.meta.url), {
  '../../lib/stores/workspace.svelte': { ws: { sessions: [] } },
  // The one Agents-vs-Threads membership rule (inThreadsScope) — the real one.
  '../../lib/stores/sessionBuckets': sessionBuckets,
  // threadsHelpers re-exports harnessLabel from here; membership never calls it.
  '../../lib/providers': { harnessLabel: (p: string) => p },
  // The file viewer's preview helpers, re-exported from lib/; unused here.
  '../../lib/components/filePreviewKind': {},
  '../../lib/render/previewText': {},
  './worktreeProjects.svelte': { worktreeProjects: { root: (c: string | null | undefined) => (c ?? '').trim().replace(/\/+$/, ''), of: () => null } },
});

const s = (id: string, meta: Record<string, unknown> = {}) => ({ id, kind: 'agent', meta });

test('isThreadSession answers the same from an id index as from the session list', () => {
  const pool = [s('lead', { surface: 'threads' }), s('worker', { delegated_by: 'lead' }), s('agent'), s('orphan', { delegated_by: 'gone' }), s('side', { side_of: 'lead', surface: 'threads' })];
  const index = new Map(pool.map((x) => [x.id, x] as const));
  for (const x of pool) {
    assert.equal(helpers.isThreadSession(x, index), helpers.isThreadSession(x, pool), x.id);
  }
  assert.deepEqual(pool.filter((x) => helpers.isThreadSession(x, index)).map((x) => x.id), ['lead', 'worker']);
});

test('isThreadSession: an explicit Agents surface wins over a Threads parent ("Open in Terminal")', () => {
  const pool = [s('lead', { surface: 'threads' }), s('worker', { delegated_by: 'lead', surface: 'agents' }), s('deep', { parent_session_id: 'mid' }), s('mid', { delegated_by: 'lead' })];
  assert.deepEqual(pool.filter((x) => helpers.isThreadSession(x, pool)).map((x) => x.id), ['lead', 'deep', 'mid']);
  assert.equal(helpers.delegatedParentId(pool[2]), 'mid');
});

test('search reuses normalized workspace paths while branch status changes', () => {
  const folders = Array.from({ length: 100 }, (_, i) => ({
    id: 'r' + i, path: i === 99 ? '/project/10/worktree/' : '/project/' + i,
  }));
  let reads = 0;
  const observed = folders.map(({ id, path }) => ({ id, get path() { reads++; return path; } }));
  const lookup = helpers.indexRepoFolders(observed);
  const sessions = Array.from({ length: 2000 }, (_, i) => ({ cwd: folders[i % 100].path + '/lib' }));
  const status = Object.fromEntries(folders.map(r => [r.id, { branch: 'branch-' + r.id }]));
  for (const row of sessions) assert.equal(helpers.sessionBranch(row, lookup, status), helpers.sessionBranch(row, folders, status));
  const warm = reads;
  for (const _char of 'background') {
    for (const row of sessions) helpers.sessionBranch(row, lookup, status);
  }
  assert.equal(reads, warm);
  const nested = { cwd: '/project/10/worktree/lib/' };
  assert.equal(helpers.sessionBranch(nested, lookup, status), 'branch-r99');
  status.r99.branch = 'feature/update';
  assert.equal(helpers.sessionBranch(nested, lookup, status), 'feature/update');
  assert.equal(helpers.sessionBranch({ cwd: '/project/1000' }, lookup, status), null);
  assert.equal(helpers.sessionBranch({ ...nested, meta: { git_branch: 'override' } }, lookup, status), 'override');
  folders[99].path = '/other';
  assert.equal(helpers.sessionBranch(nested, helpers.indexRepoFolders(folders), status), 'branch-r10');
});
