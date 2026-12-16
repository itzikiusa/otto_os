import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  highlightMatchSegments,
  seedQueryFromSelection,
} from '../src/modules/ide/search/ideFindInPathModel.ts';
import {
  closeRightTabPartition,
  cycleTabPath,
  reorderTabs,
  resolvePaneJump,
} from '../src/modules/ide/store/ideTabOrder.ts';
import * as shortcutsModule from '../src/modules/ide/shell/ideShortcuts.ts';
import { loadSource } from './sourceHarness.ts';

test('seedQueryFromSelection seeds non-empty single-line selections and ignores multiline or blank ones', () => {
  assert.equal(seedQueryFromSelection('handleRequest'), 'handleRequest');
  assert.equal(seedQueryFromSelection('foo.bar()'), 'foo.bar()');
  assert.equal(seedQueryFromSelection(''), null);
  assert.equal(seedQueryFromSelection('   \t '), null);
  assert.equal(seedQueryFromSelection('line1\nline2'), null);
  assert.equal(seedQueryFromSelection('line1\rline2'), null);
  assert.equal(seedQueryFromSelection('a'.repeat(201)), null);
  assert.equal(seedQueryFromSelection(null), null);
});

test('highlightMatchSegments splits plain, case-sensitive, whole-word, and regex matches safely', () => {
  assert.deepEqual(highlightMatchSegments('const foo = FooBar(foo)', 'foo'), [
    { text: 'const ', hit: false },
    { text: 'foo', hit: true },
    { text: ' = ', hit: false },
    { text: 'Foo', hit: true },
    { text: 'Bar(', hit: false },
    { text: 'foo', hit: true },
    { text: ')', hit: false },
  ]);
  assert.deepEqual(
    highlightMatchSegments('const foo = FooBar(foo)', 'foo', { caseSensitive: true, wholeWord: true }),
    [
      { text: 'const ', hit: false },
      { text: 'foo', hit: true },
      { text: ' = FooBar(', hit: false },
      { text: 'foo', hit: true },
      { text: ')', hit: false },
    ],
  );
  assert.deepEqual(highlightMatchSegments('v1 v22', 'v\\d+', { regex: true }), [
    { text: 'v1', hit: true },
    { text: ' ', hit: false },
    { text: 'v22', hit: true },
  ]);
  // Malformed regex and zero-length match never throw or hang.
  assert.deepEqual(highlightMatchSegments('hello', '[unclosed', { regex: true }), [
    { text: 'hello', hit: false },
  ]);
  assert.deepEqual(highlightMatchSegments('abc', '^', { regex: true }), [
    { text: 'abc', hit: false },
  ]);
});

test('cycleTabPath wraps forward and backward across open tabs', () => {
  const tabs = [{ path: 'a.ts' }, { path: 'b.ts' }, { path: 'c.ts' }];
  assert.equal(cycleTabPath(tabs, 'a.ts', 1), 'b.ts');
  assert.equal(cycleTabPath(tabs, 'c.ts', 1), 'a.ts');
  assert.equal(cycleTabPath(tabs, 'a.ts', -1), 'c.ts');
  assert.equal(cycleTabPath(tabs, 'b.ts', -1), 'a.ts');
  assert.equal(cycleTabPath([], null, 1), null);
  assert.equal(cycleTabPath([{ path: 'only.ts' }], 'only.ts', 1), 'only.ts');
});

test('reorderTabs moves tabs cleanly and leaves list unchanged for invalid moves', () => {
  const tabs = [{ path: 'a.ts' }, { path: 'b.ts' }, { path: 'c.ts' }];
  assert.deepEqual(
    reorderTabs(tabs, 'c.ts', 'a.ts').map((t) => t.path),
    ['c.ts', 'a.ts', 'b.ts'],
  );
  assert.deepEqual(
    reorderTabs(tabs, 'a.ts', 'c.ts').map((t) => t.path),
    ['b.ts', 'c.ts', 'a.ts'],
  );
  assert.deepEqual(
    reorderTabs(tabs, 'a.ts', 'missing.ts').map((t) => t.path),
    ['a.ts', 'b.ts', 'c.ts'],
  );
});

test('closeRightTabPartition closes clean unpinned tabs to the right only', () => {
  const tabs = [
    { path: 'a.ts', pinned: false, dirty: false },
    { path: 'b.ts', pinned: false, dirty: false },
    { path: 'c.ts', pinned: true, dirty: false },
    { path: 'd.ts', pinned: false, dirty: true },
    { path: 'e.ts', pinned: false, dirty: false },
  ];
  const res = closeRightTabPartition(tabs, 'b.ts', (t) => t.dirty);
  assert.deepEqual(
    res.kept.map((t) => t.path),
    ['a.ts', 'b.ts', 'c.ts', 'd.ts'],
  );
  assert.deepEqual(res.closing, ['e.ts']);
  assert.deepEqual(closeRightTabPartition(tabs, 'e.ts', (t) => t.dirty).closing, []);
});

test('resolvePaneJump routes jumps to split pane and disambiguates identical files by focusedPane', () => {
  const jump = { path: '/repo/a.ts', line: 42, col: 3, seq: 7 };
  assert.deepEqual(resolvePaneJump(jump, '/repo/a.ts', '/repo/b.ts', 'primary', 'split'), {
    line: 42,
    column: 3,
    seq: 7,
  });
  assert.deepEqual(resolvePaneJump(jump, '/repo/a.ts', '/repo/b.ts', 'split', 'primary'), {
    line: 42,
    column: 3,
    seq: 7,
  });
  // Same file open in both panes: only focusedPane consumes the jump.
  assert.equal(resolvePaneJump(jump, '/repo/a.ts', '/repo/a.ts', 'primary', 'split'), null);
  assert.deepEqual(resolvePaneJump(jump, '/repo/a.ts', '/repo/a.ts', 'split', 'split'), {
    line: 42,
    column: 3,
    seq: 7,
  });
});

test('WINDOW_COMMANDS routes save, reformat, rename, findUsages, and closeTab to focused split pane', () => {
  const log: Array<[string, ...unknown[]]> = [];
  const rec = (name: string) => (...args: unknown[]) => {
    log.push([name, ...args]);
    return Promise.resolve();
  };
  const ide: Record<string, unknown> = {
    activePath: '/repo/primary.ts',
    splitPath: '/repo/split.ts',
    focusedPane: 'split',
    focusedPath: '/repo/split.ts',
    activeTab: { path: '/repo/primary.ts', pinned: false },
    cursorInfo: { line: 12, col: 4 },
    keymapPreset: 'jetbrains',
    activeDebug: null,
    searchEverywhereOpen: false,
    canNavigateBack: false,
    canNavigateForward: false,
    target: { root: '/repo' },
    saveFile: rec('saveFile'),
    formatActiveFile: rec('formatActiveFile'),
    openRenameModal: rec('openRenameModal'),
    findReferences: rec('findReferences'),
    closeSplit: rec('closeSplit'),
    closeTab: rec('closeTab'),
    cycleTab: rec('cycleTab'),
    toggleFocusedPane: rec('toggleFocusedPane'),
  };
  const mod = loadSource(new URL('../src/modules/ide/shell/ideShellCommands.ts', import.meta.url), {
    '../../../lib/idePreferences.svelte': { readIdePreferences: () => ({}), writeIdePreferences: () => {} },
    '../ideStore.svelte': { ide },
    '../search/ideQuickOpen.svelte': {
      openGoToLine: rec('openGoToLine'),
      openGoToFile: rec('openGoToFile'),
      openGoToSymbol: rec('openGoToSymbol'),
      openRecentFiles: rec('openRecentFiles'),
    },
    '../store/ideAgentController.svelte': { ideAgent: { markSelectionFromEditor: rec('mark'), openInlineEdit: rec('inline') } },
    '../console/ideConsoleOpen': { isPythonFile: () => false, openPythonConsole: rec('py') },
    './ideShortcuts': shortcutsModule,
  }, { Element: class {}, window: { location: { reload() {} }, dispatchEvent() {} }, CustomEvent: class {} });

  const ctx = { e: { target: null } as unknown as KeyboardEvent };
  mod.WINDOW_COMMANDS.save.run(ctx);
  mod.WINDOW_COMMANDS.reformat.run(ctx);
  mod.WINDOW_COMMANDS.rename.run(ctx);
  mod.WINDOW_COMMANDS.findUsages.run(ctx);
  mod.WINDOW_COMMANDS.closeTab.run(ctx);
  mod.WINDOW_COMMANDS.nextTab.run(ctx);
  mod.WINDOW_COMMANDS.prevTab.run(ctx);
  mod.WINDOW_COMMANDS.toggleSplitFocus.run(ctx);

  assert.deepEqual(log, [
    ['saveFile', '/repo/split.ts'],
    ['formatActiveFile', '/repo/split.ts'],
    ['openRenameModal', '/repo/split.ts', 12, 4],
    ['findReferences', '/repo/split.ts', 12, 4],
    ['closeSplit'],
    ['cycleTab', 1],
    ['cycleTab', -1],
    ['toggleFocusedPane'],
  ]);
});

test('a selection ending at the next line start leaves that line out of fallback multi-line edits', async () => {
  const { applyFallbackPrefixSuffix } = await import('../src/modules/ide/store/ideSelection.ts');
  for (const [anchor, head] of [[0, 2], [2, 0]]) {
    const info = { line: 1, col: 1, cursors: 1, selections: [{ anchor, head }] };
    assert.equal(applyFallbackPrefixSuffix('a\nb\nc', info, '[', ']'), '[a]\nb\nc');
  }
});
