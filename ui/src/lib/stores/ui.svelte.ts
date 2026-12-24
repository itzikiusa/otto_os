// Shell UI state: rail, right panel, palette, theme, zoom. Persisted bits go
// to localStorage.

import { lsGet, lsSet, ssGet, ssSet, ssRemove } from '../storage';
import { safeJsonParse } from '../safeJson';
import {
  ACTIVE_TASK_LAYOUT, clampRail, clampRight, geometryKeys, layoutKey, railKey, RIGHT_MIN,
  savedLayout, savedRail, taskLayout, workspaceLook, type TaskLayout, type WorkspaceLook,
} from '../workspaceLooks';
export { RAIL_MAX, RAIL_MIN, RIGHT_MAX, RIGHT_MIN } from '../workspaceLooks';
import { accentFill, accentText } from '../accent';
import { ambientImage, isAmbientMode, type AmbientMode } from '../ambient';
import {
  autoVerticalFor,
  clampAutoVertical,
  resolveAutoVertical,
  type AutoVerticalEngine,
  type AutoVerticalPrefs,
} from '../db-view-prefs';
import { insertFavorite, loadReconciledSidebarStorage, mergeSavedOrder, persistKnownSidebarModules, reorderAmong } from '../sidebar';
import { newId } from '../id';
import type { RightPanelTab } from '../panelTabTypes';
import { isEmbedded } from '../desktop';

export type ThemeName = 'native' | 'pro-dark' | 'warm';
export type SchemePref = 'auto' | 'light' | 'dark';
export type Direction = 'ltr' | 'rtl';
export type { RightTab, RightPanelTab } from '../panelTabTypes';
/** Browser tab host. v1 uses per-session native tabs, v2 embeds the Browser module. */
export type BrowserPanelVersion = 'v1' | 'v2';

/** Terminal font choice. 'Cousine' supplies Hebrew glyphs in every stack so RTL
 *  text stays crisp; 'system' keeps SF Mono primary (no change for English). */
export type TermFontKey = 'system' | 'cousine' | 'menlo';

export const TERM_FONT_OPTIONS: { id: TermFontKey; name: string; desc: string }[] = [
  { id: 'system', name: 'System', desc: 'Apple SF Mono — Hebrew via Cousine' },
  { id: 'cousine', name: 'Cousine', desc: 'Uniform mono with full Hebrew coverage' },
  { id: 'menlo', name: 'Menlo', desc: 'Classic macOS mono — Hebrew via Cousine' },
];

const EMOJI_FALLBACK = "'Apple Color Emoji', 'Segoe UI Emoji', 'Noto Color Emoji'";
const TERM_FONT_STACKS: Record<TermFontKey, string> = {
  // 'Cousine' sits after the Latin fonts: the browser only falls through to it
  // for codepoints SF Mono/Menlo lack (i.e. Hebrew), so Latin/code is unchanged;
  // color emoji fallbacks precede generic `monospace` so Courier doesn't hijack symbols.
  system: `'SF Mono', SFMono-Regular, Menlo, Monaco, 'Cousine', 'Courier New', ${EMOJI_FALLBACK}, monospace`,
  cousine: `'Cousine', 'SF Mono', SFMono-Regular, Menlo, ${EMOJI_FALLBACK}, monospace`,
  menlo: `Menlo, Monaco, 'Cousine', 'Courier New', ${EMOJI_FALLBACK}, monospace`,
};

const LS = {
  ...geometryKeys,
  palette: 'otto_workspace_palette',
  corners: 'otto_workspace_corners',
  theme: 'otto_theme',
  scheme: 'otto_scheme',
  direction: 'otto_direction',
  accent: 'otto_accent',
  ambient: 'otto_ambient',
  ambientPhoto: 'otto_ambient_photo',
  reduceTransparency: 'otto_reduce_transparency',
  zoom: 'otto_zoom',
  termFont: 'otto_term_font',
  termFontFamily: 'otto_term_font_family',
  rtlBidi: 'otto_term_rtl_bidi',
  termCopyOnSelect: 'otto_term_copy_on_select',
  termOptionAsMeta: 'otto_term_option_as_meta',
  termScreenReader: 'otto_term_screen_reader',
  closeTabPref: 'otto_close_tab_pref',
  termToolbar: 'otto_term_toolbar',
  browserPanelVersion: 'otto_browser_panel_version',
  browserAgentOpen: 'otto_browser_agent_open',
  /** Legacy single threshold — migrated once into `dbAutoVertical`, then removed. */
  dbAutoVerticalCols: 'otto_db_auto_vertical_cols',
  dbAutoVertical: 'otto_db_auto_vertical_by_engine',
  clientId: 'otto_client_id',
  sessionIsolation: 'otto_session_isolation',
  sidebarOrder: 'otto_sidebar_order',
  sidebarHidden: 'otto_sidebar_hidden',
  sidebarCollapsedGroups: 'otto_sidebar_groups_collapsed',
  sidebarOpenedGroups: 'otto_sidebar_groups_opened',
  sidebarFavorites: 'otto_sidebar_favorites',
  sidebarGroupOrder: 'otto_sidebar_group_order',
  apiBuilderH: 'otto_api_builder_h',
};

export const isDesktopApp = typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;

/** Read a JSON-encoded value from localStorage, falling back on miss/parse-error. */
function lsGetJson<T>(key: string, fallback: T): T {
  return safeJsonParse<T>(lsGet(key), fallback);
}

/** A persisted string list (ids): anything that isn't an array of strings —
 *  a hand-edited or corrupt value — reads as empty rather than breaking the
 *  sidebar. */
function lsGetStrings(key: string): string[] {
  const v = lsGetJson<unknown>(key, []);
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
}

// Keep the session stamp stable even when the storage write fails.
let pendingClientId: string | undefined;

/** Stable per-DEVICE id. Persisted once in localStorage and reused thereafter;
 *  identifies which browser/device started a session (see meta.client_id) so the
 *  optional session-isolation filter can show only this device's sessions. */
export function clientId(): string {
  let id = lsGet(LS.clientId);
  if (!id) {
    id = pendingClientId ??= newId();
    lsSet(LS.clientId, id);
  } else pendingClientId = undefined;
  return id;
}

/** API client builder pane height (above the response pane). */
function clampApiBuilder(px: number): number {
  const vh = typeof window !== 'undefined' ? window.innerHeight : 900;
  return Math.max(180, Math.min(Math.round(vh * 0.8), Math.round(px)));
}

function savedPhoto(): { light: string; dark: string } | null {
  const photo = lsGetJson<{ light?: unknown; dark?: unknown } | null>(LS.ambientPhoto, null);
  return photo && typeof photo.light === 'string' && typeof photo.dark === 'string'
    ? { light: photo.light, dark: photo.dark } : null;
}

function savedBrowserPanelVersion(): BrowserPanelVersion {
  return lsGet(LS.browserPanelVersion) === 'v1' && isDesktopApp && !isEmbedded ? 'v1' : 'v2';
}

function savedClosePref(): '' | 'archive' | 'delete' {
  const v = lsGet(LS.closeTabPref);
  return v === 'archive' || v === 'delete' ? v : '';
}

function savedAutoVertical(): AutoVerticalPrefs {
  const { value, migrated } = resolveAutoVertical(lsGet(LS.dbAutoVertical), lsGet(LS.dbAutoVerticalCols));
  if (migrated) {
    // Only retire the legacy key after the larger write succeeds.
    try {
      localStorage.setItem(LS.dbAutoVertical, JSON.stringify(value));
      localStorage.removeItem(LS.dbAutoVerticalCols);
    } catch { /* Retry on next launch if storage is full. */ }
  }
  return value;
}

const sidebarPrefs = ['sidebarOrder', 'sidebarHidden', 'sidebarFavorites', 'sidebarCollapsedGroups', 'sidebarOpenedGroups', 'sidebarGroupOrder'] as const;

class UiStore {
  private view = $state(savedLayout(taskLayout(ssGet(ACTIVE_TASK_LAYOUT)), lsGet));
  get look() { return this.view.look; }
  get taskLayout() { return this.view.task; }
  layoutKey(key: string): string { return layoutKey(key, this.taskLayout); }
  get rightOpen() { return this.view.rightOpen; }
  set rightOpen(open: boolean) { this.view.rightOpen = open; }
  get rightTab() { return this.view.rightTab; }
  set rightTab(tab: RightPanelTab) { this.view.rightTab = tab; }
  get rightWidth() { return this.view.rightWidth; }
  get railWidth() { return this.view.railWidth; }
  // No override means legacy installations follow their layout's palette.
  palette = $state(lsGet(LS.palette) ?? '');
  corners = $state(lsGet(LS.corners) ?? '');
  railOverride = $state<{ folded: boolean; set: (fold: boolean) => void } | null>(null);
  get railExpanded(): boolean { return this.view.preferredRail && !this.railOverride?.folded; }

  setLook(look: WorkspaceLook, palette = this.palette, corners = this.corners, task: TaskLayout | null = this.taskLayout): void {
    if (task?.id !== this.taskLayout?.id) {
      this.view = savedLayout(task, lsGet);
      this.rightRestore = 0;
      this.rightTransient = null;
      this.rightOverlayOpen = false;
      if (task) ssSet(ACTIVE_TASK_LAYOUT, task.id);
      else ssRemove(ACTIVE_TASK_LAYOUT);
    }
    if (palette !== this.palette) lsSet(LS.palette, this.palette = palette);
    if (corners !== this.corners) lsSet(LS.corners, this.corners = corners);
    this.view.look = look;
    this.view.preferredRail = savedRail(look, key => lsGet(this.layoutKey(key)));
    lsSet(this.layoutKey(LS.look), look.id);
    this.applyTheme();
  }
  /** Compact overlays are temporary, never a restored desktop preference. */
  rightOverlayMode = $state(false);
  rightOverlayOpen = $state(false);
  /** Agent-mode right panel: which Browser implementation to show (Settings →
   *  Browser). The Browser module (v2) by default; a desktop app that
   *  explicitly chose the classic per-session panel (a stored 'v1') keeps it.
   *  Off the desktop app classic would be a third-party iframe most sites
   *  refuse, so the web always gets v2 (Otto's streamed Chromium). */
  browserPanelVersion = $state(savedBrowserPanelVersion());
  /** Browser page: the agent (terminal + ask bar, the Detail pane's Agent view) is shown. */
  browserAgentOpen = $state(lsGet(LS.browserAgentOpen) === '1');
  // API client builder pane height (0 = unset → CSS default).
  apiBuilderHeight = $state(
    Number(lsGet(LS.apiBuilderH)) > 0 ? clampApiBuilder(Number(lsGet(LS.apiBuilderH))) : 0,
  );
  paletteOpen = $state(false);
  /** Which mode the palette should open in. */
  paletteMode: 'commands' | 'english' = $state('commands');
  /** Optional text to pre-fill the plain-English box with. */
  palettePrefill = $state('');
  newSessionOpen = $state(false);
  /** Open the New Session sheet pre-set to a workspace-less (scratch) session. */
  newSessionScratch = $state(false);
  /** A page's setup action continues there. General workspace creation opens Agents. */
  newWorkspaceOpen = $state<boolean | 'continue-setup'>(false);
  /** Dedicated broadcast composer (separate from the ⌘K AI orchestrator). */
  broadcastOpen = $state(false);

  /** Count of open modal-style overlays (Modal.svelte registers itself). Used
   *  so the native browser webview can hide while a modal is up — a native
   *  webview always paints above the HTML and would otherwise cover it. */
  modalCount = $state(0);
  pushModal(): void {
    this.modalCount += 1;
  }
  popModal(): void {
    this.modalCount = Math.max(0, this.modalCount - 1);
  }

  /** True when any full-screen overlay (palette / modal / new-* sheet) is open. */
  get overlayOpen(): boolean {
    return (
      this.paletteOpen ||
      this.modalCount > 0 ||
      this.newSessionOpen ||
      !!this.newWorkspaceOpen ||
      this.broadcastOpen
    );
  }

  /** Open the palette, optionally in plain-English mode with a prefill. */
  openPalette(mode: 'commands' | 'english' = 'commands', prefill = ''): void {
    this.paletteMode = mode;
    this.palettePrefill = prefill;
    this.paletteOpen = true;
  }

  /** Open the dedicated broadcast composer. */
  openBroadcast(): void {
    this.broadcastOpen = true;
  }

  theme: ThemeName = $state((lsGet(LS.theme) as ThemeName) ?? 'native');
  scheme: SchemePref = $state((lsGet(LS.scheme) as SchemePref) ?? 'auto');
  direction: Direction = $state((lsGet(LS.direction) as Direction) ?? 'ltr');
  accent: string = $state(lsGet(LS.accent) ?? '');
  /** Ambient backdrop behind the chrome + the Home desktop (lib/ambient.ts).
   *  Per device; defaults to the subtle accent wash. */
  ambient: AmbientMode = $state(
    ((v) => (isAmbientMode(v) ? v : 'subtle'))(lsGet(LS.ambient)),
  );
  /** The user's own wallpaper, already blurred + luminance-clamped per scheme
   *  (lib/wallpaper.ts) — stored on this device only, never uploaded. */
  ambientPhoto = $state(savedPhoto());
  /** Opaque chrome, no ambient backdrop (also follows the system's
   *  prefers-reduced-transparency in CSS). */
  reduceTransparency = $state(lsGet(LS.reduceTransparency) === '1');

  /** app-level zoom, 1 = 100% */
  zoom = $state(Number(lsGet(LS.zoom) ?? '1') || 1);
  /** terminal font size in px */
  termFontSize = $state(Number(lsGet(LS.termFont) ?? '13') || 13);
  /** terminal font family choice (see TERM_FONT_STACKS) */
  termFontFamily: TermFontKey = $state((lsGet(LS.termFontFamily) as TermFontKey) ?? 'system');
  /** experimental: reorder RTL (Hebrew) runs right-to-left via the browser's
   *  bidi engine. Forces xterm's DOM renderer (no WebGL) — may distort TUIs. */
  rtlBidi = $state(lsGet(LS.rtlBidi) === '1');
  /** Copy-to-clipboard automatically on text selection in the terminal. */
  termCopyOnSelect = $state(lsGet(LS.termCopyOnSelect) === '1');
  /** ⌥ sends Meta (ESC-prefixed keys: ⌥← word-jump, ⌥⌫ word-delete in
   *  shells and agent TUIs). Default ON — the long-standing behavior. Off,
   *  ⌥ composes characters as macOS does elsewhere, which keyboard layouts
   *  that type @ { } [ ] | \ or accents with ⌥ need. */
  termOptionAsMeta = $state(lsGet(LS.termOptionAsMeta) !== '0');
  /** xterm's screen-reader mode: an aria-live mirror of the output plus an
   *  accessible row tree, read by VoiceOver. Forces the DOM renderer (the
   *  WebGL canvas has no text for assistive tech). Off by default — there is
   *  no reliable way for a webview to detect a running screen reader. */
  termScreenReader = $state(lsGet(LS.termScreenReader) === '1');
  /** Show the desktop terminal toolbar (font zoom + copy-on-select). */
  termToolbar = $state(lsGet(LS.termToolbar) !== '0'); // default on
  /** Remembered End choice: '' = ask every time, 'archive' = stop the
   *  session and keep its history, 'delete' = stop it and drop the history.
   *  End always ENDS the session (closing only its view is the tab's ×, so
   *  there is no "keep running" outcome here — a legacy stored 'close' is treated as unset, so users who had
   *  remembered it are asked again under the new semantics). Set from the
   *  close-confirm dialog's "remember" checkbox; resettable in Settings →
   *  Appearance. */
  closeTabPref = $state(savedClosePref());

  /** DB Explorer: per ENGINE, a result with MORE than N columns opens in the
   *  Vertical view unless the tab has an explicit pick (0 = never). MongoDB is
   *  on (10) by default — nested, ragged documents read best one record at a
   *  time — while the SQL engines and Redis stay on the grid however wide the
   *  result is. Per device (localStorage). The first read migrates the old
   *  single-threshold key (see `resolveAutoVertical`). */
  dbAutoVertical = $state(savedAutoVertical());

  /** The auto-Vertical threshold for one engine (0 = never). */
  dbAutoVerticalFor(engine: string | null | undefined): number {
    return autoVerticalFor(this.dbAutoVertical, engine);
  }

  /** Resolved CSS font-family stack for the terminal, per the current choice. */
  get termFontStack(): string {
    return TERM_FONT_STACKS[this.termFontFamily] ?? TERM_FONT_STACKS.system;
  }

  /** Per-DEVICE session isolation: when on, the sessions list/tabs/Navigator
   *  only show sessions this device started (meta.client_id === clientId()).
   *  Other devices' sessions stay hidden here but still run on the daemon.
   *  Default off (current behavior = see all). Persisted per device. */
  sessionIsolation = $state(lsGet(LS.sessionIsolation) === '1');

  /** Sidebar personalization (per device). `sidebarOrder` is the user's full
   *  module id order (visible + hidden, so hiding never loses a slot);
   *  `sidebarHidden` is the set of ids the user has hidden. Both empty = the
   *  shipped default. `sidebarEditMode` is an ephemeral toggle (not persisted)
   *  that turns the Navigator into a reorder/show-hide list. RBAC still wins:
   *  these only ever rearrange or hide modules the user is already permitted to
   *  see — they can never reveal a feature RBAC blocks. */
  sidebarOrder: string[] = $state.raw([]);
  sidebarHidden: string[] = $state.raw([]);
  sidebarEditMode = $state(false);
  /** Favorites (per device): module ids pinned into the Navigator's first
   *  section, in the user's order. A favorite shows ONLY there (it leaves its
   *  own section). Ids the user can't currently see (RBAC, an uninstalled
   *  plugin) are kept but skipped at render — see sidebar.ts sidebarSections. */
  sidebarFavorites: string[] = $state.raw([]);
  /** The user's section order (SidebarGroupId list; Favorites is always
   *  first and never listed). Empty = the shipped order; unknown ids are
   *  ignored and new sections append (sidebar.ts resolveGroupOrder). */
  sidebarGroupOrder: string[] = $state(lsGetStrings(LS.sidebarGroupOrder));
  /** Navigator sections (SidebarSectionId) the user has folded shut. Per device;
   *  the section holding the current page is re-opened on navigation. */
  sidebarCollapsedGroups: string[] = $state.raw([]);
  /** Sections opened by hand (navUsage.svelte.ts writes them): with favorites the others start folded. */
  sidebarOpenedGroups: string[] = $state.raw(lsGetStrings(LS.sidebarOpenedGroups));
  /** Phone-only: the off-canvas Navigator drawer. Deliberately NOT persisted
   *  and NOT `railExpanded` (the desktop sidebar preference) — a phone always
   *  boots onto the page, never under the drawer. */
  navDrawerOpen = $state(false);
  constructor() { this.noteSidebarAvailable([], true); }
  /** Re-run the new-module reconcile with the user's available built-ins (installShell; boot
   *  passes none): a module counts as seen only once available, so a later grant still surfaces. */
  noteSidebarAvailable(available: string[], boot = false): void {
    const r = loadReconciledSidebarStorage(lsGet, lsGetStrings, lsSet, this.sidebarGroupOrder, available);
    if (boot || r.changed) ({ order: this.sidebarOrder, hidden: this.sidebarHidden, favorites: this.sidebarFavorites, collapsedGroups: this.sidebarCollapsedGroups } = r);
  }

  /** Fold / unfold one Navigator section. */
  toggleSidebarGroup(id: string): void {
    this.setSidebarGroupCollapsed(id, !this.sidebarCollapsedGroups.includes(id));
  }

  setSidebarGroupCollapsed(id: string, collapsed: boolean): void {
    if (collapsed === this.sidebarCollapsedGroups.includes(id)) return;
    this.sidebarCollapsedGroups = collapsed
      ? [...this.sidebarCollapsedGroups, id]
      : this.sidebarCollapsedGroups.filter((x) => x !== id);
    lsSet(LS.sidebarCollapsedGroups, JSON.stringify(this.sidebarCollapsedGroups));
  }

  /** Replace the module order with the resolved id list on screen (incl.
   *  hidden); saved ids not on screen now keep their slots (mergeSavedOrder). */
  setSidebarOrder(ids: string[]): void {
    this.sidebarOrder = mergeSavedOrder(ids, this.sidebarOrder);
    lsSet(LS.sidebarOrder, JSON.stringify(this.sidebarOrder));
  }

  /** Reorder: pull `fromId` out and reinsert it at `toId`'s position. */
  reorderSidebar(ids: string[], fromId: string, toId: string): void {
    const next = reorderAmong(ids, fromId, toId);
    if (next) this.setSidebarOrder(next);
  }

  /** Show/hide a single module. */
  toggleSidebarHidden(id: string): void {
    this.sidebarHidden = this.sidebarHidden.includes(id)
      ? this.sidebarHidden.filter((x) => x !== id)
      : [...this.sidebarHidden, id];
    lsSet(LS.sidebarHidden, JSON.stringify(this.sidebarHidden));
  }

  /** Replace the full favorites list (the saved ids, incl. ones not rendered). */
  setSidebarFavorites(ids: string[]): void {
    this.sidebarFavorites = ids;
    lsSet(LS.sidebarFavorites, JSON.stringify(ids));
  }

  /** Favorite `id` — at the end, or before `beforeId` (a drop onto a
   *  favorite). Favoriting is an explicit "I want this at hand", so a hidden
   *  module is shown again rather than becoming an invisible favorite. */
  addSidebarFavorite(id: string, beforeId?: string | null): void {
    this.setSidebarFavorites(insertFavorite(this.sidebarFavorites, id, beforeId));
    if (this.sidebarHidden.includes(id)) this.toggleSidebarHidden(id);
  }

  /** Unfavorite `id`: it returns to its own section, in its saved slot. */
  removeSidebarFavorite(id: string): void {
    if (!this.sidebarFavorites.includes(id)) return;
    this.setSidebarFavorites(this.sidebarFavorites.filter((x) => x !== id));
  }

  toggleSidebarFavorite(id: string): void {
    if (this.sidebarFavorites.includes(id)) this.removeSidebarFavorite(id);
    else this.addSidebarFavorite(id);
  }

  /** Replace the section order (the full resolved SidebarGroupId list). */
  setSidebarGroupOrder(ids: string[]): void {
    this.sidebarGroupOrder = ids;
    lsSet(LS.sidebarGroupOrder, JSON.stringify(ids));
  }

  /** Restore the shipped default: module and section order, everything
   *  visible and unfolded, no favorites. */
  resetSidebar(): void {
    for (const prop of sidebarPrefs) {
      this[prop] = [];
      lsSet(LS[prop], '[]');
    }
    persistKnownSidebarModules(lsSet);
  }

  toggleSidebarEdit(): void {
    this.sidebarEditMode = !this.sidebarEditMode;
  }

  setSessionIsolation(on: boolean): void {
    lsSet(LS.sessionIsolation, on ? '1' : '0');
    this.applySessionIsolation(on);
  }

  private applySessionIsolation(on: boolean): void {
    if (this.sessionIsolation === on) return;
    this.sessionIsolation = on;
    // Re-apply the filter immediately — the current workspace's list AND the
    // all-workspaces sidebar groups, which are loaded separately.
    void import('./workspace.svelte').then(({ ws }) => {
      void ws.refreshSessions();
      void ws.refreshOtherSessions();
    });
  }

  /** resolved light|dark after applying `auto` */
  resolvedScheme: 'light' | 'dark' = $state('dark');

  private media: MediaQueryList | null = null;

  toggleRail(): void {
    this.view.preferredRail = !this.railExpanded;
    if (this.railOverride) {
      this.railOverride.folded = !this.view.preferredRail;
      this.railOverride.set(!this.view.preferredRail);
    }
    lsSet(this.layoutKey(railKey(this.look)), this.railExpanded ? '1' : '0');
  }
  /** Page-local view of the workspace panel. Never persist it across pages. */
  rightTransient: { open: boolean; tab: RightPanelTab } | null = $state(null);
  /** What the Side panel shows now: the page's transient view, else the saved state. */
  get rightOpenNow(): boolean {
    if (this.rightOverlayMode) return this.rightOverlayOpen;
    return this.rightTransient?.open ?? this.rightOpen;
  }
  get rightTabNow(): RightPanelTab { return this.rightTransient?.tab ?? this.rightTab; }

  /** Cold compact layouts stay closed. A live reader survives a resize. */
  resetDrawers(compact: boolean, resizing = false): void {
    const keepReader = resizing && compact && this.rightOpenNow;
    this.navDrawerOpen = false;
    this.rightOverlayMode = compact;
    this.rightOverlayOpen = keepReader;
  }

  // The shared button and shortcut follow the current reader, even after close.
  pagePanel = $state.raw<{ id: string; readonly open: boolean; toggle(): void } | null>(null);
  get sidePanelOpen(): boolean { return this.rightOpenNow || !!this.pagePanel?.open; }
  toggleRight(): void {
    if (this.pagePanel && !this.rightOpenNow) this.pagePanel.toggle();
    else this.setRight(!this.rightOpenNow, this.rightTabNow);
  }
  openRight(tab: RightPanelTab): void { this.setRight(true, tab); }

  /** Set open + tab together (a rail click), persisting both. */
  setRight(open: boolean, tab: RightPanelTab): void {
    this.rightTransient = null;
    this.rightTab = tab;
    if (this.rightOverlayMode) {
      this.rightOverlayOpen = open;
      return;
    }
    this.rightOpen = open;
    lsSet(this.layoutKey(LS.right), open ? '1' : '0');
    lsSet(this.layoutKey(LS.rightTab), tab);
  }

  /** `persist=false` while a drag is live — localStorage is written once, on release. */
  setRightWidth(px: number, persist = true): void {
    this.view.rightWidth = clampRight(px);
    if (persist) lsSet(this.layoutKey(LS.rightWidth), String(this.rightWidth));
  }

  /** Width to restore to when un-expanding the right panel. */
  private rightRestore = 0;
  toggleRightWide(wide: number): void {
    if (this.rightWidth >= wide) {
      const restore = this.rightRestore || 360;
      this.setRightWidth(restore < wide ? restore : RIGHT_MIN);
    } else {
      this.rightRestore = this.rightWidth;
      this.setRightWidth(wide);
    }
  }


  /** `persist=false` while a drag is live — localStorage is written once, on release. */
  setRailWidth(px: number, persist = true): void {
    this.view.railWidth = clampRail(px);
    if (persist) lsSet(this.layoutKey(LS.railWidth), String(this.railWidth));
  }

  setApiBuilderHeight(px: number, persist = true): void {
    this.apiBuilderHeight = clampApiBuilder(px);
    if (persist) lsSet(LS.apiBuilderH, String(this.apiBuilderHeight));
  }
  /** Back to the CSS default (max-height: 60%). */
  resetApiBuilderHeight(): void {
    this.apiBuilderHeight = 0;
    lsSet(LS.apiBuilderH, '0');
  }
  setBrowserPanelVersion(v: BrowserPanelVersion): void {
    this.browserPanelVersion = isDesktopApp && !isEmbedded ? v : 'v2';
    lsSet(LS.browserPanelVersion, v);
  }
  setBrowserAgentOpen(on: boolean): void {
    this.browserAgentOpen = on;
    lsSet(LS.browserAgentOpen, on ? '1' : '0');
  }

  setTheme(theme: ThemeName): void {
    this.theme = theme;
    lsSet(LS.theme, theme);
    this.applyTheme();
  }

  setScheme(scheme: SchemePref): void {
    this.scheme = scheme;
    lsSet(LS.scheme, scheme);
    this.applyTheme();
  }

  setAccent(accent: string): void {
    this.accent = accent;
    lsSet(LS.accent, accent);
    this.applyTheme();
  }

  setAmbient(mode: AmbientMode): void {
    this.ambient = mode;
    lsSet(LS.ambient, mode);
    this.applyTheme();
  }

  /** Store (or clear) the processed wallpaper photo. Returns false when the
   *  browser refused to store it (quota) — the caller says so. */
  setAmbientPhoto(photo: { light: string; dark: string } | null): boolean {
    try {
      if (photo) localStorage.setItem(LS.ambientPhoto, JSON.stringify(photo));
      else localStorage.removeItem(LS.ambientPhoto);
    } catch {
      return false;
    }
    this.ambientPhoto = photo;
    if (photo) this.setAmbient('wallpaper');
    else this.applyTheme();
    return true;
  }

  setReduceTransparency(on: boolean): void {
    this.reduceTransparency = on;
    lsSet(LS.reduceTransparency, on ? '1' : '0');
    this.applyTheme();
  }

  setDirection(direction: Direction): void {
    this.direction = direction;
    lsSet(LS.direction, direction);
    this.applyTheme();
  }

  zoomIn(): void {
    this.setZoom(Math.min(2, Math.round((this.zoom + 0.1) * 10) / 10));
  }
  zoomOut(): void {
    this.setZoom(Math.max(0.6, Math.round((this.zoom - 0.1) * 10) / 10));
  }
  zoomReset(): void {
    this.setZoom(1);
  }
  private setZoom(z: number): void {
    this.zoom = z;
    lsSet(LS.zoom, String(z));
    void this.applyNativeZoom();
  }

  /**
   * In Rune, scale the page via the native WKWebView zoom instead of CSS
   * `zoom`. CSS `zoom` rasterizes the WebGL terminal canvas at the unscaled
   * size and then stretches it → blurry text at any zoom ≠ 100%. Native page
   * zoom re-rasterizes everything (terminal included) at the proper resolution,
   * so text stays crisp. No-op (and harmless) in the browser build, where the
   * shell falls back to CSS `zoom`. macOS support relies on `macos-private-api`.
   */
  async applyNativeZoom(): Promise<void> {
    if (!isDesktopApp) return;
    try {
      const { getCurrentWebview } = await import('#desktop/webview');
      await getCurrentWebview().setZoom(this.zoom);
    } catch {
      /* zoom permission/API unavailable — CSS fallback still applies in web */
    }
  }

  termZoomIn(): void {
    this.setTermFont(Math.min(28, this.termFontSize + 1));
  }
  termZoomOut(): void {
    this.setTermFont(Math.max(8, this.termFontSize - 1));
  }
  termZoomReset(): void {
    this.setTermFont(13);
  }
  private setTermFont(px: number): void {
    this.termFontSize = px;
    lsSet(LS.termFont, String(px));
  }

  setTermFontFamily(key: TermFontKey): void {
    this.termFontFamily = key;
    lsSet(LS.termFontFamily, key);
  }

  setRtlBidi(on: boolean): void {
    this.rtlBidi = on;
    lsSet(LS.rtlBidi, on ? '1' : '0');
  }

  setTermCopyOnSelect(on: boolean): void {
    this.termCopyOnSelect = on;
    lsSet(LS.termCopyOnSelect, on ? '1' : '0');
  }

  setTermOptionAsMeta(on: boolean): void {
    this.termOptionAsMeta = on;
    lsSet(LS.termOptionAsMeta, on ? '1' : '0');
  }

  setTermScreenReader(on: boolean): void {
    this.termScreenReader = on;
    lsSet(LS.termScreenReader, on ? '1' : '0');
  }

  setTermToolbar(on: boolean): void {
    this.termToolbar = on;
    lsSet(LS.termToolbar, on ? '1' : '0');
  }

  setCloseTabPref(pref: '' | 'archive' | 'delete'): void {
    this.closeTabPref = pref;
    lsSet(LS.closeTabPref, pref);
  }

  setDbAutoVertical(engine: AutoVerticalEngine, n: number): void {
    this.dbAutoVertical = { ...this.dbAutoVertical, [engine]: clampAutoVertical(n) };
    lsSet(LS.dbAutoVertical, JSON.stringify(this.dbAutoVertical));
  }

  /** Apply data-theme/data-scheme attrs and accent override on <html>. */
  applyTheme(): void {
    if (typeof document === 'undefined') return;
    if (!this.media) {
      this.media = window.matchMedia('(prefers-color-scheme: dark)');
      this.media.addEventListener('change', () => this.applyTheme());
    }
    // Pro Dark is always dark: resolve it that way so scheme-aware consumers
    // (terminal palette, CodeMirror, D2/Excalidraw, [data-scheme] CSS) match.
    const resolved: 'light' | 'dark' =
      this.theme === 'pro-dark'
        ? 'dark'
        : this.scheme === 'auto'
          ? this.media.matches
            ? 'dark'
            : 'light'
          : this.scheme;
    this.resolvedScheme = resolved;
    const el = document.documentElement;
    const palette = this.palette ? workspaceLook(this.palette) : this.look;
    el.setAttribute('data-look', this.look.id);
    el.setAttribute('data-palette', palette.id);
    el.setAttribute('data-corners', this.corners);
    el.setAttribute('data-theme', this.theme);
    el.setAttribute('data-scheme', resolved);
    // Document direction (RTL support). CSS uses logical properties so the
    // layout mirrors automatically when this flips to 'rtl'.
    el.dir = this.direction;
    // Clear stale inline --accent before the single style read so computed
    // --accent reflects the active theme when no custom accent is set.
    const override = this.accent || (resolved === 'dark' ? palette.darkAccent : palette.accent);
    if (!override) el.style.removeProperty('--accent');

    // Single computed-style pass: read all tokens before mutating inline styles.
    const colors = getComputedStyle(el);
    const bg = colors.getPropertyValue('--bg').trim();
    const accent = override || colors.getPropertyValue('--accent').trim();
    const fill = override ? accentFill(override) : null;
    const accentLabel = override
      ? accentText(override, colors.getPropertyValue('--text').trim(),
          [bg, '--bg-sidebar', '--surface', '--surface-2', '--surface-3'].map((k, i) => (i === 0 ? k : colors.getPropertyValue(k).trim())))
      : null;

    if (override) el.style.setProperty('--accent', override);
    // A custom accent carries its own contrast-checked button fill/text pair.
    for (const [prop, v] of [['--accent-solid', fill?.solid], ['--accent-contrast', fill?.contrast], ['--accent-text', accentLabel]] as const) {
      if (v) el.style.setProperty(prop, v);
      else el.style.removeProperty(prop);
    }
    // Ambient backdrop: generated from the accent actually in effect (a custom
    // one, else the theme's own) and the resolved scheme. `--ambient-art` feeds
    // the `--ambient-image` token, which reduced transparency turns off.
    const photo = this.ambientPhoto ? this.ambientPhoto[resolved] : null;
    el.style.setProperty('--ambient-art', ambientImage(this.ambient, accent, resolved, photo));
    el.setAttribute('data-ambient', this.ambient);
    if (this.reduceTransparency) el.setAttribute('data-transparency', 'reduced');
    else el.removeAttribute('data-transparency');
    // The browser/PWA chrome colour follows the page (index.html ships a
    // static dark one; public/theme-boot.js sets a first guess pre-paint).
    if (bg) document.querySelector('meta[name="theme-color"]')?.setAttribute('content', bg);
  }

  /**
   * Re-read the appearance + terminal preferences another document of THIS
   * window wrote — the side-by-side pane is a second document (an iframe) on
   * the same origin, so a theme picked in a Settings pane on one side reaches
   * the other through the `storage` event (lib/stores/sidePane.svelte.ts).
   * Returns true when `key` was one of them (and was applied).
   */
  reloadAppearance(key: string | null): boolean {
    // Only a full storage clear should replace unrelated in-memory choices.
    const changed = (name: string) => key === null || key === name;
    for (const prop of sidebarPrefs) {
      if (changed(LS[prop])) this[prop] = lsGetStrings(LS[prop]);
      if (key === LS[prop]) return true;
    }
    if (changed(LS.dbAutoVertical)) this.dbAutoVertical = savedAutoVertical();
    if (changed(LS.sessionIsolation)) this.applySessionIsolation(lsGet(LS.sessionIsolation) === '1');
    if (changed(LS.browserPanelVersion)) this.browserPanelVersion = savedBrowserPanelVersion();
    if (changed(LS.closeTabPref)) this.closeTabPref = savedClosePref();
    if (changed(LS.rtlBidi)) this.rtlBidi = lsGet(LS.rtlBidi) === '1';
    if (changed(LS.termCopyOnSelect)) this.termCopyOnSelect = lsGet(LS.termCopyOnSelect) === '1';
    if (changed(LS.termOptionAsMeta)) this.termOptionAsMeta = lsGet(LS.termOptionAsMeta) !== '0';
    if (changed(LS.termScreenReader)) this.termScreenReader = lsGet(LS.termScreenReader) === '1';
    if (changed(LS.termToolbar)) this.termToolbar = lsGet(LS.termToolbar) !== '0';
    if (changed(LS.termFont)) this.termFontSize = Number(lsGet(LS.termFont) ?? '13') || 13;
    if (changed(LS.termFontFamily)) this.termFontFamily = (lsGet(LS.termFontFamily) as TermFontKey) ?? 'system';
    if (key && [LS.dbAutoVertical, LS.sessionIsolation, LS.browserPanelVersion, LS.closeTabPref, LS.rtlBidi,
      LS.termCopyOnSelect, LS.termOptionAsMeta, LS.termScreenReader, LS.termToolbar, LS.termFont, LS.termFontFamily].includes(key)) return true;
    const lookKey = this.layoutKey(LS.look);
    if (key !== null && ![lookKey, LS.palette, LS.corners, LS.theme, LS.scheme, LS.direction,
      LS.accent, LS.ambient, LS.ambientPhoto, LS.reduceTransparency].includes(key)) return false;
    if (changed(LS.palette)) this.palette = lsGet(LS.palette) ?? '';
    if (changed(LS.corners)) this.corners = lsGet(LS.corners) ?? '';
    if (changed(lookKey)) {
      this.view.look = workspaceLook(lsGet(lookKey) ?? this.taskLayout?.look ?? null);
      this.view.preferredRail = savedRail(this.look, key => lsGet(this.layoutKey(key)));
    }
    if (changed(LS.theme)) this.theme = (lsGet(LS.theme) as ThemeName) ?? 'native';
    if (changed(LS.scheme)) this.scheme = (lsGet(LS.scheme) as SchemePref) ?? 'auto';
    if (changed(LS.direction)) this.direction = (lsGet(LS.direction) as Direction) ?? 'ltr';
    if (changed(LS.accent)) this.accent = lsGet(LS.accent) ?? '';
    if (changed(LS.ambient)) {
      const amb = lsGet(LS.ambient);
      this.ambient = isAmbientMode(amb) ? amb : 'subtle';
    }
    if (changed(LS.ambientPhoto)) this.ambientPhoto = savedPhoto();
    if (changed(LS.reduceTransparency)) this.reduceTransparency = lsGet(LS.reduceTransparency) === '1';
    this.applyTheme();
    return true;
  }
}

export const ui = new UiStore();
