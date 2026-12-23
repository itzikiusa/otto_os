import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

// Batch UT1 — the IDE's Git (G-003, G-016, G-063, G-244).

const ROOT = '/work/repo';
const effect = Object.assign((fn: () => unknown) => { fn(); }, { root: (fn: () => void) => { fn(); return () => {}; } });

function controller(tab: { path: string; content: string; savedContent: string; dirty: boolean }, missing = false) {
  class ApiError extends Error { status = 404; }
  const events = new Map<string, (e: unknown) => void>();
  const posts: { url: string; body: unknown }[] = [];
  const gets: string[] = [];
  const closed: string[] = [];
  const pushed: { title: string; opts: any }[] = [];
  const subscribed: string[] = [];
  const repo = { id: 'R', name: 'repo', path: ROOT };
  const ide = {
    projectRoots: [{ path: ROOT, isPrimary: true }], tabs: [tab], target: { kind: 'local', root: ROOT },
    activePath: null, splitPath: null, expandedDirs: {}, childrenByDir: {}, treeRootEntries: [],
    resolvePath: (p: string) => p, getBuffer: (p: string): string => ide.tabs.find((t) => t.path === p)?.content ?? '',
    loadTree: async () => {}, closeTab: async (p: string) => { closed.push(p); ide.tabs = ide.tabs.filter((t) => t.path !== p); }, targetQuery: () => '',
    updateBuffer: (_p: string, c: string) => { tab.content = c; }, replaceBufferContent: async () => false,
  };
  const git = {
    repos: [repo], allRepos: [repo], statusById: {}, liveRev: {}, refsRev: {},
    setStatus() {}, ensureStatus() {}, refreshStatus: async () => {}, upsertRepo() {},
    subscribeRepo: (id: string) => { subscribed.push(id); return () => {}; },
  };
  const { ideGit, DISCARD_UNDO } = loadSource(new URL('../src/modules/ide/git/ideGitController.svelte.ts', import.meta.url), {
    '../../../lib/api/client': {
      ApiError,
      api: {
        post: async (url: string, body: unknown) => { posts.push({ url, body }); return { branch: 'main', changes: [], backup_stash: 'b'.repeat(40) }; },
        get: async (url: string) => { gets.push(url); if (missing) throw new ApiError(); return { content: 'from disk', sha256: 'x' }; },
      },
    },
    '../../../lib/api/git': { gitApi: {} },
    '../../../lib/stores/git.svelte': { git },
    '../../../lib/stores/workspace.svelte': { SCRATCH_WORKSPACE_ID: 'scratch', ws: { workspaces: [] } },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/toast.svelte': { toasts: { push: (_k: string, title: string, _b: unknown, _ms: number, opts: unknown) => pushed.push({ title, opts }) } },
    '../ideStore.svelte': { ide, ideBasename: (p: string) => p.split('/').pop() },
    '../store/ideStateSlices.svelte': { onIdeTargetReset() {} },
    '../store/ideTypes': { isReadOnlySdkOrCachePath: () => false, detectTextEol: () => 'lf', diskEolsOf: () => ({}), normalizeEditorLf: (s: string) => s },
    './ideGitTreeOverlay': { buildIdeTreeGitOverlay: () => ({}) },
  }, { $effect: effect, window: { addEventListener: (name: string, fn: (e: unknown) => void) => events.set(name, fn), dispatchEvent() {} }, CustomEvent: class {} });
  return { ide, events, ideGit, DISCARD_UNDO, posts, gets, closed, pushed, subscribed, tab };
}

test('G-003: discarding a file keeps the unsaved edits of its open tab', async () => {
  const c = controller({ path: `${ROOT}/config.ts`, content: 'typed, not saved', savedContent: 'saved', dirty: true });
  await c.ideGit.discardPaths('R', ['config.ts'], false, 'Discarded config.ts');
  assert.equal(c.tab.content, 'typed, not saved', 'the buffer is unchanged');
  assert.equal(c.closed.length, 0, 'the tab stays open');
  assert.equal(c.gets.length, 0, 'no reload over a dirty tab');
});

test('G-003: a clean tab still reloads from disk after a discard', async () => {
  const c = controller({ path: `${ROOT}/config.ts`, content: 'saved', savedContent: 'saved', dirty: false });
  await c.ideGit.discardPaths('R', ['config.ts'], false, 'Discarded config.ts');
  assert.equal(c.tab.content, 'from disk');
});

test('G-016: an IDE discard offers Undo, which applies the backup stash the daemon kept', async () => {
  const c = controller({ path: `${ROOT}/a.ts`, content: 's', savedContent: 's', dirty: false });
  await c.ideGit.discardPaths('R', ['a.ts'], false, 'Rolled back a.ts');
  const action = c.pushed[0].opts.action;
  assert.equal(action.label, 'Undo');
  await action.run();
  assert.deepEqual(JSON.parse(JSON.stringify(c.posts.at(-1))), { url: '/repos/R/stash', body: { op: 'apply', sha: 'b'.repeat(40) } });
});

test('G-016: both IDE discard confirms give the same, true answer about undo', async () => {
  const c = controller({ path: `${ROOT}/a.ts`, content: 's', savedContent: 's', dirty: false });
  const asked: string[] = [];
  const view = componentFunctions(new URL('../src/modules/ide/git/IdeGitChangesView.svelte', import.meta.url), ['confirmDiscard'], {
    busyAction: false, diffRetry: 0, repo: { id: 'R' }, DISCARD_UNDO: c.DISCARD_UNDO,
    confirmer: { ask: async (t: string) => { asked.push(t); return false; } }, ideGit: c.ideGit, toasts: {}, toastError() {}, ideBasename: (p: string) => p,
  });
  await view.confirmDiscard({ path: 'a.ts', kind: 'modified' }, true);
  await view.confirmDiscard({ path: 'n.ts', kind: 'untracked' }, false);
  const menu = quickMenu({ confirm: (t) => { asked.push(t); return false; }, DISCARD_UNDO: c.DISCARD_UNDO });
  await menu.gitRollbackSingleFile(`${ROOT}/a.ts`);
  assert.equal(asked.length, 3);
  for (const t of asked) {
    assert.ok(t.includes(c.DISCARD_UNDO), t);
    assert.doesNotMatch(t, /cannot be undone|Local History/);
  }
});

test('G-063: the IDE holds a live-update subscription for each of its repositories', () => {
  const c = controller({ path: `${ROOT}/a.ts`, content: 's', savedContent: 's', dirty: false });
  assert.deepEqual(c.subscribed, ['R']);
});

function quickMenu(o: { confirm: (t: string) => boolean; popStatus?: unknown; DISCARD_UNDO?: string }): Record<string, any> {
  const toastsLog: string[] = [];
  const toasts = { success: (t: string) => toastsLog.push(`success:${t}`), warn: (t: string, b: string) => toastsLog.push(`warn:${t}:${b}`), info() {} };
  const outcome = loadSource(new URL('../src/lib/gitStashOutcome.ts', import.meta.url), {
    './api/git': { needResolution: (n: number) => `${n} files need resolving` }, './toast.svelte': { toasts },
  });
  let items: any[] = [];
  const posts: unknown[] = [];
  const repo = { id: 'R', name: 'repo', path: ROOT };
  const m: Record<string, any> = loadSource(new URL('../src/modules/ide/git/ideGitQuickMenu.ts', import.meta.url), {
    '../../../lib/api/client': { api: {
      get: async () => [{ index: 0, sha: 's'.repeat(40), message: 'WIP on main' }],
      post: async (url: string, body: unknown) => { posts.push({ url, body }); return o.popStatus; },
    } },
    '../../../lib/api/git': { gitApi: {}, pullReport() {} },
    '../../../lib/confirm.svelte': { confirmer: { ask: async (t: string) => o.confirm(t) } },
    '../../../lib/contextmenu.svelte': { ctxMenu: { showAt: (_a: unknown, i: any[]) => { items = i; }, show: (_a: unknown, i: any[]) => { items = i; } } },
    '../../../lib/stores/git.svelte': { git: { bumpRefs() {}, statusById: {} } },
    '../../../lib/toast.svelte': { toasts },
    '../../../lib/toastError': { toastError: (t: string) => toastsLog.push(`error:${t}`) },
    '../ideStore.svelte': { ide: { loadTree: async () => {} }, ideBasename: (p: string) => p.split('/').pop() },
    './ideGitController.svelte': { DISCARD_UNDO: o.DISCARD_UNDO ?? '', ideGit: {
      resolveRepoForPath: async () => repo, repoRelativePath: () => 'a.ts', applyStatus() {}, reloadCleanOpenTabsForRepo: async () => {}, discardPaths: async () => ({}),
    } },
    '../../../lib/gitStashOutcome': outcome,
    '../../../lib/gitRefName': { refNameProblem: () => null },
  });
  return { ...m, items: () => items, posts, toastsLog };
}

test('G-244: IDE Unstash confirms, and a conflicted pop warns that the stash was kept', async () => {
  let asked = 0;
  const q = quickMenu({ confirm: () => (++asked, true), popStatus: { branch: 'main', changes: [{ path: 'a.ts', kind: 'conflicted' }] } });
  await q.gitUnstashMenu(`${ROOT}/a.ts`, null);
  await q.items()[0].action();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(asked, 1, 'the pop is confirmed first');
  assert.equal(q.posts.length, 1);
  assert.ok(q.toastsLog.some((t: string) => t.startsWith('warn:') && t.includes('kept')), q.toastsLog.join(' | '));
  assert.ok(!q.toastsLog.some((t: string) => t.startsWith('success:')), 'no success toast');
});

test('G-244: a declined Unstash pops nothing', async () => {
  const q = quickMenu({ confirm: () => false, popStatus: { branch: 'main', changes: [] } });
  await q.gitUnstashMenu(`${ROOT}/a.ts`, null);
  await q.items()[0].action();
  assert.equal(q.posts.length, 0);
});

for (const source of ['IDE', 'worktree event']) {
  test(source + ' folder discard refreshes clean descendants only, including nested files', async () => {
    const saved = { content: 'saved', savedContent: 'saved', dirty: false };
    const c = controller({ path: ROOT + '/folder/nested/a.ts', ...saved });
    c.ide.tabs.push({ path: ROOT + '/folder/b.ts', ...saved, dirty: true, content: 'edit' }, { path: ROOT + '/folder2/a.ts', ...saved });
    const paths = ['folder/', 'folder/nested/'];
    if (source === 'IDE') await c.ideGit.discardPaths('R', paths, false, 'Discarded folder');
    else {
      c.events.get('otto:git-worktree-discarded')!({ detail: { repoId: 'R', paths } });
      await new Promise((r) => setTimeout(r, 0));
    }
    assert.equal(c.gets.length, 1);
    assert.equal(c.tab.content, 'from disk');
    assert.equal(c.ide.tabs[1].content, 'edit');
    assert.equal(c.ide.tabs[2].content, 'saved');
  });
}

test('discard confirmation cannot act on a different repo after selection changes', async () => {
  const c = controller({ path: ROOT + '/a.ts', content: 's', savedContent: 's', dirty: false });
  const view = componentFunctions(new URL('../src/modules/ide/git/IdeGitChangesView.svelte', import.meta.url), ['confirmDiscard'], {
    busyAction: false, diffRetry: 0, repo: { id: 'R' }, DISCARD_UNDO: c.DISCARD_UNDO,
    confirmer: { ask: async () => { view.repo = { id: 'other' }; return true; } }, ideGit: c.ideGit, toastError() {}, ideBasename: (p: string) => p,
  });
  await view.confirmDiscard({ path: 'a.ts', kind: 'modified' }, true);
  assert.equal(c.posts.length, 0);
});

test('missing files in a discarded directory close every clean tab while dirty children stay open', async () => {
  const saved = { content: 'saved', savedContent: 'saved', dirty: false };
  const c = controller({ path: ROOT + '/folder/a.ts', ...saved }, true);
  c.ide.tabs.push({ path: ROOT + '/folder/b.ts', ...saved }, { path: ROOT + '/folder/c.ts', ...saved, dirty: true, content: 'edit' });
  await c.ideGit.discardPaths('R', ['folder/'], false, 'Discarded folder');
  assert.deepEqual(c.closed, [ROOT + '/folder/a.ts', ROOT + '/folder/b.ts']);
  assert.deepEqual(c.ide.tabs.map((t) => t.content), ['edit']);
});

test('a previously opened row menu cannot start a discard on a different repo', async () => {
  const c = controller({ path: ROOT + '/a.ts', content: 's', savedContent: 's', dirty: false });
  const view = componentFunctions(new URL('../src/modules/ide/git/IdeGitChangesView.svelte', import.meta.url), ['rowMenu', 'confirmDiscard'], {
    busyAction: false, diffRetry: 0, repo: { id: 'R' }, DISCARD_UNDO: c.DISCARD_UNDO,
    confirmer: { ask: async () => true }, ideGit: c.ideGit, toastError() {}, ideBasename: (p: string) => p,
  });
  const items = view.rowMenu({ path: 'a.ts', kind: 'modified' }, 'unstaged');
  view.repo = { id: 'other' };
  items.at(-1).action();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(c.posts.length, 0);
});

test('selecting another file clears actionable hunks and a late hunk reply stays with the old repo', () => {
  const source = { id: 'R', path: ROOT };
  const previous = { files: [{ path: 'a.ts' }] };
  const status: string[] = [];
  const view = componentFunctions(new URL('../src/modules/ide/git/IdeGitChangesView.svelte', import.meta.url), ['loadSelectedDiff', 'appliedHunk'], {
    repo: source, selectedPath: 'a.ts', selTarget: 'worktree', diffRetry: 0,
    loaded: { owner: JSON.stringify(['R', 'a.ts', 'worktree']), diff: previous }, diff: previous, diffOwner: '', diffError: null, diffLoading: false,
    git: { liveRev: {} }, ide: { target: { kind: 'local' } }, AbortController,
    ideGit: { applyStatus: (id: string) => status.push(id), reloadIdeTabIfOpen() {} },
    api: { get: () => new Promise(() => {}) },
  });
  // As the component derives them: a diff shows only for the selection it was read for.
  Object.defineProperties(view, {
    diffOwner: { get: () => JSON.stringify([view.repo.id, view.selectedPath, view.selTarget]) },
    diff: { get: () => (view.loaded?.owner === view.diffOwner ? view.loaded.diff : null) },
  });
  assert.equal(view.diff, previous);
  const reply = view.appliedHunk(source, 'a.ts', 'worktree', previous);
  view.selectedPath = 'b.ts';
  view.repo = { id: 'other', path: '/other' };
  const cancel = view.loadSelectedDiff();
  assert.equal(view.diff, null);
  assert.equal(view.diffLoading, true);
  reply({ status: {}, diff: previous });
  assert.deepEqual(status, ['R']);
  assert.equal(view.diff, null);
  cancel();
});
