// Browser module store: the workspace's tabs, the active tab's fetched
// reader-mode page, and per-page annotations. Like the scheduled-tasks/loops
// stores it does NOT import events.svelte.ts — the event dispatcher calls
// `browser.applyEvent(...)` on this singleton when a `browser_tab_updated` /
// `browser_annotation_added` WS event arrives.

import * as browserApi from '../api/browser';
import { nativeBrowserAvailable } from '../nativeBrowser';
import { browserLive } from './browserLive.svelte';
import type { BrowserAnnotation, BrowserAskReq, BrowserPage, BrowserTab, OttoEvent } from '../api/types';
import { announceModule } from '../lazyModule';
import { loadErrorText } from '../loadError';
import { keepIfSame } from '../quietRead';

/** localStorage key for the agent session the Browser page's dock is attached
 *  to — per workspace, so switching workspaces re-attaches to that
 *  workspace's own browser agent (or none). */
const agentKey = (wsId: string) => `otto_browser_agent_${wsId}`;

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
function isNativeLive(tab: BrowserTab): boolean {
  if (tab.mode !== 'live') return false;
  if (browserLive.renderer === 'native') return nativeBrowserAvailable;
  return browserLive.supported !== false;
}

/** Accept remote changes without undoing local writes completed after a read began. */
function reconcileRead<T extends { id: string }>(before: T[], now: T[], rows: T[]): T[] {
  if (before === now) return rows;
  const start = new Map(before.map(t => [t.id, t]));
  const current = new Map(now.map(t => [t.id, t]));
  const seen = new Set(rows.map(t => t.id));
  return [
    ...rows.flatMap(t => {
      const local = current.get(t.id);
      if (!local) return start.has(t.id) ? [] : [t];
      return [local !== start.get(t.id) ? local : t];
    }),
    ...now.filter(t => !seen.has(t.id) && t !== start.get(t.id)),
  ];
}

class BrowserStore {
  tabs: BrowserTab[] = $state.raw([]);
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
  private wsId = '';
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
  private localLiveUrls = new WeakMap<BrowserTab, string>();
  private mergeLive(tab: BrowserTab | undefined, incoming: BrowserTab): BrowserTab {
    return tab && incoming.mode === 'live' && this.localLiveUrls.get(tab) === incoming.url ? tab : incoming;
  }
  // Local closes can beat a create reply or an earlier update broadcast.
  private closedTabs = new Set<string>();
  // Client response guards cannot order writes at the server. Keep at most
  // one pending chain per tab; settled chains release their cache entry.
  private tabMutations = new Map<string, Promise<BrowserTab>>();

  private patchTab(id: string, patch: Parameters<typeof browserApi.navigateTab>[1]): Promise<BrowserTab> {
    const previous = this.tabMutations.get(id);
    const task = previous
      ? previous.catch(() => undefined).then(() => browserApi.navigateTab(id, patch))
      : browserApi.navigateTab(id, patch);
    this.tabMutations.set(id, task);
    const release = () => { if (this.tabMutations.get(id) === task) this.tabMutations.delete(id); };
    void task.then(release, release);
    return task;
  }

  get activeTab(): BrowserTab | null {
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
      this.wsId = workspaceId;
      this.workspaceGeneration++;
      this.navigationSequence.clear();
      this.closedTabs.clear();
      this.agentSessionId = lsGet(agentKey(workspaceId));
      // A workspace switch must not keep showing the previous workspace's
      // open page / marks (or let its in-flight page load land).
      this.pageSeq++;
      this.tabs = [];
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
    const before = this.tabs;
    const selection = this.selectionSeq;
    try {
      const tabs = await browserApi.listTabs(workspaceId);
      if (!current()) return;
      this.tabsError = '';
      const previous = this.activeTab;
      const at = this.tabs.findIndex(t => t.id === this.activeId);
      const local = new Map(this.tabs.map(t => [t.id, t]));
      this.tabs = reconcileRead(before, this.tabs, tabs.filter(t => !this.closedTabs.has(t.id))
        .map(t => keepIfSame(local.get(t.id) ?? t, this.mergeLive(local.get(t.id), t))));
      // Keep an explicit New Tab / local file selection across refresh.
      if (!this.activeId && (before.length || selection !== this.selectionSeq)) return;
      if (!this.activeTab) {
        // Closed elsewhere: the tab that slid into its place, as in closeTab.
        if (this.tabs.length) this.select(this.tabs[Math.min(Math.max(at, 0), this.tabs.length - 1)].id);
        else this.deselect();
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
      ? { url: tab.url, title: tab.title || tab.url } : {};
    const patched = await this.patchTab(id, { mode, ...nav });
    if (generation !== this.workspaceGeneration) return;
    const previous = this.activeTab;
    this.navigationSequence.delete(id);
    this.tabs = this.tabs.map((t) => (t.id === patched.id ? patched : t));
    if (id === this.activeId) this.syncActivePage(previous);
  }

  /** Create a tab that opens directly in live mode (e.g. a `window.open()`
   *  fired from inside another live tab) — skips the reader fetch entirely. */
  async openLiveTab(url: string): Promise<BrowserTab> {
    const generation = this.workspaceGeneration;
    const selSeq = this.selectionSeq;
    const tab = await browserApi.createTab(this.wsId, url);
    if (generation !== this.workspaceGeneration || this.closedTabs.has(tab.id)) return tab;
    const patched = await this.patchTab(tab.id, { mode: 'live' });
    if (generation !== this.workspaceGeneration || this.closedTabs.has(tab.id)) return patched;
    const previous = this.activeTab;
    this.tabs = this.tabs.some((t) => t.id === patched.id)
      ? this.tabs.map((t) => (t.id === patched.id ? this.mergeLive(t, patched) : t))
      : [...this.tabs, patched];
    // Keep the tab in the strip if the user has since selected another tab.
    if (selSeq === this.selectionSeq) this.select(patched.id);
    else if (this.activeId === patched.id) this.syncActivePage(previous);
    return patched;
  }

  /** Record a live tab's in-page navigation (from the native webview's
   *  on-navigation event) locally — no server round-trip per keystroke-level
   *  nav; `navigate()`/PATCH still persists explicit address-bar submits. */
  trackLiveNav(id: string, url: string, title?: string): void {
    const previous = this.tabs.find(t => t.id === id);
    if (!previous || previous.mode !== 'live' || (previous.url === url && (!title || title === previous.title))) return;
    const next = { ...previous, url, title: title || (previous.url === url ? previous.title : url) };
    if (previous.url !== url || this.localLiveUrls.has(previous)) this.localLiveUrls.set(next, this.localLiveUrls.get(previous) ?? previous.url);
    this.tabs = this.tabs.map(t => t.id === id ? next : t);
    if (id === this.activeId) this.syncActivePage(previous);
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
      await browserApi.closeTab(id);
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
      const patched = await this.patchTab(tab.id, { url, title: url });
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
      const patched = await this.patchTab(tab.id, { url, title: page?.title || url });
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
    const ws = this.wsId, tab = this.activeId, page = this.pageSeq;
    const ann = await browserApi.createAnnotation(ws, {
      ...body,
      tab_id: tab ?? undefined,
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

// ── Mark selectors ──────────────────────────────────────────────────────────
// (Moved here from modules/browser/selector.ts, which re-exports it: the
// agent UI-control handlers in lib/uiCommands/browser.ts build marks too, and
// lib/ must not import modules/.)
//
// Shared "build a stable CSS selector for a clicked element" algorithm, used
// by both the reader-mode click-to-annotate overlay (ReaderView.svelte) and
// the live-tab picker overlay (overlay.js, injected into a native webview via
// `browser_eval` — see BrowserView.svelte). Priority: `#id` > a stable
// `data-*` test attribute on the element itself > an nth-of-type tag-path
// from `root` (exclusive) down to `el` — the fallback every element gets,
// and the ONLY option for reader mode's own sanitized render, which rarely
// carries an id or test attribute from the original page.
//
// `overlay.js` duplicates this in plain JS by hand rather than importing it —
// it's shipped as raw source text and `eval`'d straight into a live tab's own
// JS context (a live-tab webview is denied Rune IPC, so it can't reach back
// into this app's bundle to `import` it either). Keep the two in sync if this
// algorithm changes.
//
// TRUST: for a live tab, `id`/`data-*` VALUES come straight off a page Otto
// doesn't control — unlike reader mode's own sanitized render, which almost
// never carries one from the original page (so it falls through to the
// always-structural nth-of-type path in practice). A hostile page can set
// `data-testid` to an arbitrarily long, arbitrary string (including literal
// newlines — `data-*` values aren't whitespace-restricted the way `id` is).
// The server enforces the real limit at annotation-creation time
// (`SELECTOR_MAX_CHARS` in `routes/browser.rs`, which also FENCES the
// selector as untrusted content before ever splicing it into agent-facing
// text) — this cap is defense-in-depth, not the trust boundary: a candidate
// that would exceed it is skipped in favor of the next priority tier rather
// than truncated (truncating an attribute-selector string risks leaving it
// syntactically broken), and the nth-of-type fallback (never attacker text,
// only tag names/counts) is capped as an absolute last resort.

const DATA_ATTR_CANDIDATES = ['data-testid', 'data-test', 'data-id', 'data-qa'];

/** Selectors longer than this are rejected — see the TRUST note above. */
export const MAX_SELECTOR_LEN = 300;

/** Escape a value for embedding inside a `[attr="…"]` selector STRING (not an
 *  identifier — `CSS.escape` is for identifier position, e.g. `#id`/`.class`,
 *  and over-escapes a quoted-string value, so it's deliberately NOT used
 *  here). Backslash-escaping the two characters that matter inside a
 *  double-quoted CSS string (`"`, `\`) is both correct and all that's needed. */
function escapeAttrValue(v: string): string {
  return v.replace(/(["\\])/g, '\\$1');
}

/** Build a `#id`-shorthand selector for `id`. Prefers the platform's own
 *  `CSS.escape` (identifier-position escaping — correctly handles a leading
 *  digit, a colon from a framework, unicode, etc., so it always produces a
 *  valid bare selector); falls back to using `id` as-is when it's already a
 *  simple identifier, else the `[id="…"]` attribute-selector form, for the
 *  injected-overlay context where `CSS.escape` may not exist on an
 *  older/embedded WebKit. */
function idSelector(id: string): string {
  if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
    return `#${CSS.escape(id)}`;
  }
  return /^[A-Za-z_][A-Za-z0-9_-]*$/.test(id) ? `#${id}` : `[id="${escapeAttrValue(id)}"]`;
}

/** Build a selector for `el`, scoped to `root`. Prefers `el`'s own `id` or a
 *  `data-*` test attribute (checked on `el` only, not climbed, so the result
 *  stays short and single-element); falls back to a chain of
 *  `tag:nth-of-type(n)` steps from `root` (exclusive) down to `el` for
 *  elements with neither. Stops climbing once it reaches `root` or runs out
 *  of parents. A candidate longer than `MAX_SELECTOR_LEN` is skipped in favor
 *  of the next priority tier (see the TRUST note above); the final
 *  nth-of-type fallback is hard-truncated at the cap as a last resort. */
export function buildSelector(el: Element, root: Element): string {
  const id = el.getAttribute('id');
  if (id) {
    const s = idSelector(id);
    if (s.length <= MAX_SELECTOR_LEN) return s;
  }
  for (const attr of DATA_ATTR_CANDIDATES) {
    const v = el.getAttribute(attr);
    if (v) {
      const s = `[${attr}="${escapeAttrValue(v)}"]`;
      if (s.length <= MAX_SELECTOR_LEN) return s;
    }
  }

  const steps: string[] = [];
  let cur: Element | null = el;
  while (cur && cur !== root) {
    const tag = cur.tagName.toLowerCase();
    const parent: Element | null = cur.parentElement;
    if (!parent) {
      steps.unshift(tag);
      break;
    }
    const currentTag = cur.tagName;
    const siblings = Array.from(parent.children).filter((c) => c.tagName === currentTag);
    const idx = siblings.indexOf(cur) + 1;
    steps.unshift(siblings.length > 1 ? `${tag}:nth-of-type(${idx})` : tag);
    cur = parent === root ? null : parent;
  }
  const path = steps.join(' > ');
  return path.length > MAX_SELECTOR_LEN ? path.slice(0, MAX_SELECTOR_LEN) : path;
}
