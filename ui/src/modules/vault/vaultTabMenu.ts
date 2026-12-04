// Tab context menu and page-level shortcut chords (`keyContext.pageChords`)
// extracted from VaultPage.svelte so VaultPage stays under its file-loc baseline.
import { copyWithToast } from '../../lib/clipboard';
import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
import type { Vault } from '../../lib/api/types';
import type { VaultTab } from './vault.svelte';
import { shouldIgnoreVaultShortcut } from './vaultShortcuts';

export interface VaultPageChordHost {
  current: { id: number } | null;
  switcherOpen: boolean;
  leftMode: 'files' | 'search' | 'tags';
  activeTab: number;
  tabs: readonly VaultTab[];
  canGoBack: boolean;
  canGoForward: boolean;
  searchFocusSeq: number;
  navigateBack: () => Promise<void>;
  navigateForward: () => Promise<void>;
  closeTab: (i: number) => Promise<void>;
  closeOtherTabs: (i: number) => Promise<void>;
  closeTabsToRight: (i: number) => Promise<void>;
  closeAllTabs: () => Promise<void>;
  revealInTree: (path: string) => Promise<void>;
}

export function openVaultSwitcherMenu(
  e: MouseEvent,
  opts: {
    vaults: readonly Vault[];
    current: Vault | null;
    onSelect: (id: number) => void;
    onAdd: () => void;
    onToggleOkf: () => void;
    onRescan: () => void;
    onUnregister: (id: number) => void;
  },
): void {
  const cur = opts.current;
  ctxMenu.show(e, [
    ...opts.vaults.map((v) => ({ label: v.name, checked: v.id === cur?.id, action: () => opts.onSelect(v.id) })),
    { separator: true },
    { label: 'Add vault…', icon: 'plus', action: opts.onAdd },
    ...(cur
      ? [
          { label: 'OKF mode (validation + templates)', checked: cur.okf, action: opts.onToggleOkf },
          { label: 'Rescan', icon: 'refresh', action: opts.onRescan },
          { label: 'Unregister vault', icon: 'x', action: () => opts.onUnregister(cur.id) },
        ]
      : []),
  ]);
}

/** Right-click context menu on Vault `.vtab` rows (consistent with IDE/Database/API/Git). */
export function openVaultTabMenu(
  e: MouseEvent,
  index: number,
  tab: VaultTab,
  host: VaultPageChordHost,
): void {
  e.preventDefault();
  const hasOthers = host.tabs.length > 1;
  const hasRight = index >= 0 && index < host.tabs.length - 1;
  const wikilink = tab.kind === 'note' ? `[[${tab.path.replace(/\.md$/i, '')}]]` : `![[${tab.path}]]`;
  const items: MenuItem[] = [
    { label: 'Close', icon: 'x', hint: '⌘W', action: () => void host.closeTab(index) },
    { label: 'Close others', disabled: !hasOthers, action: () => void host.closeOtherTabs(index) },
    { label: 'Close to the right', disabled: !hasRight, action: () => void host.closeTabsToRight(index) },
    { label: 'Close all', action: () => void host.closeAllTabs() },
    { separator: true },
    { label: 'Copy wikilink', icon: 'link', action: () => void copyWithToast(wikilink, 'wikilink') },
    { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(tab.path, 'path') },
    { label: 'Reveal in files', icon: 'folder', action: () => void host.revealInTree(tab.path) },
  ];
  ctxMenu.show(e, items);
}

/** Claim Vault's ⌘ chords through `keyContext.pageChords` before global shell/Agents
 *  bindings (`⌘[` / `⌘]` back/forward, `⌘W` close tab, `⌘⇧F` search, `⌘O`/`⌘P` switcher, `⌘N` new note). */
export function handleVaultChord(
  e: KeyboardEvent,
  host: VaultPageChordHost,
  onNewNote: () => void,
): boolean {
  if ((!e.metaKey && !e.ctrlKey) || e.altKey || shouldIgnoreVaultShortcut(e)) return false;
  const key = e.key.toLowerCase();
  if (!e.shiftKey && (key === '[' || e.code === 'BracketLeft')) {
    e.preventDefault();
    if (host.canGoBack) void host.navigateBack();
    return true;
  }
  if (!e.shiftKey && (key === ']' || e.code === 'BracketRight')) {
    e.preventDefault();
    if (host.canGoForward) void host.navigateForward();
    return true;
  }
  if (!e.shiftKey && key === 'w') {
    if (host.activeTab >= 0 && host.tabs.length > 0) {
      e.preventDefault();
      void host.closeTab(host.activeTab);
      return true;
    }
    return false;
  }
  if (e.shiftKey && key === 'f' && host.current) {
    e.preventDefault();
    host.leftMode = 'search';
    host.searchFocusSeq += 1;
    return true;
  }
  if (!e.shiftKey && (key === 'o' || key === 'p') && host.current) {
    e.preventDefault();
    host.switcherOpen = true;
    return true;
  }
  if (!e.shiftKey && key === 'n' && host.current) {
    e.preventDefault();
    onNewNote();
    return true;
  }
  return false;
}
