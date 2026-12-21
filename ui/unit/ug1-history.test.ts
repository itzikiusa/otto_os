import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as graphWipInsights from '../src/modules/git/gitWorktreeGraphWipInsights.ts';

// UG1 (Git history graph batch): graph/graphSync.svelte.ts re-syncs.
const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);
const refsOf = (sha: string) => ({ local: [{ name: 'main', sha, is_current: true }], remote: [], tags: [] });

test('G-068: back-to-back refs bumps read /refs at most twice and keep the newest answer', async () => {
  const effects: (() => void)[] = [];
  const store = { refsRev: { r1: 0 } as Record<string, number>, refs: (_id: string) => Promise.resolve({ refs: null, error: null }) };
  const reads: ReturnType<typeof deferred<{ refs: unknown; error: null }>>[] = [];
  store.refs = () => { const d = deferred<{ refs: unknown; error: null }>(); reads.push(d); return d.promise as never; };
  const mod = loadSource(git('graph/graphSync.svelte.ts'), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../../lib/stores/git.svelte': { git: store },
    '../../../lib/diff/gitBridge.svelte': { gitBridge: { graphRefresh: null } },
    '../ref-menus': { withoutRemoteHeads: (r: unknown) => r },
  }, { $effect: (fn: () => void) => effects.push(fn), document: { addEventListener() {}, removeEventListener() {} } });
  const applied: unknown[] = [];
  mod.createGraphSync({
    repoId: 'r1', refs: null, initialLoad: Promise.resolve(),
    graphVisible: () => true, historyMoved: () => false,
    setRefs: (r: unknown) => applied.push(r), noteBackgroundRead() {},
    reloadGraph: async () => {}, refreshAfter: async () => {},
  });
  const refsEffect = effects[0];
  refsEffect(); // first observation
  const flush = async () => { for (let i = 0; i < 6; i++) await new Promise<void>((r) => queueMicrotask(r)); };
  for (let rev = 1; rev <= 3; rev++) {
    store.refsRev.r1 = rev;
    refsEffect();
    await flush();
  }
  assert.equal(reads.length, 1);
  reads[0].resolve({ refs: refsOf('old'), error: null });
  await flush();
  assert.equal(reads.length, 2);
  reads[1].resolve({ refs: refsOf('new'), error: null });
  await flush();
  assert.equal(reads.length, 2);
  assert.deepEqual(applied.at(-1), refsOf('new'));
});

test('G-198: the IDE branches menu creates a non-origin remote branch AT that remote ref', async () => {
  const posts: [string, unknown][] = [];
  const checkouts: unknown[] = [];
  let items: { label?: string; action?: () => void }[] = [];
  const st = { changes: [] };
  const mod = loadSource(new URL('../src/modules/ide/git/ideGitQuickMenu.ts', import.meta.url), {
    '../../../lib/api/client': { api: { post: async (url: string, body: unknown) => { posts.push([url, body]); return st; } } },
    '../../../lib/api/git': {
      pullReport: () => '',
      gitApi: {
        readRefs: async () => ({ refs: { local: [{ name: 'main', is_current: true }], remote: [{ name: 'upstream/x' }, { name: 'origin/y' }], tags: [] } }),
        checkout: async (_id: string, body: unknown) => { checkouts.push(body); return st; },
      },
    },
    '../../../lib/confirm.svelte': { confirmer: {} },
    '../../../lib/contextmenu.svelte': { ctxMenu: { showAt: (_a: unknown, i: typeof items) => { items = i; } } },
    '../../../lib/stores/git.svelte': { git: { bumpRefs() {} } },
    '../../../lib/toast.svelte': { toasts: { success() {}, info() {} } },
    '../../../lib/toastError': { toastError: (_t: string, e: unknown) => { throw e; } },
    '../ideStore.svelte': { ide: { loadTree: async () => {} }, ideBasename: (p: string) => p },
    '../../../lib/gitStashOutcome': { warnStashConflicts() {} },
    '../../../lib/gitRefName': loadSource(new URL('../src/lib/gitRefName.ts', import.meta.url), {}),
    './ideGitController.svelte': { ideGit: { resolveRepoForPath: async () => ({ id: 'r1', name: 'r', path: '/r' }), applyStatus() {}, reloadCleanOpenTabsForRepo: async () => {} } },
  });
  await mod.gitOpenBranchesMenu('/r/a.ts', null);
  items.find((i) => i.label === 'upstream/x')!.action!();
  items.find((i) => i.label === 'origin/y')!.action!();
  for (let i = 0; i < 6; i++) await new Promise<void>((r) => queueMicrotask(r));
  // (objects built inside the module's realm: compare as JSON)
  assert.equal(JSON.stringify(posts), JSON.stringify([['/repos/r1/branch', { name: 'x', start_point: 'upstream/x', checkout: true }]]));
  assert.equal(JSON.stringify(checkouts), JSON.stringify([{ branch: 'y', create: true }]));
});

test('G-160: "Current branch" scope reads history without --all, is remembered, and "All branches" stays the default', async () => {
  const urls: string[] = [];
  const src = loadSource(git('graph/graphData.svelte.ts'), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../../lib/api/client': { api: { get: async (url: string) => { urls.push(url); return []; } } },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/stores/git.svelte': { git: { refsRev: {} } },
    '../../../lib/api/gitOverview': { readOverview: () => Promise.reject(new Error('none')) },
    '../../../lib/diff/gitBridge.svelte': { gitBridge: {} },
    '../graph-cache': { graphCache: { get: () => null, set() {} } },
    '../graph-splice': { spliceHistory: () => null },
    '../ref-menus': loadSource(git('ref-menus.ts'), {}),
    './historyScope': loadSource(new URL('../src/modules/git/graph/historyScope.ts', import.meta.url), { '../gitWorktreeGraphWipInsights': graphWipInsights }),
    './graphSync.svelte': { createGraphSync: () => ({}) },
  });
  const d = src.createGraphData({ repoId: 'r1', onstatus() {}, graphVisible: () => true });
  assert.equal(d.scope, 'all');
  const scope = loadSource(git('graph/historyScope.ts'), { '../gitWorktreeGraphWipInsights': graphWipInsights });
  assert.equal(scope.scopeParam('r1'), 'all=true');
  await d.setScope('head');
  assert.equal(d.scope, 'head');
  assert.deepEqual(urls, ['/repos/r1/log?all=false&limit=200&skip=0']);
  assert.equal(d.scope, 'head');
  await d.setScope('all');
  assert.equal(urls.at(-1), '/repos/r1/log?all=true&limit=200&skip=0');
});

test('G-335: a walk to an abbreviated sha finds its commit, and the jump selects the full sha', async () => {
  const urls: string[] = [];
  const full = 'abcdef0123456789abcdef0123456789abcdef01';
  const row = (sha: string, i: number) => ({ sha, short_sha: sha.slice(0, 7), subject: sha, author: 'a', date: '', refs: [], parents: [], i });
  const src = loadSource(git('graph/graphData.svelte.ts'), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../../lib/api/client': { api: { get: async (url: string) => {
      urls.push(url);
      return [...Array.from({ length: 4999 }, (_, i) => row(`c${i}`, i)), row(full, 4999)];
    } } },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/stores/git.svelte': { git: { refsRev: {} } },
    '../../../lib/api/gitOverview': { readOverview: () => Promise.reject(new Error('none')) },
    '../../../lib/diff/gitBridge.svelte': { gitBridge: {} },
    '../graph-cache': { graphCache: { get: () => null, set() {} } },
    '../graph-splice': { spliceHistory: () => null },
    '../ref-menus': loadSource(git('ref-menus.ts'), {}),
    './historyScope': loadSource(new URL('../src/modules/git/graph/historyScope.ts', import.meta.url), { '../gitWorktreeGraphWipInsights': graphWipInsights }),
    './graphSync.svelte': { createGraphSync: () => ({}) },
  });
  const d = src.createGraphData({ repoId: 'r1', onstatus() {}, graphVisible: () => true });
  assert.equal(await d.loadUntil('ABCDEF0'), true);
  assert.equal(urls.length, 1);
  assert.match(urls[0], /until=ABCDEF0/);
  assert.equal(d.heldSha('abcdef0'), full);
  assert.equal(d.heldSha('abcdef9'), null);
});

function branchMenuItems(b: Record<string, unknown>, worktreeBranch?: string, commit?: Record<string, unknown>) {
  const menus: { label?: string; action?: () => void }[][] = [];
  const calls: unknown[][] = [];
  const mod = loadSource(git('graph/graphMenus.ts'), {
    '../../../lib/contextmenu.svelte': { ctxMenu: { show: (_e: unknown, items: { label?: string }[]) => menus.push(items) } },
    '../../../lib/stores/ui.svelte': { ui: {} },
    '../refTracking': loadSource(git('refTracking.ts'), {}),
    '../../../lib/diff/gitBridge.svelte': { gitBridge: { openFileTool: (r: unknown) => calls.push(['openFileTool', r]) } },
    '../../../lib/stores/git.svelte': { git: { allRepos: [{ id: 'r1', remote_url: 'git@github.com:o/r.git', forge: 'github' }], repos: [] } },
    '../../../lib/external': { openExternal: () => {} },
    '../../../lib/api/git': { fullMessage: (d: { subject: string }) => d.subject, gitApi: { commitDetail: async () => ({ subject: '', body: '' }) } },
    '../forgeLinks': loadSource(new URL('../src/modules/git/forgeLinks.ts', import.meta.url), {}),
    '../submoduleFollow': { followSubmodules: async () => {}, followsSubmodules: () => false, setFollowSubmodules() {} },
  });
  const wt = new Map(worktreeBranch ? [[worktreeBranch, { path: '/wt', branch: worktreeBranch }]] : []);
  const host = {
    repoId: 'r1', onmergerequest: undefined, refs: null, selectedCommit: null,
    worktreeByBranch: wt, worktreeBranches: new Set(wt.keys()),
    refKnowledge: { remoteNames: new Set(), localNames: new Set(['main', b.name]), currentBranch: 'main' },
    baseBranch: 'main', canOpenPr: false, openCreatePr() {}, chipsFor: () => [], setCleanupBase: async () => {},
  };
  const actions = new Proxy({}, { get: (_t, name) => (...args: unknown[]) => calls.push([name, ...args]) });
  const m = mod.createGraphMenus(host, actions);
  if (commit) m.commitMenu({}, commit);
  else m.branchMenu({}, { is_current: false, remote: false, ...b });
  return { items: menus[0], calls };
}

test('G-193: a behind, unshared branch offers "Fast-forward to <upstream>"; diverged, current or held ones do not', () => {
  const { items, calls } = branchMenuItems({ name: 'feat', upstream: 'origin/feat', behind: 3, ahead: 0 });
  const ff = items.find((i) => i.label === 'Fast-forward to origin/feat');
  assert.ok(ff, items.map((i) => i.label).join(' | '));
  ff!.action!();
  assert.equal(JSON.stringify(calls), JSON.stringify([['fastForward', 'feat', 'origin/feat']]));
  const none = (b: Record<string, unknown>, wt?: string) =>
    !branchMenuItems(b, wt).items.some((i) => i.label?.startsWith('Fast-forward'));
  assert.ok(none({ name: 'feat', upstream: 'origin/feat', behind: 3, ahead: 1 }));
  assert.ok(none({ name: 'feat', upstream: 'origin/feat', behind: 0, ahead: 0 }));
  assert.ok(none({ name: 'feat', upstream: null, behind: 3, ahead: 0 }));
  assert.ok(none({ name: 'main', upstream: 'origin/main', behind: 3, ahead: 0 }));
  assert.ok(none({ name: 'feat', upstream: 'origin/feat', behind: 3, ahead: 0 }, 'feat'));
});

function actions(post: (url: string, body: Record<string, unknown>) => unknown, answers: { choose?: string; ask?: boolean } = {}) {
  const posts: { url: string; body: Record<string, unknown> }[] = [];
  const pushed: { title: string; body?: string; action?: { run: () => Promise<void> } }[] = [];
  const asked: string[] = [];
  const mutated: unknown[][] = [];
  const refreshed: unknown[] = [];
  const mod = loadSource(git('graph/graphActions.svelte.ts'), {
    '../../../lib/api/client': {
      api: { post: async (url: string, body: Record<string, unknown>) => { posts.push({ url, body }); return post(url, body); } },
      ApiError: Error, isDirtyGitRefusal: () => false,
    },
    '../gitopsPlan': {},
    '../../../lib/toast.svelte': { toasts: { push: (_l: string, title: string, body?: string, _t?: number, o?: { action?: { run: () => Promise<void> } }) => pushed.push({ title, body, action: o?.action }) } },
    '../../../lib/confirm.svelte': { confirmer: {
      choose: async () => ({ value: answers.choose ?? null, remember: false }),
      ask: async (m: string) => { asked.push(m); return answers.ask ?? true; },
    } },
    '../../../lib/confirmOutward': {},
    '../../../lib/toastError': { toastError: (_t: string, e: unknown) => { throw e; } },
    '../../../lib/plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    '../../../lib/clipboard': {},
    '../../../lib/stores/git.svelte': { git: {} },
    '../../../lib/stores/workspace.svelte': { ws: {} },
    '../pullFlow': {},
    '../stashUndo': { toastStashDropped: () => {} },
    '../operationState': loadSource(new URL('../src/modules/git/operationState.ts', import.meta.url), {}),
    '../submoduleFollow': { followSubmodules: async () => {}, followsSubmodules: () => false, setFollowSubmodules() {} },
    '../../../lib/gitRefName': loadSource(new URL('../src/lib/gitRefName.ts', import.meta.url), {}),
  });
  const a = mod.createGraphActions({
    repoId: 'r1', refKnowledge: { currentBranch: 'main', localNames: new Set(), remoteNames: new Set() },
    refreshAfter: async (s?: unknown) => { refreshed.push(s); },
    mutate: async (...args: unknown[]) => { mutated.push(args); return true; },
  });
  return { a, posts, pushed, asked, mutated, refreshed };
}

test('G-163: Reset asks for the mode, sends the HEAD it was built on, and Undo restores the old tip with the backup', async () => {
  let n = 0;
  const { a, posts, pushed, refreshed } = actions(
    () => (++n === 1 ? { status: { s: 1 }, old_head: 'old', backup: 'stash1' } : { status: { s: 2 }, old_head: 'tgt' }),
    { choose: 'hard' },
  );
  await a.resetTo({ sha: 'tgt', short_sha: 'tgt', subject: 'x' }, 'old');
  assert.equal(JSON.stringify(posts[0]), JSON.stringify({ url: '/repos/r1/reset', body: { sha: 'tgt', mode: 'hard', expected_head: 'old' } }));
  assert.equal(pushed[0].title, 'Reset main to tgt');
  assert.match(pushed[0].body ?? '', /recovery stash/);
  await pushed[0].action!.run();
  assert.equal(JSON.stringify(posts[1].body), JSON.stringify({ sha: 'old', mode: 'hard', expected_head: 'tgt', restore: 'stash1' }));
  assert.equal(JSON.stringify(refreshed), JSON.stringify([{ s: 1 }, { s: 2 }]));
});

test('G-164: a cherry-pick predicted to conflict asks first; a clean one runs at once', async () => {
  const c = { sha: 'abc1234', short_sha: 'abc1234', subject: 'x', parents: ['p1'] };
  const conflicting = actions(() => ({ conflicts: true, conflicted_files: ['a.txt', 'b.txt'], up_to_date: false }), { ask: false });
  await conflicting.a.cherryPick(c);
  assert.equal(JSON.stringify(conflicting.posts[0]), JSON.stringify({ url: '/repos/r1/merge/preview', body: { source: 'abc1234', target: 'HEAD', base: 'abc1234^' } }));
  assert.match(conflicting.asked[0], /conflict in 2 files: a\.txt, b\.txt/);
  assert.equal(conflicting.mutated.length, 0, 'declined: nothing picked');
  const clean = actions(() => ({ conflicts: false, conflicted_files: [], up_to_date: false }));
  await clean.a.cherryPick(c);
  assert.equal(clean.asked.length, 0);
  assert.equal(JSON.stringify(clean.mutated), JSON.stringify([['/cherry-pick', { sha: 'abc1234' }, 'Cherry-picked', 'abc1234']]));
  // A prediction that fails never blocks the pick.
  const unknown = actions(() => { throw new Error('old git'); });
  await unknown.a.cherryPick(c);
  assert.equal(unknown.mutated.length, 1);
});

test('G-171: a merge commit is picked and reverted against its first parent', async () => {
  const m = { sha: 'abc1234', short_sha: 'abc1234', subject: 'merge', parents: ['p1', 'p2'] };
  const t = actions(() => ({ conflicts: false, conflicted_files: [], up_to_date: false }));
  await t.a.cherryPick(m);
  await t.a.revertCommit(m);
  assert.deepEqual(t.mutated.map((x) => (x as [string, { mainline?: number }])[1].mainline), [1, 1]);
  assert.match(t.asked[0], /first parent/);
});

test('G-191: "Recent" lists local branches newest tip first, flat; untimed ones follow by name', () => {
  const { recentBranches } = loadSource(git('ref-menus.ts'), {});
  const b = (name: string, tip_time?: number) => ({ name, is_current: false, upstream: null, remote: false, tip_time });
  const { loose, folders } = recentBranches([b('feat/a', 100), b('main', 300), b('zeta'), b('alpha'), b('feat/b', 200)]);
  assert.deepEqual(loose.map((l: { label: string }) => l.label), ['main', 'feat/b', 'feat/a', 'alpha', 'zeta']);
  assert.equal(folders.length, 0);
});

test('G-162: a branch menu offers "Compare with <current>", opening base...branch in the Detail pane', () => {
  const { items, calls } = branchMenuItems({ name: 'feat', upstream: null });
  items.find((i) => i.label === 'Compare with main')!.action!();
  assert.equal(JSON.stringify(calls), JSON.stringify([['openFileTool', { kind: 'compare', repoId: 'r1', path: '', base: 'main', rev: 'feat' }]]));
  assert.ok(!branchMenuItems({ name: 'main', upstream: null }).items.some((i) => i.label?.startsWith('Compare')));
});

test('G-173: commit links per forge, incl. ssh, nested GitLab groups, self-hosted GitLab and Bitbucket', () => {
  const { forgeOf, commitWebUrl } = loadSource(git('forgeLinks.ts'), {});
  const url = (r: string, f?: string) => commitWebUrl(forgeOf(r, f), 'abc');
  assert.equal(url('git@github.com:o/r.git'), 'https://github.com/o/r/commit/abc');
  assert.equal(url('https://github.com/o/r'), 'https://github.com/o/r/commit/abc');
  assert.equal(url('ssh://git@gitlab.com:22/a/b/c.git'), 'https://gitlab.com/a/b/c/-/commit/abc');
  assert.equal(url('https://gitlab.corp.io/team/sub/r.git'), 'https://gitlab.corp.io/team/sub/r/-/commit/abc');
  assert.equal(url('https://me@bitbucket.org/ws/r.git'), 'https://bitbucket.org/ws/r/commits/abc');
  assert.equal(url('git@code.corp:o/r.git', 'github'), 'https://code.corp/o/r/commit/abc');
  assert.equal(url('ssh://git@stash.corp:7999/prj/r.git'), null, 'Bitbucket Server: no guess');
  assert.equal(url(''), null);
});

test('G-174: #N becomes an issue link, never inside a code span, a URL or a word', () => {
  const { forgeOf, linkIssues } = loadSource(git('forgeLinks.ts'), {});
  const f = forgeOf('git@github.com:o/r.git');
  const parts = linkIssues('fix #12 and `#3` see https://x.io/#4 a#5 (#6)', f);
  assert.equal(JSON.stringify(parts.filter((p: { href?: string }) => p.href)), JSON.stringify([
    { text: '#12', href: 'https://github.com/o/r/issues/12' },
    { text: '#6', href: 'https://github.com/o/r/issues/6' },
  ]));
  assert.equal(parts.map((p: { text: string }) => p.text).join(''), 'fix #12 and `#3` see https://x.io/#4 a#5 (#6)');
  assert.equal(linkIssues('x #1', forgeOf('git@gitlab.com:g/r.git'))[1].href, 'https://gitlab.com/g/r/-/issues/1');
  assert.equal(linkIssues('x #1', null).length, 1);
});

test('G-173: the commit menu opens and copies the commit on the forge', () => {
  const { items } = branchMenuItems({ name: 'x' }, undefined, { sha: 'abc', short_sha: 'abc', subject: 's', parents: [] });
  assert.ok(items.some((i) => i.label === 'Open commit on GitHub'));
  assert.ok(items.some((i) => i.label === 'Copy commit link'));
});
