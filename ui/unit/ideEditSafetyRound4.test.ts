// The IDE must never lose or corrupt a person's edits (round 4 review G1–G12) and its
// desktop shortcuts must not fire from text fields (G6/G7). Production sources run in a
// vm with deterministic transports; each test fails on the pre-fix code.
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { test } from 'node:test';
import { createHash } from 'node:crypto';
import { deferred, loadSource } from './sourceHarness.ts';

class ApiError extends Error {
  status: number;
  constructor(status: number) { super(`HTTP ${status}`); this.status = status; }
}

const sha = (s: string): string => createHash('sha256').update(s, 'utf8').digest('hex');

function bufModules(api: Record<string, unknown>, opts: { autoSave?: boolean } = {}) {
  const draftWrites: string[] = [];
  const draftRemovals: string[] = [];
  const toastLog: string[] = [];
  const asked: string[] = [];
  const prefs = { autoSave: opts.autoSave ?? false, localHistoryEnabled: false, localHistoryRetentionDays: 7, maxOpenTabs: 20 };
  const imports = {
    svelte: { tick: async () => {} },
    '../../../lib/api/client': { api, ApiError, getToken: () => '', laneFetch: () => { throw new Error('unused'); } },
    '../../../lib/components/cm-ide-drafts': {
      readIdeUndoDraft: () => null,
      removeIdeUndoDraft: (p: string) => { draftRemovals.push(p); },
      writeIdeUndoDraftImmediate: (p: string, saved: string, draft: string) => { if (saved !== draft) draftWrites.push(p); },
    },
    '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => prefs },
    '../../../lib/confirm.svelte': { confirmer: { ask: async (m: string) => { asked.push(m); return true; }, choose: async () => ({ value: null }) } },
    '../../../lib/toast.svelte': { toasts: { success: (t: string) => toastLog.push(`ok:${t}`), error: (t: string) => toastLog.push(`err:${t}`), info: (t: string) => toastLog.push(`info:${t}`) } },
    '../../../lib/toastError': { toastError: (t: string) => toastLog.push(`err:${t}`) },
    '../../../lib/ideProjectsModel': { loadNamedIdeProjectsLocal: () => [], saveNamedIdeProjectsLocal: () => {}, fetchNamedIdeProjectsFromServer: async () => [], parseNamedIdeProject: () => null },
    '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { rootsForLocal: () => [] } },
    '../../../lib/storage': { lsGet: () => null, lsSet: () => {}, lsRemove: () => {} },
    '../../../lib/components/cm-ide-lsp': { disposePooledLspClients: async () => {} },
  };
  const cache = new Map();
  const g = { TextEncoder };
  const buf = loadSource(new URL('../src/modules/ide/store/ideBufferPerf.ts', import.meta.url), imports, g, { relative: true }, cache);
  const helpers = loadSource(new URL('../src/modules/ide/shell/ideProjectHelpers.ts', import.meta.url), imports, g, { relative: true }, cache);
  const lsp = loadSource(new URL('../src/modules/ide/shell/ideLspAndSearchHelpers.ts', import.meta.url), imports, g, { relative: true }, cache);
  const preview = loadSource(new URL('../src/modules/ide/shell/ideEditPreview.svelte.ts', import.meta.url), imports, g, { relative: true }, cache).ideEditPreview;
  return { buf, helpers, lsp, preview, draftWrites, draftRemovals, toastLog, asked };
}

function tab(path: string, content: string, savedContent = content, extra: Record<string, unknown> = {}) {
  return {
    path, name: path.split('/').pop(), content, savedContent, dirty: content !== savedContent, eol: '\n',
    sha256: 'sha-0', readOnly: false, truncated: false, loading: false, error: null, ...extra,
  };
}

function host(tabs: ReturnType<typeof tab>[]) {
  const target = { kind: 'local', workspace_id: null, root: '/repo', connection_id: null, connection_name: null };
  return {
    target, targetPayload: { ...target, project_folders: ['/repo'] }, tabs, activePath: tabs[0]?.path ?? null, splitPath: null,
    canEditCollab: true, collabIsGuest: false, resolvePath: (p: string) => p,
    targetQuery: (extra: Record<string, string> = {}) => new URLSearchParams({ root: '/repo', ...extra }).toString(),
    gutterByPath: {}, symbolsByPath: {}, problems: [], symbolsLoading: false,
    loadGutter: async () => {}, loadSymbols: async () => {},
  };
}

// ── G1 ──────────────────────────────────────────────────────────────────────

test('G1: ⌘S on a tab that is still loading writes nothing', async () => {
  const puts: unknown[] = [];
  const { buf } = bufModules({ put: async (_p: string, body: unknown) => { puts.push(body); return { sha256: 'x' }; } });
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', '', '', { loading: true, sha256: '' })]);
  assert.equal(await buf.performSaveFile(h, perf, '/repo/a.ts'), false);
  assert.deepEqual(puts, [], 'no PUT: the placeholder is not the file');
});

test('G1: ⌘S on a tab whose read failed writes nothing', async () => {
  const puts: unknown[] = [];
  const { buf } = bufModules({ put: async (_p: string, body: unknown) => { puts.push(body); return { sha256: 'x' }; } });
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', '', '', { error: 'HTTP 502', sha256: '' })]);
  assert.equal(await buf.performSaveFile(h, perf), false);
  assert.deepEqual(puts, []);
});

test('G1: a loaded tab whose sha was cleared still sends a precondition (hash of the saved text, in its line endings)', async () => {
  const sent: (string | undefined)[] = [];
  const { buf } = bufModules({ put: async (_p: string, body: { expected_sha256?: string }) => { sent.push(body.expected_sha256); return { sha256: 'new' }; } });
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'a\nB\n', 'a\nb\n', { sha256: undefined, eol: '\r\n' })]);
  assert.equal(await buf.performSaveFile(h, perf, '/repo/a.ts'), true);
  assert.deepEqual(sent, [sha('a\r\nb\r\n')]);
});

// ── G4 ──────────────────────────────────────────────────────────────────────

test('G4: a Replace/Rename reload keeps a tab that still holds unsaved edits and reports it', async () => {
  const gets: string[] = [];
  const { buf } = bufModules({ get: async (url: string) => { gets.push(url); return { content: 'disk', sha256: 'sha-d', read_only: false, truncated: false }; } });
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/dirty.ts', 'mine', 'old'), tab('/repo/clean.ts', 'old', 'old')]);
  const kept = await buf.reloadTabsFromDisk(h, perf, new Set(['/repo/dirty.ts', '/repo/clean.ts']));
  assert.deepEqual([...kept], ['/repo/dirty.ts']);
  assert.equal(h.tabs[0].content, 'mine', 'unsaved edits survive');
  assert.equal(h.tabs[0].dirty, true, 'still dirty, not marked clean');
  assert.equal(h.tabs[0].sha256, 'sha-0', 'old sha kept: the next save asks about the disk change');
  assert.equal(h.tabs[1].content, 'disk');
  assert.equal(gets.length, 1);
});

test('G3/G4: keystrokes typed while the reload read is in flight win over the disk copy', async () => {
  const read = deferred<{ content: string; sha256: string; read_only: boolean; truncated: boolean }>();
  const { buf } = bufModules({ get: () => read.promise });
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'v1', 'v1')]);
  const done = buf.reloadTabsFromDisk(h, perf, new Set(['/repo/a.ts']));
  await new Promise((r) => setTimeout(r, 0));
  perf.recordEdit(h, '/repo/a.ts', 'v1 typed');
  read.resolve({ content: 'disk', sha256: 'sha-d', read_only: false, truncated: false });
  assert.deepEqual([...(await done)], ['/repo/a.ts']);
  assert.equal(perf.getBuffer(h, '/repo/a.ts'), 'v1 typed');
  assert.equal(perf.isTabDirty(h.tabs[0]), true);
});

test('G4: Rename stops when a touched tab could not be saved', async () => {
  const posts: unknown[] = [];
  const { buf, lsp } = bufModules({ post: async (_u: string, b: unknown) => { posts.push(b); return { applied: true, edits: [] }; }, put: async () => { throw new ApiError(409); } });
  const perf = new buf.IdeBufferPerfController();
  const h = {
    ...host([tab('/repo/a.ts', 'mine', 'old')]),
    renameState: { open: true, path: '/repo/b.ts', line: 1, column: 1, symbol: 'x', newName: 'y', edits: [{ path: '/repo/a.ts' }], loading: false, error: null },
    saveFile: (p: string, f?: boolean, o?: { silent?: boolean }) => buf.performSaveFile(h, perf, p, f, o),
  };
  h.tabs.push(tab('/repo/b.ts', 'b', 'b'));
  assert.equal(await lsp.runApplyRename(h, perf), false);
  assert.deepEqual(posts, [], 'nothing sent to the daemon');
  assert.match(String(h.renameState.error), /“a\.ts” has unsaved changes/);
  assert.equal(h.tabs[0].content, 'mine');
});

test('G4: Replace in Path skips a file whose tab could not be saved, after asking', async () => {
  const bodies: { paths?: string[] }[] = [];
  const { buf, lsp, asked } = bufModules({
    long: { post: async (_u: string, b: { paths?: string[] }) => { bodies.push(b); return { files_changed: 1, replacements: 1, previews: [{ path: '/repo/b.ts' }] }; } },
    put: async () => { throw new ApiError(409); },
    get: async () => ({ content: 'replaced', sha256: 'sha-r', read_only: false, truncated: false }),
  });
  const perf = new buf.IdeBufferPerfController();
  const h = {
    ...host([tab('/repo/a.ts', 'mine', 'old'), tab('/repo/b.ts', 'b', 'b')]),
    replacePreview: { files_changed: 2, replacements: 2, previews: [{ path: '/repo/a.ts' }, { path: '/repo/b.ts' }] },
    searchScopePath: null, replaceLoading: false,
    saveFile: (p: string, f?: boolean, o?: { silent?: boolean }) => buf.performSaveFile(h, perf, p, f, o),
  };
  await lsp.runReplaceInWorkspace(h, perf, 'old', 'new', false, {});
  assert.equal(asked.length, 1);
  assert.deepEqual([...(bodies[0].paths ?? [])], ['/repo/b.ts']);
  assert.equal(h.tabs[0].content, 'mine');
});

// ── G5 ──────────────────────────────────────────────────────────────────────

test('G5: "Discard & switch" does not write the discarded edits back as drafts', () => {
  const { buf, draftWrites, draftRemovals } = bufModules({});
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'unsaved', 'saved')]);
  perf.recordEdit(h, '/repo/a.ts', 'unsaved more');
  perf.resetAll(h, { discardDirty: true });
  assert.deepEqual(draftWrites, [], 'no draft written for discarded text');
  assert.ok(draftRemovals.includes('/repo/a.ts'), 'the earlier draft is removed too');
});

test('G5: a non-interactive reset (no discard) still snapshots drafts', () => {
  const { buf, draftWrites } = bufModules({});
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'unsaved', 'saved')]);
  perf.resetAll(h);
  assert.ok(draftWrites.includes('/repo/a.ts'));
});

// ── G8 ──────────────────────────────────────────────────────────────────────

test('G8: a slow search that answers after a newer one cannot replace its results', async () => {
  const slow = deferred<{ items: unknown[]; truncated: boolean }>();
  const signals: AbortSignal[] = [];
  let n = 0;
  const { lsp } = bufModules({ long: { post: (_u: string, _b: unknown, sig: AbortSignal) => {
    signals.push(sig);
    n += 1;
    return n === 1 ? slow.promise : Promise.resolve({ items: [{ path: 'foo_bar' }], truncated: false });
  } } });
  const h = { ...host([]), searchScopePath: null, searchResults: [] as unknown[], searchTruncated: false, searchLoading: false, searchError: null };
  const first = lsp.runSearchWorkspace(h, 'fo', 'text');
  await lsp.runSearchWorkspace(h, 'foo_bar', 'text');
  assert.equal(signals[0].aborted, true, 'the superseded request is cancelled');
  slow.resolve({ items: [{ path: 'fo' }], truncated: false });
  await first;
  assert.deepEqual(Array.from(h.searchResults), [{ path: 'foo_bar' }]);
  assert.equal(h.searchLoading, false);
});

// ── G9 ──────────────────────────────────────────────────────────────────────

test('G9: restoring saved tabs stops once the project switched', async () => {
  const { buf, helpers } = bufModules({});
  buf.saveWorkspaceOpenTabs({ target: { root: '/old' }, tabs: ['/old/a.ts', '/old/b.ts', '/old/c.ts'].map((path) => ({ path })), activePath: null, splitPath: null, hasClosedAllTabs: false });
  const reads: string[] = [];
  const h = {
    target: { kind: 'local', root: '/old', connection_id: null }, collabIsGuest: false, tabs: [] as { path: string; deferred?: boolean }[], hasClosedAllTabs: false, activePath: null,
    treeRootEntries: [], childrenByDir: {}, toggleDir: async () => {}, openInSplit: () => {},
    openFile: async (p: string, o: { defer?: boolean } = {}) => {
      if (o.defer) { h.tabs.push({ path: p, deferred: true }); return; }
      reads.push(p);
      const t = h.tabs.find((x) => x.path === p);
      if (t) t.deferred = false;
      h.target = { kind: 'local', root: '/new', connection_id: null }; // the switch lands during the first read
    },
  };
  await helpers.restoreWorkspaceTabsOrInitial(h);
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(reads, ['/old/a.ts'], 'the old project\'s other tabs are not read into the new one');
});

test('a failed workspace search cannot leave the previous query selectable', async () => {
  const { lsp } = bufModules({ long: { post: async () => { throw new Error('invalid query'); } } });
  const h = { ...host([]), searchScopePath: null, searchResults: [{ path: 'old' }], searchTruncated: true, searchLoading: false, searchError: null };
  await lsp.runSearchWorkspace(h, '[', 'text', { regex: true });
  assert.ok(h.searchError);
  assert.equal(h.searchResults.length, 0);
  assert.equal(h.searchTruncated, false);
  await lsp.runSearchWorkspace(h, '', 'text');
  assert.equal(h.searchError, null);
});

test('Replace all sends only confirmed preview paths even if new matches appeared on disk', async () => {
  const bodies: { paths?: string[] }[] = [];
  const preview = { files_changed: 1, replacements: 1, previews: [{ path: '/repo/a.ts' }] };
  const { buf, lsp } = bufModules({ long: { post: async (_u: string, b: { paths?: string[] }) => { bodies.push(b); return preview; } } });
  const h = { ...host([]), replacePreview: preview, searchScopePath: null, replaceLoading: false };
  const perf = new buf.IdeBufferPerfController();
  await lsp.runReplaceInWorkspace(h, perf, 'x', 'y', false, {});
  assert.deepEqual([...(bodies[0].paths ?? [])], ['/repo/a.ts']);
  await lsp.runReplaceInWorkspace(h, perf, 'x', 'y', false, { paths: [] });
  assert.equal(bodies.length, 1, 'an empty path list means the entire project to the daemon');
});

test('Replace cannot write to a new project after waiting for a save in the old one', async () => {
  const writes: unknown[] = [];
  const preview = { files_changed: 1, replacements: 1, previews: [{ path: '/repo/a.ts' }] };
  const { buf, lsp } = bufModules({ long: { post: async (_u: string, b: unknown) => { writes.push(b); return preview; } } });
  const h = {
    ...host([tab('/repo/a.ts', 'x', 'disk')]), replacePreview: preview, searchScopePath: null, replaceLoading: false,
    saveFile: async () => {
      h.tabs = [];
      h.target = { ...h.target, root: '/next' };
      h.targetPayload = { ...h.target, project_folders: ['/next'] };
      return true;
    },
  };
  await lsp.runReplaceInWorkspace(h, new buf.IdeBufferPerfController(), 'x', 'y', false, {});
  assert.equal(writes.length, 0);
});

test('Replace All cannot follow a project switch during confirmation', async () => {
  const calls: boolean[] = [];
  const original = { root: '/repo' };
  const ide = {
    target: original, replacePreview: null,
    replaceInWorkspace: async (_q: string, _r: string, dry: boolean) => {
      calls.push(dry);
      return { replacements: 1, files_changed: 1, previews: [{ path: '/repo/a.ts' }] };
    },
  };
  const view = componentFunctions(new URL('../src/modules/ide/IdeSearchEverywhere.svelte', import.meta.url), ['confirmAndReplaceAll'], {
    ide, query: 'x', replaceCriteriaEpoch: 1, replaceError: null, replaceMode: null,
    snapshotReplace: () => ({ epoch: 1, q: 'x', repl: 'y', opts: {}, target: original }),
    plural: () => 'one', close() {},
    confirmer: { ask: async () => { ide.target = { root: '/other' }; return true; } },
  });
  await view.confirmAndReplaceAll();
  assert.deepEqual(calls, [true]);
});

test('symbol rename cannot use a new target after waiting for LSP edits', async () => {
  const posts: unknown[] = [];
  const { buf, lsp } = bufModules({ post: async (_u: string, body: unknown) => { posts.push(body); return { edits: [] }; } });
  const h = {
    ...host([tab('/repo/a.ts', 'x')]),
    renameState: { open: true, path: '/repo/a.ts', line: 1, column: 1, symbol: 'x', newName: 'y', previewedName: 'y', edits: [{ path: '/repo/a.ts' }], loading: false, error: null },
    lspRenameEdits: async () => {
      h.target = { ...h.target, root: '/next' };
      h.targetPayload = { ...h.target, project_folders: ['/next'] };
      return null;
    },
  };
  assert.equal(await lsp.runApplyRename(h, new buf.IdeBufferPerfController()), false);
  assert.equal(posts.length, 0);
});

function serverEditFixture(missing = false) {
  const writes: { path: string; content: string; expected_sha256?: string }[] = [];
  const modules = bufModules({
    bg: { post: async () => ({}) },
    get: async () => {
      if (missing) throw new ApiError(404);
      return { content: 'abc', sha256: sha('abc') };
    },
    put: async (_p: string, body: typeof writes[number]) => { writes.push(body); },
  });
  const perf = new modules.buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'abc')]);
  const changed: string[] = [];
  Object.assign(h, { applyAgentEdit: async (p: string) => { changed.push(p); return true; } });
  const edit = (path: string) => ({ path, start_line: 1, start_col: 1, end_line: 1, end_col: 2, new_text: 'X' });
  const apply = (...paths: string[]) => modules.lsp.runApplyQuickFixEdits(h, perf, paths.map(edit));
  return { ...modules, h, writes, changed, apply };
}

const nextTick = () => new Promise(r => setTimeout(r, 0));
test('a language-server edit confirmed after switching targets cannot write into the replacement project', async () => {
  const { apply, h, preview, writes } = serverEditFixture();
  const pending = apply('/repo/b.ts');
  await nextTick();
  h.target = { ...h.target, kind: 'ssh' };
  h.targetPayload = { ...h.targetPayload, kind: 'ssh' };
  preview.current.decide(true);
  assert.equal(await pending, false);
  assert.equal(writes.length, 0);
});

test('a changed open buffer invalidates the whole language-server preview before the first disk write', async () => {
  const { apply, h, preview, writes, changed } = serverEditFixture();
  const pending = apply('/repo/b.ts', '/repo/a.ts');
  await nextTick();
  h.tabs[0].content = 'inserted abc';
  preview.current.decide(true);
  assert.equal(await pending, false);
  assert.deepEqual(writes, []);
  assert.deepEqual(changed, []);
});

test('a server edit creating a file requires the destination still be absent or empty', async () => {
  const { apply, preview, writes } = serverEditFixture(true);
  const pending = apply('/repo/b.ts');
  await nextTick();
  preview.current.decide(true);
  assert.equal(await pending, true);
  assert.equal(writes[0].expected_sha256, sha(''));
});

test('superseding a workspace edit leaves the second preview answerable', async () => {
  const { apply, preview, writes } = serverEditFixture();
  const first = apply('/repo/b.ts');
  await nextTick();
  const second = apply('/repo/c.ts');
  assert.equal(await first, false);
  assert.equal(preview.current?.files[0].path, '/repo/c.ts');
  preview.current.decide(true);
  assert.equal(await second, true);
  assert.deepEqual(writes.map(w => w.path), ['/repo/c.ts']);
});

test('a server edit cannot apply offsets to a loading placeholder', async () => {
  const { apply, h, changed } = serverEditFixture();
  h.tabs[0].loading = true;
  assert.equal(await apply('/repo/a.ts'), false);
  assert.deepEqual(changed, []);
});

test('a late format result cannot edit a reopened tab with the same path and text', async () => {
  const response = deferred<{ changed: boolean; formatted: string }>();
  const { buf, lsp } = bufModules({ post: () => response.promise });
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'abc')]);
  const applied: string[] = [];
  Object.assign(h, { applyAgentEdit: async (p: string) => { applied.push(p); return true; } });
  const pending = lsp.runFormatActiveFile(h, perf, { path: '/repo/a.ts' });
  h.tabs = [tab('/repo/a.ts', 'abc')];
  response.resolve({ changed: true, formatted: 'ABC' });
  await pending;
  assert.deepEqual(applied, []);
});

test('a stale Replace reload cannot roll back the base SHA of a more recent save of the same text', async () => {
  const read = deferred<{ content: string; sha256: string }>();
  const { buf } = bufModules({ get: () => read.promise });
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'abc')]);
  const pending = buf.reloadTabsFromDisk(h, perf, new Set(['/repo/a.ts']));
  h.tabs[0].sha256 = 'newer-save';
  read.resolve({ content: 'older', sha256: 'older' });
  await pending;
  assert.equal(h.tabs[0].sha256, 'newer-save');
  assert.equal(h.tabs[0].content, 'abc');
});

test('a failed Replace reload warns instead of silently showing the old file', async () => {
  const { buf, toastLog } = bufModules({ get: async () => { throw new Error('offline'); } });
  const perf = new buf.IdeBufferPerfController();
  const h = host([tab('/repo/a.ts', 'abc')]);
  await buf.reloadTabsFromDisk(h, perf, new Set(['/repo/a.ts']));
  assert.equal(h.tabs[0].content, 'abc');
  assert.ok(toastLog.some(line => line.startsWith('err:') && line.includes('a.ts')));
});

test('undo to the old disk value during a slow save is persisted and autosaved against the new base', async () => {
  const saved = deferred<{ sha256: string }>();
  const { buf, draftWrites } = bufModules({ put: () => saved.promise }, { autoSave: true });
  const perf = new buf.IdeBufferPerfController();
  const path = '/repo/a.ts';
  const h = host([tab(path, 'second', 'first')]);
  const rescheduled: string[] = [];
  const schedule = perf.scheduleAutoSave.bind(perf);
  perf.scheduleAutoSave = (_h: unknown, p: string) => { rescheduled.push(p); };
  const pending = buf.performSaveFile(h, perf, path);
  await nextTick();
  draftWrites.length = 0;
  perf.recordEdit(h, path, 'first');
  saved.resolve({ sha256: 'sha-second' });
  assert.equal(await pending, true);
  assert.equal(perf.isTabDirty(h.tabs[0]), true);
  assert.deepEqual(draftWrites, [path]);
  assert.deepEqual(rescheduled, [path]);
  perf.scheduleAutoSave = schedule;
});

function renameFixture() {
  const path = '/repo/a.ts';
  const applied: Record<string, unknown>[] = [];
  let fail = false;
  const { buf, lsp } = bufModules({ post: async (_u: string, b: Record<string, unknown>) => {
    if (fail) throw new Error('offline');
    if (b.apply) applied.push(b);
    return { symbol: 'x', source: b.lsp_edits ? 'lsp' : 'text', applied: !!b.apply, edits: [{ path }] };
  }, get: async () => ({ content: 'y', sha256: sha('y') }) });
  const edit = { path, start_line: 1, start_col: 1, end_line: 1, end_col: 2, new_text: 'y' };
  const h = {
    ...host([tab(path, 'x\n', 'x\n', { eol: '\r\n' })]),
    renameState: { open: true, path, line: 1, column: 1, symbol: 'x', newName: 'y', edits: [] as unknown[], loading: false, error: null, previewedName: '' },
    lspRenameEdits: async (): Promise<typeof edit[] | null> => [edit],
  };
  const perf = new buf.IdeBufferPerfController();
  return { h, edit, applied, preview: () => lsp.runPreviewRename(h, 'y', perf), apply: () => lsp.runApplyRename(h, perf), fail() { fail = true; } };
}

test('a confirmed language-server rename cannot turn into a workspace text replacement or add unreviewed edits', async () => {
  for (const widen of [false, true]) {
    const f = renameFixture();
    await f.preview();
    assert.equal(f.h.renameState.previewedName, 'y');
    f.h.lspRenameEdits = async () => widen ? [f.edit, { ...f.edit, path: '/repo/new.ts' }] : null;
    assert.equal(await f.apply(), false);
    assert.equal(f.applied.length, 0);
    assert.equal(f.h.renameState.previewedName, '');
  }
});

test('a rename apply uses the saved disk bytes instead of replacing CRLF or external edits with the editor snapshot', async () => {
  const f = renameFixture();
  await f.preview();
  assert.equal(await f.apply(), true);
  assert.equal(f.applied.length, 1);
  assert.equal(f.applied[0].content, undefined);
});

test('a failed rename re-preview cannot leave a matching, actionable preview', async () => {
  const f = renameFixture();
  await f.preview();
  f.fail();
  await f.preview();
  assert.equal(f.h.renameState.previewedName, '');
  assert.equal(f.h.renameState.edits.length, 0);
});

test('a failed Find Usages clears the previous clickable references', async () => {
  const { lsp } = bufModules({ post: async () => { throw new Error('offline'); } });
  const h = {
    ...host([]), usages: [{ path: '/repo/old.ts' }], usagesSymbol: 'old',
    openBottomTab() {}, getBuffer: () => 'new', editorHandleForPath: () => null,
  };
  await lsp.runFindReferences(h, '/repo/a.ts', 1, 1, 'new');
  assert.equal(h.usages.length, 0);
  assert.equal(h.usagesSymbol, '');
});

test('formatting a now hidden file never reactivates it over the next document', async () => {
  const reply = deferred<unknown>();
  const { buf, lsp } = bufModules({ post: () => reply.promise });
  const perf = new buf.IdeBufferPerfController();
  const h = { ...host([tab('/repo/a.ts', 'x'), tab('/repo/b.ts', 'b')]),
    applyAgentEdit: async (p: string) => { h.activePath = p; return true; },
    updateBuffer: (p: string, text: string) => perf.recordEdit(h, p, text),
  };
  const pending = lsp.runFormatActiveFile(h, perf, { path: '/repo/a.ts' });
  h.activePath = '/repo/b.ts';
  reply.resolve({ formatted: 'x;', changed: true, formatter: 'prettier' });
  await pending;
  assert.equal(h.activePath, '/repo/b.ts');
  assert.equal(perf.getBuffer(h, '/repo/a.ts'), 'x;');
});

test('a preferred code action fetched before more typing cannot replace the newer document', async () => {
  const action = { id: 'fix', title: 'Fix', kind: 'quickfix', replacement_content: 'x;', is_preferred: true };
  const { buf, lsp } = bufModules({ post: async () => ({ actions: [action] }) });
  const perf = new buf.IdeBufferPerfController();
  const path = '/repo/a.ts';
  const h = { ...host([tab(path, 'x')]), editorHandleForPath: () => null,
    applyAgentEdit: async (_p: string, text: string) => { perf.recordEdit(h, path, text); return true; },
  };
  const [chosen] = await lsp.runFetchCodeActions(h, perf, path, 1, 1);
  assert.equal(chosen.title, 'Fix');
  perf.recordEdit(h, path, 'x + more');
  assert.equal(await lsp.runApplyCodeAction(h, perf, path, chosen), false);
  assert.equal(perf.flush(h, path), 'x + more');
});

test('Safe Delete searches the filename symbol even when line one is a comment', async () => {
  const posts: string[] = [];
  const { lsp } = bufModules({ post: async (_p: string, body: { symbol: string }) => {
    posts.push(body.symbol);
    return { symbol: 'Widget', locations: [{ path: '/repo/user.ts', line: 1, column: 1, preview: 'new Widget()' }] };
  } });
  const h = {
    ...host([]), usages: [], usagesSymbol: '', openBottomTab() {}, getBuffer: () => '// copyright\nclass Widget {}',
    editorHandleForPath: () => ({ lspReferences: async () => [] }),
  };
  await lsp.runFindReferences(h, '/repo/Widget.ts', 1, 1, 'Widget', undefined, true);
  assert.deepEqual(posts, ['Widget']);
  assert.equal(h.usages.length, 1);
});

test('a closed-file Problems action cannot overwrite a newer disk version with the original replacement', async () => {
  const path = '/repo/a.ts';
  let disk = 'x';
  const action = { id: 'fix', title: 'Fix', replacement_content: 'x;' };
  const { buf, lsp, preview } = bufModules({
    get: async () => ({ content: disk, sha256: sha(disk) }),
    post: async () => ({ actions: [action] }),
  });
  const perf = new buf.IdeBufferPerfController();
  const changes: string[] = [];
  const h = { ...host([]), editorHandleForPath: () => null,
    applyAgentEdit: async (_p: string, text: string) => { changes.push(text); return true; },
  };
  const [chosen] = await lsp.runFetchCodeActions(h, perf, path, 1, 1);
  disk = 'x + newer';
  const pending = lsp.runApplyCodeAction(h, perf, path, chosen);
  await nextTick();
  assert.equal(preview.current, null);
  assert.equal(await pending, false);
  assert.deepEqual(changes, []);
});

test('a failed closed-file read cannot request fixes against empty source', async () => {
  const calls: string[] = [];
  const { buf, lsp } = bufModules({
    get: async () => { throw new Error('offline'); },
    post: async (url: string) => { calls.push(url); return { actions: [] }; },
  });
  const h = { ...host([]), editorHandleForPath: () => null };
  const rows = await lsp.runFetchCodeActions(h, new buf.IdeBufferPerfController(), '/repo/a.ts', 1, 1);
  assert.equal(rows.length, 0);
  assert.deepEqual(calls, []);
});

test('Problems line replacements keep the missing final newline on closed files', async () => {
  const { buf, lsp, preview, writes } = serverEditFixture();
  const pending = lsp.runApplyCodeAction(host([]), new buf.IdeBufferPerfController(), '/repo/b.ts',
    { title: 'Replace line', line: 1, end_line: 1, replacement: 'fixed' });
  await nextTick();
  preview.current.decide(true);
  assert.equal(await pending, true);
  assert.equal(writes[0].content, 'fixed');
});

test('rename reports an unapplied response without dismissing the dialog as successful', async () => {
  const path = '/repo/a.ts';
  const { buf, lsp, toastLog } = bufModules({
    post: async (_url: string, body: { apply: boolean }) => ({ symbol: 'x', applied: false, edits: body.apply ? [] : [{ path }] }),
  });
  const h = { ...host([tab(path, 'x')]), renameState: { open: true, path, line: 1, column: 1, symbol: 'x', newName: 'y', edits: [], previewedName: '', error: null },
    lspRenameEdits: async () => null };
  const perf = new buf.IdeBufferPerfController();
  await lsp.runPreviewRename(h, 'y', perf);
  assert.equal(await lsp.runApplyRename(h, perf), false);
  assert.equal(h.renameState.open, true);
  assert.equal(h.renameState.previewedName, '');
  assert.ok(h.renameState.error);
  assert.ok(!toastLog.some(t => t.startsWith('ok:')));
});

test('a partial workspace edit identifies the files already written before a failed write', async () => {
  const written: string[] = [];
  const { buf, lsp, preview, toastLog } = bufModules({
    get: async () => ({ content: 'x', sha256: sha('x') }),
    put: async (_url: string, body: { path: string }) => {
      if (body.path.endsWith('b.ts')) throw new ApiError(409);
      written.push(body.path);
    },
  });
  const edits = ['/repo/a.ts', '/repo/b.ts', '/repo/c.ts'].map(path =>
    ({ path, start_line: 1, start_col: 1, end_line: 1, end_col: 2, new_text: 'y' }));
  const pending = lsp.runApplyQuickFixEdits(host([]), new buf.IdeBufferPerfController(), edits);
  await nextTick();
  preview.current.decide(true);
  assert.equal(await pending, false);
  assert.deepEqual(written, ['/repo/a.ts']);
  assert.ok(toastLog.some(t => t.includes('a.ts') && !t.includes('c.ts')));
});

test('debug variable and console replies cannot populate another session or refresh its variables', async () => {
  const calls: string[] = [];
  const { lsp } = bufModules({ post: async (url: string) => {
    calls.push(url);
    return { variables: [{ name: 'old' }], result: 'old' };
  } });
  const h = { activeDebug: { id: 'A' }, expandedVariables: {}, replEntries: [] };
  const pending = Promise.all([lsp.runExpandVariables(h, 2), lsp.runSetDebugVariable(h, 2, 'x', '4'), lsp.runEvaluateDebug(h, 'x')]);
  h.activeDebug = { id: 'B' };
  const [variables, changed, result] = await pending;
  assert.equal(variables.length, 0);
  assert.equal(changed, false);
  assert.equal(result, '');
  assert.equal(calls.length, 3);
  assert.deepEqual(h.expandedVariables, {});
  assert.deepEqual(h.replEntries, []);
});

test('a current closed-file whole-document fix previews once and preserves CRLF and the disk precondition', async () => {
  const path = '/repo/a.ts', original = 'x\r\ny';
  const writes: { content: string; expected_sha256: string }[] = [];
  const { buf, lsp, preview } = bufModules({
    get: async () => ({ content: original, sha256: sha(original) }),
    post: async () => ({ actions: [{ id: 'fix', title: 'Fix', replacement_content: 'x;\ny;' }] }),
    put: async (_url: string, b: typeof writes[number]) => { writes.push(b); },
  });
  const h = { ...host([]), editorHandleForPath: () => null };
  const perf = new buf.IdeBufferPerfController();
  const [action] = await lsp.runFetchCodeActions(h, perf, path, 1, 1);
  const pending = lsp.runApplyCodeAction(h, perf, path, action);
  await nextTick();
  assert.equal(writes.length, 0);
  assert.equal(preview.current.files[0].path, path);
  preview.current.decide(true);
  assert.equal(await pending, true);
  assert.equal(writes.length, 1);
  assert.equal(writes[0].content, 'x;\r\ny;');
  assert.equal(writes[0].expected_sha256, sha(original));
});

test('a variable update refreshes the same debugger stop and a REPL evaluation records its result', async () => {
  const { lsp } = bufModules({ post: async () => ({ variables: [{ name: 'x', value: '4' }], result: '4' }) });
  const h = { activeDebug: { id: 'A', stop_seq: 1 }, expandedVariables: {} as Record<number, { value: string }[]>, replEntries: [] as { result: string }[] };
  assert.equal(await lsp.runSetDebugVariable(h, 2, 'x', '4'), true);
  assert.equal(h.expandedVariables[2][0].value, '4');
  assert.equal(await lsp.runEvaluateDebug(h, 'x'), '4');
  assert.equal(h.replEntries[0].result, '4');
});
