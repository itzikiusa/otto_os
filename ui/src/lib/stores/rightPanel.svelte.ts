// The Side panel's context, shared by the on-demand inspector drawer
// (shell/RightPanel.svelte), its Git / Files tabs and the ⌘K commands:
//   • where it is — inside an agent session or active thread, Git and Files
//     follow its cwd/worktree; on any other page they work in a workspace
//     folder the user can change (one pick per workspace, persisted);
//   • which tabs exist here — shell tabs (including Workspace Info outside
//     sessions) + page-contributed tabs, plus the user's open tabs strip;
//   • per-tab width memory (persisted per device).
import type { Component } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import type { IconName } from '../components/Icon.svelte';
import {
  contextFolder,
  defaultTabWidth,
  parseFolderPicks,
  parseTabWidths,
  prunePicks,
  shownRightTab,
  visibleRightTabs,
  withFolderPick,
  type PageTabId,
  type RightTabDef,
} from '../rightTabs';
import {
  addOpenTab,
  keepOnlyOpenTab,
  parseOpenTabs,
  removeOpenTab,
  resolveOpenTabs,
} from '../../shell/rightPanelTabs';
import { lsGet, lsSet } from '../storage';
import { router } from '../router.svelte';
import { ui } from './ui.svelte';
import { ws } from './workspace.svelte';

export const LS_PICKS = 'otto_right_folder';
export const LS_TAB_WIDTHS = 'otto_right_tab_widths';
export const LS_OPEN_TABS = 'otto_right_open_tabs';

export interface PageTab {
  id: PageTabId;
  label: string;
  icon: IconName;
  // Pages hand in their own panel component (each takes its own props).
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  component: Component<any>;
  props?: Record<string, unknown>;
  /** The person explicitly showed (true) or hid (false) THIS tab from the
   *  rail or the panel's collapse — the page's own preference to remember. */
  onshow?: (shown: boolean) => void;
}

/** One rail entry: a shell tab or a page tab. */
export interface RailTab {
  id: string;
  label: string;
  icon: IconName;
  page: boolean;
}

class RightPanelStore {
  /** Tabs the mounted page contributes (rendered above the shell tabs). */
  pageTabs: PageTab[] = $state.raw([]);
  /** Folder picked per workspace for the panel outside sessions. */
  picks: Record<string, string> = $state(parseFolderPicks(lsGet(LS_PICKS)));
  /** Per-tab remembered panel widths (px). */
  tabWidths: Record<string, number> = $state(parseTabWidths(lsGet(LS_TAB_WIDTHS)));
  /** Tabs currently open in the inspector drawer header strip (persisted per device). */
  openTabIds: string[] = $state(parseOpenTabs(lsGet(LS_OPEN_TABS)));

  /** The folder of each chat pane on the Agents canvas, published by the pane. */
  readonly paneFolders = new SvelteMap<string, string>();

  /** The Agents page (the bare route is Agents too) with an agent session focused. */
  readonly session = $derived(
    (router.module === '' || router.module === 'agents') && ws.activeSession?.kind === 'agent',
  );
  readonly module = $derived(router.module === '' ? 'agents' : router.module);
  /** Focused thread's folder/worktree — works on BOTH Agents chat panes and the Threads page. */
  readonly threadFolder = $derived.by(() => {
    if (this.module === 'agents' && !this.session && ws.activeSessionId) {
      return this.paneFolders.get(ws.activeSessionId) ?? null;
    }
    if (this.module === 'threads') {
      const tid = ws.activeThreadId ?? router.parts[1] ?? null;
      if (!tid) return null;
      return this.paneFolders.get(tid) ?? ws.getAnySession(tid)?.cwd ?? null;
    }
    return null;
  });

  /** Folder the Git and Files tabs use. */
  readonly folder = $derived(
    this.threadFolder ??
      contextFolder({
        session: this.session,
        sessionCwd: ws.activeSession?.cwd,
        picked: ws.currentId ? this.picks[ws.currentId] : null,
        workspaceRoot: ws.current?.root_path,
      }),
  );
  /** The folder is a pick (not the workspace root): show "Use workspace folder". */
  readonly picked = $derived(!this.session && !this.threadFolder && !!ws.currentId && !!this.picks[ws.currentId]);

  /** All shell tabs eligible here. */
  readonly allShellTabs: RightTabDef[] = $derived(
    visibleRightTabs({
      module: this.module,
      session: this.session,
      browserVersion: ui.browserPanelVersion,
      workspaceInfo: true,
    }),
  );

  readonly shellTabs: RightTabDef[] = $derived(this.allShellTabs);

  /** Tab picker order: the page's own tabs first, then the shell's. */
  readonly tabs: RailTab[] = $derived([
    ...this.pageTabs.map((t) => ({ id: t.id, label: t.label, icon: t.icon, page: true })),
    ...this.shellTabs.map((t) => ({ id: t.id, label: t.label, icon: t.icon, page: false })),
  ]);
  /** What the open panel shows (the chosen tab, or the first one available here). */
  readonly shown = $derived(shownRightTab(ui.rightTabNow, this.tabs.map((t) => t.id)));
  /** Open tabs currently shown in the inspector's header tab bar. */
  readonly openTabs: RailTab[] = $derived(resolveOpenTabs(this.tabs, this.openTabIds, this.shown));

  /** Preferred width for `tabId`: saved per-tab width, else the tab's ergonomic default. */
  widthFor(tabId: string | null): number {
    if (tabId && typeof this.tabWidths[tabId] === 'number') return this.tabWidths[tabId];
    return defaultTabWidth(tabId);
  }

  /** Record `tabId`'s width (`persist=false` during live drag). */
  setTabWidth(tabId: string | null, px: number, persist = true): void {
    if (!tabId) return;
    const w = Math.round(px);
    if (this.tabWidths[tabId] !== w) {
      this.tabWidths = { ...this.tabWidths, [tabId]: w };
    }
    if (persist) lsSet(LS_TAB_WIDTHS, JSON.stringify(this.tabWidths));
  }

  /** Reset `tabId` back to its ergonomic default width. */
  resetTabWidth(tabId: string | null): number {
    if (tabId && tabId in this.tabWidths) {
      const { [tabId]: _drop, ...rest } = this.tabWidths;
      this.tabWidths = rest;
      lsSet(LS_TAB_WIDTHS, JSON.stringify(this.tabWidths));
    }
    return defaultTabWidth(tabId);
  }

  ensureOpenTab(id: string | null): void {
    if (!id) return;
    const next = addOpenTab(this.openTabIds, id);
    if (next === this.openTabIds) return;
    this.openTabIds = next;
    lsSet(LS_OPEN_TABS, JSON.stringify(next));
  }

  closeOpenTab(closingId: string): string | null {
    const res = removeOpenTab(
      this.openTabIds,
      this.tabs.map((t) => t.id),
      closingId,
      this.shown,
    );
    this.openTabIds = res.openIds;
    lsSet(LS_OPEN_TABS, JSON.stringify(res.openIds));
    return res.nextActive;
  }

  closeOtherTabs(keepId: string): void {
    const next = keepOnlyOpenTab(this.openTabIds, keepId);
    if (next === this.openTabIds) return;
    this.openTabIds = next;
    lsSet(LS_OPEN_TABS, JSON.stringify(next));
  }

  /** Contribute a tab while the page is mounted; returns the unregister. */
  register(tab: PageTab): () => void {
    this.pageTabs = [...this.pageTabs.filter((t) => t.id !== tab.id), tab];
    return () => {
      this.pageTabs = this.pageTabs.filter((t) => t !== tab);
    };
  }

  /** Can `id` be shown here? (⌘K "Open <tab> panel" asks before opening.) */
  available(id: string): boolean {
    return this.tabs.some((t) => t.id === id);
  }

  /** Point the panel at `path` for the current workspace (`null`: its root). */
  pickFolder(path: string | null): void {
    const id = ws.currentId;
    if (!id) return;
    this.picks = withFolderPick(parseFolderPicks(lsGet(LS_PICKS)), id, path);
    lsSet(LS_PICKS, JSON.stringify(this.picks));
  }

  /** Another window changed the picks (storage event). */
  reloadPicks(): void {
    this.picks = parseFolderPicks(lsGet(LS_PICKS));
  }

  /** Forget picks of workspaces that no longer exist (`ids`: the live list). */
  prunePicks(ids: readonly string[]): void {
    const stored = parseFolderPicks(lsGet(LS_PICKS));
    const next = prunePicks(stored, ids);
    if (next !== stored) lsSet(LS_PICKS, JSON.stringify(next));
    this.picks = next;
  }
}

export const rightPanel = new RightPanelStore();
