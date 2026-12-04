// Context-menu item builders for shell/RightPanel.svelte, loaded on first click.
import type { MenuItem } from '../lib/contextmenu.svelte';
import { FULL_PAGE_ROUTES } from '../lib/rightTabs';
import type { RailTab } from '../lib/stores/rightPanel.svelte';

export type TabBadge = { kind: 'count'; n: number; tone?: 'warn' } | { kind: 'dot'; tone: 'working' | 'error' | 'subtle' } | null;

export function buildAddTabItems(
  tabs: readonly RailTab[],
  shown: string | null,
  tabBadge: (id: string) => TabBadge,
  selectTab: (id: string) => void,
): MenuItem[] {
  const items: MenuItem[] = [];
  for (let i = 0; i < tabs.length; i++) {
    const t = tabs[i];
    if (i > 0 && tabs[i - 1].page && !t.page) items.push({ separator: true });
    const b = tabBadge(t.id);
    const hint = b?.kind === 'count' ? (b.n > 99 ? '99+' : String(b.n)) : undefined;
    items.push({
      label: t.label,
      icon: t.icon,
      hint,
      checked: shown === t.id,
      action: () => selectTab(t.id),
    });
  }
  return items;
}

export function buildTabMenuItems(
  tab: RailTab,
  openTabCount: number,
  actions: {
    openRoute: (route: string) => void;
    closeTab: (id: string) => void;
    closeOtherTabs: (id: string) => void;
  },
): MenuItem[] {
  const items: MenuItem[] = [];
  if (!tab.page) {
    const fullRoute = FULL_PAGE_ROUTES[tab.id];
    if (fullRoute) {
      items.push({ label: `Open ${tab.label} full page`, icon: 'external', action: () => actions.openRoute(fullRoute) });
    }
  }
  items.push({ label: `Close ${tab.label}`, icon: 'x', action: () => actions.closeTab(tab.id) });
  if (openTabCount > 1) {
    items.push({
      label: 'Close other tabs',
      icon: 'x',
      action: () => actions.closeOtherTabs(tab.id),
    });
  }
  return items;
}

export function buildPanelMenuItems(
  shownTab: RailTab | null,
  opts: {
    forceOpen: boolean;
    rightWide: boolean;
    openTabCount: number;
    openRoute: (route: string) => void;
    toggleWide: () => void;
    resetWidth: () => void;
    closeTab: (id: string) => void;
    closeOtherTabs: (id: string) => void;
  },
): MenuItem[] {
  const items: MenuItem[] = [];
  if (shownTab && !shownTab.page) {
    const fullRoute = FULL_PAGE_ROUTES[shownTab.id];
    if (fullRoute) {
      items.push({ label: `Open ${shownTab.label} full page`, icon: 'external', action: () => opts.openRoute(fullRoute) });
    }
  }
  if (!opts.forceOpen) {
    items.push({
      label: opts.rightWide ? 'Restore panel width' : 'Expand panel',
      icon: opts.rightWide ? 'minimize' : 'maximize',
      action: opts.toggleWide,
    });
    items.push({
      label: 'Reset panel width',
      icon: 'refresh',
      action: opts.resetWidth,
    });
  }
  if (shownTab && opts.openTabCount > 1) {
    if (items.length > 0) items.push({ separator: true });
    items.push({ label: `Close ${shownTab.label}`, icon: 'x', action: () => opts.closeTab(shownTab.id) });
    items.push({
      label: 'Close other tabs',
      icon: 'x',
      action: () => opts.closeOtherTabs(shownTab.id),
    });
  }
  return items;
}

export function buildFolderMenuItems(opts: {
  root: string;
  folder: string;
  picked: boolean;
  repos: readonly { name: string; path?: string | null }[];
  otherWorkspaces: readonly { name: string; root_path?: string | null }[];
  pickFolder: (path: string | null) => void;
  openPicker: () => void;
}): { items: MenuItem[]; filter: boolean } {
  const { root, folder, picked, repos, otherWorkspaces, pickFolder, openPicker } = opts;
  const items: MenuItem[] = [
    {
      label: root ? `Workspace folder · ${root.split('/').filter(Boolean).at(-1) ?? root}` : 'Workspace folder',
      icon: 'folder',
      checked: !picked,
      disabled: !root,
      title: root || 'This workspace has no folder. Choose one below.',
      pinned: true,
      action: () => pickFolder(null),
    },
    { label: 'Choose folder…', icon: 'folder', pinned: true, action: openPicker },
  ];
  if (repos.length) {
    items.push({ separator: true, pinned: true });
    for (const r of repos) {
      if (!r.path) continue;
      items.push({ label: r.name, icon: 'branch', hint: 'repository', title: r.path, checked: folder === r.path, action: () => pickFolder(r.path!) });
    }
  }
  if (otherWorkspaces.length) {
    items.push({ separator: true, pinned: true });
    for (const w of otherWorkspaces) {
      if (!w.root_path) continue;
      items.push({ label: w.name, icon: 'folder', hint: 'workspace', title: w.root_path, checked: folder === w.root_path, action: () => pickFolder(w.root_path!) });
    }
  }
  return { items, filter: repos.length + otherWorkspaces.length > 8 };
}
