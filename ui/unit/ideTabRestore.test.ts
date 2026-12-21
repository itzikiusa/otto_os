// Restoring a project's saved tab strip (owner report 0.5.1: "a lot of files open … the
// loading just seems slow"). The strip shows at once, the active tab is read first on the
// interactive lane, hidden tabs are read afterwards on the background lane, and nothing a
// person typed is lost meanwhile. Production sources run in a vm; each test fails on the
// sequential restore it replaces.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ideHistoryKey } from '../src/lib/components/cm-ide-drafts.ts';
import { deferred, loadSource } from './sourceHarness.ts';

type Draft = { savedContent: string; draftContent: string };

function modules(api: Record<string, unknown>, drafts: Record<string, Draft> = {}, maxOpenTabs = 20, realDrafts = false) {
  // The daemon returns the canonical path. These fixtures model regular files
  // unless the response explicitly supplies a different (symlink) destination.
  function withFilePaths(lane: Record<string, unknown>) {
    const get = lane.get;
    if (typeof get !== 'function') return lane;
    return { ...lane, get: async (url: string, ...args: unknown[]) => {
      const response = await get(url, ...args);
      return url.startsWith('/ide/fs/file?') ? { path: pathOf(url), ...response } : response;
    } };
  }
  api = withFilePaths(api);
  if (api.bg) api.bg = withFilePaths(api.bg as Record<string, unknown>);
  const draftCalls: string[] = [];
  const prefs = { autoSave: false, localHistoryEnabled: false, localHistoryRetentionDays: 7, maxOpenTabs };
  const imports = {
    svelte: { tick: async () => {} },
    '../../../lib/api/client': { api, ApiError: Error, getToken: () => '', laneFetch: () => { throw new Error('unused'); } },
    '../../../lib/components/cm-ide-drafts': {
      ideHistoryKey,
      readIdeUndoDraft: (p: string) => drafts[p] ?? null,
      removeIdeUndoDraft: (p: string) => { draftCalls.push(`remove:${p}`); },
      writeIdeUndoDraftImmediate: (p: string) => { draftCalls.push(`write:${p}`); },
    },
    '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => prefs },
    '../../../lib/confirm.svelte': { confirmer: { ask: async () => true, choose: async () => ({ value: null }) } },
    '../../../lib/toast.svelte': { toasts: { success: () => {}, error: () => {}, info: () => {} } },
    '../../../lib/toastError': { toastError: () => {} },
    '../../../lib/ideProjectsModel': { loadNamedIdeProjectsLocal: () => [], saveNamedIdeProjectsLocal: () => {}, fetchNamedIdeProjectsFromServer: async () => [], parseNamedIdeProject: () => null },
    '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { rootsForLocal: () => [], saveRootsForLocal: () => {} } },
    '../../../lib/storage': { lsGet: () => null, lsSet: () => {}, lsRemove: () => {} },
    '../../../lib/components/cm-ide-lsp': { disposePooledLspClients: async () => {} },
  };
  if (realDrafts) Reflect.deleteProperty(imports, '../../../lib/components/cm-ide-drafts');
  const cache = new Map();
  const g = { TextEncoder };
  const buf = loadSource(new URL('../src/modules/ide/store/ideBufferPerf.ts', import.meta.url), imports, g, { relative: true }, cache);
  const helpers = loadSource(new URL('../src/modules/ide/shell/ideProjectHelpers.ts', import.meta.url), imports, g, { relative: true }, cache);
  const projects = loadSource(new URL('../src/modules/ide/shell/ideProjectsManager.ts', import.meta.url), imports, g, { relative: true }, cache);
  return { buf, helpers, projects, draftCalls, prefs };
}

/** A store-shaped host whose openFile is the real performOpenFile. */
function storeHost(buf: ReturnType<typeof modules>['buf']) {
  const perf = new buf.IdeBufferPerfController();
  const target = { kind: 'local', workspace_id: null, root: '/repo', connection_id: null, connection_name: null };
  const h = {
    target, targetPayload: { ...target, project_folders: ['/repo'] }, projectRoots: [{ path: '/repo', name: 'repo', isPrimary: true }],
    tabs: [] as Array<Record<string, unknown> & { path: string }>, activePath: null as string | null, splitPath: null as string | null,
    splitDirection: null, sharedBuffers: {}, recentPaths: [] as string[], hasClosedAllTabs: false,
    canEditCollab: true, collabIsGuest: false, resolvePath: (p: string) => p,
    targetQuery: (extra: Record<string, string> = {}) => new URLSearchParams({ root: '/repo', ...extra }).toString(),
    gutterByPath: {}, symbolsByPath: {}, problems: [], symbolsLoading: false,
    cursorInfo: { line: 1, col: 1, cursors: 1, selections: [] },
    treeRootEntries: [], childrenByDir: {}, toggleDir: async () => {},
    loadGutter: async () => {}, loadSymbols: async () => {}, jumpTo: () => {}, pushNavLocation: () => {},
    openInSplit: (p: string) => { h.splitPath = p; },
    openFile: (p: string, o?: Record<string, unknown>) => buf.performOpenFile(h, perf, false, p, o ?? {}),
  };
  return { h, perf };
}

const fileResp = (content: string) => ({ content, sha256: `sha-${content}`, language: 'typescript' });
const strip = (paths: string[], o: { active?: string | null; split?: string | null; pinned?: string[]; closedAll?: boolean } = {}) => ({
  target: { root: '/repo' }, tabs: paths.map((path) => ({ path, pinned: o.pinned?.includes(path) ?? false })),
  activePath: o.active ?? null, splitPath: o.split ?? null, hasClosedAllTabs: o.closedAll ?? false,
});
const pathOf = (url: string) => new URLSearchParams(url.slice(url.indexOf('?') + 1)).get('path');

test('restore shows the whole strip at once and reads the active tab first, alone, on the interactive lane', async () => {
  const interactive: string[] = [];
  const background: string[] = [];
  const active = deferred<ReturnType<typeof fileResp>>();
  const { buf, helpers } = modules({
    get: (url: string) => { interactive.push(pathOf(url)!); return pathOf(url) === '/repo/c.ts' ? active.promise : Promise.resolve(fileResp('?')); },
    bg: { get: async (url: string) => { background.push(pathOf(url)!); return fileResp(pathOf(url)!); } },
  });
  buf.saveWorkspaceOpenTabs(strip(['/repo/a.ts', '/repo/b.ts', '/repo/c.ts'], { active: '/repo/c.ts' }));
  const { h } = storeHost(buf);
  const done = helpers.restoreWorkspaceTabsOrInitial(h);
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual([...h.tabs.map((t) => t.path)], ['/repo/a.ts', '/repo/b.ts', '/repo/c.ts'], 'every tab, in its saved order');
  assert.equal(h.activePath, '/repo/c.ts', 'the saved active tab, not each tab in turn');
  assert.deepEqual(interactive, ['/repo/c.ts'], 'only the active tab is read before it is on screen');
  assert.deepEqual(background, []);
  active.resolve(fileResp('C'));
  await done;
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(h.tabs[2].content, 'C');
  assert.deepEqual(background.sort(), ['/repo/a.ts', '/repo/b.ts'], 'hidden tabs follow on the background lane');
  assert.deepEqual(interactive, ['/repo/c.ts']);
  assert.ok(h.tabs.every((t) => !t.loading && !t.deferred));
  assert.equal(h.activePath, '/repo/c.ts');
});

test('the saved strip keeps its pinned tabs and its split (one copy per project root)', async () => {
  const { buf, helpers } = modules({ get: async () => fileResp('x'), bg: { get: async () => fileResp('x') } });
  buf.saveWorkspaceOpenTabs(strip(['/repo/a.ts', '/repo/b.ts', '/repo/c.ts'], { active: '/repo/c.ts', split: '/repo/a.ts', pinned: ['/repo/b.ts'] }));
  const { h } = storeHost(buf);
  await helpers.restoreWorkspaceTabsOrInitial(h);
  assert.deepEqual([...h.tabs.map((t) => t.path)], ['/repo/a.ts', '/repo/b.ts', '/repo/c.ts']);
  assert.deepEqual([...h.tabs.filter((t) => t.pinned).map((t) => t.path)], ['/repo/b.ts']);
  assert.equal(h.activePath, '/repo/c.ts');
  assert.equal(h.splitPath, '/repo/a.ts');
});

test('a restored tab read later still gets the unsaved draft a reload left behind', async () => {
  const { buf, helpers } = modules(
    { get: async () => fileResp('disk'), bg: { get: async () => fileResp('disk') } },
    { '/repo/a.ts': { savedContent: 'disk', draftContent: 'disk + my edit' } },
  );
  buf.saveWorkspaceOpenTabs(strip(['/repo/a.ts', '/repo/b.ts'], { active: '/repo/b.ts' }));
  const { h } = storeHost(buf);
  await helpers.restoreWorkspaceTabsOrInitial(h);
  await new Promise((r) => setTimeout(r, 0));
  const a = h.tabs.find((t) => t.path === '/repo/a.ts')!;
  assert.equal(a.content, 'disk + my edit');
  assert.equal(a.savedContent, 'disk');
  assert.equal(a.dirty, true);
});

test('leaving the page before a tab is read keeps its saved draft', () => {
  const { buf, draftCalls } = modules({});
  const { h, perf } = storeHost(buf);
  h.tabs = [
    { path: '/repo/a.ts', name: 'a.ts', content: '', savedContent: '', loading: true, deferred: true, error: null, readOnly: false, truncated: false },
    { path: '/repo/b.ts', name: 'b.ts', content: 'b2', savedContent: 'b', loading: false, error: null, readOnly: false, truncated: false },
  ];
  perf.flushAndSnapshotAll(h);
  assert.ok(!draftCalls.some((c) => c.endsWith('/repo/a.ts')), 'the placeholder must not overwrite or remove its draft');
  assert.ok(draftCalls.includes('write:/repo/b.ts'));
});

const unread = (path: string) => ({ path, name: path.split('/').pop(), content: '', savedContent: '', loading: true, deferred: true, error: null, readOnly: false, truncated: false });

test('flushing a tab not read yet leaves its saved draft alone (close, rename, Replace in Path all flush first)', () => {
  const { buf, draftCalls } = modules({}, { '/repo/a.ts': { savedContent: 'disk', draftContent: 'mine' } });
  const { h, perf } = storeHost(buf);
  h.tabs = [unread('/repo/a.ts')];
  perf.flush(h, '/repo/a.ts');
  assert.deepEqual([...draftCalls], [], 'the empty placeholder must not be written over (= remove) the draft');
});

test('a tab not read yet that has a saved draft counts as unsaved, so close / Close Others / switch ask first', () => {
  const { buf } = modules({}, { '/repo/a.ts': { savedContent: 'disk', draftContent: 'mine' } });
  const { perf } = storeHost(buf);
  assert.equal(perf.isTabDirty(unread('/repo/a.ts')), true);
  assert.equal(perf.isTabDirty(unread('/repo/b.ts')), false, 'no draft: nothing to lose');
});

test('restoring more saved tabs than the tab cap keeps the active tab and opens nothing twice', async () => {
  const paths = Array.from({ length: 17 }, (_, i) => `/repo/f${i}.ts`);
  const { buf, helpers, prefs } = modules({ get: async () => fileResp('x'), bg: { get: async () => fileResp('x') } }, {}, 20);
  buf.saveWorkspaceOpenTabs(strip(paths, { active: paths[0] }));
  prefs.maxOpenTabs = 15; // lowered since the strip was saved
  const { h } = storeHost(buf);
  await helpers.restoreWorkspaceTabsOrInitial(h);
  assert.equal(h.activePath, paths[0]);
  assert.deepEqual([...h.tabs.map((x) => x.path)], paths, 'no tab (least of all the active one) evicted or reordered by the restore itself');
});

test('a changed base, failed read or partial preview cannot overwrite a stored draft on page leave or Save', async () => {
  for (const mode of ['changed', 'unavailable', 'partial', 'read-only']) {
    const { buf, draftCalls } = modules({
      get: async () => {
        if (mode === 'unavailable') throw new Error('Offline');
        return { ...fileResp('new disk'), truncated: mode === 'partial', read_only: mode === 'read-only' };
      },
    }, { '/repo/a.ts': { savedContent: 'original', draftContent: 'mine' } });
    const { h, perf } = storeHost(buf);
    await h.openFile('/repo/a.ts');
    if (mode === 'changed') assert.ok(h.tabs[0].crashRecovery);
    else if (mode === 'unavailable') assert.ok(h.tabs[0].error);
    else assert.equal(h.tabs[0].readOnly, true);
    perf.flush(h, '/repo/a.ts');
    perf.flushAndSnapshotAll(h);
    assert.equal(await buf.performSaveFile(h, perf, '/repo/a.ts', false, { silent: true }), false);
    assert.deepEqual(draftCalls, []);
  }
});

test('Save on a tab not read yet that has a draft reads it first, then writes the draft', async () => {
  const puts: { path: string; content: string }[] = [];
  const { buf } = modules(
    { get: async () => fileResp('disk'), put: async (_u: string, body: { path: string; content: string }) => { puts.push(body); return { sha256: 'sha-new' }; } },
    { '/repo/a.ts': { savedContent: 'disk', draftContent: 'mine' } },
  );
  const { h, perf } = storeHost(buf);
  (h as Record<string, unknown>).saveFile = (p?: string, f?: boolean, o?: { silent?: boolean }) => buf.performSaveFile(h, perf, p, f, o);
  (h as Record<string, unknown>).updateBuffer = () => {};
  await h.openFile('/repo/a.ts', { preview: false, background: true, defer: true });
  assert.equal(h.tabs[0].dirty, true, 'the strip shows the unsaved dot before the read');
  assert.equal(await buf.performSaveFile(h, perf, '/repo/a.ts', false, { silent: true }), true);
  assert.deepEqual(puts.map((p) => p.content), ['mine']);
  assert.equal(h.tabs[0].dirty, false);
});

test('Save on a tab whose background read is in flight waits for the read, then writes the draft', async () => {
  const puts: string[] = [];
  const hidden = deferred<ReturnType<typeof fileResp>>();
  const { buf, helpers } = modules(
    { get: async () => fileResp('A'), bg: { get: () => hidden.promise }, put: async (_u: string, body: { content: string }) => { puts.push(body.content); return { sha256: 's' }; } },
    { '/repo/b.ts': { savedContent: 'disk', draftContent: 'mine' } },
  );
  buf.saveWorkspaceOpenTabs(strip(['/repo/a.ts', '/repo/b.ts'], { active: '/repo/a.ts' }));
  const { h, perf } = storeHost(buf);
  (h as Record<string, unknown>).saveFile = (p?: string, f?: boolean, o?: { silent?: boolean }) => buf.performSaveFile(h, perf, p, f, o);
  (h as Record<string, unknown>).updateBuffer = () => {};
  await helpers.restoreWorkspaceTabsOrInitial(h);
  const b = h.tabs.find((x) => x.path === '/repo/b.ts')!;
  assert.equal(b.deferred, false, 'the prefetch has started reading it');
  assert.equal(b.loading, true);
  const saved = buf.performSaveFile(h, perf, '/repo/b.ts', false, { silent: true });
  hidden.resolve(fileResp('disk'));
  assert.equal(await saved, true);
  assert.deepEqual(puts, ['mine']);
});

// ── One rule for writing the saved strip (review T-001 / T-002 / F-002) ─────────────────────


test('a target reset or page leave before the restore finished does not empty the saved strip; closing every tab does', () => {
  const { buf } = modules({});
  buf.saveWorkspaceOpenTabs(strip(['/repo/a.ts', '/repo/b.ts'], { active: '/repo/b.ts' }));
  const { h, perf } = storeHost(buf); // tabs [] and not closed by the person: the restore has not run yet
  perf.flushAndSnapshotAll(h); // pagehide / leaving the IDE
  perf.resetAll(h, { discardDirty: true }); // a switch to another project
  assert.deepEqual([...(buf.loadWorkspaceOpenTabs('/repo')?.paths ?? [])], ['/repo/a.ts', '/repo/b.ts']);
  h.hasClosedAllTabs = true;
  perf.flushAndSnapshotAll(h);
  assert.equal(buf.loadWorkspaceOpenTabs('/repo'), null, 'the person closed every tab: the empty strip is saved');
});

test('nothing writes the saved strip while a restore is reading it back', () => {
  const { buf } = modules({});
  buf.saveWorkspaceOpenTabs(strip(['/repo/a.ts', '/repo/b.ts', '/repo/c.ts']));
  buf.ideTabRestore.active = true;
  try { buf.saveWorkspaceOpenTabs(strip(['/repo/a.ts'])); } finally { buf.ideTabRestore.active = false; }
  assert.deepEqual([...(buf.loadWorkspaceOpenTabs('/repo')?.paths ?? [])], ['/repo/a.ts', '/repo/b.ts', '/repo/c.ts']);
});

test('past the tab cap the saved strip still keeps the pinned, active and split tabs', () => {
  const { buf } = modules({}, {}, 15);
  const paths = Array.from({ length: 18 }, (_, i) => `/repo/f${i}.ts`);
  buf.saveWorkspaceOpenTabs(strip(paths, { active: paths[17], split: paths[16], pinned: [paths[15]] }));
  const saved = buf.loadWorkspaceOpenTabs('/repo')!;
  assert.deepEqual([...saved.paths], paths, 'the first 15 and the three that must come back');
  assert.deepEqual([...saved.pinned], [paths[15]]);
});

// ── activateNamedProject: one at a time, only the newest counts (review T-003) ────────────────

function projectHost() {
  const calls: string[] = [];
  const confirms: Array<ReturnType<typeof deferred<boolean>>> = [];
  const h = {
    namedProjects: [{ id: 'A', name: 'A', primary_root: '/a', folders: ['/a'] }, { id: 'B', name: 'B', primary_root: '/b', folders: ['/b'] }],
    activeProjectId: null as string | null, target: { kind: 'local', root: '/x' }, additionalRoots: [] as string[], failOn: '',
    /** Each prompt waits until the test answers it (`confirms[i].resolve(true)`). */
    confirmDiscardUnsaved: () => { const d = deferred<boolean>(); confirms.push(d); return d.promise; },
    setLocalTarget: async (root: string, _ws: unknown, o: { projectId?: string }) => {
      if (root === h.failOn) throw new Error('boom');
      calls.push(root); h.target = { kind: 'local', root }; h.activeProjectId = o.projectId ?? null; return true;
    },
  };
  return { h, calls, confirms };
}
const flush = () => new Promise((r) => setTimeout(r, 0));

test('activating the same project again while it loads joins the first activation', async () => {
  const { projects } = modules({});
  const { h, calls, confirms } = projectHost();
  const runs = [projects.activateNamedProject(h, 'A'), projects.activateNamedProject(h, 'A'), projects.activateNamedProject(h, 'A')];
  await flush();
  assert.equal(confirms.length, 1);
  confirms[0].resolve(true);
  await Promise.all(runs);
  assert.deepEqual(calls, ['/a']);
});

test('A then B while A waits: A stops before it switches, and the IDE ends on B', async () => {
  const { projects } = modules({});
  const { h, calls, confirms } = projectHost();
  const a = projects.activateNamedProject(h, 'A');
  await flush();
  const b = projects.activateNamedProject(h, 'B');
  confirms[0].resolve(true); // A's prompt answered after B was picked
  await a; await flush();
  confirms[1]?.resolve(true);
  await b;
  assert.deepEqual(calls, ['/b']);
  assert.equal(h.activeProjectId, 'B');
});

test('A then B then A while the first A waits: A is switched to once, B never', async () => {
  const { projects } = modules({});
  const { h, calls, confirms } = projectHost();
  const runs = [projects.activateNamedProject(h, 'A')];
  await flush();
  runs.push(projects.activateNamedProject(h, 'B'), projects.activateNamedProject(h, 'A'));
  confirms[0].resolve(true);
  await flush(); await flush();
  for (const c of confirms.slice(1)) c.resolve(true);
  await Promise.all(runs);
  assert.deepEqual(calls, ['/a']);
  assert.equal(h.activeProjectId, 'A');
});

test('a failed activation rejects its caller and does not block the next one', async () => {
  const { projects } = modules({});
  const { h, calls, confirms } = projectHost();
  h.failOn = '/a';
  const a = projects.activateNamedProject(h, 'A');
  await flush(); confirms[0].resolve(true);
  await assert.rejects(a, /boom/);
  const b = projects.activateNamedProject(h, 'B');
  await flush(); confirms[1].resolve(true);
  await b;
  assert.deepEqual(calls, ['/b']);
});

test('report prefetch supplies only the requested tab and preserves draft restoration', async () => {
  const reads: string[] = [];
  const { buf } = modules({ get: async (url: string) => {
    reads.push(pathOf(url)!);
    return fileResp('second');
  } }, { '/repo/a.ts': { savedContent: 'first', draftContent: 'editing' } });
  const { h } = storeHost(buf);
  const prefetched = { ...fileResp('first'), path: '/repo/a.ts' };
  await h.openFile('/repo/a.ts', { prefetched });
  assert.equal(h.tabs[0].content, 'editing');
  assert.equal(h.tabs[0].dirty, true);
  assert.deepEqual(reads, []);
  await h.openFile('/repo/b.ts', { prefetched });
  assert.deepEqual(reads, ['/repo/b.ts']);
  assert.equal(h.tabs[1].content, 'second');
});

test('an old open response or error cannot replace a reopened tab and its in-memory edits', async () => {
  for (const fail of [false, true]) {
    const first = deferred<ReturnType<typeof fileResp>>();
    let calls = 0;
    const { buf } = modules({ get: () => (++calls === 1 ? first.promise : Promise.resolve(fileResp('new'))) });
    const { h, perf } = storeHost(buf);
    const path = '/repo/a.ts';
    const opening = h.openFile(path);
    await flush();
    await buf.performCloseTab(h, perf, path);
    await h.openFile(path);
    perf.recordEdit(h, path, 'typing');
    if (fail) first.reject(new Error('offline'));
    else first.resolve(fileResp('old'));
    await opening;
    assert.equal(perf.flush(h, path), 'typing');
    assert.equal(h.tabs[0].sha256, 'sha-new');
    assert.equal(h.tabs[0].error, null);
  }
});

test('an older reload of the same tab cannot roll back a newer reload', async () => {
  const first = deferred<ReturnType<typeof fileResp>>();
  let calls = 0;
  const { buf } = modules({ get: () => (++calls === 1 ? first.promise : Promise.resolve(fileResp('new'))) });
  const { h } = storeHost(buf);
  const path = '/repo/a.ts';
  const opening = h.openFile(path);
  await flush();
  await h.openFile(path, { reload: true });
  first.resolve(fileResp('old'));
  await opening;
  assert.equal(h.tabs[0].sha256, 'sha-new');
});

test('a queued save including force overwrite is bound to its original tab', async () => {
  const puts: string[] = [];
  const { buf } = modules({ get: async () => fileResp('text'), put: async (_u: string, body: { content: string }) => {
    puts.push(body.content); return { sha256: 'saved' };
  } });
  const { h, perf } = storeHost(buf);
  const path = '/repo/a.ts';
  await h.openFile(path);
  const hold = deferred<boolean>();
  const busy = perf.enqueuePathOp(path, () => hold.promise);
  const queued = buf.performSaveFile(h, perf, path, true);
  await buf.performCloseTab(h, perf, path);
  await h.openFile(path);
  perf.recordEdit(h, path, 'different tab');
  hold.resolve(true);
  await busy;
  assert.equal(await queued, false);
  assert.deepEqual(puts, []);
  perf.flushAll(h);
});

test('a save response after close and reopen cannot erase a new draft', async () => {
  const put = deferred<{ sha256: string }>();
  const { buf, draftCalls } = modules({ get: async () => fileResp('text'), put: () => put.promise });
  const { h, perf } = storeHost(buf);
  const path = '/repo/a.ts';
  await h.openFile(path);
  const saving = buf.performSaveFile(h, perf, path);
  await flush();
  await buf.performCloseTab(h, perf, path);
  await h.openFile(path);
  draftCalls.length = 0;
  put.resolve({ sha256: 'saved' });
  await saving;
  assert.deepEqual(draftCalls, []);
});

test('unresolved recovery or a failed/partial read with a draft blocks silent close and project switch', async () => {
  const path = '/repo/a.ts';
  for (const mode of ['changed', 'error', 'partial']) {
    const { buf, helpers, draftCalls } = modules({ get: async () => {
      if (mode === 'error') throw new Error('Offline');
      return { ...fileResp('different'), truncated: mode === 'partial' };
    } }, { [path]: { savedContent: 'base', draftContent: 'mine' } });
    const { h, perf } = storeHost(buf);
    await h.openFile(path);
    assert.equal(await helpers.confirmDiscardOnSwitch(h, perf, async () => {}, async () => false), false, mode);
    await buf.performCloseTab(h, perf, path);
    assert.equal(h.tabs.length, 1);
    assert.deepEqual(draftCalls, []);
  }
});

test('renaming a directory during the initial read starts a read for the renamed tab', async () => {
  const first = deferred<ReturnType<typeof fileResp>>();
  const { buf, projects } = modules({ post: async () => ({ ok: true }), get: (url: string) =>
    pathOf(url) === '/repo/src/a.ts' ? first.promise : Promise.resolve(fileResp('after move')) });
  const { h, perf } = storeHost(buf);
  Object.assign(h, { loadTree: async () => {}, expandedDirs: {} });
  const opening = h.openFile('/repo/src/a.ts');
  await flush();
  await projects.performMutateFs(h, (p: string) => perf.flush(h, p), (ps: string[]) => perf.evictPaths(h, ps, false),
    (p: string) => { h.activePath = p; }, 'rename', '/repo/src', '/repo/lib');
  first.resolve(fileResp('stale'));
  await opening;
  await flush();
  assert.equal(h.activePath, '/repo/lib/a.ts');
  assert.equal(h.tabs[0].loading, false);
  assert.equal(h.tabs[0].content, 'after move');
});

test('late saved split restoration cannot split a different target with an identical path', async () => {
  const first = deferred<ReturnType<typeof fileResp>>();
  const { buf, helpers } = modules({ get: () => first.promise });
  const { h } = storeHost(buf);
  const paths = ['/repo/a.ts', '/repo/b.ts'];
  const pending = helpers.reopenSavedTabs(h, paths, { splitPath: paths[1] });
  h.target = { ...h.target, kind: 'ssh' };
  h.tabs = paths.map(path => ({ path }));
  first.resolve(fileResp('old'));
  await pending;
  assert.equal(h.splitPath, null);
});

test('slow attach and detach replies leave the new project and environment intact', async () => {
  for (const attach of [true, false]) {
    const reply = deferred<{ env: string }>();
    const { buf, helpers } = modules({ post: () => reply.promise, del: () => reply.promise, get: async () => ({ entries: [] }) });
    const { h } = storeHost(buf);
    const project = Object.assign(h, { additionalRoots: ['/other'], projectEnv: 'first', expandedDirs: {} });
    const pending = attach ? helpers.attachProjectFolder(project, '/extra') : helpers.detachProjectFolder(project, '/other');
    project.target = { ...project.target, root: '/new' };
    project.projectEnv = 'second';
    project.additionalRoots = ['/untouched'];
    reply.resolve({ env: 'old response' });
    await pending;
    assert.equal(project.projectEnv, 'second');
    assert.deepEqual([...project.additionalRoots], ['/untouched']);
  }
});

test('an old reveal stops before loading subdirectories or expanding folders in the new project', async () => {
  const gate = deferred<void>();
  const { buf, helpers } = modules({});
  const { h } = storeHost(buf);
  const loaded: string[] = [];
  const project = Object.assign(h, { expandedDirs: {}, treeRevealRequest: null, loadTree: (p: string) => { loaded.push(p); return gate.promise; } });
  const reveal = helpers.revealPathInTree(project, '/repo/src/lib/a.ts', 1);
  project.target = { ...project.target, root: '/new' };
  gate.resolve();
  await reveal;
  assert.deepEqual(loaded, ['/repo/src']);
  assert.equal(project.treeRevealRequest, null);
});

test('a created template stays in its project if the target changes while refreshing the tree', async () => {
  const path = '/repo/a.go';
  const { buf, helpers } = modules({ post: async () => ({ path }), put: async () => ({}) });
  const { h } = storeHost(buf);
  const project = Object.assign(h, { loadTree: async () => { h.target = { ...h.target, root: '/new' }; }, expandedDirs: {} });
  assert.equal(await helpers.createTemplatedFile(project, path, () => { throw new Error('expected template'); }), true);
  assert.equal(h.tabs.length, 0);
});

test('the cap does not evict a newly focused tab while its autosave finishes', async () => {
  const { buf, prefs } = modules({});
  prefs.autoSave = true;
  const { h, perf } = storeHost(buf);
  h.tabs = Array.from({ length: 16 }, (_, i) => ({ path: '/repo/' + i, savedContent: '', content: i ? '' : 'changed', lastAccessedAt: i }));
  h.activePath = '/repo/15';
  Object.assign(h, { saveFile: async (path: string) => { h.activePath = path; h.tabs[0].content = ''; return true; } });
  const evicted = await buf.enforceTabCap(h, perf, 15);
  assert.deepEqual([...evicted], ['/repo/1']);
  assert.equal(h.tabs.some(t => t.path === h.activePath), true);
});

test('Local History retains a one-character edit between sampled offsets in a long file', () => {
  const history: string[] = [];
  const { buf, prefs } = modules({ bg: { post: async (_url: string, body: { content: string }) => { history.push(body.content); } } });
  prefs.localHistoryEnabled = true;
  const { h, perf } = storeHost(buf);
  const text = 'a'.repeat(8192);
  const changed = 'ab' + text.slice(2);
  perf.pushHistorySnapshot(h, '/repo/a.ts', text);
  perf.pushHistorySnapshot(h, '/repo/a.ts', changed);
  perf.pushHistorySnapshot(h, '/repo/a.ts', changed);
  assert.equal(history.length, 2);
  assert.equal(history[1], changed);
});

test('agent edits on an in-flight file read wait for the real text before applying the range', async () => {
  const get = deferred<ReturnType<typeof fileResp>>();
  const { buf } = modules({ get: () => get.promise });
  const { h, perf } = storeHost(buf);
  const path = '/repo/a.ts';
  Object.assign(h, { updateBuffer: (p: string, value: string) => perf.recordEdit(h, p, value) });
  const opening = h.openFile(path);
  await flush();
  const editing = buf.performAgentEdit(h, perf, () => null, path, 'X', { from: 1, to: 2 });
  await flush();
  get.resolve(fileResp('abc'));
  await opening;
  assert.equal(await editing, true);
  assert.equal(perf.getBuffer(h, path), 'aXc');
});

test('a replacement tab never receives an agent edit that awaited the previous tab', async () => {
  const { buf } = modules({ get: async () => fileResp('abc') });
  const { h, perf } = storeHost(buf);
  const path = '/repo/a.ts';
  Object.assign(h, { updateBuffer: (p: string, value: string) => perf.recordEdit(h, p, value) });
  await h.openFile(path);
  const editing = buf.performAgentEdit(h, perf, () => null, path, 'new');
  h.tabs = [{ ...h.tabs[0] }];
  assert.equal(await editing, false);
  assert.equal(perf.getBuffer(h, path), 'abc');
});

test('identical project roots have independent local and per-connection SSH strips', async () => {
  const { buf, helpers } = modules({ get: async () => fileResp('ok') });
  buf.saveWorkspaceOpenTabs(strip(['/repo/local.ts']));
  for (const id of ['one', 'two']) {
    buf.saveWorkspaceOpenTabs({ ...strip([`/repo/${id}.ts`]), target: { kind: 'ssh', root: '/repo', connection_id: id } });
  }
  for (const id of ['one', 'two', 'local']) {
    const { h } = storeHost(buf);
    if (id !== 'local') Object.assign(h.target, { kind: 'ssh', connection_id: id });
    await helpers.restoreWorkspaceTabsOrInitial(h);
    assert.equal(h.tabs[0].path, `/repo/${id}.ts`);
  }
});

test('only the newest jump to a loading tab runs when the read settles', async () => {
  const slow = deferred<ReturnType<typeof fileResp>>();
  const { buf } = modules({ get: () => slow.promise });
  const { h } = storeHost(buf);
  const jumps: number[] = [];
  Object.assign(h, { jumpTo: (_p: string, line: number) => jumps.push(line) });
  const first = h.openFile('/repo/a.ts', { line: 4 });
  await Promise.resolve();
  const second = h.openFile('/repo/a.ts', { line: 9 });
  slow.resolve(fileResp('line\n'.repeat(10)));
  await Promise.all([first, second]);
  assert.deepEqual(jumps, [9]);
});

test('agent edits leave a pending crash recovery and its original draft untouched', async () => {
  const { buf, draftCalls } = modules({ get: async () => fileResp('disk') },
    { '/repo/a.ts': { savedContent: 'old', draftContent: 'mine' } });
  const { h, perf } = storeHost(buf);
  await h.openFile('/repo/a.ts');
  const ok = await buf.performAgentEdit(h, perf, () => ({ applyAgentEdit: () => true }), '/repo/a.ts', 'agent');
  assert.equal(ok, false);
  assert.deepEqual(draftCalls, []);
});

test('a pending autosave flush never saves a replacement tab under the same path', async () => {
  const { buf, prefs } = modules({ get: async () => fileResp('old') });
  const { h, perf } = storeHost(buf);
  for (const path of ['/repo/a.ts', '/repo/b.ts']) {
    await h.openFile(path);
    perf.recordEdit(h, path, 'mine');
  }
  prefs.autoSave = true;
  const saved: string[] = [];
  Object.assign(h, { saveFile: async (p: string) => {
    saved.push(p);
    h.tabs = [{ ...h.tabs[1], content: 'another draft' }];
    return true;
  } });
  await perf.flushDirtyAutoSave(h);
  assert.deepEqual(saved, ['/repo/a.ts']);
});

test('SSH draft persistence, rename and save stay on their connection for matching disk content', async () => {
  const { buf, projects } = modules({ get: async () => fileResp('disk'), post: async () => ({ ok: true }), put: async () => ({ sha256: 'changed' }) }, {}, 20, true);
  const file = '/repo/file.ts';
  const open = async (connection: string, path = file) => {
    const { h, perf } = storeHost(buf);
    if (connection) Object.assign(h.target, { kind: 'ssh', connection_id: connection });
    Object.assign(h, { loadTree: async () => {}, expandedDirs: {}, targetPayload: h.target });
    await h.openFile(path);
    return { h, perf };
  };
  const a = await open('A');
  a.perf.recordEdit(a.h, file, 'mine');
  a.perf.flush(a.h, file);
  for (const id of ['B', '']) {
    const b = await open(id);
    assert.equal(b.h.tabs[0].content, 'disk');
    b.perf.flushAndSnapshotAll(b.h);
  }
  const { h, perf } = await open('A');
  assert.equal(h.tabs[0].content, 'mine');
  const dest = '/repo/moved.ts';
  await projects.performMutateFs(h, (p: string) => perf.flush(h, p), (ps: string[]) => perf.evictPaths(h, ps, false),
    (p: string) => { h.activePath = p; }, 'rename', file, dest);
  assert.equal((await open('A')).h.tabs[0].content, 'disk');
  assert.equal((await open('A', dest)).h.tabs[0].content, 'mine');
  assert.equal((await open('', dest)).h.tabs[0].content, 'disk');
  assert.equal(await buf.performSaveFile(h, perf, dest), true);
  assert.equal((await open('A', dest)).h.tabs[0].content, 'disk');
});
