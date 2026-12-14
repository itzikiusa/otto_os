// The Side panel's context, shared by the on-demand inspector drawer
// (shell/RightPanel.svelte), its Git / Files tabs and the ⌘K commands:
//   • where it is — inside an agent session or active thread, Git and Files
//     follow its cwd/worktree; on any other page they work in a workspace
//     folder the user can change (one pick per workspace, persisted);
//   • which tabs exist here — shell tabs (including Workspace Info outside
//     sessions) + page-contributed tabs, plus the user's open tabs strip;
//   • the shell keeps one saved panel width across all tabs (ui.svelte.ts).
import { untrack, type Component } from 'svelte';
import type { SelectionSource } from '../selectionInspector';
import { SvelteMap } from 'svelte/reactivity';
import type { IconName } from '../components/Icon.svelte';
import {
  contextFolder,
  parseFolderPicks,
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
export const LS_OPEN_TABS = 'otto_right_open_tabs';

// A task starts in the person's existing workspace folders. Explicit folder
// changes after that stay with that task, just like its open tabs.
function savedPicks() {
  const picks = lsGet(ui.layoutKey(LS_PICKS));
  return parseFolderPicks(picks ?? (ui.taskLayout ? lsGet(LS_PICKS) : null));
}

export interface PageTab {
  id: PageTabId;
  label: string;
  icon: IconName;
  // Pages hand in their own panel component (each takes its own props).
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  component: Component<any> | 'page:selection';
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
  picks: Record<string, string> = $derived(savedPicks());
  /** Tabs currently open in the inspector drawer header strip (persisted per device). */
  openTabIds: string[] = $derived.by(() => {
    const saved = lsGet(ui.layoutKey(LS_OPEN_TABS));
    return saved === null && ui.taskLayout ? [...ui.taskLayout.tabs] : parseOpenTabs(saved);
  });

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

  /** Keep the existing first tab when Selection becomes available. */
  readonly tabs: RailTab[] = $derived.by(() => {
    const pages = this.pageTabs.map(({ id, label, icon }) => ({ id, label, icon, page: true }));
    return [
      ...pages.filter(t => t.id !== 'page:selection'),
      ...this.shellTabs.map((t) => ({ id: t.id, label: t.label, icon: t.icon, page: false })),
      ...pages.filter(t => t.id === 'page:selection'),
    ];
  });
  /** What the open panel shows (the chosen tab, or the first one available here). */
  readonly shown = $derived(shownRightTab(ui.rightTabNow, this.tabs.map((t) => t.id)));
  /** Open tabs currently shown in the inspector's header tab bar. */
  readonly openTabs: RailTab[] = $derived(resolveOpenTabs(this.tabs, this.openTabIds, this.shown));

  ensureOpenTab(id: string | null): void {
    if (!id) return;
    const next = addOpenTab(this.openTabIds, id);
    if (next === this.openTabIds) return;
    this.openTabIds = next;
    lsSet(ui.layoutKey(LS_OPEN_TABS), JSON.stringify(next));
  }

  closeOpenTab(closingId: string): string | null {
    const res = removeOpenTab(
      this.openTabIds,
      this.tabs.map((t) => t.id),
      closingId,
      this.shown,
    );
    this.openTabIds = res.openIds;
    lsSet(ui.layoutKey(LS_OPEN_TABS), JSON.stringify(res.openIds));
    return res.nextActive;
  }

  closeOtherTabs(keepId: string): void {
    const next = keepOnlyOpenTab(this.openTabIds, keepId);
    if (next === this.openTabIds) return;
    this.openTabIds = next;
    lsSet(ui.layoutKey(LS_OPEN_TABS), JSON.stringify(next));
  }

  /** Contribute a tab while the page is mounted; returns the unregister. */
  register(tab: PageTab): () => void {
    this.pageTabs = [...this.pageTabs.filter((t) => t.id !== tab.id), tab];
    return () => {
      this.pageTabs = this.pageTabs.filter((t) => t !== tab);
    };
  }

  /** A kept-alive page must yield the inspector when the route changes.
   * Pass the getter through untouched. Only the visible inspector reads it. */
  inspect(scope: string, read: () => SelectionSource): void {
    $effect(() => {
      if (this.module !== scope) return;
      return untrack(() => this.register({
        id: 'page:selection', component: 'page:selection', label: 'Selection', icon: 'info',
        props: { read, scope },
      }));
    });
  }

  /** Can `id` be shown here? (⌘K "Open <tab> panel" asks before opening.) */
  available(id: string): boolean {
    return this.tabs.some((t) => t.id === id);
  }

  /** Point the panel at `path` for the current workspace (`null`: its root). */
  pickFolder(path: string | null): void {
    const id = ws.currentId;
    if (!id) return;
    this.picks = withFolderPick(savedPicks(), id, path);
    lsSet(ui.layoutKey(LS_PICKS), JSON.stringify(this.picks));
  }

  /** Another window changed the picks (storage event). */
  reloadPicks(): void {
    this.picks = savedPicks();
  }

  /** Forget picks of workspaces that no longer exist (`ids`: the live list). */
  prunePicks(ids: readonly string[]): void {
    const stored = savedPicks();
    const next = prunePicks(stored, ids);
    if (next !== stored) lsSet(ui.layoutKey(LS_PICKS), JSON.stringify(next));
    this.picks = next;
  }
}

export const rightPanel = new RightPanelStore();
