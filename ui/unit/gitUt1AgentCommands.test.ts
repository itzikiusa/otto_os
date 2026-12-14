import { CommitCanceled } from '../src/lib/gitCommit.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { writeScope } from '../src/lib/uiCommands/writeMemory.ts';

// Batch UT1 — the agent's git write tools (G-420, G-421).

class UiCommandError extends Error {
  code: string;
  constructor(code: string, message: string) { super(message); this.code = code; }
}

function fixture() {
  const handlers: Record<string, (args: any, ctx: any) => Promise<any>> = {};
  const repo = { id: 'R', name: 'repo', path: '/r' };
  const statuses: any[] = [];
  let current: any = { branch: 'main', upstream: 'origin/main', ahead: 0, behind: 1, changes: [{ path: 'a.ts', kind: 'modified', staged: true, unstaged: false }] };
  const commits: unknown[] = [];
  const git = {
    allRepos: [repo], activeRepoId: 'R', allReposLoaded: true, statusErrorById: {}, statusById: {} as Record<string, any>,
    initializeOpenTabs: async () => {},
    refreshStatus: async (id: string) => { git.statusById[id] = statuses.length ? statuses.shift() : current; },
    openRepoTab() {}, subTabFor: () => 'graph', setSubTab() {}, requestWip() {},
    stage: async () => current,
    commit: async (_id: string, opts: unknown) => { commits.push(opts); return { sha: 'abcdef123', status: current }; },
    pull: async () => ({ status: current }),
  };
  loadSource(new URL('../src/lib/uiCommands/git.ts', import.meta.url), {
    '../uiCommands': { registerUiCommands: (_m: string, h: typeof handlers) => Object.assign(handlers, h), registerUiState() {}, UiCommandError },
    '../stores/git.svelte': { git },
    '../gitCommit': { CommitCanceled },
    '../router.svelte': { router: { parts: ['git'], go() {} } },
    '../api/client': { api: {}, isDirtyGitRefusal: () => false },
    '../toast.svelte': { toasts: { success() {}, info() {}, warn() {} } },
    '../api/git': { pullReport: () => ({ tone: 'success', title: 'Pulled', body: '' }) },
    './pagePort': { asUiError: (e: unknown) => e, capList: (rows: unknown[]) => rows, highlightWhenReady: async () => {} },
    '../plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
  });
  // The real memory rule (writeScope) behind a stub dialog that always ticks "allow for this session".
  const remembered = new Set<string>();
  const dialogs: string[] = [];
  const ctx = {
    progress() {}, highlight() {}, signal: new AbortController().signal,
    async confirmWrite(opts: { verb: string; connId?: string; guarded?: boolean; outward?: boolean }) {
      const scope = writeScope(opts);
      if (scope && remembered.has(scope)) return true;
      dialogs.push(opts.verb);
      if (scope) remembered.add(scope);
      return true;
    },
  };
  return { handlers, ctx, dialogs, commits, statuses, setCurrent: (s: any) => { current = s; } };
}

test('G-420: a remembered Stage covers a plain commit on that branch, never amend or pull', async () => {
  const f = fixture();
  await f.handlers.git_stage({ paths: ['a.ts'] }, f.ctx);
  assert.deepEqual(f.dialogs, ['Stage']);
  await f.handlers.git_commit({ message: 'plain' }, f.ctx);
  assert.deepEqual(f.dialogs, ['Stage'], 'a plain commit on the same branch does not ask');
  await f.handlers.git_commit({ message: 'amend', amend: true }, f.ctx);
  assert.deepEqual(f.dialogs, ['Stage', 'Amend'], 'amend asks');
  await f.handlers.git_pull({}, f.ctx);
  await f.handlers.git_pull({}, f.ctx);
  assert.deepEqual(f.dialogs, ['Stage', 'Amend', 'Pull', 'Pull'], 'pull asks every time');
  f.setCurrent({ branch: 'release', upstream: null, ahead: 0, behind: 0, changes: [{ path: 'b.ts', kind: 'modified', staged: false, unstaged: true }] });
  await f.handlers.git_stage({ paths: ['b.ts'] }, f.ctx);
  assert.equal(f.dialogs.at(-1), 'Stage', 'another branch asks again');
});

test('G-421: the commit is refused when the staged files changed while the confirm was open', async () => {
  const f = fixture();
  const shown = { branch: 'main', upstream: null, ahead: 0, behind: 0, changes: [{ path: 'a.ts', kind: 'modified', staged: true, unstaged: false }] };
  const later = { ...shown, changes: [...shown.changes, { path: '.env', kind: 'untracked', staged: true, unstaged: false }] };
  f.statuses.push(shown, later);
  await assert.rejects(f.handlers.git_commit({ message: 'm' }, f.ctx), (e: any) => e.code === 'failed' && /changed/.test(e.message));
  assert.equal(f.commits.length, 0, 'git.commit is not called');
  f.statuses.push(shown, shown);
  await f.handlers.git_commit({ message: 'm' }, f.ctx);
  assert.equal(f.commits.length, 1, 'an unchanged index commits');
});
