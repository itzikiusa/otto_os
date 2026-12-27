<script lang="ts">
  import { untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { openExternal, safeHttpUrl } from '../../lib/external';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { browser } from '../../lib/stores/browser.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { isAbortError } from '../../lib/api/client';
  import { pageSaver } from './savePage.svelte';
  import { fileTabs } from './fileTabs.svelte';
  import BrowserStart from './BrowserStart.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { keyContext } from '../../lib/keys';
  import { nativeBrowser, nativeBrowserAvailable, type Rect } from '../../lib/nativeBrowser';
  import type NativePageView from './native/NativePage.svelte';
  import type { PageHost } from './native/pages.svelte';
  import { pageState } from './native/pageState.svelte';
  import { addressOf } from './native/pageWords';
  import { visits } from './visits';
  import * as browserApi from '../../lib/api/browser';
  import type { BrowserCredential, BrowserInspectedElement, SimDevice } from '../../lib/api/types';
  import TabStrip from './TabStrip.svelte';
  import BrowserSync from './BrowserSync.svelte';
  import { SavedLogins } from './savedLogins.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import CustomizeViewButton from '../../lib/components/CustomizeViewButton.svelte';
  import { browserView, opensNewTabLive } from './browserView';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import BrowserMenu from './BrowserMenu.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import type ReaderView from './ReaderView.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import AskBar from './AskBar.svelte';
  import { readerHistory } from './readerHistory.svelte';
  import BrowserUrlBar from './BrowserUrlBar.svelte';
  import type LiveBrowserStageView from './live/LiveBrowserStage.svelte';
  import type { LiveViewState } from './live/protocol';
  import { lazyComponent, whenIdle } from '../../lib/lazy-component.svelte';
  const NativePage = lazyComponent(() => import('./native/NativePage.svelte')); // and what drives the web views
  const HistoryModal = lazyComponent(() => import('./HistoryModal.svelte'));
  const DownloadsModal = lazyComponent(() => import('./DownloadsModal.svelte'));
  const LocalFileView = lazyComponent(() => import('./LocalFileView.svelte'));
  const CredentialsPanel = lazyComponent(() => import('./CredentialsPanel.svelte'));
  const SimulatorPanel = lazyComponent(() => import('./simulators/SimulatorPanel.svelte'));
  const NotesRail = lazyComponent(() => import('./NotesRail.svelte'));
  const AgentDockChunk = lazyComponent(() => import('./AgentDock.svelte'));
  const BrowserSummaryChunk = lazyComponent(() => import('./BrowserSummary.svelte'));
  import LazyMount from '../../lib/components/LazyMount.svelte';
  const Reader = lazyComponent(() => import('./ReaderView.svelte'));
  const LiveBrowserStage = lazyComponent(() => import('./live/LiveBrowserStage.svelte'));
  const LiveEngineSetup = lazyComponent(() => import('./live/LiveEngineSetup.svelte')); // only before the engine is ready
  const SimulatorView = lazyComponent(() => import('./simulators/SimulatorView.svelte')); // rare: loads on first use
  import { DEFAULT_EMULATION_STATE, stateForPreset, type DeviceEmulationState } from './live/devicePresets';
  import { consumeBrowserDeepLink } from './deepLink';
  import { browserBookmarks } from './bookmarks.svelte';
  import { browserLive } from '../../lib/stores/browserLive.svelte';
  import * as liveApi from '../../lib/api/browserLive';
  import { fillAllowedForUrl, hostOf, matchDomain } from './autofill';
  import { drainOverlayTick, injectLiveOverlay, runLiveAutofill } from './autofillRunner';
  import { sameLiveUrl, type LiveNav } from './liveWebviews';
  import { withoutLogin } from '../../lib/webAddress';

  interface Props {
    /** Hosted inside the agent-mode right panel (the "v2" Browser tab): no
     *  embedded agent dock — the session is the main pane — just the ask bar
     *  targeting `targetSessionId`. */
    embedded?: boolean;
    /** The session the embedded ask bar submits to (the active agent session). */
    targetSessionId?: string | null;
  }
  let { embedded = false, targetSessionId = null }: Props = $props();
  const pageActive = usePageActive();

  const files = fileTabs();
  const preview = $derived(files.active);
  const openFile = files.open;
  const FolderPicker = lazyComponent(() => import('../../lib/components/FolderPicker.svelte'));
  let picking = $state(false);
  function closePreview() {
    if (preview) files.close(preview.id);
    requestAnimationFrame(focusUrl);
  }
  function submitAddress(address: string) {
    if (/^(?:file:|\/)/i.test(address.trim())) return openFile(address.trim());
    if (preview) files.select(null);
    urlInput = address;
    void go();
  }
  let urlInput = $state('');
  const saver = pageSaver(async () => {
    const { vault } = await import('../vault/vault.svelte');
    if (!vault.vaults.length) await vault.load();
    return vault.vaults;
  });
  let urlFocused = $state(false);
  let showCredentials = $state(false);
  let showSimulators = $state(false);
  function openCredentials(): void { showCredentials = true; }
  function openSimulators(): void { showSimulators = true; }
  let emulation = $state<DeviceEmulationState>({ ...DEFAULT_EMULATION_STATE });
  let inspectorOpen = $state(false);
  let mirroredSim = $state.raw<SimDevice | null>(null);
  let simSplit = $state(true);

  $effect(() => {
    const id = ws.currentId;
    if (id) {
      untrack(() => void browser.loadTabs(id));
      browserBookmarks.load(id);
    }
  });

  // Single unified handler for `#/browser?...` deep-links (Git PR previews,
  // IDE dev-server chips, device presets, and simulator handoffs).
  $effect(() => {
    if (embedded || !ws.currentId || !pageActive()) return;
    void router.parts;
    const run = () =>
      void consumeBrowserDeepLink({
        setUrlInput: (u) => { if (!activeLive) urlInput = u; },
        setEmulation: (emu) => (emulation = emu),
        onSimulator: (dev, split) => { mirroredSim = dev; simSplit = split; },
        onSimulatorMissing: openSimulators,
        liveCapable: untrack(() => liveCapable),
      });
    run();
    window.addEventListener('hashchange', run);
    return () => window.removeEventListener('hashchange', run);
  });

  const { activeEntry, moved } = readerHistory();
  const activeReaderEntry = $derived(activeEntry());
  const readerCanBack = $derived(!!activeReaderEntry && activeReaderEntry.idx > 0);
  const readerCanForward = $derived(!!activeReaderEntry && activeReaderEntry.idx < activeReaderEntry.stack.length - 1);
  async function readerNav(nav: 'back' | 'forward' | 'reload'): Promise<void> {
    const tab = browser.activeTab;
    if (!tab) return;
    if (nav === 'reload') {
      if (tab.url) await browser.loadPage(tab.url, { fresh: true }).catch((e) => { if (!browser.pageError) toastError('Couldn’t reload page', e); });
      return;
    }
    const entry = activeEntry();
    const nextIdx = entry ? (nav === 'back' ? entry.idx - 1 : entry.idx + 1) : -1;
    if (!entry || nextIdx < 0 || nextIdx >= entry.stack.length) return;
    entry.idx = nextIdx; moved();
    urlInput = entry.stack[nextIdx];
    try { await browser.navigate(urlInput); }
    catch (e) { if (!browser.pageError) toastError('Couldn’t load page', e); }
  }

  // Live tabs use a web view of macOS or stream Chromium from the daemon.
  // A tab only this window has is always the former.
  const fullSimActive = $derived(!!mirroredSim && !simSplit);
  const activeLive = $derived(
    !preview && !fullSimActive && nativeBrowserAvailable && (browserLive.renderer === 'native' || browser.activeTab?.local) && browser.activeTab?.mode === 'live'
      ? browser.activeTab
      : null,
  );
  const activeRemote = $derived(
    !preview && !fullSimActive && browserLive.renderer === 'remote' && browserLive.supported !== false && browser.activeTab?.mode === 'live' && !browser.activeTab.local
      ? browser.activeTab
      : null,
  );

  // Learn whether the daemon engine exists once a live tab needs it — on the
  // web at once, so a first address can open live. Never installs anything;
  // after a failed read only the setup pane's Retry asks again (no loop).
  $effect(() => {
    if (!activeRemote && nativeBrowserAvailable) return;
    if (browserLive.status || browserLive.loading || browserLive.loadError || browserLive.supported === false) return;
    void browserLive.load();
  });

  // The daemon turned out to predate live streaming: the active live tab
  // needs its reader page after all (the store skipped it while unknown).
  $effect(() => {
    const tab = browser.activeTab;
    if (browserLive.supported !== false || !tab || tab.mode !== 'live' || activeLive) return;
    if (!browser.page && !browser.loadingPage && !browser.pageError) void browser.loadPage(tab.url);
  });

  // Live tabs skip `loadPage()`, so load the active live URL's marks here on
  // tab selection, mode switch, and in-page navigation (both native & remote).
  $effect(() => {
    const liveTab = activeLive ?? activeRemote;
    const _ws = ws.currentId;
    const _id = liveTab?.id;
    const url = liveTab?.url;
    if (!_ws || !_id || !url) return;
    untrack(() => void browser.loadAnnotations(url));
  });

  let marksRailOverride = $state<boolean | null>(null);
  let marksSheet = $state(false);
  let lastMarksTabId = $state<string | null>(null);
  $effect(() => {
    const id = browser.activeId;
    if (id !== lastMarksTabId) {
      lastMarksTabId = id;
      marksRailOverride = null;
    }
  });
  const canShowMarksRail = $derived((!!activeLive && !activeLive.private) || (!!activeRemote && browserLive.ready) || !!browser.page);
  const yielded = $derived(!embedded && ui.rightOpenNow && (marksSheet || ui.rightOverlayMode));
  const showMarksRail = $derived(
    canShowMarksRail && (marksRailOverride ?? (browser.annotations.length > 0 && !marksSheet)),
  );
  let paneView = $state<'marks' | 'agent'>('agent');
  let agentPicked = $state(false); // a sheet (no room inline) opens only when asked for
  const agentShown = $derived(!embedded && ui.browserAgentOpen && (!marksSheet || agentPicked));
  const view = $derived(agentShown && (paneView === 'agent' || !showMarksRail) ? 'agent' : 'marks');
  function showView(v: 'marks' | 'agent', on = true): void {
    if (on && yielded) ui.setRight(false, ui.rightTabNow);
    if (v === 'marks') marksRailOverride = on; else ui.setBrowserAgentOpen((agentPicked = on));
    paneView = v;
  }
  const toggleView = (v: 'marks' | 'agent') => showView(v, yielded || !(view === v && (v === 'marks' ? showMarksRail : agentShown)));
  function closePane(): void {
    marksRailOverride = false; if (!embedded) ui.setBrowserAgentOpen(false);
    urlBar?.focusMarksToggle();
  }

  // ── Remote live view state (nav buttons, ⌘L) ───────────────────────────
  // Element picking has no remote counterpart in the live protocol yet, so
  // the target button is simply absent for a remote tab (no dead control).
  let remoteView = $state<ReturnType<typeof LiveBrowserStageView> | null>(null);
  const detailTabsId = $props.id();
  let readerView = $state<ReturnType<typeof ReaderView> | null>(null);
  let remoteState: LiveViewState | null = $state.raw(null);
  let urlBar = $state<ReturnType<typeof BrowserUrlBar> | null>(null);
  // A primitive, so a nav that replaces the tab object (trackLiveNav) doesn't
  // look like a tab switch.
  const activeRemoteId = $derived(activeRemote?.id ?? null);
  $effect(() => {
    // The reported state belongs to one tab's session.
    const _id = activeRemoteId;
    remoteState = null;
  });

  function onRemoteNav(url: string, title: string): void {
    const tab = activeRemote;
    if (!tab) return;
    browser.trackLiveNav(tab.id, url, title);
    visits.at(tab.id, tab.workspace_id, url, title);
    if (!urlFocused) urlInput = withoutLogin(url);
  }

  function focusUrl(): void {
    urlBar?.focusUrl();
  }

  function chooseRenderer(anchor: HTMLElement): void {
    const cur = browserLive.renderer;
    ctxMenu.showAt(anchor, [
      {
        label: "This Mac’s web view",
        icon: cur === 'native' ? 'check' : 'globe',
        action: () => browserLive.setPref('native'),
      },
      {
        label: "Otto’s Chromium (streams anywhere, agents can drive it)",
        icon: cur === 'remote' ? 'check' : 'compass',
        action: () => browserLive.setPref('remote'),
      },
    ]);
  }

  // ── Native pages ────────────────────────────────────────────────────────
  // Only this Mac shows any. There the first page must not wait for its code.
  $effect(() => (nativeBrowserAvailable ? whenIdle(() => NativePage.prefetch()) : undefined));
  let nativePage = $state<ReturnType<typeof NativePageView> | null>(null);
  const page = $derived(pageState.get(activeLive?.id));
  // The field follows the page on screen, and keeps what the person typed
  // until that page changes (a draft survives blur — Codex UX #119).
  const shown = $derived(activeLive ? addressOf(page, activeLive.url).address : browser.activeTab ? withoutLogin(browser.activeTab.url) : null);
  let lastShown = '';
  let missed = false; // the page changed while the person was in the field
  $effect(() => {
    const now = `${browser.activeTab?.id ?? ''} ${browser.activeTab?.url ?? ''} ${shown ?? ''}`;
    if (now === lastShown) return;
    lastShown = now;
    if (urlFocused) missed = true;
    else if (shown !== null) urlInput = shown;
  });
  function onUrlFocus(focused: boolean): void {
    urlFocused = focused;
    if (!focused && missed && shown !== null) urlInput = shown;
    missed = false;
  }
  let suggesting = $state(false);
  const pageHost: PageHost = {
    chord: (chord) => { if (chord === 'address') focusUrl(); },
    loaded: () => { if (activeLive) void injectOverlay(activeLive.id); }, // a new document: re-arm the picker
    openFile: (path) => openFile(path, true),
  };
  $effect(() => { const tab = activeLive; if (page?.problem && tab) untrack(() => pageState.driver?.moveOn(tab.id, tab.url)); });
  const present = async (rect: Rect): Promise<void> => { if (activeLive) await pageState.driver?.show(activeLive, rect); };
  // A tab closed here or on another device takes its web view with it.
  $effect(() => {
    if (nativeBrowserAvailable && !browser.loadingTabs && !browser.tabsError && browser.workspaceId) {
      pageState.driver?.sweep(browser.workspaceId, new Set(browser.tabs.filter((t) => t.mode === 'live').map((t) => t.id)));
    }
  });
  // Reader pages count as visited too; live ones report themselves.
  $effect(() => {
    const tab = browser.activeTab;
    if (tab && browser.page && !browser.loadingPage && !tab.private && browser.page.url === tab.url) visits.at(tab.id, tab.workspace_id, tab.url, browser.page.title);
  });

  let sheet = $state<'history' | 'downloads' | null>(null);
  /** The next address opens in a private tab. */
  let privateDraft = $state(false);
  function newPrivateTab(): void { newTab(); privateDraft = true; }
  $effect(() => { if (browser.activeId || preview) privateDraft = false; });
  // A page from Home: it opens beside what is here.
  $effect(() => {
    const ask = browser.fileRequest;
    if (embedded || !ask || !ws.currentId) return;
    untrack(() => { browser.fileRequest = null; openFile(ask.path, true); });
  });

  let pickMode = $state(false);
  const injectOverlay = (id: string) => injectLiveOverlay(id, pickMode && id === activeLive?.id);

  function togglePick(): void {
    const active = activeLive;
    if (!active) return;
    pickMode = !pickMode;
    void nativeBrowser.eval(active.id, `window.__ottoOverlay && window.__ottoOverlay.setPicking(${pickMode})`);
  }

  // Reset picking when the active live TAB changes — by id, not object
  // identity (every annotation update replaces the object).
  let lastLiveId: string | null = null;
  $effect(() => {
    const id = activeLive?.id ?? null;
    if (id !== lastLiveId) {
      lastLiveId = id;
      pickMode = false;
    }
  });

  let pollInFlight = false;
  async function pollOverlay(id: string, url: string): Promise<void> {
    if (pollInFlight) return;
    pollInFlight = true;
    try {
      await drainOverlayTick(id, url);
    } finally {
      pollInFlight = false;
    }
  }

  // Poll while picking or while this page has marks to keep highlighted.
  $effect(() => {
    const active = activeLive;
    // Idle (not picking, no marks on this page): nothing to drain or draw.
    if (!active || !(pickMode || browser.annotations.some((a) => a.url === active.url))) return;
    const id = active.id;
    const url = active.url;
    // Shared poll chain: never overlaps a stalled `browser_eval`, and pauses
    // while the Otto window or kept-alive page is hidden (SB-14).
    const p = pagePollWhileVisible(() => untrack(() => pollOverlay(id, url)), { ms: 700, floorMs: 500, maxBackoff: 4 }, pageActive);
    return () => p.stop();
  });

  // ── Live tab: credential autofill (user-triggered, key icon) ───────────
  // Not the agent's `browser_login` (off-screen CDP): this fills the visible
  // native tab via `browser_eval` and NEVER submits. The key shows only when a
  // stored credential matches the host, the page has a password field now,
  // and it isn't plain http on a non-loopback host.
  const logins = new SavedLogins();
  // Autofill is native-only.
  const readLogins = (): void => void logins.read(nativeBrowserAvailable ? ws.currentId : null);
  $effect(() => { void ws.currentId; untrack(readLogins); });

  const matchedCredentials = $derived.by(() => {
    const tab = activeLive;
    if (!tab) return [] as BrowserCredential[];
    const at = page?.problem ? '' : page?.url ?? ''; // the page on screen, not one asked for
    const host = hostOf(at);
    if (!host || !fillAllowedForUrl(at)) return [] as BrowserCredential[];
    return logins.rows.filter((c) => matchDomain(host, c.domain));
  });
  const matchedCredential = $derived(matchedCredentials[0] ?? null);

  // Whether the CURRENT page has a password field — polled only while a
  // stored credential matches the domain.
  let hasLoginForm = $state(false);
  $effect(() => {
    if (!nativeBrowserAvailable) return;
    const cred = matchedCredential;
    const active = activeLive;
    if (!cred || !active) {
      hasLoginForm = false;
      return;
    }
    const id = active.id;
    let stopped = false;
    const check = async (): Promise<void> => {
      const raw = await nativeBrowser.eval(
        id,
        "window.__ottoOverlay && window.__ottoOverlay.hasLoginForm ? window.__ottoOverlay.hasLoginForm() : false",
      );
      if (!stopped) hasLoginForm = raw === 'true';
    };
    // In-flight guard + hidden pause (SB-14): a stalled `browser_eval` used to
    // stack one more call every second.
    const p = pagePollWhileVisible(() => untrack(() => check()), { ms: 1000, maxBackoff: 4 }, pageActive);
    return () => {
      stopped = true;
      p.stop();
    };
  });

  const canAutofill = $derived(!!activeLive && matchedCredentials.length > 0 && hasLoginForm);
  let filling = $state(false);

  function onAutofillClick(anchor: HTMLElement): void {
    if (matchedCredentials.length === 0 || filling) return;
    if (matchedCredentials.length === 1) {
      void autofill(matchedCredentials[0]);
      return;
    }
    ctxMenu.showAt(
      anchor,
      matchedCredentials.map((c) => ({
        label: `${c.username} (${c.domain})`,
        icon: 'key',
        action: () => void autofill(c),
      })),
    );
  }

  async function autofill(cred: BrowserCredential): Promise<void> {
    if (filling) return;
    filling = true;
    try {
      await runLiveAutofill(cred, () => activeLive && { ...activeLive, url: page?.url ?? '' });
    } finally {
      filling = false;
    }
  }

  // Back / Forward / Reload / Stop for whichever engine renders the live tab.
  function liveNav(nav: LiveNav): void {
    if (activeRemote) {
      remoteView?.[nav]();
    } else if (activeLive) {
      if (nav === 'reload' || nav === 'back') void pageState.driver?.[nav](activeLive.id);
      else void pageState.driver?.act(activeLive.id, nav);
    }
  }
  const remoteDown = $derived.by(() => !!activeRemote && remoteState?.status !== 'live');

  const liveCapable = $derived(nativeBrowserAvailable || browserLive.supported !== false);
  const startLive = $derived(opensNewTabLive(embedded, liveCapable, (nativeBrowserAvailable && browserLive.renderer === 'native') || browserLive.ready));
  async function go(): Promise<void> {
    if (/\s/.test(urlInput.trim())) { toasts.warn('Enter a web address', 'For example example.com/docs'); return; }
    const t = urlInput.trim();
    if (!t || /^file:/i.test(t)) return;
    if (/^[a-z][a-z0-9+.-]*:/i.test(t) && !/^https?:\/\//i.test(t) && !/^[\w.-]+:\d+(?:[/?#]|$)/.test(t)) {
      toasts.warn('Use an HTTP or HTTPS address'); return;
    }
    const url = /^[a-z][a-z0-9+.-]*:\/\//i.test(t) ? t : `https://${t}`;
    try { new URL(url); } catch { toasts.warn('Enter a valid web address'); return; }
    urlInput = activeLive ? shown ?? '' : url; // a native page's address changes when the page does
    try {
      if (privateDraft && !browser.activeTab) { browser.openPrivateTab(url); return; }
      const plain = withoutLogin(url);
      if (activeLive && sameLiveUrl(activeLive.url, plain)) {
        if (plain === url) liveNav('reload'); else void pageState.driver?.signIn(activeLive.id, url);
        return;
      }
      if (!browser.activeTab && startLive) { await browser.openLiveTab(url); return; }
      await browser.navigate(url);
    } catch (e) { urlInput = url; if (!browser.pageError) toastError('Couldn’t load page', e); }
  }
  function newTab(): void { urlInput = ''; privateDraft = false; files.select(null); requestAnimationFrame(focusUrl); }

  const liveUnavailable = $derived(browser.activeTab?.mode === 'live' && !activeLive && !activeRemote);
  function openInOwnBrowser(): Promise<void> { return openExternal(safeHttpUrl(browser.activeTab?.url)); }

  async function toggleMode(mode: 'reader' | 'live'): Promise<void> {
    const tab = browser.activeTab;
    if (!tab || tab.local) return;
    if (mode === 'live' && !liveCapable) return openInOwnBrowser();
    const wasRemoteId = mode === 'reader' && activeRemote?.id === tab.id ? tab.id : null;
    try { await browser.setMode(tab.id, mode); } catch (e) { toastError('Couldn’t switch mode', e); return; }
    if (wasRemoteId) void liveApi.closeLive(wasRemoteId).catch(() => {});
  }

  async function doSummarize(): Promise<void> {
    const url = browser.activeTab?.url;
    if (!url) return;
    try {
      await browser.runSummarize(url);
    } catch (e) {
      if (isAbortError(e)) toasts.info('Summary stopped');
      else toastError('Couldn’t summarize the page', e);
    }
  }

  function toggleDevicePreview(): void {
    if (browser.activeTab?.local) return; // this window's own web view, never Otto's Chromium
    if (!emulation.enabled) {
      browserLive.override = 'remote'; // for this preview only (cleared below)
      if (browser.activeTab && browser.activeTab.mode !== 'live') {
        void browser.setMode(browser.activeTab.id, 'live');
      }
      emulation = stateForPreset('iphone-16-pro', { colorScheme: emulation.colorScheme });
    } else {
      emulation = { ...DEFAULT_EMULATION_STATE };
    }
  }

  function toggleInspector(): void {
    if (!inspectorOpen) browserLive.override = 'remote';
    inspectorOpen = !inspectorOpen;
  }
  // Preview and inspector borrow Otto's Chromium; the saved engine comes back when both are off.
  $effect(() => { if (!emulation.enabled && !inspectorOpen) browserLive.override = null; });

  async function markInspectedElement(el: BrowserInspectedElement): Promise<void> {
    const url = browser.activeTab?.url;
    if (!url) return;
    try {
      await browser.createAnnotation({
        url,
        selector: el.selector,
        excerpt: el.outer_html.slice(0, 2000),
        text: el.text.slice(0, 2000),
        comment: '',
      });
      toasts.success('Marked element', el.selector);
    } catch (e) {
      toastError('Couldn’t save mark', e);
    }
  }

  function mirrorSimulator(d: SimDevice, split: boolean): void {
    mirroredSim = d;
    simSplit = split && !!browser.activeTab;
    showSimulators = false;
  }

  const isBookmarked = $derived(browserBookmarks.has(browser.activeTab?.url));

  // ⌘L → address, ⌘R → reload the live or Reader page. The streamed page's own
  // key sink handles both itself while it has focus.
  $effect(() => {
    if (embedded || preview || !pageActive()) return;
    const claim = (e: KeyboardEvent): boolean => {
      const k = e.key.toLowerCase();
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || (k !== 'l' && k !== 'r' && !(k === 'p' && activeLive)) || ui.overlayOpen) return false;
      if ((document.activeElement as HTMLElement | null)?.matches('.web-pane textarea.sink')) return false;
      e.preventDefault();
      if (k === 'l') focusUrl(); else if (k === 'p') void pageState.driver?.act(activeLive!.id, 'print'); else if (activeLive || activeRemote) liveNav('reload'); else void readerNav('reload');
      return true;
    };
    keyContext.pageChords = claim;
    return () => { if (keyContext.pageChords === claim) keyContext.pageChords = null; };
  });

  // ⌘K: the page's verbs (the module page only — the docked panel copy of this
  // view would register the same commands twice).
  $effect(() => {
    if (embedded || preview || !pageActive()) return;
    const tab = browser.activeTab;
    const hasUrl = !!tab?.url;
    return registry.register('browser', [
      { id: 'browser.newTab', title: 'New browser tab', group: 'Browser', keywords: 'open url page', run: newTab },
      ...(nativeBrowserAvailable ? [
        { id: 'browser.privateTab', title: 'New private tab', group: 'Browser', keywords: 'incognito secret', run: newPrivateTab },
        { id: 'browser.downloads', title: 'Show downloads', group: 'Browser', keywords: 'files saved', run: () => { sheet = 'downloads'; } },
        { id: 'browser.find', title: 'Find in page…', group: 'Browser', keywords: 'search text', shortcut: '⌘F', disabled: !activeLive || !!page?.problem, run: () => nativePage?.openFind() },
        { id: 'browser.print', title: 'Print this page…', group: 'Browser', keywords: 'paper printer', shortcut: '⌘P', disabled: !activeLive || !!page?.problem, run: () => void pageState.driver?.act(activeLive!.id, 'print') },
        { id: 'browser.pdf', title: 'Save this page as PDF…', group: 'Browser', keywords: 'export', disabled: !activeLive || !!page?.problem, run: () => void pageState.driver?.act(activeLive!.id, 'pdf', null, 'Couldn’t save the PDF') },
        { id: 'browser.devtools', title: 'Toggle developer tools', group: 'Browser', keywords: 'inspector console network elements', disabled: !activeLive, run: () => void nativeBrowser.devtools(activeLive!.id) },
      ] : []),
      { id: 'browser.history', title: 'Show browsing history', group: 'Browser', keywords: 'visited pages recent', run: () => { sheet = 'history'; } },
      { id: 'browser.address', title: 'Go to an address…', group: 'Browser', keywords: 'url location bar navigate', run: focusUrl },
      { id: 'browser.summarize', title: 'Summarize this page', group: 'Browser', keywords: 'tl;dr digest ai', disabled: !hasUrl || !!tab?.private, run: () => void doSummarize() },
      { id: 'browser.reader', title: 'Use Reader view', group: 'Browser', keywords: 'markdown text mode', disabled: !tab || tab.mode === 'reader' || !!tab.local, run: () => toggleMode('reader') },
      { id: 'browser.live', title: 'Use Live view', group: 'Browser', keywords: 'chromium interactive mode', disabled: !tab || tab.mode === 'live', run: () => toggleMode('live') },
      { id: 'browser.devicePreview', title: emulation.enabled ? 'Exit device preview' : 'Toggle device preview (mobile/tablet)', group: 'Browser', keywords: 'responsive iphone android ipad viewport emulate', disabled: !tab || !!tab.local, run: toggleDevicePreview },
      { id: 'browser.inspector', title: inspectorOpen ? 'Close page inspector' : 'Open page inspector (Console & Network)', group: 'Browser', keywords: 'devtools console network element inspect', disabled: !activeRemote, run: toggleInspector },
      { id: 'browser.simulators', title: 'iOS Simulators & Android Emulators…', group: 'Browser', keywords: 'simulator emulator xcode ios android avd mobile', run: openSimulators },
      { id: 'browser.screenshot', title: 'Capture live page screenshot (PNG)', group: 'Browser', keywords: 'screenshot capture image png', disabled: !(activeRemote && browserLive.ready), run: () => void remoteView?.captureScreenshot('viewport') },
      { id: 'browser.bookmark', title: isBookmarked ? 'Remove page bookmark' : 'Bookmark this page', group: 'Browser', keywords: 'favorite pin url save', disabled: !hasUrl || !!tab?.private, run: () => { if (tab?.url) { const added = browserBookmarks.toggle(tab.url, tab.title); toasts.info(added ? 'Bookmarked' : 'Removed bookmark', tab.title || tab.url); } } },
      { id: 'browser.external', title: 'Open this page in your browser', group: 'Browser', keywords: 'safari chrome external system', disabled: !safeHttpUrl(tab?.url), run: openInOwnBrowser },
    ]);
  });
</script>

<div class="browser">
  {#if embedded}
    <TabStrip {files} onnew={newTab} />
  {:else}
    <PageHeader title="Browser">
      {#snippet actions()}
        <CustomizeViewButton {...browserView} />
        <BrowserMenu oncredentials={openCredentials} onsimulators={openSimulators} simActive={!!mirroredSim}
          onhistory={() => { sheet = 'history'; }} ondownloads={() => { sheet = 'downloads'; }} onprivate={newPrivateTab} />
      {/snippet}
      {#snippet tabs()}
        <TabStrip {files} onnew={newTab} inbar />
      {/snippet}
    </PageHeader>
  {/if}
  {#if embedded}
    {@render browserContent()}
    {#if !preview}<AskBar sessionId={targetSessionId} unboundHint="Open an agent session to ask about this page." />{/if}
  {:else}
    <PageBody fill padded={false}>{@render browserContent()}</PageBody>
  {/if}
</div>

{#if picking}
  <LazyMount lazy={FolderPicker} what="file picker" props={{
    title: nativeBrowserAvailable ? 'Open a file on this Mac' : 'Open a file on the connected Mac',
    files: true, onpick: (path: string) => { picking = false; openFile(path); }, onclose: () => { picking = false; },
  }} />
{/if}

{#snippet browserContent()}
  {#if preview}
    <LazyMount lazy={LocalFileView} what="the local file preview" variant="panel" props={{ id: preview.id, input: preview.input, close: closePreview, navigate: submitAddress, openFile }} />
  {:else}
    {@render webContent()}
  {/if}
{/snippet}

{#snippet webContent()}
  <BrowserUrlBar
    bind:this={urlBar}
    {urlInput}
    customizable={!embedded}
    live={{
      activeLive,
      activeRemote,
      remoteState,
      remoteDown,
      liveCapable,
      pickMode: activeRemote ? !!remoteView?.elementPicking() : pickMode,
      page,
      privateDraft: privateDraft && !browser.activeTab,
      canAutofill,
      matchedCredential,
      matchedCredentialsCount: matchedCredentials.length,
      filling,
    }}
    tools={{
      vaultSaving: saver.busy,
      emulationEnabled: emulation.enabled,
      inspectorOpen,
      mirroredSim,
      canShowMarksRail,
      showMarksRail: !yielded && showMarksRail && view === 'marks',
      showAgent: !yielded && agentShown && view === 'agent',
      readerCanBack,
      readerCanForward,
      readerMark: readerView?.markState(),
    }}
    actions={{
      onUrlInput: (v) => (urlInput = v),
      onUrlFocus,
      go: (address) => submitAddress(address ?? urlInput), openFile,
      onSuggesting: (open) => (suggesting = open),
      find: () => nativePage?.openFind(),
      history: embedded ? () => { sheet = 'history'; } : undefined,
      downloads: () => { sheet = 'downloads'; },
      privateTab: embedded && nativeBrowserAvailable ? newPrivateTab : undefined, browse: () => { picking = true; },
      liveNav,
      readerNav: (nav) => void readerNav(nav),
      toggleMode: (m) => void toggleMode(m),
      chooseRenderer,
      setGuard: (on) => remoteView?.setGuard(on) ?? false,
      togglePick: () => activeRemote ? remoteView?.toggleElementPicker() : togglePick(),
      autofill: onAutofillClick,
      toggleDevice: toggleDevicePreview,
      toggleInspector,
      screenshot: () => void remoteView?.captureScreenshot('viewport'),
      simulators: embedded ? openSimulators : undefined,
      summarize: () => void doSummarize(),
      vaultSave: (anchor) => void saver.save(anchor),
      toggleReaderMark: () => void readerView?.toggleMark(),
      openExternal: liveUnavailable ? openInOwnBrowser : undefined,
      toggleMarksRail: () => toggleView('marks'),
      toggleAgent: embedded ? undefined : () => toggleView('agent'),
    }}
  />

  {#if browser.summarizing || browser.summary}<LazyMount lazy={BrowserSummaryChunk} what="page summary" quiet />{/if}

  <div class="body" class:sim-split={!!mirroredSim && simSplit}>
    {#if !fullSimActive}
      <div class="web-pane" class:stack={!activeRemote} id="browser-tabpanel" role="tabpanel">
        {#if browser.tabsError || (browser.loadingTabs && !browser.tabs.length)}
          <LoadState what="browser tabs" variant="page" loading={browser.loadingTabs} error={browser.tabsError} empty
            onretry={() => ws.currentId && void browser.loadTabs(ws.currentId)} />
        {:else if !browser.activeTab && !browser.loadingPage && !browser.pageError && !browser.page}
          <BrowserStart isPrivate={privateDraft} browse={() => { picking = true; }} pick={() => urlBar?.chooseFile()} navigate={submitAddress} live={startLive} />
        {:else if activeLive && !NativePage.component}
          <LoadState what="the page view" variant="panel" empty loading={!NativePage.error} error={NativePage.error} onretry={() => NativePage.retry()} />
        {:else if activeLive}
          {@const Page = NativePage.component}
          <Page bind:this={nativePage} id={activeLive.id} address={activeLive.url} {present} host={pageHost} covered={suggesting}
            claimFind={!embedded} label={withoutLogin(activeLive.title || activeLive.url)} />
        {:else if activeRemote && browserLive.ready && !LiveBrowserStage.component}
          <LoadState what="the live browser" variant="panel" empty loading={!LiveBrowserStage.error}
            error={LiveBrowserStage.error} onretry={() => LiveBrowserStage.retry()} />
        {:else if activeRemote && browserLive.ready}
          {@const Stage = LiveBrowserStage.component}
          <Stage
            bind:this={remoteView}
            tab={activeRemote}
            {emulation}
            onemulationchange={(next) => (emulation = next)}
            {inspectorOpen}
            oninspectorchange={(open) => (inspectorOpen = open)}
            onmark={(el) => void markInspectedElement(el)}
            onnav={onRemoteNav}
            onstate={(st) => (remoteState = st)}
            onfocusurl={focusUrl}
            onnewtab={(url) => void browser.openLiveTab(url)}
            onreader={() => toggleMode('reader')}
          />
        {:else if activeRemote}
          <LazyMount lazy={LiveEngineSetup} what="live browsing setup" variant="panel" props={{ onreader: () => toggleMode('reader') }} />
        {:else if !Reader.component}
          <LoadState what="Reader" variant="panel" empty loading={!Reader.error} error={Reader.error} onretry={() => Reader.retry()} />
        {:else}
          {@const Article = Reader.component}
          {#if liveUnavailable}
            <Notice tone="info" title="Showing Reader view" action={{ label: 'Switch to Reader', onclick: () => void toggleMode('reader') }}>
              Live browsing is unavailable on this daemon.
            </Notice>
          {/if}
          <Article
            bind:this={readerView}
            page={browser.page}
            loading={browser.loadingPage}
            error={browser.pageError}
            onopenurl={focusUrl}
            onfocusmarktoggle={() => urlBar?.focusReaderMark()}
            onnavigate={(url) => { urlInput = url; void go(); }}
            onretry={() => browser.activeTab?.url && void browser.loadPage(browser.activeTab.url, { fresh: true })}
          />
        {/if}
      </div>
    {/if}

    {#if mirroredSim}
      <LazyMount lazy={SimulatorView} what="the simulator view" variant="panel" props={{ device: mirroredSim, currentUrl: browser.activeTab?.url ?? '', split: simSplit, ontogglesplit: () => (simSplit = !simSplit), ondevicechange: (d: SimDevice) => (mirroredSim = d), onclose: () => (mirroredSim = null) }} />
    {/if}
    {#if canShowMarksRail || !embedded}
      <DetailPane module="browser" pane="detail" shareEdge={!embedded} title={view === 'agent' ? 'Agent' : 'Marks'} open={showMarksRail || agentShown} bind:sheet={marksSheet}
        onclose={closePane} ontoggle={() => (!yielded && (showMarksRail || agentShown) ? closePane() : showView(embedded ? 'marks' : 'agent'))} testid="browser-pane">
        {#snippet views()}
          <Tabs label="Marks or agent" value={view} onchange={(v) => showView(v)} idBase={detailTabsId}
            tabs={[...(canShowMarksRail ? [{ id: 'marks' as const, label: 'Marks', count: browser.annotations.length }] : []), ...(embedded ? [] : [{ id: 'agent' as const, label: 'Agent' }])]} />
        {/snippet}
        <div class="pane-view" role="tabpanel" id="{detailTabsId}-panel-marks" aria-labelledby={canShowMarksRail ? `${detailTabsId}-tab-marks` : undefined} hidden={view !== 'marks'}
          onfocusin={() => (marksRailOverride = true)}>
          {#if showMarksRail}
            <LazyMount lazy={NotesRail} what="page marks" variant="panel" props={{
              annotations: browser.annotations, liveMode: !!activeLive || !!activeRemote, remote: !!activeRemote,
              onfocusmark: !activeLive && !activeRemote && browser.page ? (sel: string) => readerView?.scrollToMark(sel) : undefined,
            }} />
          {/if}
        </div>
        {#if !embedded && view === 'agent'}<div class="pane-view" role="tabpanel" id="{detailTabsId}-panel-agent" aria-labelledby="{detailTabsId}-tab-agent"><LazyMount lazy={AgentDockChunk} what="browser agent" quiet /></div>{/if}
      </DetailPane>
    {/if}
  </div>

{/snippet}

<BrowserSync oncredentials={() => readLogins()} />
{#if showCredentials && ws.currentId}
  <Modal title="Site credentials" width={640} onclose={() => { showCredentials = false; readLogins(); }}>
    <LazyMount lazy={CredentialsPanel} what="site credentials" variant="panel" props={{ workspaceId: ws.currentId }} />
  </Modal>
{/if}

{#if sheet === 'history' && ws.currentId}
  <LazyMount lazy={HistoryModal} what="your history" props={{ workspaceId: ws.currentId, onopen: submitAddress, onclose: () => { sheet = null; } }} />
{:else if sheet === 'downloads'}
  <LazyMount lazy={DownloadsModal} what="downloads" props={{ onclose: () => { sheet = null; } }} />
{/if}

{#if showSimulators}
  <Modal title="iOS Simulators & Android Emulators" width={680} onclose={() => (showSimulators = false)}>
    <LazyMount lazy={SimulatorPanel} what="simulators" variant="panel"
      props={{ currentUrl: browser.activeTab?.url ?? '', onmirror: mirrorSimulator }} />
  </Modal>
{/if}
<style>
  .browser { display: flex; flex-direction: column; height: 100%; min-height: 0; min-width: 0; font-variant-numeric: tabular-nums; }
  .body, .web-pane { flex: 1; display: flex; min-height: 0; min-width: 0; position: relative; }
  @media (max-width: 640px) { .body.sim-split { flex-direction: column; } }
  @media (max-width: 640px), (max-height: 500px) { .web-pane { flex-direction: column; } }
  .web-pane.stack { flex-direction: column; }
  .pane-view { flex: 1; display: flex; flex-direction: column; min-height: 0; }
  .pane-view[hidden] { display: none; }
</style>
