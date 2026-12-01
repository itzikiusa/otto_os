import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  ancestorFoldersOf,
  closeOtherVaultTabs,
  closeRightVaultTabs,
  computeScrollRatio,
  extractSearchMatchText,
  findMatchLine,
  orderSwitcherWithRecents,
  parseVaultViewMode,
  pushNavHistory,
  recordRecentPath,
  stepNavBack,
  stepNavForward,
  targetScrollTop,
} from '../src/modules/vault/vaultNavigation.ts';
import * as vaultShortcuts from '../src/modules/vault/vaultShortcuts.ts';
import type { VaultPageChordHost } from '../src/modules/vault/vaultTabMenu.ts';
import { loadSource } from './sourceHarness.ts';

test('back/forward navigation history pushes, steps back/forward, deduplicates, and clears forward on branch', () => {
  let back: string[] = [];
  let fwd: string[] = [];

  ({ backStack: back, forwardStack: fwd } = pushNavHistory(back, 'a.md', 'b.md'));
  ({ backStack: back, forwardStack: fwd } = pushNavHistory(back, 'b.md', 'c.md'));
  assert.deepEqual(back, ['a.md', 'b.md']);
  assert.deepEqual(fwd, []);

  const b1 = stepNavBack(back, fwd, 'c.md')!;
  assert.equal(b1.target, 'b.md');
  assert.deepEqual(b1.backStack, ['a.md']);
  assert.deepEqual(b1.forwardStack, ['c.md']);

  const f1 = stepNavForward(b1.backStack, b1.forwardStack, 'b.md')!;
  assert.equal(f1.target, 'c.md');
  assert.deepEqual(f1.backStack, ['a.md', 'b.md']);
  assert.deepEqual(f1.forwardStack, []);

  // Navigating to a new note clears forward history.
  const b2 = stepNavBack(f1.backStack, f1.forwardStack, 'c.md')!;
  const branched = pushNavHistory(b2.backStack, 'b.md', 'd.md');
  assert.deepEqual(branched.backStack, ['a.md', 'b.md']);
  assert.deepEqual(branched.forwardStack, []);
});

test('recordRecentPath and orderSwitcherWithRecents surface recents first on empty query only', () => {
  let recents: string[] = [];
  recents = recordRecentPath(recents, 'alpha.md');
  recents = recordRecentPath(recents, 'beta.md');
  recents = recordRecentPath(recents, 'alpha.md');
  assert.deepEqual(recents, ['alpha.md', 'beta.md']);

  const hits = [
    { path: 'zeta.md', title: 'Zeta', alias: null, score: 0 },
    { path: 'beta.md', title: 'Beta Note', alias: null, score: 0 },
  ];
  const emptyOrdered = orderSwitcherWithRecents(hits, recents, '');
  assert.deepEqual(
    emptyOrdered.map((h) => h.path),
    ['alpha.md', 'beta.md', 'zeta.md'],
  );
  assert.equal(emptyOrdered[0].title, 'alpha');
  assert.equal(emptyOrdered[1].title, 'Beta Note');

  // Non-empty query keeps server relevance ranking intact.
  const nonEmpty = orderSwitcherWithRecents(hits, recents, 'beta');
  assert.deepEqual(
    nonEmpty.map((h) => h.path),
    ['zeta.md', 'beta.md'],
  );
});

test('vault tab batch helpers partition Close others and Close to the right accurately', () => {
  const tabs = [
    { kind: 'note' as const, path: 'a.md' },
    { kind: 'note' as const, path: 'b.md' },
    { kind: 'file' as const, path: 'c.png' },
    { kind: 'note' as const, path: 'd.md' },
  ];
  const others = closeOtherVaultTabs(tabs, 1);
  assert.deepEqual(others.tabs.map((t) => t.path), ['b.md']);
  assert.equal(others.activeTab, 0);

  const rightKeepActive = closeRightVaultTabs(tabs, 1, 0);
  assert.deepEqual(rightKeepActive.tabs.map((t) => t.path), ['a.md', 'b.md']);
  assert.equal(rightKeepActive.activeTab, 0);
  assert.equal(rightKeepActive.closedActive, false);

  const rightClosedActive = closeRightVaultTabs(tabs, 1, 3);
  assert.deepEqual(rightClosedActive.tabs.map((t) => t.path), ['a.md', 'b.md']);
  assert.equal(rightClosedActive.activeTab, 1);
  assert.equal(rightClosedActive.closedActive, true);
});

test('view mode parsing, ancestors, scroll ratio, and search match extraction work cleanly', () => {
  assert.equal(parseVaultViewMode('edit'), 'edit');
  assert.equal(parseVaultViewMode('split'), 'split');
  assert.equal(parseVaultViewMode('read'), 'read');
  assert.equal(parseVaultViewMode(null), 'read');

  assert.deepEqual(ancestorFoldersOf('docs/api/auth.md'), ['docs', 'docs/api']);
  assert.deepEqual(ancestorFoldersOf('root.md'), []);

  assert.equal(extractSearchMatchText('before ‹token refresh› after', 'tag:auth token'), 'token refresh');
  assert.equal(extractSearchMatchText(null, 'tag:auth status:draft refresh'), 'refresh');
  assert.equal(extractSearchMatchText('', 'tag:auth'), '');

  const ratio = computeScrollRatio(250, 1200, 200);
  assert.equal(ratio, 0.25);
  assert.equal(targetScrollTop(ratio, 2200, 200), 500);

  assert.equal(findMatchLine('first line\nsecond Token line\nthird', 'token'), 2);
  assert.equal(findMatchLine('nothing here', 'missing'), null);
});

test('handleVaultChord claims ⌘[, ⌘], ⌘W, ⌘⇧F, ⌘O, and ⌘N cleanly', () => {
  const { handleVaultChord } = loadSource(new URL('../src/modules/vault/vaultTabMenu.ts', import.meta.url), {
    '../../lib/clipboard': { copyWithToast: async () => true },
    '../../lib/contextmenu.svelte': { ctxMenu: { show() {} } },
    './vaultShortcuts': vaultShortcuts,
  });
  const calls: string[] = [];
  const host: VaultPageChordHost = {
    current: { id: 1 },
    switcherOpen: false,
    leftMode: 'files',
    activeTab: 0,
    tabs: [{ kind: 'note', path: 'a.md' }],
    canGoBack: true,
    canGoForward: true,
    searchFocusSeq: 0,
    async navigateBack() { calls.push('back'); },
    async navigateForward() { calls.push('forward'); },
    async closeTab(i) { calls.push(`close:${i}`); },
    async closeOtherTabs() {},
    async closeTabsToRight() {},
    async closeAllTabs() {},
    async revealInTree() {},
  };
  const fire = (init: Partial<KeyboardEvent>) => {
    let prevented = false;
    const ev = {
      key: '', code: '', metaKey: true, ctrlKey: false, altKey: false, shiftKey: false,
      target: null,
      preventDefault() { prevented = true; },
      ...init,
    } as unknown as KeyboardEvent;
    const handled = handleVaultChord(ev, host, () => calls.push('newNote'));
    return { handled, prevented };
  };

  assert.deepEqual(fire({ key: '[', code: 'BracketLeft' }), { handled: true, prevented: true });
  assert.deepEqual(fire({ key: ']', code: 'BracketRight' }), { handled: true, prevented: true });
  assert.deepEqual(fire({ key: 'w' }), { handled: true, prevented: true });
  assert.deepEqual(fire({ key: 'f', shiftKey: true }), { handled: true, prevented: true });
  assert.equal(host.leftMode, 'search');
  assert.equal(host.searchFocusSeq, 1);
  assert.deepEqual(fire({ key: 'o' }), { handled: true, prevented: true });
  assert.equal(host.switcherOpen, true);
  assert.deepEqual(fire({ key: 'n' }), { handled: true, prevented: true });
  assert.deepEqual(calls, ['back', 'forward', 'close:0', 'newNote']);
});
