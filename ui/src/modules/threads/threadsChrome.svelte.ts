import { safeJsonParse } from '../../lib/safeJson.ts';
// Threads' page chrome beyond the thread store (kept apart so neither file
// outgrows its line cap): the right panel's opened surfaces, the sheets over
// the page, the stage's alternate view, the bottom terminal drawer and the
// floating project card. Per-viewer prefs in localStorage; sheets and the
// stage view are never persisted.
import { ui } from '../../lib/stores/ui.svelte';
import type { ThreadsInspectorTab } from './threadsStore.svelte';
import { threadPrefs } from './runtime/threadPrefs.svelte';

const KEY = 'otto_threads_chrome_v1';

interface Persisted {
  surfaces?: ThreadsInspectorTab[];
  cardVisible?: boolean;
  reading?: boolean;
  terminalOpen?: boolean;
  terminalIds?: string[];
  terminalSplit?: boolean;
  lastProjectByWs?: Record<string, string>;
  gridColRatio?: number;
  gridRowRatio?: number;
  closedFolders?: Record<string, boolean>;
  /** Moved to threadPrefs.subagentIn (read once, then dropped). */
  subagentsIn?: 'panel' | 'main';
}

const clampGridRatio = (pct: number): number => Math.max(25, Math.min(75, Math.round(pct)));

const SURFACES: readonly ThreadsInspectorTab[] = ['files', 'changes', 'pr', 'side', 'connections', 'browser', 'flow'];

function read(): Persisted {
  try {
    const v: unknown = safeJsonParse<unknown>(localStorage.getItem(KEY), {});
    return v && typeof v === 'object' ? (v as Persisted) : {};
  } catch {
    return {};
  }
}

class ThreadsChrome {
  /** Surfaces open as tabs in the right panel; empty = the launcher. */
  surfaces = $state.raw<ThreadsInspectorTab[]>([]);
  /** The right panel takes the whole content area. */
  maximized = $state(false);
  /** A sheet over the page (Settings / Usage). */
  sheet = $state<'settings' | 'usage' | null>(null);
  /** The stage shows this instead of the thread / new-thread view. */
  stageView = $state<'prs' | null>(null);
  /** Explicit sidebar navigation, separate from changes in pane focus. */
  threadReveal = $state.raw<{ id: string; filters: string } | null>(null);
  /** Floating project card on the stage (top-bar toggle, remembered). */
  private cardChoice = $state<boolean | undefined>();
  get cardVisible(): boolean {
    return this.cardChoice ?? !['paper', 'focus', 'grid', 'index'].includes(ui.look.id);
  }
  /** A narrower stage for the focused conversation, keeping the working panes mounted. */
  reading = $state(false);
  setReading(on: boolean): void {
    this.reading = on;
    this.save();
  }
  /** Bottom terminal drawer under the stage. */
  terminalOpen = $state(false);
  terminalIds = $state.raw<string[]>([]);
  terminalActive = $state<string | null>(null);
  terminalSplit = $state(false);
  /** Folder of the last thread started per workspace (Scratch included): the
   *  new-thread stage opens there until the person picks another. */
  lastProjectByWs = $state<Record<string, string>>({});
  /** The subagent open as the right panel's tab (not remembered). */
  subagentId = $state<string | null>(null);
  /** A provider-native subagent (Claude Agent/Task, agy swarm) open in the right panel's Subagent tab. */
  subagentTask = $state<{ sessionId: string; itemId: string; title: string } | null>(null);
  selectSubagentTask(sessionId: string, itemId: string, title: string): void {
    this.subagentId = null;
    this.subagentTask = { sessionId, itemId, title };
  }

  /** Pane temporarily zoomed to fill the multi-pane canvas (not persisted). */
  zoomedPaneId = $state<string | null>(null);
  /** Sync scroll across council panes (session-only). */
  syncScroll = $state(false);
  /** Resizable 4-up Grid split ratios (25..75, persisted). */
  gridColRatio = $state(50);
  gridRowRatio = $state(50);
  /** Collapsed project folders in Group-by-project sidebar view (persisted). */
  closedFolders = $state<Record<string, boolean>>({});
  /** The page's auto-open view overrides the remembered grouping during this visit. */
  projectGroupingOverride = $state<boolean | null>(null);
  /** Sidebar quick filter: show only threads waiting on you (session-only). */
  onlyNeedsYou = $state(false);

  constructor() {
    const p = read();
    this.reading = p.reading === true;
    if (Array.isArray(p.surfaces)) this.surfaces = p.surfaces.filter((s) => SURFACES.includes(s));
    if (typeof p.cardVisible === 'boolean') this.cardChoice = p.cardVisible;
    if (typeof p.terminalOpen === 'boolean') this.terminalOpen = p.terminalOpen;
    if (Array.isArray(p.terminalIds)) this.terminalIds = p.terminalIds.filter((x) => typeof x === 'string');
    if (typeof p.terminalSplit === 'boolean') this.terminalSplit = p.terminalSplit;
    if (p.lastProjectByWs && typeof p.lastProjectByWs === 'object') this.lastProjectByWs = p.lastProjectByWs;
    if (typeof p.gridColRatio === 'number' && Number.isFinite(p.gridColRatio)) this.gridColRatio = clampGridRatio(p.gridColRatio);
    if (typeof p.gridRowRatio === 'number' && Number.isFinite(p.gridRowRatio)) this.gridRowRatio = clampGridRatio(p.gridRowRatio);
    if (p.closedFolders && typeof p.closedFolders === 'object') {
      const clean: Record<string, boolean> = {};
      for (const [k, v] of Object.entries(p.closedFolders)) if (typeof v === 'boolean') clean[k] = v;
      this.closedFolders = clean;
    }
    this.terminalActive = this.terminalIds[0] ?? null;
    // Where a subagent opens moved to Settings ▸ Threads (threadPrefs): carry
    // an old pick over once, unless that pref was already set.
    if (p.subagentsIn) {
      try {
        const prefs = safeJsonParse<{ subagentIn?: unknown }>(localStorage.getItem('otto_threads_prefs_v1'), {});
        if (prefs.subagentIn === undefined) threadPrefs.setSubagentIn(p.subagentsIn);
      } catch {
        /* unreadable prefs: keep the default */
      }
      this.save();
    }
  }

  private save(): void {
    try {
      const v: Persisted = {
        surfaces: this.surfaces,
        cardVisible: this.cardChoice,
        reading: this.reading,
        terminalOpen: this.terminalOpen,
        terminalIds: this.terminalIds,
        terminalSplit: this.terminalSplit,
        lastProjectByWs: this.lastProjectByWs,
        gridColRatio: this.gridColRatio,
        gridRowRatio: this.gridRowRatio,
        closedFolders: this.closedFolders,
      };
      localStorage.setItem(KEY, JSON.stringify(v));
    } catch {
      /* private mode */
    }
  }

  toggleZoomPane(id: string): void {
    this.zoomedPaneId = this.zoomedPaneId === id ? null : id;
  }

  setGridColRatio(pct: number): void {
    this.gridColRatio = clampGridRatio(pct);
    this.save();
  }

  setGridRowRatio(pct: number): void {
    this.gridRowRatio = clampGridRatio(pct);
    this.save();
  }

  toggleFolder(key: string): void {
    this.closedFolders = { ...this.closedFolders, [key]: !this.closedFolders[key] };
    this.save();
  }

  closeOtherSurfaces(keep: ThreadsInspectorTab): void {
    this.surfaces = this.surfaces.includes(keep) ? [keep] : [];
    this.save();
  }

  closeAllSurfaces(): void {
    this.surfaces = [];
    this.save();
  }

  rememberProject(wsKey: string, path: string | null): void {
    const p = (path ?? '').trim().replace(/\/+$/, '');
    if (!p || this.lastProjectByWs[wsKey] === p) return;
    this.lastProjectByWs = { ...this.lastProjectByWs, [wsKey]: p };
    this.save();
  }

  addSurface(tab: ThreadsInspectorTab): void {
    if (!this.surfaces.includes(tab)) {
      this.surfaces = [...this.surfaces, tab];
      this.save();
    }
  }

  /** Close a surface tab; returns the surface to show next (or null = launcher). */
  closeSurface(tab: ThreadsInspectorTab): ThreadsInspectorTab | null {
    const i = this.surfaces.indexOf(tab);
    this.surfaces = this.surfaces.filter((s) => s !== tab);
    this.save();
    return this.surfaces[Math.min(Math.max(i, 0), this.surfaces.length - 1)] ?? null;
  }

  toggleCard(): void {
    this.cardChoice = !this.cardVisible;
    this.save();
  }

  setTerminal(open: boolean): void {
    this.terminalOpen = open;
    this.save();
  }

  addTerminal(id: string): void {
    this.terminalIds = [...this.terminalIds.filter((x) => x !== id), id];
    this.terminalActive = id;
    this.save();
  }

  dropTerminal(id: string): void {
    const i = this.terminalIds.indexOf(id);
    this.terminalIds = this.terminalIds.filter((x) => x !== id);
    if (this.terminalActive === id) this.terminalActive = this.terminalIds[Math.max(0, i - 1)] ?? null;
    if (this.terminalIds.length < 2) this.terminalSplit = false;
    this.save();
  }

  /** Keep only terminals whose sessions still exist. */
  pruneTerminals(live: ReadonlySet<string>): void {
    const kept = this.terminalIds.filter((id) => live.has(id));
    if (kept.length === this.terminalIds.length) return;
    this.terminalIds = kept;
    if (!this.terminalActive || !kept.includes(this.terminalActive)) this.terminalActive = kept[0] ?? null;
    this.save();
  }

  toggleSplit(): void {
    this.terminalSplit = !this.terminalSplit && this.terminalIds.length > 1;
    this.save();
  }
}

export const threadsChrome = new ThreadsChrome();
