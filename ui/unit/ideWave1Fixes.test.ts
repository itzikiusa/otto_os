import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

class ApiError extends Error {
  status: number;
  constructor(status: number, message = `HTTP ${status}`) {
    super(message);
    this.status = status;
  }
}

const srcUrl = (rel: string) => new URL(`../${rel}`, import.meta.url);

function loadCsvModel() {
  return loadSource(
    srcUrl('src/modules/ide/editor/ideCsvModel.ts'),
    {
      '../../../lib/components/cm-ide-csv': loadSource(
        srcUrl('src/lib/components/cm-ide-csv.ts'),
        {
          '@codemirror/view': {
            Decoration: { mark: () => ({}) },
            EditorView: class {
              static updateListener = { of: () => ({}) };
              static baseTheme = () => ({});
            },
            ViewPlugin: { fromClass: () => ({}) },
            hoverTooltip: () => ({}),
          },
          '@codemirror/state': {},
          './cm-ide-prefs.ts': {
            IDE_PREFS_EVENT: 'prefs',
            readIdePreferences: () => ({ csvDelimiter: 'auto', csvFirstRowHeader: true, csvRainbowColumns: true }),
          },
        },
      ),
    },
    {},
    { relative: true },
  );
}

test('ideCsvModel: sparse JSONL avoids dense column arrays and patchCellLocally mutates single span', () => {
  const csvMod = loadCsvModel() as {
    parseSparseTable: (c: string, o: { isJsonl: boolean; delimiter: string; firstRowHeader: boolean }) => {
      isJsonl: boolean; headers: string[]; rows: string[][]; jsonlRecords: unknown[];
    };
    tableRowCount: (t: unknown) => number;
    getTableCell: (t: unknown, r: number, c: number) => string;
    rowMatchesFilter: (t: unknown, r: number, q: string) => boolean;
    patchCellLocally: (t: unknown, c: string, r: number, col: number, v: string) => { nextContent: string };
  };

  const lines: string[] = [];
  for (let i = 0; i < 500; i++) {
    lines.push(JSON.stringify({ id: i, [`col_${i}`]: `v${i}` }));
  }
  const content = `${lines.join('\n')}\n`;
  const table = csvMod.parseSparseTable(content, { isJsonl: true, delimiter: ',', firstRowHeader: true });

  assert.equal(table.isJsonl, true);
  assert.equal(csvMod.tableRowCount(table), 500);
  // Sparse mode: rows array stays empty instead of allocating 500x501 dense strings
  assert.equal(table.rows.length, 0);
  assert.equal(table.jsonlRecords.length, 500);
  assert.equal(csvMod.getTableCell(table, 12, 0), '12');
  const col12Idx = table.headers.indexOf('col_12');
  assert.ok(col12Idx > 0);
  assert.equal(csvMod.getTableCell(table, 12, col12Idx), 'v12');
  assert.equal(csvMod.rowMatchesFilter(table, 12, 'v12'), true);
  assert.equal(csvMod.rowMatchesFilter(table, 12, 'v13'), false);

  const { nextContent } = csvMod.patchCellLocally(table, content, 12, col12Idx, 'patched_12');
  const nextLines = nextContent.trimEnd().split('\n');
  assert.equal(nextLines.length, 500);
  assert.equal(JSON.parse(nextLines[12]).col_12, 'patched_12');
  assert.equal(nextLines[11], lines[11]);
  assert.equal(nextLines[13], lines[13]);
});

test('ideCsvModel: CSV cell patching, structural undo/redo, and 4 MiB byte budget', () => {
  const csvMod = loadCsvModel() as {
    parseSparseTable: (c: string, o: { isJsonl: boolean; delimiter: string; firstRowHeader: boolean }) => unknown;
    makeUndoEntry: (e: Record<string, unknown>) => { bytes: number };
    patchCellLocally: (t: unknown, c: string, r: number, col: number, v: string) => { nextContent: string };
    applyGridUndoEntry: (t: unknown, c: string, e: unknown, dir: 'undo' | 'redo') => { nextContent: string; structural: boolean };
    estimateUndoEntryBytes: (e: unknown) => number;
    pushBoundedUndo: (s: Array<{ bytes: number }>, o: unknown[], e: { bytes: number }, maxE: number, maxB: number) => Array<{ bytes: number }>;
  };

  const content = 'a,b,c\n1,2,3\n4,5,6\n';
  const table = csvMod.parseSparseTable(content, { isJsonl: false, delimiter: ',', firstRowHeader: true });
  const cellEntry = csvMod.makeUndoEntry({ kind: 'cell', rowIdx: 0, colIdx: 1, prev: '2', next: '20' });
  const { nextContent } = csvMod.patchCellLocally(table, content, 0, 1, '20');
  assert.equal(nextContent, 'a,b,c\n1,20,3\n4,5,6\n');

  const undone = csvMod.applyGridUndoEntry(table, nextContent, cellEntry, 'undo');
  assert.equal(undone.structural, false);
  assert.equal(undone.nextContent, content);

  let stack: Array<{ bytes: number }> = [];
  const bigStr = 'x'.repeat(600_000);
  for (let i = 0; i < 6; i++) {
    const e = csvMod.makeUndoEntry({ kind: 'cell', rowIdx: 0, colIdx: 0, prev: bigStr, next: String(i) });
    assert.ok(csvMod.estimateUndoEntryBytes(e) > 1_000_000);
    stack = csvMod.pushBoundedUndo(stack, [], e, 24, 3_000_000);
  }
  const totalBytes = stack.reduce((acc, e) => acc + e.bytes, 0);
  assert.ok(totalBytes <= 3_000_000);
  assert.ok(stack.length >= 1 && stack.length <= 2);
});

test('ideNotebookModel & ideNotebookWindow: stream deltas append O(1) and large notebooks window with pinned cells', () => {
  const nbMod = loadSource(srcUrl('src/modules/ide/editor/ideNotebookModel.ts'), {}, {}, { relative: true }) as {
    applyNotebookStreamOutput: (outputs: unknown[], ev: Record<string, unknown>) => unknown[];
  };
  const winMod = loadSource(srcUrl('src/modules/ide/editor/ideNotebookWindow.ts'), {}, {}, { relative: true }) as {
    computeNotebookWindow: (ids: string[], h: Map<string, number>, top: number, vp: number, pinned: string[]) => {
      windowed: boolean; topPadPx: number; bottomPadPx: number; mountedIndices: number[];
    };
  };

  let outputs = nbMod.applyNotebookStreamOutput([], {
    kind: 'output_delta',
    index: 0,
    name: 'stdout',
    delta: 'line 1\n',
  });
  outputs = nbMod.applyNotebookStreamOutput(outputs, {
    kind: 'output_delta',
    index: 0,
    name: 'stdout',
    delta: 'line 2\n',
  });
  outputs = nbMod.applyNotebookStreamOutput(outputs, {
    kind: 'output_append',
    index: 0,
    name: 'stdout',
    delta: 'line 3\n',
  });
  assert.equal(outputs.length, 1);
  assert.equal((outputs[0] as { text?: string }).text, 'line 1\nline 2\nline 3\n');
  const snapReplaced = nbMod.applyNotebookStreamOutput(outputs, {
    kind: 'output_snapshot',
    outputs: [{ output_type: 'stream', name: 'stdout', text: 'snapshot\n' }],
  });
  assert.equal((snapReplaced[0] as { text?: string }).text, 'snapshot\n');

  const ids = Array.from({ length: 60 }, (_, i) => `c-${i}`);
  const heights = new Map(ids.map((id) => [id, 200]));
  const win = winMod.computeNotebookWindow(ids, heights, 4000, 600, ['c-2', 'c-55']);
  assert.equal(win.windowed, true);
  assert.ok(win.topPadPx > 0);
  assert.ok(win.bottomPadPx > 0);
  assert.ok(win.mountedIndices.includes(2), 'focused/pinned early cell stays mounted');
  assert.ok(win.mountedIndices.includes(55), 'running/pinned late cell stays mounted');
  assert.ok(!win.mountedIndices.includes(10), 'distant middle cell stays unmounted');
});

test('ideGutterHunks: preflight skips line split above 25k lines and unifiedDiff computes lazily', () => {
  const gutterMod = loadSource(srcUrl('src/modules/ide/git/ideGutterHunks.ts'), {
    '../../../lib/lineDiff.ts': loadSource(srcUrl('src/lib/lineDiff.ts'), {}, {}),
    '../../../lib/plural.ts': { plural: (n: number, s: string) => `${n} ${s}${n === 1 ? '' : 's'}` },
  }) as {
    extractGutterHunks: (base: string, live: string, path?: string) => Array<{ unifiedDiff: string }>;
  };
  const huge = `${'x\n'.repeat(25_001)}`;
  assert.equal(gutterMod.extractGutterHunks(huge, huge, 'big.txt').length, 0);

  const hunks = gutterMod.extractGutterHunks('a\nb\nc\n', 'a\nx\nc\n', 'app.ts');
  assert.equal(hunks.length, 1);
  assert.equal(typeof hunks[0].unifiedDiff, 'string');
  assert.ok(hunks[0].unifiedDiff.includes('-b'));
  assert.ok(hunks[0].unifiedDiff.includes('+x'));
});

test('ideProjectHelpers: createTemplatedFile sends exclusive create_file before write and askDiscardDirty retries failed save', async () => {
  const calls: Array<{ method: string; url: string; body?: unknown }> = [];
  const confirms: string[] = [];
  let fileCreateConflict = true;
  let saveAttempts = 0;

  const mod = loadSource(
    srcUrl('src/modules/ide/shell/ideProjectHelpers.ts'),
    {
      '../../../lib/api/client': {
        api: {
          get: async () => ({ content: '', sha256: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855' }),
          post: async (url: string, body: unknown) => {
            calls.push({ method: 'POST', url, body });
            if (url === '/ide/fs/mutate' && fileCreateConflict) {
              throw new ApiError(409, 'File already exists');
            }
            return { ok: true, path: '/repo/New.ts' };
          },
          put: async (url: string, body: unknown) => {
            calls.push({ method: 'PUT', url, body });
            return { ok: true };
          },
        },
      },
      '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({}) },
      '../../../lib/confirm.svelte': {
        confirmer: {
          choose: async (msg: string) => {
            confirms.push(msg);
            return { value: confirms.length === 1 ? 'save' : 'discard' };
          },
          ask: async () => true,
        },
      },
      '../../../lib/ideProjectsModel': { loadNamedIdeProjectsLocal: () => [], saveNamedIdeProjectsLocal: () => {} },
      '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { setActive: () => {} } },
      '../../../lib/storage': { lsGet: () => null, lsRemove: () => {}, lsSet: () => {} },
      '../../../lib/toast.svelte': { toasts: { error: () => {}, success: () => {}, info: () => {}, warn: () => {} } },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
      '../../../lib/toastError': { toastError: () => {} },
      '../store/ideTreeDirErrors.svelte': { ideTreeDirErrors: { clear: () => {}, set: () => {} } },
      '../store/ideTypes': {
        buildNewFileTemplate: () => 'export const x = 1;\n',
        ideBasename: (p: string) => p.split('/').pop() ?? p,
        ideTargetKey: () => 'local:/repo',
      },
      './ideTabRestore': {},
    },
  ) as {
    createTemplatedFile: (
      host: Record<string, unknown>,
      fullPath: string,
      fallbackMutate: (op: 'create_file', p: string) => Promise<boolean>,
    ) => Promise<boolean>;
    performCloseAllTabs: (
      host: { tabs: Array<{ path: string; name: string; content: string; savedContent: string; readOnly?: boolean }>; hasClosedAllTabs: boolean; activePath: string | null; closeSplit(): void },
      bufPerf: { flushAll(h: unknown): void; isTabDirty(t: { content: string; savedContent: string }): boolean },
      evict: (paths: string[]) => void,
      saveTab?: (p: string) => Promise<boolean>,
    ) => Promise<void>;
  };

  const helperHost = {
    target: { kind: 'local', root: '/repo' },
    targetPayload: { kind: 'local', root: '/repo' },
    targetQuery: (extra: Record<string, string> = {}) => new URLSearchParams(extra).toString(),
    projectRoots: [{ path: '/repo', name: 'repo', isPrimary: true }],
    treeRootEntries: [],
    childrenByDir: {},
    loadTree: async () => {},
    openFile: async () => {},
  };

  // Conflict: create_file fails -> returns false and NEVER issues PUT overwrite!
  const blocked = await mod.createTemplatedFile(helperHost, '/repo/New.ts', async () => true);
  assert.equal(blocked, false);
  assert.equal(calls.filter((c) => c.method === 'PUT').length, 0);

  // Success: exclusive create_file then PUT template with expected_sha256
  fileCreateConflict = false;
  const created = await mod.createTemplatedFile(helperHost, '/repo/New.ts', async () => true);
  assert.equal(created, true);
  assert.equal(calls[1]?.url, '/ide/fs/mutate');
  assert.equal(calls[2]?.url, '/ide/fs/file');
  assert.equal(
    (calls[2]?.body as { expected_sha256?: string }).expected_sha256,
    'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
  );

  // performCloseAllTabs loops with failed file name summary instead of aborting silently
  const tabs = [
    { path: '/repo/a.ts', name: 'a.ts', content: 'dirty-a', savedContent: 'a' },
    { path: '/repo/b.ts', name: 'b.ts', content: 'dirty-b', savedContent: 'b' },
  ];
  const closeHost = { tabs, hasClosedAllTabs: false, activePath: '/repo/a.ts', closeSplit: () => {} };
  await mod.performCloseAllTabs(
    closeHost,
    { flushAll: () => {}, isTabDirty: (t) => t.content !== t.savedContent },
    () => {},
    async (p) => {
      saveAttempts += 1;
      if (p === '/repo/b.ts') {
        tabs[1].savedContent = tabs[1].content;
        return true;
      }
      return false;
    },
  );
  assert.equal(saveAttempts, 2);
  assert.equal(confirms.length, 2);
  assert.ok(confirms[1].includes('a.ts'));
  assert.equal(closeHost.tabs.length, 0);
});

for (const merge of [false, true]) test(`ideBufferPerf: crash recovery preserves draft on SHA change, split establishes primary, and 409 compare retries (${merge ? 'merge' : 'fallback'})`, async () => {
  const drafts = new Map<string, { path: string; savedSha: string; savedContent: string; draftContent: string; savedAt: number }>();
  drafts.set('/repo/main.ts', {
    path: '/repo/main.ts',
    savedSha: 'old-sha',
    savedContent: 'const x = 1;\n',
    draftContent: 'const x = 42; // unsaved crash draft\n',
    savedAt: Date.now(),
  });
  let filePutCount = 0;
  const diskTypes = loadSource(srcUrl('src/modules/ide/store/ideTypes.ts'), {
    '../../../lib/components/langForPath': {},
    '../../../lib/api/client': {},
  });
  let compareReads = 0;
  let chooserCalls = 0;

  // Exercise the save fallback as before, plus the real conflict module when available.
  function loadBuffer(imports: Record<string, unknown>, globals: Record<string, unknown>) {
    const save = loadSource(srcUrl('src/modules/ide/store/ideBufferSave.ts'), imports, globals, { relative: merge });
    return loadSource(srcUrl('src/modules/ide/store/ideBufferPerf.ts'), { ...imports, './ideBufferSave': save }, globals);
  }
  const mod = loadBuffer(
    {
      svelte: { tick: async () => {} },
      '../../../lib/api/client': {
        ApiError,
        api: {
          get: async (url: string) => {
            if (url.includes('/ide/fs/file')) {
              compareReads += 1;
              // After the opening read, fail the merge preflight (if any) and Compare itself.
              if (compareReads === 2 || (merge && compareReads === 3)) throw new ApiError(500, 'Disk read hiccup');
              return {
                path: '/repo/main.ts',
                content: 'const x = 99; // disk updated\n',
                sha256: 'new-disk-sha',
                encoding: 'utf8',
                size: 30,
                mtime_unix: 100,
              };
            }
            return {};
          },
          put: async (_url: string, body: { content: string }) => {
            assert.equal(body.content, 'const x = 100;\n');
            filePutCount += 1;
            if (filePutCount === 1) throw new ApiError(409, 'Conflict');
            return { sha256: 'saved-sha', size: 40, mtime_unix: 101 };
          },
        },
      },
      '../../../lib/components/cm-ide-drafts': {
        readIdeUndoDraft: (p: string) => drafts.get(p) ?? null,
        removeIdeUndoDraft: (p: string) => drafts.delete(p),
        writeIdeUndoDraftImmediate: () => {},
      },
      '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({ previewTabEnabled: true }) },
      '../../../lib/confirm.svelte': {
        confirmer: {
          choose: async () => {
            chooserCalls += 1;
            return { value: chooserCalls === 1 ? 'compare' : 'overwrite' };
          },
        },
      },
      '../../../lib/fileUri': { normalizeMacPrivatePath: (p: string) => p },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
      '../../../lib/toast.svelte': { toasts: { error: () => {}, success: () => {}, info: () => {}, warn: () => {} } },
      '../../../lib/toastError': { toastError: () => {} },
      '../shell/ideProjectHelpers': {
        findContainingRoot: () => ({ path: '/repo', name: 'repo', isPrimary: true }),
        isPathExternal: () => false,
      },
      './ideTypes': {
        detectIdeLanguage: () => 'typescript',
        detectTextEol: diskTypes.detectTextEol,
        diskEolsOf: diskTypes.diskEolsOf,
        ideBasename: (p: string) => p.split('/').pop() ?? p,
        ideTabLanguage: () => 'typescript',
        isReadOnlySdkOrCachePath: () => false,
        normalizeEditorLf: diskTypes.normalizeEditorLf,
        serializeTabDiskContent: diskTypes.serializeTabDiskContent,
        sha256HexOfText: async () => 'disk-sha',
      },
    },
    {
      window: { dispatchEvent: () => true },
      CustomEvent: class {
        type: string;
        detail: unknown;
        constructor(type: string, init?: { detail?: unknown }) { this.type = type; this.detail = init?.detail; }
      },
    },
  ) as {
    IdeBufferPerfController: new () => Record<string, unknown>;
    performOpenFile: (host: Record<string, unknown>, perf: Record<string, unknown>, isNav: boolean, path: string, opts?: Record<string, unknown>) => Promise<void>;
    performSaveFile: (host: Record<string, unknown>, perf: Record<string, unknown>, path?: string, forceOverwrite?: boolean, opts?: Record<string, unknown>) => Promise<boolean>;
  };

  const perf = new mod.IdeBufferPerfController();
  const host = {
    target: { kind: 'local', root: '/repo' },
    projectRoots: [{ path: '/repo', name: 'repo', isPrimary: true }],
    tabs: [] as Array<Record<string, unknown>>,
    hasClosedAllTabs: false,
    activePath: null as string | null,
    splitPath: null as string | null,
    splitActive: false,
    splitDirection: null as 'right' | 'down' | null,
    recentPaths: [] as string[],
    sharedBuffers: {},
    gutterByPath: {},
    symbolsByPath: {},
    symbolsLoading: false,
    problems: [],
    canEditCollab: true,
    collabIsGuest: false,
    cursorInfo: { line: 1, col: 1, cursors: 1, selections: [] },
    diagnosticsByPath: {},
    resolvePath: (p: string) => p,
    targetQuery: (extra: Record<string, string> = {}) => new URLSearchParams(extra).toString(),
    targetPayload: { kind: 'local', root: '/repo', project_folders: ['/repo'] },
    openInSplit: (p: string, dir: 'right' | 'down') => {
      if (!host.activePath) {
        host.activePath = p;
        return;
      }
      host.splitPath = p;
      host.splitDirection = dir;
    },
    jumpTo: () => {},
    pushNavLocation: () => {},
    markTabCleanLocal: () => {},
    persistOpenTabsNow: () => {},
    touchTabOrder: () => {},
    scheduleGutter: () => {},
    scheduleFileIntel: () => {},
    scheduleOutline: () => {},
    ensureDiagnosticsForPath: async () => {},
    openFile: async () => {},
    closeSplit: () => {},
    saveFile: async () => false,
    updateBuffer: () => {},
    sendCollabEdit: async () => true,
    loadGutter: async () => {},
    loadSymbols: async () => {},
    compareWithContent: async () => {},
  };

  await mod.performOpenFile(host, perf, false, '/repo/main.ts', { split: true });
  const tab = host.tabs.find((t) => t.path === '/repo/main.ts') as {
    content: string;
    dirty: boolean;
    crashRecovery?: { draftContent: string; diskSha: string } | null;
  };
  assert.ok(tab);
  assert.equal(host.activePath, '/repo/main.ts');
  assert.equal(host.splitPath, null);
  assert.equal(tab.content, 'const x = 99; // disk updated\n');
  assert.ok(tab.crashRecovery, 'crashRecovery metadata attached instead of overwriting draft');
  assert.equal(tab.crashRecovery?.draftContent, 'const x = 42; // unsaved crash draft\n');
  assert.ok(drafts.has('/repo/main.ts'), 'draft stays preserved until user restores or discards');

  (tab as Record<string, unknown>).dirty = true;
  (tab as Record<string, unknown>).content = 'const x = 100;\n';
  (tab as Record<string, unknown>).sha256 = 'stale';
  const saved = await mod.performSaveFile(host, perf, '/repo/main.ts', false, {});
  assert.equal(compareReads, merge ? 3 : 2);
  assert.equal(chooserCalls, 2);
  assert.equal(filePutCount, 2);
  assert.equal(drafts.get('/repo/main.ts')?.draftContent, 'const x = 42; // unsaved crash draft\n');
  assert.equal(saved, true);
});

test('ideComparisonLoader: writeCurrentAndSyncIde rejects stale baseline drift and triggers onStale', async () => {
  let putCalls = 0;
  let staleCalled = 0;
  const openTab = {
    path: '/repo/foo.ts',
    name: 'foo.ts',
    savedContent: 'disk-v2',
    sha256: 'sha-v2',
    lineEnding: 'lf',
    eolPolicy: { dominant: 'lf', mixed: false, lineEols: [], endsWithNewline: true, eol: '\n' },
  };
  const mod = loadSource(
    srcUrl('src/modules/ide/history/ideComparisonLoader.ts'),
    {
      '../../../lib/api/client': {
        ApiError,
        api: { put: async () => { putCalls += 1; return { sha256: 'x' }; } },
      },
      '../../../lib/api/git': { gitApi: {} },
      '../../../lib/components/cm-ide-history': { getLatestClipboardForCompare: () => null },
      '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({}) },
      '../../../lib/confirm.svelte': { confirmer: { ask: async () => true } },
      '../../../lib/toast.svelte': { toasts: { error: () => {}, info: () => {}, warn: () => {}, success: () => {} } },
      '../../../lib/toastError': { toastError: () => {} },
      '../git/ideGitController.svelte': { ideGit: {} },
      '../ideStore.svelte': {
        ideBasename: (p: string) => p.split('/').pop() ?? p,
        ide: {
          resolvePath: (p: string) => p,
          tabs: [openTab],
          getBuffer: () => 'disk-v2',
          applyAgentEdit: async () => true,
          saveFile: async () => true,
        },
      },
      '../store/ideTypes': {
        detectTextEol: () => 'lf',
        diskEolsOf: (s: string) => s,
        normalizeEditorLf: (s: string) => s,
        serializeTabDiskContent: (s: string) => s,
        sha256HexOfText: async () => 'sha-v2',
      },
    },
  ) as {
    writeCurrentAndSyncIde: (
      absPath: string,
      nextContent: string,
      wasMissing?: boolean,
      diskBaseline?: string | null,
      sourceTruncated?: boolean,
      opts?: { expectedCurrent?: string | null; onStale?: () => void },
    ) => Promise<string | null>;
  };

  const out = await mod.writeCurrentAndSyncIde('/repo/foo.ts', 'reverted-text', false, 'disk-v1', false, {
    expectedCurrent: 'disk-v1',
    onStale: () => { staleCalled += 1; },
  });
  assert.equal(out, null);
  assert.equal(staleCalled, 1);
  assert.equal(putCalls, 0);
});

test('ideDiskChange: probeMetaBatch skips full file download when metadata matches baseline', async () => {
  const fileGets: string[] = [];
  let diskBSha = 'sha-b1';
  const mod = loadSource(
    srcUrl('src/modules/ide/store/ideDiskChange.svelte.ts'),
    {
      '../../../lib/api/client': {
        api: {
          bg: {
            get: async (url: string) => {
              if (url.startsWith('/ide/fs/tree')) {
                return {
                  entries: [
                    { path: '/repo/clean.ts', kind: 'file', size: 100, mtime: 10 },
                    { path: '/repo/changed.ts', kind: 'file', size: diskBSha === 'sha-b1' ? 110 : 120, mtime: diskBSha === 'sha-b1' ? 9 : 11 },
                  ],
                };
              }
              fileGets.push(url);
              if (url.includes('clean.ts')) {
                return { path: '/repo/clean.ts', content: 'a', sha256: 'sha-a', size: 100 };
              }
              return { path: '/repo/changed.ts', content: diskBSha === 'sha-b1' ? 'b' : 'updated\n', sha256: diskBSha, size: diskBSha === 'sha-b1' ? 110 : 120 };
            },
          },
        },
      },
      '../../../lib/poll': { pollWhileVisible: () => ({ stop: () => {} }) },
      '../shell/ideProjectHelpers': { findContainingRoot: () => null },
      './ideTypes': {
        detectTextEol: () => 'lf',
        diskEolsOf: (s: string) => s,
        normalizeEditorLf: (s: string) => s,
      },
    },
  ) as {
    IdeDiskChangeWatch: new () => {
      check: (host: Record<string, unknown>, conflicts: Set<string> | null) => Promise<void>;
    };
  };

  const tabs = [
    { path: '/repo/clean.ts', dirty: true, sha256: 'sha-a', size: 100, savedContent: 'a', content: 'a1' },
    { path: '/repo/changed.ts', dirty: true, sha256: 'sha-b1', size: 110, savedContent: 'b', content: 'b1' },
  ];
  const host = {
    tabs,
    target: { kind: 'local', root: '/repo' },
    projectRoots: [],
    collabIsGuest: false,
    getBuffer: (p: string) => tabs.find((t) => t.path === p)?.content ?? '',
    targetQuery: (extra: Record<string, string | boolean>) => new URLSearchParams(Object.entries(extra).map(([k, v]) => [k, String(v)])).toString(),
  };

  const watcher = new mod.IdeDiskChangeWatch();
  const conflicts = new Set<string>();
  await watcher.check(host, conflicts);
  assert.equal(fileGets.length, 2);

  fileGets.length = 0;
  diskBSha = 'sha-b2';
  await watcher.check(host, conflicts);
  assert.equal(fileGets.length, 1);
  assert.ok(fileGets[0].includes('changed.ts'));
  assert.ok(!fileGets[0].includes('clean.ts'));
});

test('ideDebugSnapshotSync: refreshWatchValues deduplicates repeated paused snapshots and mergeRunStreamEvent appends deltas', async () => {
  let evalCalls = 0;
  const mod = loadSource(
    srcUrl('src/modules/ide/store/ideDebugSnapshotSync.ts'),
    {
      '../../../lib/api/client': {
        api: {
          bg: {
            post: async () => {
              evalCalls += 1;
              return { result: '42', var_type: 'int' };
            },
          },
        },
      },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)) },
      '../shell/ideProjectHelpers': { canonicalizeLocalProjectPath: (p: string) => p },
      './ideTypes': {
        ideTargetKey: () => 'local:/repo',
        streamIdeSse: async () => {},
      },
      '../../../lib/storage.ts': {
        lsGet: () => null,
        lsSet: () => {},
      },
    },
    {},
    { relative: true },
  ) as {
    refreshWatchValues: (host: Record<string, unknown>) => Promise<void>;
    mergeRunStreamEvent: (base: Record<string, unknown>, runId: string, parsed: Record<string, unknown>) => Record<string, unknown> | null;
  };

  const host = {
    targetPayload: { kind: 'local', root: '/repo' },
    collabIsGuest: false,
    activeDebug: {
      id: 'dbg-1',
      state: 'paused',
      stop_seq: 3,
      active_thread_id: 1,
      active_frame_id: 10,
      target: { kind: 'local', root: '/repo' },
    },
    watches: [{ expression: 'x', value: '…', var_type: null, error: null }],
  };

  await mod.refreshWatchValues(host);
  assert.equal(evalCalls, 1);
  assert.equal(host.watches[0].value, '42');

  await mod.refreshWatchValues(host);
  assert.equal(evalCalls, 1);

  host.activeDebug = { ...host.activeDebug, active_frame_id: 11 };
  await mod.refreshWatchValues(host);
  assert.equal(evalCalls, 2);

  // The daemon's delta frame: flags + the new items in `output` / `tests`.
  const merged = mod.mergeRunStreamEvent(
    { id: 'run-1', status: 'running', output: ['l1'], output_seq: 1, tests: [{ name: 't1', status: 'passed' }] },
    'run-1',
    { id: 'run-1', status: 'running', output_delta: true, output: ['l2', 'l3'], output_from_seq: 2, output_seq: 3, tests_delta: true, tests: [{ name: 't2', status: 'failed' }] },
  );
  assert.deepEqual([...(merged?.output as string[])], ['l1', 'l2', 'l3']);
  assert.equal((merged?.tests as unknown[])?.length, 2);

  const backendDelta = mod.mergeRunStreamEvent(
    merged!,
    'run-1',
    { id: 'run-1', status: 'running', output_delta: true, output: ['l4'], output_from_seq: 4, output_seq: 4, tests_omitted: true, tests: [] },
  );
  assert.deepEqual([...(backendDelta?.output as string[])], ['l1', 'l2', 'l3', 'l4']);
  assert.equal((backendDelta?.tests as unknown[])?.length, 2);
});
