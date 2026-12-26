// Browser module store: the workspace's tabs, the active tab's fetched
// reader-mode page, and per-page annotations. Like the scheduled-tasks/loops
// stores it does NOT import events.svelte.ts — the event dispatcher calls
// `browser.applyEvent(...)` on this singleton when a `browser_tab_updated` /
// `browser_annotation_added` WS event arrives.

import * as browserApi from '../api/browser';
import { nativeBrowserAvailable } from '../nativeBrowser';
import { newId } from '../id';
import { pagePrefs } from './pagePrefs.svelte';
import { browserLive } from './browserLive.svelte';
import type { BrowserAnnotation, BrowserAskReq, BrowserPage, BrowserTab, OttoEvent } from '../api/types';
import { announceModule } from '../lazyModule';
import { loadErrorText } from '../loadError';
import { keepIfSame, reconcileRead } from '../quietRead';
import { safeJsonParse } from '../safeJson.ts';
import { TypedLogins, withoutLogin } from '../webAddress';

/** localStorage key for the agent session the Browser page's dock is attached
 *  to — per workspace, so switching workspaces re-attaches to that
 *  workspace's own browser agent (or none). */
const agentKey = (wsId: string) => `otto_browser_agent_${wsId}`;

/** A tab of the strip. `local`: only this window has it — a private tab, or
 *  one a page opened for itself (a sign-in window, which must keep its opener).
 *  It is never sent to the daemon, so no other device and no agent sees it. */
export type OpenTab = BrowserTab & { local?: boolean; private?: boolean };

/** Where each live tab was last, per workspace, on this Mac: the daemon keeps
 *  the address a tab was opened at, not every link followed in it. */
const lastKey = (wsId: string) => `otto_browser_last_${wsId}`;
type LastAddresses = Record<string, { from: string; url: string; title: string }>;

/** How long a per-tab cached reader page is shown without revalidating —
 *  matches the daemon's own page-cache TTL. */
const PAGE_CACHE_FRESH_MS = 60_000;
/** Most reader pages the per-tab cache keeps (markdown only, no html). */
const PAGE_CACHE_MAX = 16;

function lsGet(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}
function lsSet(key: string, val: string | null): void {
  try {
    if (val === null) localStorage.removeItem(key);
    else localStorage.setItem(key, val);
  } catch {
    /* private mode / quota — the binding just won't persist */
  }
}

/** A `mode:"live"` tab only skips the reader fetch where something actually
 *  renders it live: the desktop app's child webview, or the daemon's
 *  streamed Chromium (browserLive). Only a daemon that predates live
 *  streaming (`supported === false`) off the desktop app falls back to
 *  reader, so the store must still fetch the page for it there. */
function isNativeLive(tab: OpenTab): boolean {
  if (tab.mode !== 'live') return false;
  if (tab.local) return true;
  if (browserLive.renderer === 'native') return nativeBrowserAvailable;
  return browserLive.supported !== false;
}

/** The web view of this Mac shows it, which this window loads itself. */
function isOnThisMac(tab: OpenTab): boolean {
  return isNativeLive(tab) && nativeBrowserAvailable && (!!tab.local || browserLive.renderer === 'native');
}

class BrowserStore {
  tabs: OpenTab[] = $state.raw([]);
  loadingTabs = $state(false);
  tabsError = $state('');
  /** The open tab's id, or null when nothing is open. */
  activeId: string | null = $state(null);
  /** The active tab's fetched page (reader mode), or null while loading/empty. */
  page: BrowserPage | null = $state.raw(null);
  loadingPage = $state(false);
  pageError = $state('');
  /** Annotations for the active tab's URL. */
  annotations: BrowserAnnotation[] = $state.raw([]);
  /** Inline error when fetching annotations fails without wiping matching marks (#105). */
  annotationsError = $state('');
  /** Identity of the page that `annotations` belongs to, so a marks-load error
   *  after navigating to another page never leaves the previous page's marks editable. */
  private annotationsOwner: { wsId: string; url: string } | null = null;
  /** The agent session the Browser page's dock is attached to (embedded
   *  terminal + ask bar), or null when none. Persisted per workspace; the
   *  view validates it against the live session list on attach. */
  agentSessionId: string | null = $state(null);
  /** Bumped whenever a mark is created from this device, so the ask bar can
   *  react (focus + hint) without the dock having to diff the list. */
  markTick = $state(0);
  /** A local file to open in the Browser page (from Home). Handed over in
   *  memory: a host path belongs in no address, log or storage. */
  fileRequest: { path: string } | null = $state.raw(null);
  private wsId = $state('');
  /** The workspace whose tabs these are. */
  get workspaceId(): string { return this.wsId; }
  /** Local tabs of workspaces the person switched away from. */
  private parked = new Map<string, OpenTab[]>();
  /** Request token for page loads: a slow fetch (up to 30 s) for tab A must
   *  not land over tab B's page — or another workspace's — after a switch. */
  private pageSeq = 0;
  private annotationSeq = 0;
  private selectionSeq = 0;
  private workspaceGeneration = 0;
  private tabsSequence = 0;
  private navigationSequence = new Map<string, number>();
  private navigationId = 0;
  // Live in-page links stay local. A repeated server snapshot of the
  // pre-redirect URL must not drive the webview back to that address.
  private localLiveUrls = new WeakMap<OpenTab, string>();
  private mergeLive(tab: OpenTab | undefined, incoming: OpenTab): OpenTab {
    if (!tab || incoming.mode !== 'live') return incoming;
    if (this.localLiveUrls.get(tab) === incoming.url) return tab;
    // The daemon does not know the title of a page this Mac shows.
    return tab.url === incoming.url && (!incoming.title || incoming.title === incoming.url) ? { ...incoming, title: tab.title } : incoming;
  }
  // Local closes can beat a create reply or an earlier update broadcast.
  private closedTabs = new Set<string>();
  // Client response guards cannot order writes at the server. Keep at most
  // one pending chain per tab; settled chains release their cache entry.
  private tabMutations = new Map<string, Promise<BrowserTab>>();

  /** `user:password@` as typed, for this Mac's web views only. */
  readonly logins = new TypedLogins();

  private patchTab(id: string, patch: Parameters<typeof browserApi.navigateTab>[1]): Promise<OpenTab> {
    const local = this.tabs.find((t) => t.id === id && t.local);
    if (local) return Promise.resolve({ ...local, ...patch });
    const previous = this.tabMutations.get(id);
    const task = previous
      ? previous.catch(() => undefined).then(() => browserApi.navigateTab(id, patch))
      : browserApi.navigateTab(id, patch);
    this.tabMutations.set(id, task);
    const release = () => { if (this.tabMutations.get(id) === task) this.tabMutations.delete(id); };
    void task.then(release, release);
    return task;
  }

  get activeTab(): OpenTab | null {
    return this.tabs.find((t) => t.id === this.activeId) ?? null;
  }

  /** Tabs or marks changed elsewhere, or events were missed: read both again
   *  without a loading state. A failed read keeps what is shown. */
  async sync(): Promise<void> {
    if (!this.wsId) return;
    await this.loadTabs(this.wsId, true);
    if (this.activeTab) await this.loadAnnotations(this.activeTab.url, true);
  }

  async loadTabs(workspaceId: string, quiet = false): Promise<void> {
    if (this.wsId !== workspaceId) {
      const locals = this.tabs.filter((t) => t.local);
      if (locals.length) this.parked.set(this.wsId, locals);
      this.wsId = workspaceId;
      this.workspaceGeneration++;
      this.navigationSequence.clear();
      this.closedTabs.clear();
      this.agentSessionId = lsGet(agentKey(workspaceId));
      // A workspace switch must not keep showing the previous workspace's
      // open page / marks (or let its in-flight page load land).
      this.pageSeq++;
      this.tabs = this.parked.get(workspaceId) ?? [];
      this.parked.delete(workspaceId);
      this.activeId = null;
      this.page = null;
      this.pageError = '';
      this.annotations = [];
      this.annotationsOwner = null;
      this.annotationsError = '';
      this.loadingPage = false;
      this.selectionSeq++;
      this.clearSummary();
    }
    const generation = this.workspaceGeneration, sequence = ++this.tabsSequence;
    const current = () => generation === this.workspaceGeneration && sequence === this.tabsSequence;
    if (!quiet) { this.loadingTabs = true; this.tabsError = ''; }
    const before = this.tabs.filter((t) => !t.local);
    const beforeAll = this.tabs;
    const selection = this.selectionSeq;
    try {
      const tabs = await browserApi.listTabs(workspaceId);
      if (!current()) return;
      this.tabsError = '';
      const previous = this.activeTab;
      const at = this.tabs.findIndex(t => t.id === this.activeId);
      const local = new Map(this.tabs.map(t => [t.id, t]));
      const last = this.lastAddresses();
      const now = this.tabs.filter((t) => !t.local);
      this.tabs = [...reconcileRead(beforeAll === this.tabs ? now : before, now, tabs.filter(t => !this.closedTabs.has(t.id))
        .map(t => keepIfSame(local.get(t.id) ?? t, local.has(t.id) ? this.mergeLive(local.get(t.id), t) : this.resume(t, last)))),
        ...this.tabs.filter((t) => t.local)];
      // Keep an explicit New Tab / local file selection across refresh.
      if (!this.activeId && (before.length || selection !== this.selectionSeq)) return;
      if (!this.activeTab) {
        // Closed elsewhere: the tab that slid into its place, as in closeTab.
        if (this.tabs.length) this.select(this.tabs[Math.min(Math.max(at, 0), this.tabs.length - 1)].id);
        // Nothing open and nothing selected: leave an address the person is
        // opening right now its turn to be selected.
        else if (this.activeId) this.deselect();
      } else this.syncActivePage(previous);
    } catch (e) {
      if (current() && !(quiet && before.length)) this.tabsError = loadErrorText(e);
    } finally {
      if (current()) this.loadingTabs = false;
    }
  }

  /** Refreshes and broadcasts can change an active URL or mode without
   *  selecting a different tab. A title-only change keeps all page state. */
  private syncActivePage(previous: BrowserTab | null): void {
    const tab = this.activeTab;
    if (!tab || (previous?.url === tab.url && previous.mode === tab.mode)) return;
    if (previous?.url !== tab.url) {
      this.clearSummary();
      if (!this.annotationsMatch(this.wsId, tab.url)) {
        this.annotations = [];
        this.annotationsOwner = null;
        this.annotationsError = '';
      }
    }
    if (isNativeLive(tab)) {
      this.pageSeq++;
      this.page = null;
      this.loadingPage = false;
      this.pageError = '';
    } else if (this.page?.url !== tab.url || !previous || isNativeLive(previous)) {
      void this.loadPage(tab.url);
    }
  }

  /** Open `url` in a new tab the way the person prefers: the full page on the
   *  Mac unless they chose Reader, Reader where nothing renders pages live. */
  async open(url: string): Promise<BrowserTab> {
    const live = nativeBrowserAvailable && browserLive.renderer === 'native' && pagePrefs.defaultView('browser', 'live') === 'live';
    return live ? this.openLiveTab(url) : this.openTab(url);
  }

  async openTab(url: string): Promise<BrowserTab> {
    const generation = this.workspaceGeneration;
    const selSeq = this.selectionSeq;
    const tab = await browserApi.createTab(this.wsId, url);
    if (generation !== this.workspaceGeneration || this.closedTabs.has(tab.id)) return tab;
    // The server's own `browser_tab_updated` broadcast for this exact create
    // can beat the HTTP response back to the client (WS push vs. awaited
    // fetch aren't ordered) — `applyEvent` may have already appended it. Dedupe
    // by id, same as `applyEvent` does for the reverse race.
    this.tabs = this.tabs.some((t) => t.id === tab.id)
      ? this.tabs.map((t) => (t.id === tab.id ? tab : t))
      : [...this.tabs, tab];
    // Do not hijack a newer user tab selection made while tab creation was in flight (#104).
    if (selSeq === this.selectionSeq) {
      this.selectionSeq++;
      this.activeId = tab.id;
      this.page = null;
      this.annotations = [];
      this.annotationsOwner = null;
      this.annotationsError = '';
      this.clearSummary();
      await this.loadPage(url);
    }
    return tab;
  }

  /** Deselect the active tab (the URL bar clears for a fresh "new tab" entry;
   *  nothing is closed or navigated until the user submits a URL). */
  deselect(): void {
    this.selectionSeq++;
    this.pageSeq++; // an in-flight reader load must not repopulate the blank tab
    this.activeId = null;
    this.page = null;
    this.annotations = [];
    this.annotationsOwner = null;
    this.annotationsError = '';
    this.pageError = '';
    this.loadingPage = false;
    this.clearSummary();
  }

  select(id: string): void {
    this.selectionSeq++;
    // The summary panel belongs to the page it summarized.
    if (id !== this.activeId) {
      this.page = null;
      this.clearSummary();
      this.annotations = [];
      this.annotationsOwner = null;
    }
    this.activeId = id;
    this.annotationsError = '';
    const tab = this.activeTab;
    // A live tab that's actually rendered natively skips the reader fetch —
    // off Rune it still falls back to reader (isNativeLive is false there).
    if (tab && !isNativeLive(tab)) {
      // Switching back to a tab is instant from the per-tab page cache; only
      // an entry older than PAGE_CACHE_FRESH_MS revalidates (in the
      // background — the cached page stays on screen meanwhile).
      const hit = this.cachedPage(tab.url);
      if (hit) {
        this.pageSeq++;
        this.page = hit.page;
        this.pageError = '';
        this.loadingPage = false;
        void this.loadAnnotations(tab.url);
        if (Date.now() - hit.at > PAGE_CACHE_FRESH_MS) void this.loadPage(tab.url, { background: true });
      } else {
        void this.loadPage(tab.url);
      }
    } else {
      this.pageSeq++;
      this.page = null;
      this.pageError = '';
      this.loadingPage = false;
    }
  }

  /** Flip tab `id`'s mode. Switching to reader loads the reader-fetched page;
   *  switching to live drops it (the view hosts a native/embedded webview
   *  instead — see BrowserView). */
  async setMode(id: string, mode: 'reader' | 'live'): Promise<void> {
    const tab = this.tabs.find((t) => t.id === id);
    if (!tab || tab.mode === mode) return;
    const generation = this.workspaceGeneration;
    // Native links update the local URL only. Carry that address into reader
    // unless a preceding explicit navigation is already writing a newer one.
    const nav = mode === 'reader' && this.localLiveUrls.has(tab) && !this.tabMutations.has(id)
      ? { url: tab.url, title: tab.title || withoutLogin(tab.url) } : {};
    const patched = await this.patchTab(id, { mode, ...nav });
    if (generation !== this.workspaceGeneration) return;
    const previous = this.activeTab;
    this.navigationSequence.delete(id);
    this.tabs = this.tabs.map((t) => (t.id === patched.id ? patched : t));
    if (id === this.activeId) this.syncActivePage(previous);
  }

  // ── Tabs only this window has ───────────────────────────────────────────

  /** A private tab: its store ends with it, and Otto keeps nothing about it. */
  openPrivateTab(url: string, opts: { background?: boolean } = {}): OpenTab {
    const id = `private-${newId()}`;
    return this.addLocal({ id, workspace_id: this.wsId, url: this.logins.keep(id, url), private: true }, !opts.background);
  }

  /** A tab a page opened for itself. The web view exists already. */
  adoptTab(tab: { id: string; workspace_id: string; url: string; private: boolean }): void {
    if (tab.workspace_id === this.wsId) { this.addLocal(tab, true); return; }
    this.parked.set(tab.workspace_id, [...(this.parked.get(tab.workspace_id) ?? []), this.localTab(tab)]);
  }

  private localTab(tab: { id: string; workspace_id: string; url: string; private: boolean }): OpenTab {
    return { ...tab, title: '', mode: 'live', created_at: new Date().toISOString(), local: true };
  }

  private addLocal(tab: { id: string; workspace_id: string; url: string; private: boolean }, select: boolean): OpenTab {
    const next = this.localTab(tab);
    this.tabs = [...this.tabs, next];
    if (select) this.select(next.id);
    return next;
  }

  /** Create a tab that opens directly in live mode (e.g. a link a live tab
   *  opens in a new one) — skips the reader fetch entirely. */
  async openLiveTab(url: string, opts: { background?: boolean } = {}): Promise<BrowserTab> {
    const generation = this.workspaceGeneration;
    const selSeq = this.selectionSeq;
    const native = nativeBrowserAvailable && browserLive.renderer === 'native';
    const tab = await browserApi.createTab(this.wsId, native ? withoutLogin(url) : url);
    if (generation !== this.workspaceGeneration || this.closedTabs.has(tab.id)) return tab;
    if (native) this.logins.keep(tab.id, url);
    const patched = await this.patchTab(tab.id, { mode: 'live' });
    if (generation !== this.workspaceGeneration || this.closedTabs.has(tab.id)) return patched;
    const previous = this.activeTab;
    this.tabs = this.tabs.some((t) => t.id === patched.id)
      ? this.tabs.map((t) => (t.id === patched.id ? this.mergeLive(t, patched) : t))
      : [...this.tabs, patched];
    // Keep the tab in the strip if the user has since selected another tab.
    if (selSeq === this.selectionSeq && !opts.background) this.select(patched.id);
    else if (this.activeId === patched.id) this.syncActivePage(previous);
    return patched;
  }

  /** Record a live tab's in-page navigation (from the native webview's
   *  on-navigation event) locally — no server round-trip per keystroke-level
   *  nav; `navigate()`/PATCH still persists explicit address-bar submits. */
  trackLiveNav(id: string, url: string, title?: string): void {
    const previous = this.tabs.find(t => t.id === id);
    if (!previous || previous.mode !== 'live' || (previous.url === url && (!title || title === previous.title))) return;
    const next = { ...previous, url, title: title || (previous.url === url ? previous.title : withoutLogin(url)) };
    if (previous.url !== url || this.localLiveUrls.has(previous)) this.localLiveUrls.set(next, this.localLiveUrls.get(previous) ?? previous.url);
    this.tabs = this.tabs.map(t => t.id === id ? next : t);
    if (id === this.activeId) this.syncActivePage(previous);
    if (!previous.local) this.keepLast();
  }

  private lastTimer: ReturnType<typeof setTimeout> | null = null;
  private lastAddresses(): LastAddresses {
    const raw = safeJsonParse<unknown>(lsGet(lastKey(this.wsId)) ?? '{}', {});
    return raw && typeof raw === 'object' && !Array.isArray(raw) ? raw as LastAddresses : {};
  }

  /** Remember where the live tabs are, so a restarted Otto reopens them there.
   *  Not a write to the daemon: another window showing the same tab would
   *  follow every link of this one. */
  private keepLast(): void {
    if (this.lastTimer) return;
    const ws = this.wsId;
    this.lastTimer = setTimeout(() => {
      this.lastTimer = null;
      if (ws !== this.wsId) return;
      const last: LastAddresses = {};
      for (const t of this.tabs) {
        const from = t.local ? undefined : this.localLiveUrls.get(t);
        if (!from || from === t.url || !/^https?:/i.test(t.url)) continue;
        last[t.id] = { from: withoutLogin(from), url: withoutLogin(t.url), title: withoutLogin(t.title) };
      }
      lsSet(lastKey(ws), Object.keys(last).length ? JSON.stringify(last) : null);
    }, 800);
  }

  /** A restored live tab goes on where it was, unless its address was changed
   *  elsewhere since. */
  private resume(tab: OpenTab, last: LastAddresses): OpenTab {
    const at = last[tab.id];
    if (tab.mode !== 'live' || !at || at.from !== withoutLogin(tab.url) || typeof at.url !== 'string' || !/^https?:\/\//i.test(at.url)) return tab;
    const next = { ...tab, url: at.url, title: typeof at.title === 'string' && at.title ? at.title : at.url };
    this.localLiveUrls.set(next, tab.url);
    return next;
  }

  async closeTab(id: string): Promise<void> {
    this.navigationSequence.delete(id);
    const wasActive = this.activeId === id;
    const previous = {
      page: this.page,
      annotations: this.annotations,
      annotationsOwner: this.annotationsOwner,
      error: this.pageError,
    };
    const workspace = this.workspaceGeneration;
    if (wasActive) {
      this.clearSummary();
      // Invalidate before either await: the old reader can finish while the
      // close request (or its preceding PATCH) is still pending.
      this.pageSeq++;
      this.annotationSeq++;
      this.page = null;
      this.annotations = [];
      this.annotationsOwner = null;
      this.pageError = '';
      this.loadingPage = false;
    }
    const sequence = this.pageSeq;
    try {
      await this.tabMutations.get(id)?.catch(() => undefined);
      if (!this.tabs.some((t) => t.id === id && t.local)) await browserApi.closeTab(id);
    } catch (e) {
      if (wasActive && this.activeId === id && this.workspaceGeneration === workspace && this.pageSeq === sequence) {
        this.page = previous.page;
        this.annotations = previous.annotations;
        this.annotationsOwner = previous.annotationsOwner;
        this.pageError = previous.error;
        const tab = this.activeTab;
        if (!this.page && tab && !isNativeLive(tab)) void this.loadPage(tab.url);
      }
      throw e;
    }
    if (workspace !== this.workspaceGeneration) return;
    this.closedTabs.add(id);
    this.logins.forget(id);
    if (this.closedTabs.size > 128) this.closedTabs.delete(this.closedTabs.values().next().value!);
    const at = this.tabs.findIndex((t) => t.id === id);
    this.tabs = this.tabs.filter((t) => t.id !== id);
    if (this.activeId === id) {
      // Like any browser: the tab that slid into the closed one's place (or
      // the new last one), not a jump back to the first tab.
      const next = this.tabs[Math.min(Math.max(at, 0), this.tabs.length - 1)];
      // A background tab can become active during the DELETE.
      this.deselect();
      this.activeId = next ? next.id : null;
      if (this.activeId) {
        const tab = this.activeTab;
        if (tab && !isNativeLive(tab)) await this.loadPage(tab.url);
        else {
          this.page = null;
          this.pageError = '';
        }
      } else {
        this.page = null;
        this.annotations = [];
        this.annotationsOwner = null;
      }
    }
  }

  /** Navigate the active tab to a new URL: fetches the page, then patches the
   *  tab (adopts the fetched title) so the tab strip + history stay in sync. */
  async navigate(url: string): Promise<void> {
    this.clearSummary();
    const tab = this.activeTab;
    if (!tab) {
      await this.openTab(url);
      return;
    }
    const generation = this.workspaceGeneration;
    const sequence = ++this.navigationId;
    this.navigationSequence.set(tab.id, sequence);
    const current = () => generation === this.workspaceGeneration && this.navigationSequence.get(tab.id) === sequence;
    if (isNativeLive(tab)) {
      // The native webview does the actual navigation (BrowserView's driver
      // effect picks up the URL change below); just persist it so the tab
      // strip and a future reload reflect it — no reader fetch.
      const patched = await this.patchTab(tab.id, { url: isOnThisMac(tab) ? this.logins.keep(tab.id, url) : url, title: withoutLogin(url) });
      if (!current()) return;
      const previous = this.activeTab;
      this.tabs = this.tabs.map((t) => (t.id === patched.id ? (t === tab ? patched : this.mergeLive(t, patched)) : t));
      if (this.activeId === patched.id) this.syncActivePage(previous);
      return;
    }
    const selection = this.selectionSeq;
    const page = await this.loadPage(url);
    if (!current()) return;
    try {
      const patched = await this.patchTab(tab.id, { url, title: page?.title || withoutLogin(url) });
      if (!current()) return;
      const previous = this.activeTab;
      this.tabs = this.tabs.map((t) => (t.id === patched.id ? patched : t));
      // A re-selection may have restored the old URL from cache mid-fetch.
      if (this.activeId === patched.id && this.selectionSeq !== selection) this.syncActivePage(previous);
    } catch (error) {
      // A failed PATCH leaves the old address in the strip. Restore the
      // matching page instead of presenting the new content under that URL.
      // An address that did not load has none: its error (with Retry) stays.
      if (page && current() && this.activeId === tab.id && this.activeTab?.url === tab.url) {
        this.page = null;
        this.annotations = [];
        this.annotationsOwner = null;
        this.select(tab.id);
      }
      throw error;
    }
  }

  /** Per-tab reader page cache, keyed `ws\nurl`, newest last (Map order) and
   *  capped at PAGE_CACHE_MAX entries — re-selecting a tab doesn't re-render. */
  private pageCache = new Map<string, { page: BrowserPage; at: number }>();

  private cachedPage(url: string): { page: BrowserPage; at: number } | undefined {
    return this.pageCache.get(`${this.wsId}\n${url}`);
  }

  private rememberPage(ws: string, url: string, page: BrowserPage): void {
    const key = `${ws}\n${url}`;
    this.pageCache.delete(key);
    this.pageCache.set(key, { page, at: Date.now() });
    while (this.pageCache.size > PAGE_CACHE_MAX) {
      const oldest = this.pageCache.keys().next().value;
      if (oldest === undefined) break;
      this.pageCache.delete(oldest);
    }
  }

  private annotationsMatch(wsId: string, url: string): boolean {
    return this.annotationsOwner !== null && this.annotationsOwner.wsId === wsId && this.annotationsOwner.url === url;
  }

  /** Fetch `url` into the reader. `fresh` bypasses both the per-tab cache and
   *  the daemon's one-minute page cache (Retry); `background` keeps the page
   *  that's on screen (no spinner, no error swap) while revalidating. */
  async loadPage(url: string, opts: { fresh?: boolean; background?: boolean } = {}): Promise<BrowserPage | undefined> {
    const mine = ++this.pageSeq;
    const marks = ++this.annotationSeq;
    const before = this.annotations;
    const ws = this.wsId;
    const current = () => mine === this.pageSeq && ws === this.wsId;
    if (!opts.background) {
      this.loadingPage = true;
      this.pageError = '';
    }
    try {
      // Page + annotations in parallel — they're independent reads.
      // Keep cached marks on listAnnotations failure ONLY when they belong to
      // the same (workspaceId, url); otherwise clear stale marks from the
      // previous page and surface the error for Retry.
      const [page, marksRes] = await Promise.all([
        browserApi.getPage(ws, url, { fresh: opts.fresh }),
        browserApi.listAnnotations(ws, url).then(
          (items) => ({ ok: true as const, items }),
          (err) => ({ ok: false as const, err }),
        ),
      ]);
      if (!current()) return page;
      this.rememberPage(ws, url, page);
      this.page = page;
      if (marks !== this.annotationSeq && this.activeTab?.url === url) return page;
      if (marksRes.ok) {
        this.annotations = this.annotationsMatch(ws, url)
          ? reconcileRead(before, this.annotations, marksRes.items) : marksRes.items;
        this.annotationsOwner = { wsId: ws, url };
        this.annotationsError = '';
      } else {
        if (!this.annotationsMatch(ws, url)) {
          this.annotations = [];
          this.annotationsOwner = null;
        }
        this.annotationsError = loadErrorText(marksRes.err);
      }
      return page;
    } catch (e) {
      if (!current() || opts.background) return;
      this.page = null;
      if (!this.annotationsMatch(ws, url)) {
        this.annotations = [];
        this.annotationsOwner = null;
      }
      this.pageError = loadErrorText(e);
    } finally {
      if (current() && !opts.background) this.loadingPage = false;
    }
  }

  async loadAnnotations(url: string, quiet = false): Promise<void> {
    if (this.activeTab?.private) return; // its address stays in this window
    const ws = this.wsId, tab = this.activeId, page = this.pageSeq;
    const request = ++this.annotationSeq;
    const before = this.annotations;
    try {
      const next = await browserApi.listAnnotations(ws, url);
      if (ws === this.wsId && tab === this.activeId && page === this.pageSeq && request === this.annotationSeq && this.activeTab?.url === url) {
        this.annotations = this.annotationsMatch(ws, url) ? keepIfSame(this.annotations, reconcileRead(before, this.annotations, next)) : next;
        this.annotationsOwner = { wsId: ws, url };
        this.annotationsError = '';
      }
    } catch (e) {
      if (!quiet && ws === this.wsId && tab === this.activeId && page === this.pageSeq && request === this.annotationSeq && this.activeTab?.url === url) {
        if (!this.annotationsMatch(ws, url)) {
          this.annotations = [];
          this.annotationsOwner = null;
        }
        this.annotationsError = loadErrorText(e);
      }
    }
  }

  async summarize(url: string, signal?: AbortSignal) {
    return browserApi.summarize(this.wsId, url, signal);
  }

  /** The summary panel's text (drafted by Otto) and whether one is running.
   *  Store state — not BrowserView's — so an agent-driven summarize (agent UI
   *  control, lib/uiCommands/browser.ts) shows in the same panel as a click. */
  summary = $state('');
  summaryAt = $state<string | null>(null);
  summaryEngine = $state('');
  summaryDegraded = $state(false);
  summarizing = $state(false);

  /** Summarize `url` into the summary panel. Returns the text; throws on
   *  failure (the caller reports it). A result for a page the user has since
   *  left is still returned but not shown. */
  async runSummarize(url: string): Promise<string> {
    this.stopSummarize();
    this.summarizing = true;
    const ctl = new AbortController();
    this.summarizeCtl = ctl;
    const workspace = this.workspaceGeneration, tab = this.activeId, page = this.pageSeq;
    try {
      const resp = await this.summarize(url, ctl.signal);
      if (this.summarizeCtl === ctl && !ctl.signal.aborted && workspace === this.workspaceGeneration
        && tab === this.activeId && page === this.pageSeq && this.activeTab?.url === url) {
        this.summary = resp.summary;
        this.summaryAt = new Date().toISOString();
        this.summaryEngine = resp.engine;
        this.summaryDegraded = resp.degraded;
      }
      return resp.summary;
    } finally {
      if (this.summarizeCtl === ctl) {
        this.summarizeCtl = null;
        this.summarizing = false;
      }
    }
  }

  private summarizeCtl: AbortController | null = null;
  /** Stop the running summarize: abort its request — the daemon kills the
   *  backing agent session when the request goes away mid-turn. */
  stopSummarize(): void {
    this.summarizeCtl?.abort();
    this.summarizeCtl = null;
    this.summarizing = false;
  }

  private clearSummary(): void {
    this.stopSummarize();
    this.summary = '';
    this.summaryAt = null;
    this.summaryEngine = '';
    this.summaryDegraded = false;
  }

  /** Create a DOM annotation (a "mark") against the active page's URL. Pushes
   *  the created row into `annotations` immediately for instant feedback —
   *  the later `browser_annotation_added` WS tick is a no-op dupe (see
   *  `applyEvent`'s `exists` guard) since this device already has it. */
  async createAnnotation(body: {
    url: string;
    selector: string;
    excerpt: string;
    text: string;
    comment?: string;
    color?: string;
  }): Promise<BrowserAnnotation> {
    if (this.activeTab?.private) throw new Error('Pages in a private tab are not marked.');
    const ws = this.wsId, tab = this.activeId, page = this.pageSeq;
    const ann = await browserApi.createAnnotation(ws, {
      ...body,
      tab_id: this.activeTab?.local ? undefined : tab ?? undefined,
    });
    if (ws !== this.wsId || tab !== this.activeId || page !== this.pageSeq || this.activeTab?.url !== body.url) return ann;
    if (!this.annotationsMatch(ws, body.url)) {
      this.annotations = [ann];
      this.annotationsOwner = { wsId: ws, url: body.url };
    } else if (!this.annotations.some((a) => a.id === ann.id)) {
      this.annotations = [...this.annotations, ann];
    }
    this.markTick++;
    return ann;
  }

  async updateAnnotationComment(id: string, comment: string): Promise<void> {
    const ann = await browserApi.updateAnnotation(id, comment);
    this.annotations = this.annotations.map((a) => (a.id === ann.id ? ann : a));
  }

  async deleteAnnotation(id: string): Promise<void> {
    await browserApi.deleteAnnotation(id);
    this.annotations = this.annotations.filter((a) => a.id !== id);
  }

  async sendAnnotation(id: string, sessionId: string): Promise<void> {
    await browserApi.sendAnnotation(this.wsId, id, sessionId);
  }

  /** Bind (or unbind, with null) the Browser page's agent dock to a session. */
  setAgentSession(id: string | null): void {
    this.agentSessionId = id;
    if (this.wsId) lsSet(agentKey(this.wsId), id);
  }

  /** One "ask" turn: the page + marks + question, submitted into `sessionId`. */
  async ask(body: BrowserAskReq): Promise<void> {
    await browserApi.ask(this.wsId, body);
  }

  async vaultSave(url: string, vaultId: number, summary?: string) {
    return browserApi.vaultSave(this.wsId, { url, vault_id: vaultId, summary });
  }

  /** Live WS tick: a tab was created/navigated elsewhere — refresh the strip
   *  (and the open page, if it's the tab that changed) in place. */
  applyEvent(ev: Extract<OttoEvent, { type: 'browser_tab_updated' | 'browser_annotation_added' }>): void {
    if (this.wsId && ev.workspace_id !== this.wsId) return;
    if (ev.type === 'browser_tab_updated') {
      const tab = ev.tab as BrowserTab;
      if (this.closedTabs.has(tab.id)) return;
      const prev = this.tabs.find((t) => t.id === tab.id);
      if (prev && prev.mode !== tab.mode) this.navigationSequence.delete(tab.id);
      this.tabs = prev ? this.tabs.map((t) => (t.id === tab.id ? this.mergeLive(t, tab) : t)) : [...this.tabs, tab];
      if (tab.id === this.activeId) this.syncActivePage(prev ?? null);
    } else {
      const ann = ev.annotation as BrowserAnnotation;
      if (this.activeTab && ann.url === this.activeTab.url) {
        if (!this.annotationsMatch(this.wsId, ann.url)) {
          this.annotations = [ann];
          this.annotationsOwner = { wsId: this.wsId, url: ann.url };
        } else {
          const exists = this.annotations.some((a) => a.id === ann.id);
          this.annotations = exists
            ? this.annotations.map((a) => (a.id === ann.id ? ann : a))
            : [...this.annotations, ann];
        }
      }
    }
  }
}

export const browser = new BrowserStore();
// Routed by `peek()` in lib/events.svelte.ts (perf H1): let it see this store
// however it was first imported.
announceModule('browser', browser);
