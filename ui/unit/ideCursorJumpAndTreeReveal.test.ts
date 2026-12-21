import { newPickerDraft } from '../src/modules/ide/shell/pickerDraft.ts';
import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { EditorSelection, EditorState } from '@codemirror/state';
import {
  applySavedSelectionIfDefault,
  cancelPendingReveal,
  computeMinimalTextUpdate,
  replaceBufferContentSync,
  revealEditorLine,
  securityFindingsKey,
} from '../src/lib/components/cm-editor-helpers.ts';
import {
  DEFAULT_IDE_PREFERENCES,
  normalizeIdePreferencesRecord,
  readIdePreferences,
  writeIdePreferences,
} from '../src/lib/components/cm-ide-prefs.ts';
import { shouldAutoFoldImportRange } from '../src/lib/components/cm-ide-semantic.ts';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

class MemoryStorage {
  private map = new Map<string, string>();
  getItem(k: string): string | null { return this.map.has(k) ? (this.map.get(k) ?? null) : null; }
  setItem(k: string, v: string): void { this.map.set(k, String(v)); }
  removeItem(k: string): void { this.map.delete(k); }
}

function withMockStorage<T>(fn: (storage: MemoryStorage) => T): T {
  const prev = (globalThis as Record<string, unknown>).localStorage;
  const storage = new MemoryStorage();
  (globalThis as Record<string, unknown>).localStorage = storage;
  try {
    return fn(storage);
  } finally {
    if (prev === undefined) delete (globalThis as Record<string, unknown>).localStorage;
    else (globalThis as Record<string, unknown>).localStorage = prev;
  }
}

function withFakeRaf<T>(fn: (controls: { flush: () => void; pendingCount: () => number }) => T): T {
  const g = globalThis as Record<string, unknown>;
  const prevRaf = g.requestAnimationFrame;
  const prevCaf = g.cancelAnimationFrame;
  let nextId = 1;
  const queue = new Map<number, FrameRequestCallback>();
  g.requestAnimationFrame = (cb: FrameRequestCallback): number => {
    const id = nextId++;
    queue.set(id, cb);
    return id;
  };
  g.cancelAnimationFrame = (id: number): void => {
    queue.delete(id);
  };
  try {
    return fn({
      flush: () => {
        const entries = [...queue.entries()];
        queue.clear();
        for (const [, cb] of entries) cb(16);
      },
      pendingCount: () => queue.size,
    });
  } finally {
    if (prevRaf === undefined) delete g.requestAnimationFrame;
    else g.requestAnimationFrame = prevRaf;
    if (prevCaf === undefined) delete g.cancelAnimationFrame;
    else g.cancelAnimationFrame = prevCaf;
  }
}

function makeFakeEditorView(text: string, anchor = 0, head = anchor) {
  let state = EditorState.create({
    doc: text,
    selection: EditorSelection.range(anchor, head),
  });
  const listeners = new Map<string, Set<EventListener>>();
  const dispatches: unknown[] = [];
  let focusCalls = 0;
  const dom = {
    isConnected: true,
    addEventListener(type: string, fn: EventListener) {
      let set = listeners.get(type);
      if (!set) {
        set = new Set();
        listeners.set(type, set);
      }
      set.add(fn);
    },
    removeEventListener(type: string, fn: EventListener) {
      listeners.get(type)?.delete(fn);
    },
    emit(type: string) {
      for (const fn of [...(listeners.get(type) ?? [])]) fn({} as Event);
    },
  };
  const view = {
    get state() { return state; },
    setState(next: EditorState) { state = next; },
    dom,
    dispatch(spec: Parameters<EditorState['update']>[0]) {
      dispatches.push(spec);
      state = state.update(spec).state;
    },
    focus() { focusCalls += 1; },
  };
  return { view, dom, dispatches, getFocusCalls: () => focusCalls };
}

describe('Part 1: Cursor jump root-cause fixes', () => {
  it('a dialog taking focus before reveal keeps the keyboard while the saved cursor is restored', () => {
    withFakeRaf(({ flush }) => {
      const editor = makeFakeEditorView('one\ntwo');
      let dialogOpen = false;
      revealEditorLine(() => editor.view as never, 2, 2, () => !dialogOpen);
      dialogOpen = true;
      flush();
      assert.equal(editor.view.state.selection.main.head, 5);
      assert.equal(editor.getFocusCalls(), 0);
    });
  });
  it('revealEditorLine cancels stale rAF on user pointerdown/keydown, doc swap, or selection move', () => {
    withFakeRaf(({ flush, pendingCount }) => {
      const sample = 'line 1\nline 2\nline 3\nline 4\n';

      // 1. Clean reveal applies selection and focuses.
      const clean = makeFakeEditorView(sample, 0);
      revealEditorLine(() => clean.view as never, 3, 2);
      assert.equal(pendingCount(), 1);
      flush();
      assert.equal(clean.dispatches.length, 1);
      assert.equal(clean.view.state.selection.main.head, sample.indexOf('line 3') + 1);
      assert.equal(clean.getFocusCalls(), 1);

      // 2. User pointerdown before rAF fires cancels the reveal so cursor is not yanked back.
      const clicked = makeFakeEditorView(sample, 0);
      revealEditorLine(() => clicked.view as never, 4, 1);
      clicked.dom.emit('pointerdown');
      assert.equal(pendingCount(), 0);
      flush();
      assert.equal(clicked.dispatches.length, 0);
      assert.equal(clicked.getFocusCalls(), 0);

      // 3. Selection changed before rAF fires bails out cleanly.
      const moved = makeFakeEditorView(sample, 0);
      revealEditorLine(() => moved.view as never, 1, 1);
      moved.view.setState(moved.view.state.update({ selection: EditorSelection.cursor(12) }).state);
      flush();
      assert.equal(moved.dispatches.length, 0);
      assert.equal(moved.view.state.selection.main.head, 12);

      // 4. Document replaced/swapped before rAF fires bails out cleanly.
      const swapped = makeFakeEditorView(sample, 0);
      revealEditorLine(() => swapped.view as never, 2, 1);
      swapped.view.setState(EditorState.create({ doc: 'other file content\nsecond line\n' }));
      flush();
      assert.equal(swapped.dispatches.length, 0);

      // 5. Explicit cancelPendingReveal (used by swapState/teardownEditor) aborts pending rAF.
      const aborted = makeFakeEditorView(sample, 0);
      revealEditorLine(() => aborted.view as never, 3, 1);
      cancelPendingReveal(aborted.view as never);
      assert.equal(pendingCount(), 0);
      flush();
      assert.equal(aborted.dispatches.length, 0);
    });
  });

  it('shouldAutoFoldImportRange only folds when selection is at 0 before the import fold range', () => {
    const fold = { from: 22, to: 140 };
    assert.equal(shouldAutoFoldImportRange(fold, { anchor: 0, head: 0 }, 400), true);
    assert.equal(shouldAutoFoldImportRange(fold, { anchor: 30, head: 30 }, 400), false, 'cursor inside imports');
    assert.equal(shouldAutoFoldImportRange(fold, { anchor: 220, head: 220 }, 400), false, 'cursor past imports');
    assert.equal(shouldAutoFoldImportRange(fold, { anchor: 5, head: 5 }, 400), false, 'non-zero restored cursor');
    assert.equal(shouldAutoFoldImportRange({ from: 22, to: 22 }, { anchor: 0, head: 0 }, 400), false, 'empty range');
  });

  it('replaceBufferContentSync & computeMinimalTextUpdate preserve cursor/selection when lines above change', () => {
    const before = [
      'package main',
      '',
      'import "fmt"',
      '',
      'func run() {',
      '\tfmt.Println("hello")',
      '}',
      '',
    ].join('\n');
    const after = [
      'package main',
      '',
      'import (',
      '\t"fmt"',
      '\t"strings"',
      ')',
      '',
      'func run() {',
      '\tfmt.Println("hello")',
      '}',
      '',
    ].join('\n');

    const helloBefore = before.indexOf('hello');
    const helloAfter = after.indexOf('hello');
    const upd = computeMinimalTextUpdate(before, after, helloBefore, helloBefore + 5);
    assert.ok(upd);
    assert.equal(upd.anchor, helloAfter);
    assert.equal(upd.head, helloAfter + 5);
    assert.equal(after.slice(upd.anchor, upd.head), 'hello');

    // Drive replaceBufferContentSync on a real EditorState-backed view.
    const fake = makeFakeEditorView(before, helloBefore, helloBefore + 5);
    assert.equal(replaceBufferContentSync(fake.view as never, after), true);
    assert.equal(fake.view.state.doc.toString(), after);
    assert.equal(fake.view.state.selection.main.anchor, helloAfter);
    assert.equal(fake.view.state.selection.main.head, helloAfter + 5);

    // Identical replacement is a no-op (no unnecessary dispatch).
    const beforeDispatches = fake.dispatches.length;
    assert.equal(replaceBufferContentSync(fake.view as never, after), false);
    assert.equal(fake.dispatches.length, beforeDispatches);
  });

  it('applySavedSelectionIfDefault never overwrites a restored non-zero selection with 0,0', () => {
    const doc = 'line 1\nline 2\nline 3\nline 4\n';
    const restoredState = EditorState.create({ doc, selection: EditorSelection.cursor(18) });
    const kept = applySavedSelectionIfDefault(restoredState, { anchor: 0, head: 0 });
    assert.equal(kept.selection.main.head, 18, '0,0 savedPos must not clobber restored cursor');

    const keptOther = applySavedSelectionIfDefault(restoredState, { anchor: 5, head: 5 });
    assert.equal(keptOther.selection.main.head, 18, 'already-restored non-zero cursor wins');

    const freshState = EditorState.create({ doc, selection: EditorSelection.cursor(0) });
    const applied = applySavedSelectionIfDefault(freshState, { anchor: 14, head: 14 });
    assert.equal(applied.selection.main.head, 14, '0,0 default selection accepts non-zero savedPos');

    assert.equal(securityFindingsKey([]), '');
    assert.equal(securityFindingsKey([]), securityFindingsKey([]));
    assert.notEqual(securityFindingsKey([{ line: 4, message: 'SQLi' }]), '');
  });

  it('consumeJumpRequest clears only matching seq and resetTargetLifecycleState clears jumpRequest', () => {
    const slices = loadSource(
      new URL('../src/modules/ide/store/ideStateSlices.svelte.ts', import.meta.url),
      {
        svelte: { tick: async () => {} },
        '../../../lib/api/client': { api: { get: async () => ({}) }, ApiError: class extends Error { status = 0; }, getToken: () => '', laneFetch: () => { throw new Error('unused'); } },
        '../../../lib/components/cm-ide-drafts': { readIdeUndoDraft: () => null, removeIdeUndoDraft: () => {}, writeIdeUndoDraftImmediate: () => {} },
        '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({}) },
        '../../../lib/confirm.svelte': { confirmer: {} },
        '../../../lib/toast.svelte': { toasts: {} },
        '../../../lib/toastError': { toastError: () => {} },
        '../../../lib/ideProjectsModel': { loadNamedIdeProjectsLocal: () => [], saveNamedIdeProjectsLocal: () => {}, fetchNamedIdeProjectsFromServer: async () => [], parseNamedIdeProject: () => null },
        '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { rootsForLocal: () => [] } },
        '../../../lib/storage': { lsGet: () => null, lsSet: () => {}, lsRemove: () => {} },
        '../../../lib/components/cm-ide-lsp': { disposePooledLspClients: async () => {} },
      },
      {},
      { relative: true },
      new Map(),
    );

    const host = {
      target: { kind: 'local', workspace_id: null, root: '/repo-a', connection_id: null, connection_name: null },
      additionalRoots: [],
      projectRoots: [{ path: '/repo-a', name: 'repo-a', isPrimary: true }],
      showHidden: false,
      treeRootEntries: [],
      childrenByDir: {},
      expandedDirs: {},
      treeLoading: false,
      treeError: null,
      runConfigs: [],
      detectedConfigs: [],
      selectedConfigId: null,
      tabs: [],
      closedTabPaths: [],
      hasClosedAllTabs: false,
      activePath: '/repo-a/a.ts' as string | null,
      splitPath: null,
      splitDirection: null,
      gutterByPath: {},
      symbolsByPath: {},
      problems: [],
      usages: [], usagesLoading: true, usagesSymbol: 'old',
      renameState: { open: true, loading: true }, focusedPane: 'split',
      searchResults: [],
      replacePreview: null,
      navHistory: [],
      navIndex: -1,
      pendingTerminalCwd: { cwd: '/repo-a', seq: 4 },
      jumpRequest: { path: '/repo-a/a.ts', line: 12, col: 4, seq: 7 } as { path: string; line: number; col: number; seq: number } | null,
      collabIsGuest: false,
      targetOs: '',
      targetArch: '',
      collabState: { reset: () => {}, collabIsGuest: false },
      debugState: { reset: () => {}, activeDebug: null, sessions: [] },
      envState: { reset: () => {}, activeRun: null, runsHistory: [] },
      resolvePath: (p: string) => p,
      toggleDir: async () => {},
      openInSplit: () => {},
      closeSplit: () => {},
      syncWorkspacePort: () => {},
      loadTree: async () => {},
    };

    slices.resetTargetLifecycleState(
      host,
      { kind: 'local', workspace_id: null, root: '/repo-b', connection_id: null, connection_name: null },
      () => { host.activePath = null; },
    );
    assert.equal(host.jumpRequest, null);
    assert.equal(host.renameState.open, false);
    assert.equal(host.usagesLoading, false);
    assert.equal(host.usagesSymbol, '');
    assert.equal(host.focusedPane, 'primary');
    assert.equal(host.pendingTerminalCwd, null, 'a queued terminal request belongs only to its originating target');

    const store = loadIdeStore();
    store.jumpTo('/repo/a.ts', 42, 7);
    assert.ok(store.jumpRequest);
    const seq = store.jumpRequest.seq;
    store.consumeJumpRequest(seq - 1);
    assert.ok(store.jumpRequest, 'mismatched seq must not clear jumpRequest');
    store.consumeJumpRequest(seq);
    assert.equal(store.jumpRequest, null, 'matching seq clears jumpRequest');
  });

  it('async LSP completion resolve bails out if doc or cursor changed before resolve settled', async () => {
    let capturedSource: ((ctx: unknown) => Promise<{ from: number; options: Array<{ label: string; apply: (v: unknown, c: unknown, from: number, to: number) => void }> } | null>) | null = null;
    const cmState = await import('@codemirror/state');
    const cmView = await import('@codemirror/view');
    const cmLanguage = await import('@codemirror/language');
    const mod = loadSource(
      new URL('../src/lib/components/cm-ide-lsp-completion.ts', import.meta.url),
      {
        '@codemirror/autocomplete': {
          autocompletion: ({ override }: { override: Array<(ctx: unknown) => Promise<never>> }) => {
            capturedSource = override[0];
            return [];
          },
          startCompletion: () => false,
        },
        '@codemirror/language': cmLanguage,
        '@codemirror/state': cmState,
        '@codemirror/view': cmView,
      },
      {},
      { relative: true },
      new Map(),
    );

    type ResolvedItem = {
      label: string;
      insertText: string;
      additionalTextEdits: Array<{ range: { start: { line: number; character: number }; end: { line: number; character: number } }; newText: string }>;
    };
    let resolveDeferred!: (item: ResolvedItem | null) => void;
    mod.createIdeLspCompletionExtension({
      documentUri: 'file:///repo/main.go',
      languageId: 'go',
      isReady: () => true,
      requestCompletion: async () => [{ label: 'Println', insertText: 'Println', data: { id: 1 } }],
      resolveItem: () => new Promise<ResolvedItem | null>((r) => { resolveDeferred = r; }),
    });
    assert.ok(capturedSource);

    const runCompletion = async (fake: ReturnType<typeof makeFakeEditorView>) => {
      const pos = fake.view.state.selection.main.head;
      const res = await capturedSource!({
        state: fake.view.state,
        pos,
        explicit: true,
        matchBefore: () => null,
        addEventListener: () => {},
      });
      assert.ok(res && res.options.length === 1);
      res.options[0].apply(fake.view, res.options[0], res.from, pos);
    };

    const resolvedPayload: ResolvedItem = {
      label: 'Println',
      insertText: 'Println',
      additionalTextEdits: [
        { range: { start: { line: 1, character: 0 }, end: { line: 1, character: 0 } }, newText: 'import "fmt"\n' },
      ],
    };

    // Case 1: doc changed before async resolve settles -> primary insert ran synchronously,
    // but stale background additionalTextEdits must NOT dispatch onto the new doc.
    const docChanged = makeFakeEditorView('package main\n\nfunc main() { fmt.Pri }', 35);
    await runCompletion(docChanged);
    assert.equal(docChanged.dispatches.length, 1);
    docChanged.view.setState(EditorState.create({ doc: 'package other\n// switched tab\n', selection: EditorSelection.cursor(5) }));
    resolveDeferred(resolvedPayload);
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(docChanged.dispatches.length, 1);
    assert.ok(!docChanged.view.state.doc.toString().includes('import "fmt"'));

    // Case 2: user moved cursor before async resolve settles -> must NOT dispatch late edits or yank cursor.
    const cursorMoved = makeFakeEditorView('package main\n\nfunc main() { fmt.Pri }', 35);
    await runCompletion(cursorMoved);
    assert.equal(cursorMoved.dispatches.length, 1);
    cursorMoved.view.setState(cursorMoved.view.state.update({ selection: EditorSelection.cursor(8) }).state);
    resolveDeferred(resolvedPayload);
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(cursorMoved.dispatches.length, 1);
    assert.equal(cursorMoved.view.state.selection.main.head, 8);

    // Case 3: doc & cursor untouched -> applies primary edit synchronously + resolved additionalTextEdits cleanly.
    const intact = makeFakeEditorView('package main\n\nfunc main() { fmt.Pri }', 35);
    await runCompletion(intact);
    assert.equal(intact.dispatches.length, 1);
    assert.ok(intact.view.state.doc.toString().includes('fmt.Println'));
    resolveDeferred(resolvedPayload);
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(intact.dispatches.length, 2);
    assert.ok(intact.view.state.doc.toString().includes('import "fmt"'));
    assert.ok(intact.view.state.doc.toString().includes('fmt.Println'));
  });
});

describe('Part 2: File tree Select Opened File & Always Select Opened File', () => {
  it('alwaysSelectOpenedFile defaults to false and normalizes/persists cleanly', () => {
    assert.equal(DEFAULT_IDE_PREFERENCES.alwaysSelectOpenedFile, false);
    assert.equal(normalizeIdePreferencesRecord({}).alwaysSelectOpenedFile, false);
    assert.equal(normalizeIdePreferencesRecord({ alwaysSelectOpenedFile: true }).alwaysSelectOpenedFile, true);
    assert.equal(normalizeIdePreferencesRecord({ alwaysSelectOpenedFile: false }).alwaysSelectOpenedFile, false);
    assert.equal(normalizeIdePreferencesRecord({ alwaysSelectOpenedFile: 'yes' }).alwaysSelectOpenedFile, false);

    withMockStorage(() => {
      assert.equal(readIdePreferences().alwaysSelectOpenedFile, false);
      const enabled = writeIdePreferences({ alwaysSelectOpenedFile: true });
      assert.equal(enabled.alwaysSelectOpenedFile, true);
      assert.equal(readIdePreferences().alwaysSelectOpenedFile, true);

      const disabled = writeIdePreferences({ alwaysSelectOpenedFile: false });
      assert.equal(disabled.alwaysSelectOpenedFile, false);
      assert.equal(readIdePreferences().alwaysSelectOpenedFile, false);
    });
  });

  it('ideDockPrefs exposes alwaysSelectOpenedFile getter, setter, and toggle', () => {
    let current = { ...DEFAULT_IDE_PREFERENCES };
    const { ideDockPrefs } = loadSource(
      new URL('../src/modules/ide/debug/ideDockPrefs.svelte.ts', import.meta.url),
      {
        '../../../lib/idePreferences.svelte': {
          IDE_PREFS_EVENT: 'otto:ide-prefs-changed',
          IDE_PREFS_STORAGE_KEY: 'otto.ide.preferences.v1',
          idePreferences: {
            get current() { return current; },
            reload() {},
            update(patch: Partial<typeof current>) { current = { ...current, ...patch }; },
          },
        },
      },
    );

    assert.equal(ideDockPrefs.alwaysSelectOpenedFile, false);
    ideDockPrefs.setAlwaysSelectOpenedFile(true);
    assert.equal(ideDockPrefs.alwaysSelectOpenedFile, true);
    ideDockPrefs.toggleAlwaysSelectOpenedFile();
    assert.equal(ideDockPrefs.alwaysSelectOpenedFile, false);
    ideDockPrefs.toggleAlwaysSelectOpenedFile();
    assert.equal(ideDockPrefs.alwaysSelectOpenedFile, true);
  });

  it('the phone Files menu opens the report through the project action only on selection', () => {
    let opens = 0;
    const fns = componentFunctions(
      new URL('../src/modules/ide/IdeProjectTree.svelte', import.meta.url),
      ['explorerMenu'],
      { ide: { target: { kind: 'local' } }, ideDockPrefs: {}, onOpenSecurity: () => { opens++; } },
    );
    const items = fns.explorerMenu() as Array<{ label?: string; action?: () => void }>;
    const reports = items.filter((item) => item.label === 'Security');
    assert.equal(reports.length, 1);
    assert.equal(opens, 0);
    reports[0].action?.();
    assert.equal(opens, 1);
  });

  it('IdeProjectTree explorerMenu toggles alwaysSelectOpenedFile and immediately reveals active file when turned on', () => {
    let alwaysSelect = false;
    const revealed: string[] = [];
    const fns = componentFunctions(
      new URL('../src/modules/ide/IdeProjectTree.svelte', import.meta.url),
      ['explorerMenu'],
      {
        ide: {
          target: { kind: 'local', root: '/repo' },
          showHidden: false,
          activePath: '/repo/src/app.ts',
          loadTree: async () => {},
          collapseAllDirs: () => {},
          revealInProjectTree: async (p?: string) => { revealed.push(p ?? '/repo/src/app.ts'); },
        },
        ideDockPrefs: {
          get alwaysSelectOpenedFile() { return alwaysSelect; },
          setAlwaysSelectOpenedFile(v: boolean) { alwaysSelect = v; },
        },
        selectedDirPath: null,
        addFolderPickerOpen: false,
        openCompareModal: () => {},
        onOpenSecurity: undefined,
      },
    );

    const items1 = fns.explorerMenu() as Array<{ label?: string; checked?: boolean; action?: () => void }>;
    assert.equal(items1.some((item) => item.label === 'Security'), false);
    const toggle1 = items1.find((i) => i.label === 'Always select opened file');
    assert.ok(toggle1, 'explorerMenu must include "Always select opened file"');
    assert.equal(toggle1.checked, false);

    // Toggle OFF -> ON: persists true AND immediately reveals active file.
    toggle1.action?.();
    assert.equal(alwaysSelect, true);
    assert.deepEqual(revealed, ['/repo/src/app.ts']);

    // Toggle ON -> OFF: persists false AND does NOT reveal again.
    const items2 = fns.explorerMenu() as Array<{ label?: string; checked?: boolean; action?: () => void }>;
    const toggle2 = items2.find((i) => i.label === 'Always select opened file');
    assert.equal(toggle2?.checked, true);
    toggle2?.action?.();
    assert.equal(alwaysSelect, false);
    assert.deepEqual(revealed, ['/repo/src/app.ts']);
  });
});

function loadIdeStore(overrides: Record<string, unknown> = {}) {
  const ideStoreMod = loadSource(
    new URL('../src/modules/ide/ideStore.svelte.ts', import.meta.url),
    {
      './editor/ideSavePrep': {},
      './store/ideConflictMerge': { resolveConflictOriginForFile: () => null, recordAgentFileWrite: () => {}, lookupAgentFileWrite: () => null },
      './store/ideAgentWriteProvenance': { attachIdeAgentWriteProvenance: () => () => {}, reconcileAgentWriteWithDisk: () => null },
      '../../lib/live': { appLive: { on: () => () => {} } },
      './store/ideLaunchGuard': loadSource(new URL('../src/modules/ide/store/ideLaunchGuard.ts', import.meta.url), {
        './ideLazyModules': overrides['./store/ideLazyModules'] ?? {},
        '../../../lib/idePreferences.svelte': overrides['../../lib/idePreferences.svelte'] ?? {},
      }),
      './store/ideTypes': { ideBasename: (p: string) => p, ideTargetKey: () => '' },
      '../../lib/api/client': { api: { get: async () => ({}), post: async () => ({}) }, ApiError: class extends Error {} },
      '../../lib/fileUri': { fileUriToPath: (p: string) => p },
      '../../lib/idePreferences.svelte': { idePreferences: { current: { ...DEFAULT_IDE_PREFERENCES }, update: () => {} } },
      '../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { publish: () => {}, rootsForLocal: () => [] } },
      '../../lib/poll': {},
      '../../lib/storage': { lsGet: () => null, lsSet: () => {}, lsRemove: () => {} },
      '../../lib/stores/workspace.svelte': { SCRATCH_WORKSPACE_ID: 'scratch', ws: { current: null, workspaces: [], listSettled: true } },
      '../../lib/toastError': { toastError: () => {} },
      './shell/pickerDraft': { newPickerDraft },
      './ideTargetRequest': loadSource(new URL('../src/modules/ide/ideTargetRequest.ts', import.meta.url), {}),
      './shell/ideProjectHelpers': {
        attachProjectFolder: async () => false, canonicalizeLocalProjectPath: (p: string) => p, canonicalRootKey: (p: string) => p,
        createTemplatedFile: async () => false, detachProjectFolder: async () => false, detectBuildToolFromState: () => null,
        formatRelativeToRoots: (p: string) => p, loadActiveProjectIdLocal: () => null, loadNamedProjectsLocal: () => [],
        confirmDiscardOnSwitch: async () => true, mutatePathBreakpoints: (b: unknown) => b, normalizeRootPath: (p: string) => p,
        performCloseAllTabs: async () => {}, pushNavigationHistory: () => ({ history: [], index: -1 }),
        restoreWorkspaceTabsOrInitial: async () => {}, revealPathInTree: async () => {}, saveActiveProjectIdLocal: () => {},
        saveBuildToolPrefsLocal: () => {}, saveLastIdeRoot: () => {}, loadLastSshTarget: () => null, shouldSkipLocalTargetSwitch: () => false,
      },
      './store/ideDebugHub': { IdeDebugHub: class { dropAll() {} } },
      './store/ideRunStop': { restartRun: async () => {}, showIdeRun: () => {}, stopIdeRun: async () => null },
      './store/ideSelection': { applyFallbackPrefixSuffix: (s: string) => s, computeFallbackSelection: () => null },
      './store/ideBufferPerf': {
        IdeBufferPerfController: class { flushAll() {} evictPaths() {} isTabDirty() { return false; } cancelHiddenLoads() {} liveBuffers = new Map(); },
        nextTabAccessStamp: () => 1, performAgentEdit: async () => false, performCloseTab: async (h: any, path: string) => h.tabs.some((t: { path: string }) => t.path === path),
        performOpenFile: async () => {}, performSaveFile: async () => false, saveWorkspaceOpenTabs: () => {},
      },
      './store/ideStateSlices.svelte': {
        computeIdeProjectRoots: () => [], sortedProjectFolders: () => [],
        fetchIdeWorkspaceTree: async () => {}, loadIdeWorkspaceTree: async () => {},
        relistIdeTreeDir: async () => {}, toggledExpansion: (e: unknown) => e,
        IdeCollabState: class { canEditCollab = true; sharedBuffers = {}; },
        IdeDebugState: class { allBreakpoints = []; effectiveBreakpoints = []; canRestart = false; },
        IdeTargetEnvState: class {},
        normalizePathDiagnostics: () => [], onIdeTargetReset: () => {}, performCloseTabBatch: () => {},
        performCloseTabsToRight: () => {}, resetTargetLifecycleState: () => {}, syncAdditionalRootsFromEnvState: () => {},
      },
      './store/ideTabOrder': { cycleTabPath: () => null, reorderTabs: (t: unknown) => t },
      './search/ideFindInPathState.svelte': { ideFindInPath: { seedFromSelection: () => {}, applyScopeOverride: () => {} } },
      './store/ideParkedRuns': { setParkedRunReopener: () => {} },
      './store/ideLazyModules': { debugEnvLoaded: () => false, lspRequested: () => null, loadCollabMod: async () => ({}), loadDebugEnvMod: async () => ({}), loadLspMod: async () => ({}), loadProjMod: async () => ({}), loadRepoActionsMod: async () => ({}) },
      './store/ideRepoTestAndBuildTags': { resolveRepoGoBuildTags: () => [], resolveRepoRootForPath: () => ({ path: '' }) },
      ...overrides,
    },
  );
  return ideStoreMod.ide;
}

function saveFixture() {
  const first = { path: '/repo/a.ts', content: 'original' };
  const second = { path: '/repo/b.ts', content: 'other' };
  const saves: unknown[] = [];
  const formats: string[] = [];
  const gate = deferred<void>();
  const buf = {
    IdeBufferPerfController: class {
      isTabDirty() { return false; }
      getBuffer(_h: unknown, path: string) { return path === first.path ? first.content : second.content; }
      enqueuePathOp(_key: string, fn: () => Promise<void>) { return gate.promise.then(fn); }
    },
    performSaveFile: async (h: any, _perf: unknown, path?: string) => { saves.push(h.tabs.find((t: typeof first) => t.path === (path ?? h.activePath))); return true; },
  };
  const lazy = { loadLspMod: async () => ({
    runFormatActiveFile: async (h: any, _perf: unknown, opts: { path?: string }) => { formats.push(opts.path ?? h.activePath); },
  }) };
  const prep = loadSource(new URL('../src/modules/ide/editor/ideSavePrep.ts', import.meta.url), {
    '../../../lib/idePreferences.svelte': { idePreferences: { current: { eslintFixOnSave: false } } },
    '../store/ideBufferPerf': buf, '../store/ideLazyModules': lazy,
  });
  const store = loadIdeStore({ './store/ideBufferPerf': buf, './editor/ideSavePrep': prep, './store/ideLazyModules': lazy });
  Object.defineProperty(store, "formatOnSave", { value: true });
  store.tabs = [first, second];
  store._activePath = first.path;
  store.syncWorkspacePort = () => {};
  return { store, first, second, saves, formats, gate };
}

it('Save with no path stays on the original tab throughout async save preparation', async () => {
  const { store, first, second, saves, gate } = saveFixture();
  const pending = store.saveFile();
  store._activePath = second.path;
  gate.resolve();
  await pending;
  assert.deepEqual(saves, [first]);
});

it('a forced save cannot transfer to a reopened path during save preparation', async () => {
  const { store, first, saves, gate } = saveFixture();
  const pending = store.saveFile(first.path, true);
  store.tabs = [{ ...first }];
  gate.resolve();
  await pending;
  assert.deepEqual(saves, []);
});

it('queued formatting and organize imports stay on the tab that owns their queue', async () => {
  const { store, first, second, formats, gate } = saveFixture();
  const pending = Promise.all([store.formatActiveFile(), store.organizeImportsActiveFile()]);
  store._activePath = second.path;
  gate.resolve();
  await pending;
  assert.deepEqual(formats, [first.path, first.path]);
});

it('switching files during reload confirmation never reloads another tab', async () => {
  const source = { path: '/repo/a.ts', content: 'unsaved' };
  const other = { path: '/repo/b.ts', content: 'more unsaved' };
  const opened: string[] = [];
  const ctl = componentFunctions(new URL('../src/modules/ide/editor/IdeDiskChangedBanner.svelte', import.meta.url), ['reload'], {
    reloading: false, reloadError: null, tab: source, rel: 'a.ts', notice: {},
    confirmer: { ask: async () => true },
    ide: {
      tabs: [source, other], getBuffer: (p: string) => p === source.path ? source.content : other.content,
      openFile: async (p: string) => opened.push(p), replaceBufferContent() {},
    },
    conflicts: () => null, ideDiskChange: { forget() {} }, loadErrorText: String,
  });
  const pending = ctl.reload();
  ctl.tab = other;
  await pending;
  assert.deepEqual(opened, []);
});

it('finishing a terminal split after a project switch preserves the other project’s selected terminal', async () => {
  const ctl = componentFunctions(new URL('../src/modules/ide/IdeTerminalPanel.svelte', import.meta.url), ['toggleSplit'], {
    savedSplit: false, targetKey: 'local:/repo', ide: { hasTarget: true }, focusedPane: 'primary',
    savedTabs: [{ id: 'old', targetKey: 'local:/repo' }], targetTabs: [{ id: 'old' }], activeTab: { id: 'old' }, savedActiveByTarget: { 'local:/new': 'new' },
    spawnTerminal: async () => {},
  });
  const pending = ctl.toggleSplit();
  ctl.targetKey = 'local:/new';
  await pending;
  assert.equal(ctl.savedActiveByTarget['local:/new'], 'new');
  assert.equal(ctl.focusedPane, 'primary');
});

it('multi-line edit and split selection use the focused split editor', () => {
  const store = loadIdeStore();
  const calls: string[] = [];
  for (const pane of ['primary', 'split']) store.registerEditorHandle(pane, {
    applyPrefixSuffix: () => calls.push('prefix ' + pane), splitSelectionToLines: () => calls.push('split ' + pane),
  });
  store.splitPath = '/repo/b.ts';
  store.setFocusedPane('split');
  store.applyPrefixSuffix('//', '');
  store.splitSelectionToLines();
  assert.deepEqual(calls, ['prefix split', 'split split']);
});

it('closing an absent tab cannot evict its draft or add it to reopen history', async () => {
  const store = loadIdeStore();
  await store.closeTab('/repo/missing.ts');
  assert.deepEqual([...store.closedTabPaths], []);
});

it('switching during close cannot enqueue the old path in the new project or shut down its notebook', async () => {
  const calls: string[] = [];
  const store = loadIdeStore({ '../../lib/api/client': { api: { post: async (p: string) => calls.push(p) } } });
  store.tabs = [{ path: '/repo/a.ipynb' }];
  const pending = store.closeTab('/repo/a.ipynb');
  store.target = { kind: 'local', root: '/next' };
  store.tabs = [];
  await pending;
  assert.deepEqual(calls, []);
  assert.deepEqual([...store.closedTabPaths], []);
});

it('Run and Debug cannot launch on another target after autosave or a delayed controller load', async () => {
  for (const op of ['startRun', 'startDebug']) for (const stage of ['flush', 'load', 'none']) {
    const launches: string[] = [];
    const change = () => { store.target = { kind: 'ssh', root: '/repo', connection_id: 'B' }; };
    const store = loadIdeStore({
      '../../lib/idePreferences.svelte': { idePreferences: { current: { autoSave: true } } },
      './store/ideLazyModules': {
        loadRepoActionsMod: async () => ({ confirmIdeTargetProdLaunch: async () => ({ allowed: true }) }),
        loadDebugEnvMod: async () => {
          if (stage === 'load') change();
          return {
            launchIdeRun: async () => { launches.push('run'); return {}; },
            launchDebugSession: async () => { launches.push('debug'); },
          };
        },
      },
    });
    store.target = { kind: 'ssh', root: '/repo', connection_id: 'A' };
    store.flushAutoSave = async () => { if (stage === 'flush') change(); };
    await store[op]();
    assert.deepEqual(launches, stage === 'none' ? [op === 'startRun' ? 'run' : 'debug'] : [], op + stage);
  }
});

it('a delayed debug command cannot step another session', async () => {
  const calls: string[] = [];
  const store = loadIdeStore({ './store/ideLazyModules': {
    loadDebugEnvMod: async () => ({ sendDebugAction: (host: any) => calls.push(host.activeDebug.id) }),
  } });
  store.activeDebug = { id: 'A' };
  const pending = store.debugCommand('step_over');
  store.activeDebug = { id: 'B' };
  await pending;
  assert.deepEqual(calls, []);
});

it('restart cannot run the old configuration in the newly selected project', async () => {
  let started = false;
  const store = loadIdeStore({ './store/ideRunStop': {
    restartRun: async (_id: string, _stop: unknown, start: () => Promise<void>) => {
      store.target = { kind: 'local', root: '/new' };
      await start();
    },
  } });
  await store.restartRun('A', async () => { started = true; });
  assert.equal(started, false);
});

it('edits queued while the IDE controller loads cannot run on the next project, peer or debugger', async () => {
  const calls: string[] = [];
  const store = loadIdeStore({ './store/ideLazyModules': {
    loadLspMod: async () => new Proxy({}, { get: (_, name) => name === 'then' ? undefined : () => { calls.push(String(name)); return false; } }),
  } });
  store.target = { kind: 'ssh', root: '/repo', connection_id: 'A' };
  store.activeDebug = { id: 'A' };
  store.collabPeerId = 'first';
  const pending = [store.applyQuickFixEdits([]), store.applyCodeAction('a', {}), store.replaceInWorkspace('x', 'y', false), store.searchWorkspace('x'), store.fetchCodeActions('a', 1, 1),
    store.setDebugVariable(5, 'x', 'value'), store.evaluateDebug('x'), store.expandVariables(5), store.sendCollabEdit('a', 'first')];
  store.activeDebug = { id: 'B' };
  store.collabPeerId = 'second';
  store.target = { ...store.target, connection_id: 'B' };
  await Promise.all(pending);
  assert.deepEqual(calls, []);
});
