import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function store(chrome: { zoomedPaneId?: string | null } = {}) {
  return loadSource(new URL('../src/modules/threads/threadsStore.svelte.ts', import.meta.url), {
    '../../lib/win': { winKey: (key: string) => key },
    '../../lib/api/client': { api: {} }, '../../lib/live': { onLive: () => () => {} },
    '../../lib/plural': { plural: () => '' }, '../../lib/router.svelte': { router: {} },
    '../../lib/stores/openfile.svelte': { openFile: {} }, '../../lib/stores/workspace.svelte': { ws: { clearNeedsYou() {}, unread: {} } },
    '../../lib/toast.svelte': { toasts: {} }, '../../lib/toastError': { toastError: () => {} },
    './projectFolder': { needsProject: (p?: string | null) => p === '/otto/tree', projectFolder: async () => '/code/api' },
    './threadsChrome.svelte': { threadsChrome: Object.assign(chrome, { addSurface: () => {} }) }, './threadUndo': { offerUndo: () => {} }, './threadMeta.svelte': { threadMeta: { markSeen: () => {} } },
    './worktreeProjects.svelte': { worktreeProjects: { root: (c: string | null | undefined) => (c ?? '').trim().replace(/\/+$/, ''), of: () => null } },
  }).threads;
}

test('a new thread from an Otto folder opens in its repository', async () => {
  const threads = store();
  threads.startNewThread({ workspaceId: 'w', cwd: '/otto/tree', draft: 'x' });
  assert.equal(threads.newDraftMode, false);
  await new Promise((r) => setImmediate(r));
  assert.deepEqual([threads.newDraftMode, threads.draftCwd, threads.draftWorkspaceId, threads.draftText], [true, '/code/api', 'w', 'x']);
  threads.startNewThread({ cwd: '/code/web' });
  assert.equal(threads.draftCwd, '/code/web');
});

test('compact inspector starts closed while preserving the desktop preference', () => {
  const threads = store();
  threads.inspectorOpen = true;
  threads.setInspectorCompact(true);
  assert.equal(threads.inspectorVisible, false);
  assert.equal(threads.inspectorOpen, true);
  // Explicit commands still open it when desktop has the same tab open.
  threads.setInspectorTab('files');
  assert.equal(threads.inspectorVisible, true);
  threads.toggleInspector('files');
  assert.equal(threads.inspectorVisible, false);
  assert.equal(threads.inspectorOpen, true);
  threads.setInspectorCompact(false);
  assert.equal(threads.inspectorVisible, true);
});

test('an active document stays open through rotation and a closed one stays closed', () => {
  const threads = store();
  threads.openFileTab('work', '/a.ts');
  threads.setInspectorCompact(true, true);
  assert.equal(threads.inspectorVisible, true);
  threads.setInspectorCompact(false, true);
  assert.equal(threads.inspectorVisible, true);
  threads.setInspectorOpen(false);
  threads.setInspectorCompact(true, true);
  assert.equal(threads.inspectorVisible, false);
});

test('file links and side-chat requests open the mobile overlay without persisting it', () => {
  const threads = store();
  threads.setInspectorCompact(true);
  threads.openFileTab('ws', '/tmp/file.ts', { line: 7 });
  assert.equal(threads.inspectorVisible, true);
  assert.equal(threads.inspectorOpen, false);
  assert.equal(threads.inspectorTab, 'files');
  threads.setInspectorOpen(false);
  threads.openSideChat('A', 'what changed?');
  assert.equal(threads.inspectorVisible, true);
  assert.equal(threads.inspectorTab, 'side');
  assert.equal(threads.sideAsk.mainId, 'A');
  threads.setInspectorCompact(false);
  assert.equal(threads.inspectorVisible, false);
});

test('a thread link has one owner, carries its location and never opens a second panel', () => {
  const shells: string[] = [];
  const { openFile } = loadSource(new URL('../src/lib/stores/openfile.svelte.ts', import.meta.url), {
    './ui.svelte': { ui: { openRight: (tab: string) => shells.push(tab) } },
  });
  const threads = store();
  const release = openFile.claim((req: unknown) => threads.consumeOpenFileRequest('work', req));
  openFile.open('/tmp/out.html', 7, 4);
  assert.deepEqual(shells, []);
  assert.equal(openFile.request, null);
  const file = threads.fileState('work').tabs[0];
  assert.equal(file.path, '/tmp/out.html');
  assert.equal(file.line, 7);
  assert.equal(file.col, 4);
  openFile.openDir('/tmp/docs');
  assert.equal(threads.browseRequest.path, '/tmp/docs');
  assert.deepEqual(shells, []);
  release();
  openFile.open('/tmp/next');
  assert.deepEqual(shells, ['files']);
  assert.equal(openFile.request.path, '/tmp/next');
  const first = openFile.request.n;
  assert.equal(openFile.take().n, first);
  assert.equal(openFile.take(), null, 'a remounted tree does not replay the previous link');
  openFile.openDir('/var');
  assert.ok(openFile.request.n > first);
  assert.equal(openFile.request.dir, true);
});

test('a preview never replaces a linked file or leaks to a different thread, project or daemon', () => {
  const threads = store();
  const { threadFileKey } = loadSource(new URL('../src/modules/threads/threadsStoreTypes.ts', import.meta.url), {});
  const key = threadFileKey('https://otto.test', 'work', 'chat');
  threads.consumeOpenFileRequest(key, { path: '/a.ts', line: 91, col: 2, n: 1 });
  threads.openFileTab(key, '/b.ts');
  threads.openFileTab(key, '/c.ts');
  assert.equal(threads.fileState(key).tabs.length, 2);
  assert.equal(threads.fileState(key).tabs[0].path, '/a.ts');
  threads.closeFileTab(key, '/c.ts');
  assert.equal(threads.fileState(key).activeFilePath, '/a.ts');
  assert.equal(threads.fileState(key).tabs[0].line, 91);
  const current = threads.fileState(key).tabs[0];
  threads.consumeOpenFileRequest(key, { path: '/a.ts', n: 2 });
  assert.equal(threads.fileState(key).tabs[0], current, 'a plain link reuses the existing reader and scroll state');
  assert.equal(current.line, 91);
  assert.equal(current.col, 2);
  threads.consumeOpenFileRequest(key, { path: '/a.ts', line: 12, n: 3 });
  assert.notEqual(threads.fileState(key).tabs[0], current);
  assert.equal(threads.fileState(key).tabs[0].line, 12);
  assert.equal(threads.fileState(key).tabs[0].col, undefined);
  for (const other of [
    threadFileKey('https://otto.test', 'work', 'other'),
    threadFileKey('https://otto.test', 'different', 'chat'),
    threadFileKey('https://other.test', 'work', 'chat'),
  ]) assert.equal(threads.fileState(other).tabs.length, 0);
});

test('Wrap persists the visible reader selection and respects the existing Git setting', () => {
  let value: string | null = null;
  const make = () => loadSource(new URL('../src/lib/stores/codeWrap.svelte.ts', import.meta.url), {
    '../storage': { lsGet: () => value, lsSet: (key: string, val: string) => { assert.equal(key, 'otto_diff_wrap'); value = val; } },
  }).codeWrap;
  assert.equal(make().preference, null);
  assert.equal(make().enabled, true);
  make().toggle();
  assert.equal(make().enabled, false);
  make().toggle(false);
  assert.equal(make().enabled, true);
});

test('only tabs with colliding names gain the shortest unique parent path', () => {
  const { fileTabLabels } = loadSource(new URL('../src/modules/threads/fileReading.ts', import.meta.url), {});
  const names = fileTabLabels(['/r/result/retry.md', '/r/b/archive/retry.md', '/r/c/archive/retry.md', '/r/notes.md'].map(path => ({ path })));
  assert.deepEqual([...names], ['result/retry.md', 'b/archive/retry.md', 'c/archive/retry.md', 'notes.md']);
});

test('explicit side-by-side actions leave zoom while ordinary pane navigation keeps it', () => {
  for (const action of ['beside', 'group', 'layout']) {
    const chrome = { zoomedPaneId: null as string | null };
    const threads = store(chrome);
    threads.openGroup(['A', 'B']);
    chrome.zoomedPaneId = 'A';
    threads.focusPane('B');
    assert.equal(chrome.zoomedPaneId, 'B');
    if (action === 'beside') threads.openBeside('C');
    if (action === 'group') threads.openGroup(['C', 'A']);
    if (action === 'layout') threads.setLayout('grid', ['C']);
    assert.equal(chrome.zoomedPaneId, null, action);
    assert.ok(threads.paneIds.includes('C'));
  }
});
