<script lang="ts">
  import { untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { openExternal, safeHttpUrl } from '../../lib/external';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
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
  import { nativeBrowser, nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import type { BrowserInspectedElement, SimDevice } from '../../lib/api/types';
  import type { BrowserAskDraftPayload, BrowserDraftTarget } from '../../lib/browserPort';
  import TabStrip from './TabStrip.svelte';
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
  const AskBarChunk = lazyComponent(() => import('./AskBar.svelte'));
  const RecoveryBannerChunk = lazyComponent(() => import('./RecoveryBanner.svelte'));
  import { readerHistory } from './readerHistory.svelte';
  import BrowserUrlBar from './BrowserUrlBar.svelte';
  import type LiveBrowserStageView from './live/LiveBrowserStage.svelte';
  import type { LiveViewState } from './live/protocol';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const LocalFileView = lazyComponent(() => import('./LocalFileView.svelte'));
  const CredentialsPanel = lazyComponent(() => import('./CredentialsPanel.svelte'));
  const SimulatorPanel = lazyComponent(() => import('./simulators/SimulatorPanel.svelte'));
  const NotesRail = lazyComponent(() => import('./NotesRail.svelte'));
  const AgentDockChunk = lazyComponent(() => import('./AgentDock.svelte'));
  const BrowserSummaryChunk = lazyComponent(() => import('./BrowserSummary.svelte'));
  const TabResearchPanel = lazyComponent(() => import('./TabResearchPanel.svelte'));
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
  import type NativeBrowserController from './NativeBrowserController.svelte';
  const NativeController = lazyComponent(() => import('./NativeBrowserController.svelte'));
  import { liveWebviews, NATIVE_NAV_JS, type LiveNav } from './liveWebviews';
  import type { SessionRecoveryPlan, TabRecoveryDecision } from './recovery';
  import { createReaderPageState } from './readerPageState.svelte';
  import type { LivePageSelection } from './livePageText';

  interface Props {
    /** Hosted inside the agent-mode right panel (the "v2" Browser tab): no
     *  embedded agent dock — the session is the main pane — just the ask bar
     *  targeting `targetSessionId` or attaching to `draftTarget`. */
    embedded?: boolean;
    /** The legacy terminal session the embedded ask bar submits to (the active agent session). */
    targetSessionId?: string | null;
    /** Structured runtime thread to attach Browser Ask context to as a draft (never auto-sends). */
    draftTarget?: BrowserDraftTarget | null;
    /** Callback invoked in structured-thread draft mode to attach page URL + excerpt + note. */
    onattachdraft?: (payload: BrowserAskDraftPayload) => boolean;
  }
  let { embedded = false, targetSessionId = null, draftTarget = null, onattachdraft }: Props = $props();

  let webPaneEl = $state<HTMLDivElement | null>(null);
  let showTabResearch = $state(false);
  const readerState = createReaderPageState(() => embedded, () => webPaneEl);
  const { onReaderResolutionsChange, queryLiveDomForReader } = readerState;
  const selectedExcerpt = $derived(readerState.selectedExcerpt);
  const selectedExcerptUrl = $derived(readerState.selectedExcerptUrl);
  let liveSelectedExcerpt = $state('');
  let liveSelectedExcerptUrl = $state('');
  const effectiveSelectedExcerpt = $derived(selectedExcerpt || liveSelectedExcerpt);
  const effectiveSelectedExcerptUrl = $derived(selectedExcerpt ? selectedExcerptUrl : liveSelectedExcerptUrl);
  let lastLiveSelKey: string | undefined;
  $effect(() => {
    const k = `${activeScopeKey}\u001f${browser.activeId ?? ''}\u001f${displayedUrl}`;
    if (lastLiveSelKey !== undefined && k !== lastLiveSelKey) { liveSelectedExcerpt = ''; liveSelectedExcerptUrl = ''; }
    lastLiveSelKey = k;
  });
  async function captureLiveSelection(): Promise<LivePageSelection | null> {
    const tab = browser.activeTab;
    if (!tab || tab.mode !== 'live') return null;
    const expectedTabId = tab.id, expectedScope = activeScopeKey;
    const { livePageSelection } = await import('./livePageText');
    const sel = await livePageSelection(tab);
    if (browser.activeTab?.id !== expectedTabId || activeScopeKey !== expectedScope || !sel?.text) return null;
    liveSelectedExcerpt = sel.text;
    liveSelectedExcerptUrl = sel.url || displayedUrl;
    return sel;
  }
  function clearAllSelection(): void { readerState.clearSelection(); liveSelectedExcerpt = ''; liveSelectedExcerptUrl = ''; }
  const indexedTextByKey = $derived(readerState.indexedTextByKey);
  const canonicalByUrl = $derived(readerState.canonicalByUrl);
  const fromLocalCache = $derived(readerState.fromLocalCache);
  const activeScopeKey = $derived(readerState.activeScopeKey);
  const scopedPage = $derived(readerState.scopedPage);
  const displayedUrl = $derived(readerState.displayedUrl);
  const effectiveAnnotations = $derived(readerState.effectiveAnnotations);
  const workspaceUnresolvedIds = $derived(readerState.workspaceUnresolvedIds);
  const liveMarkResolutions = $derived(readerState.liveMarkResolutions);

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
  let recoveryPlan = $state.raw<SessionRecoveryPlan | null>(null);
  let recoveryRefreshSeq = 0;

  // OT-23.03: Load BOTH the daemon's server-enriched recovery plan (includes
  // unwatched crashed tabs + DB mark IDs) and local snapshots, reconciling them
  // strictly for `(workspaceId, userId)`.
  async function refreshRecoveryPlan(): Promise<void> {
    const wid = ws.currentId;
    const uid = auth.me?.id ?? '';
    if (!wid) {
      recoveryPlan = null;
      return;
    }
    const seq = ++recoveryRefreshSeq;
    const recMod = await import('./recovery');
    const localPlan = recMod.loadCrashedRecoveryPlan(wid, uid);
    const daemonPlan = await recMod.fetchDaemonRecoveryPlan(wid);
    if (seq !== recoveryRefreshSeq || ws.currentId !== wid || (auth.me?.id ?? '') !== uid) return;
    const merged = recMod.mergeRecoveryPlans(wid, uid, daemonPlan, localPlan);
    recoveryPlan = merged.tabs.length > 0 ? merged : null;
  }

  async function recoverCrashedTab(decision: TabRecoveryDecision): Promise<boolean> {
    const existing = browser.tabs.find((t) => t.id === decision.tab_id);
    if (existing && activeRemote?.id === existing.id && remoteView) {
      return await remoteView.recover();
    }
    if (existing?.mode === 'live') {
      const recMod = await import('./recovery');
      await recMod.recoverDaemonLiveTab(existing.id);
      browser.select(existing.id);
      return true;
    }
    if (decision.restore_url) {
      if (existing) {
        browser.select(existing.id);
        if (existing.url !== decision.restore_url) {
          await browser.navigate(decision.restore_url);
        }
      } else {
        await browser.openTab(decision.restore_url);
      }
      return true;
    }
    return true;
  }

  let lastBrowserScopeKey: string | undefined;
  $effect(() => {
    const nextScope = activeScopeKey;
    if (lastBrowserScopeKey !== undefined && nextScope !== lastBrowserScopeKey) {
      untrack(() => {
        // OT-23.02: Full UI containment on user OR workspace switch (even within
        // the SAME workspace when impersonating a second user).
        readerState.reset(lastBrowserScopeKey);
        remoteState = null;
        emulation = { ...DEFAULT_EMULATION_STATE };
        inspectorOpen = false;
        nativeController?.nativeTab.resetPicking();
      });
    }
    lastBrowserScopeKey = nextScope;
    untrack(() => void refreshRecoveryPlan());
  });

  $effect(() => {
    const id = ws.currentId;
    if (id) {
      untrack(() => {
        browser.setUserScope(auth.me?.id ?? null);
        void browser.loadTabs(id);
      });
      browserBookmarks.load(id);
    }
  });

  // Single unified handler for `#/browser?...` deep-links (Git PR previews,
  // IDE dev-server chips, device presets, and simulator handoffs).
  $effect(() => {
    if (embedded || !ws.currentId) return;
    void router.parts;
    const run = () =>
      void consumeBrowserDeepLink({
        setUrlInput: (u) => (urlInput = u),
        setEmulation: (emu) => (emulation = emu),
        onSimulator: (dev, split) => { mirroredSim = dev; simSplit = split; },
        onSimulatorMissing: openSimulators,
        liveCapable: untrack(() => liveCapable),
      });
    run();
    window.addEventListener('hashchange', run);
    return () => window.removeEventListener('hashchange', run);
  });

  // Sync URL bar only when the active tab ID or URL changes (keep draft on blur — Codex UX #119).
  let lastSyncedTabId: string | null = null;
  let lastSyncedTabUrl: string | null = null;
  $effect(() => {
    const id = browser.activeTab?.id ?? null;
    const url = browser.activeTab?.url ?? null;
    if (id === lastSyncedTabId && url === lastSyncedTabUrl) return;
    lastSyncedTabId = id; lastSyncedTabUrl = url;
    if (!urlFocused && url !== null) urlInput = url;
  });

  const { activeEntry, moved } = readerHistory();
  const activeReaderEntry = $derived(activeEntry());
  const readerCanBack = $derived(!!activeReaderEntry && activeReaderEntry.idx > 0);
  const readerCanForward = $derived(!!activeReaderEntry && activeReaderEntry.idx < activeReaderEntry.stack.length - 1);
  async function readerNav(nav: 'back' | 'forward' | 'reload'): Promise<void> {
    const tab = browser.activeTab;
    if (!tab) return;
    if (nav === 'reload') {
      if (tab.url) await browser.reloadPage().catch((e) => { if (!browser.pageError) toastError('Couldn’t reload page', e); });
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

  // Live tabs use a Rune child webview or stream Chromium from the daemon.
  let liveHostEl = $state<HTMLDivElement | null>(null);
  const fullSimActive = $derived(!!mirroredSim && !simSplit);
  const activeLive = $derived(
    !preview && !fullSimActive && nativeBrowserAvailable && browserLive.renderer === 'native' && browser.activeTab?.mode === 'live'
      ? browser.activeTab
      : null,
  );
  const activeRemote = $derived(
    !preview && !fullSimActive && browserLive.renderer === 'remote' && browserLive.supported !== false && browser.activeTab?.mode === 'live'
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
  const canShowMarksRail = $derived(!!activeLive || (!!activeRemote && browserLive.ready) || !!browser.page);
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
    if (!urlFocused) urlInput = url;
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

  // Reader and remote sessions don't need the native overlay or autofill.
  // Once active, keep the controller mounted to handle background navigation
  // and close hidden webviews, including after a panel remount.
  let nativeNeeded = $state(nativeBrowserAvailable && liveWebviews.hasOpen());
  let nativeController = $state<ReturnType<typeof NativeBrowserController> | null>(null);
  const liveCreds = $derived(nativeController?.credentials);
  $effect(() => { if (activeLive) nativeNeeded = true; });

  // Back / Forward / Reload / Stop for whichever engine renders the live tab.
  function liveNav(nav: LiveNav): void {
    if (activeRemote) {
      remoteView?.[nav]();
    } else if (activeLive && nativeController) {
      if (nav === 'reload') void nativeBrowser.reload(activeLive.id);
      else void nativeBrowser.eval(activeLive.id, NATIVE_NAV_JS[nav]);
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
    urlInput = url;
    try {
      if (!browser.activeTab && startLive) { await browser.openLiveTab(url); return; }
      await browser.navigate(url);
    } catch (e) { if (!browser.pageError) toastError('Couldn’t load page', e); }
  }
  function newTab(): void { urlInput = ''; files.select(null); requestAnimationFrame(focusUrl); }

  const liveUnavailable = $derived(browser.activeTab?.mode === 'live' && !activeLive && !activeRemote);
  function openInOwnBrowser(): Promise<void> { return openExternal(safeHttpUrl(browser.activeTab?.url)); }

  async function toggleMode(mode: 'reader' | 'live'): Promise<void> {
    const tab = browser.activeTab;
    if (!tab) return;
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
    if (embedded || preview) return;
    const claim = (e: KeyboardEvent): boolean => {
      const k = e.key.toLowerCase();
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || (k !== 'l' && k !== 'r') || ui.overlayOpen) return false;
      if ((document.activeElement as HTMLElement | null)?.matches('.web-pane textarea.sink')) return false;
      e.preventDefault();
      if (k === 'l') focusUrl(); else if (activeLive || activeRemote) liveNav('reload'); else void readerNav('reload');
      return true;
    };
    keyContext.pageChords = claim;
    return () => { if (keyContext.pageChords === claim) keyContext.pageChords = null; };
  });

  // ⌘K: the page's verbs (the module page only — the docked panel copy of this
  // view would register the same commands twice).
  $effect(() => {
    if (embedded || preview) return;
    const tab = browser.activeTab;
    const hasUrl = !!tab?.url;
    return registry.register('browser', [
      { id: 'browser.newTab', title: 'New browser tab', group: 'Browser', keywords: 'open url page', run: newTab },
      { id: 'browser.address', title: 'Go to an address…', group: 'Browser', keywords: 'url location bar navigate', run: focusUrl },
      { id: 'browser.summarize', title: 'Summarize this page', group: 'Browser', keywords: 'tl;dr digest ai', disabled: !hasUrl, run: () => void doSummarize() },
      { id: 'browser.reader', title: 'Use Reader view', group: 'Browser', keywords: 'markdown text mode', disabled: !tab || tab.mode === 'reader', run: () => toggleMode('reader') },
      { id: 'browser.live', title: 'Use Live view', group: 'Browser', keywords: 'chromium interactive mode', disabled: !tab || tab.mode === 'live', run: () => toggleMode('live') },
      { id: 'browser.devicePreview', title: emulation.enabled ? 'Exit device preview' : 'Toggle device preview (mobile/tablet)', group: 'Browser', keywords: 'responsive iphone android ipad viewport emulate', disabled: !tab, run: toggleDevicePreview },
      { id: 'browser.inspector', title: inspectorOpen ? 'Close page inspector' : 'Open page inspector (Console & Network)', group: 'Browser', keywords: 'devtools console network element inspect', disabled: !activeRemote, run: toggleInspector },
      { id: 'browser.simulators', title: 'iOS Simulators & Android Emulators…', group: 'Browser', keywords: 'simulator emulator xcode ios android avd mobile', run: openSimulators },
      { id: 'browser.screenshot', title: 'Capture live page screenshot (PNG)', group: 'Browser', keywords: 'screenshot capture image png', disabled: !(activeRemote && browserLive.ready), run: () => void remoteView?.captureScreenshot('viewport') },
      { id: 'browser.bookmark', title: isBookmarked ? 'Remove page bookmark' : 'Bookmark this page', group: 'Browser', keywords: 'favorite pin url save', disabled: !hasUrl, run: () => { if (tab?.url) { const added = browserBookmarks.toggle(tab.url, tab.title); toasts.info(added ? 'Bookmarked' : 'Removed bookmark', tab.title || tab.url); } } },
      { id: 'browser.external', title: 'Open this page in your browser', group: 'Browser', keywords: 'safari chrome external system', disabled: !safeHttpUrl(tab?.url), run: openInOwnBrowser },
    ]);
  });
</script>

{#if nativeNeeded && NativeController.component}
  {@const Controller = NativeController.component}
  <Controller bind:this={nativeController} tab={activeLive} host={liveHostEl} reader={readerState}
    onaddress={(url) => { if (!urlFocused) urlInput = url; }} />
{/if}

<div class="browser">
  {#if embedded}
    <TabStrip {files} onnew={newTab} {canonicalByUrl} researchOpen={showTabResearch} ontoggleresearch={() => (showTabResearch = !showTabResearch)} />
  {:else}
    <PageHeader title="Browser">
      {#snippet actions()}
        <CustomizeViewButton {...browserView} />
        <BrowserMenu oncredentials={openCredentials} onsimulators={openSimulators} simActive={!!mirroredSim} />
      {/snippet}
      {#snippet tabs()}
        <TabStrip {files} onnew={newTab} inbar {canonicalByUrl} researchOpen={showTabResearch} ontoggleresearch={() => (showTabResearch = !showTabResearch)} />
      {/snippet}
    </PageHeader>
  {/if}
  {#if embedded}
    {@render browserContent()}
    {#if !preview}
      <LazyMount
        lazy={AskBarChunk}
        what="ask bar"
        quiet
        props={{
          sessionId: targetSessionId,
          draftTarget,
          selectedExcerpt: effectiveSelectedExcerpt,
          selectionSourceUrl: effectiveSelectedExcerptUrl,
          displayedUrl,
          pageAnnotations: effectiveAnnotations,
          onclearselection: clearAllSelection,
          oncaptureliveselection: captureLiveSelection,
          onattachdraft,
          unboundHint: 'Open an agent session or thread to ask about this page.',
        }}
      />
    {/if}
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
    <LazyMount lazy={LocalFileView} what="the local file preview" variant="panel" props={{ input: preview.input, close: closePreview, navigate: submitAddress, openFile }} />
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
      activeLive: nativeController ? activeLive : null,
      activeRemote,
      remoteState,
      remoteDown,
      liveCapable,
      pickMode: activeRemote ? !!remoteView?.elementPicking() : !!nativeController?.nativeTab.pickMode,
      canAutofill: !!liveCreds?.canAutofill,
      matchedCredential: liveCreds?.matchedCredential ?? null,
      matchedCredentialsCount: liveCreds?.matchedCredentials.length ?? 0,
      filling: !!liveCreds?.filling,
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
      onUrlFocus: (f) => (urlFocused = f),
      go: () => submitAddress(urlInput), openFile, browse: () => { picking = true; },
      liveNav,
      readerNav: activeLive ? undefined : (nav) => void readerNav(nav),
      toggleMode: (m) => void toggleMode(m),
      chooseRenderer,
      setGuard: (on) => remoteView?.setGuard(on) ?? false,
      togglePick: () => activeRemote ? remoteView?.toggleElementPicker() : nativeController?.nativeTab.togglePick(),
      autofill: (anchor) => liveCreds?.onAutofillClick(anchor),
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

  {#if recoveryPlan && recoveryPlan.tabs.length > 0}
    <LazyMount
      lazy={RecoveryBannerChunk}
      what="session recovery"
      quiet
      props={{
        workspaceId: ws.currentId ?? null,
        userId: auth.me?.id ?? '',
        plan: recoveryPlan,
        onrecovertab: recoverCrashedTab,
        onrefresh: refreshRecoveryPlan,
      }}
    />
  {/if}

  {#if showTabResearch}<LazyMount lazy={TabResearchPanel} what="tab research" quiet props={{ scopeKey: activeScopeKey, indexedTextByKey, canonicalByUrl, onselecttab: (id: string) => { browser.select(id); showTabResearch = false; }, onclose: () => (showTabResearch = false) }} />{/if}

  <LazyMount lazy={BrowserSummaryChunk} what="page summary" quiet props={{ scopeKey: activeScopeKey, onnavigate: (u: string) => { urlInput = u; void go(); } }} />

  <div class="body" class:sim-split={!!mirroredSim && simSplit}>
    {#if !fullSimActive}
      <div class="web-pane" class:stack={!activeLive && !activeRemote} bind:this={webPaneEl} id="browser-tabpanel" role="tabpanel">
        {#if browser.tabsError || (browser.loadingTabs && !browser.tabs.length)}
          <LoadState what="browser tabs" variant="page" loading={browser.loadingTabs} error={browser.tabsError} empty
            onretry={() => ws.currentId && void browser.loadTabs(ws.currentId)} />
        {:else if !browser.activeTab && !browser.loadingPage && !browser.pageError && !browser.page}
          <BrowserStart browse={() => { picking = true; }} pick={() => urlBar?.chooseFile()} navigate={submitAddress} live={startLive} />
        {:else if activeLive && !NativeController.component}
          <LoadState what="the native browser" variant="panel" empty loading={!NativeController.error}
            error={NativeController.error} onretry={() => NativeController.retry()} />
        {:else if activeLive}
          <!-- The native child webview paints ABOVE this div's rect — the div
               itself just holds the geometry the ResizeObserver above tracks. -->
          <div class="live-host" bind:this={liveHostEl}></div>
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
            oncrashrecovery={() => refreshRecoveryPlan()}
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
            page={scopedPage}
            loading={browser.loadingPage}
            error={browser.pageError}
            requestedUrl={browser.activeTab?.url ?? ''}
            {fromLocalCache}
            annotations={effectiveAnnotations}
            onmarkcreated={readerState.onMarkCreated}
            onresolutionschange={onReaderResolutionsChange}
            queryLiveDom={queryLiveDomForReader}
            onopenurl={focusUrl}
            onfocusmarktoggle={() => urlBar?.focusReaderMark()}
            onnavigate={(url) => { urlInput = url; void go(); }}
            onretry={() => void readerNav('reload')}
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
            tabs={[...(canShowMarksRail ? [{ id: 'marks' as const, label: 'Marks', count: effectiveAnnotations.length }] : []), ...(embedded ? [] : [{ id: 'agent' as const, label: 'Agent' }])]} />
        {/snippet}
        <div class="pane-view" role="tabpanel" id="{detailTabsId}-panel-marks" aria-labelledby={canShowMarksRail ? `${detailTabsId}-tab-marks` : undefined} hidden={view !== 'marks'}
          onfocusin={() => (marksRailOverride = true)}>
          {#if showMarksRail}
            <LazyMount lazy={NotesRail} what="page marks" variant="panel" props={{
              annotations: effectiveAnnotations, liveMode: !!activeLive || !!activeRemote, remote: !!activeRemote,
              currentPage: !activeLive && !activeRemote ? scopedPage : null,
              workspaceUnresolvedIds,
              getSelectorText: !activeLive && !activeRemote && scopedPage ? (sel: string) => readerView?.currentSelectorText(sel) ?? null : undefined,
              getMarkResolutions: !activeLive && !activeRemote && scopedPage
                ? () => readerView?.getMarkResolutions() ?? {}
                : activeLive
                  ? () => liveMarkResolutions
                  : undefined,
              onfocusmark: !activeLive && !activeRemote && scopedPage ? (sel: string) => readerView?.scrollToMark(sel) : undefined,
              onnavigateurl: (u: string) => { urlInput = u; void go(); },
              onexportselected: (anchor: HTMLElement, url: string, ids: string[], summary: string) => saver.saveSelectedMarks(anchor, url, ids, summary),
              onexportvault: (anchor: HTMLElement, url: string, md: string) => saver.saveCustom(anchor, url, md),
            }} />
          {/if}
        </div>
        {#if !embedded && view === 'agent'}<div class="pane-view" role="tabpanel" id="{detailTabsId}-panel-agent" aria-labelledby="{detailTabsId}-tab-agent"><LazyMount lazy={AgentDockChunk} what="browser agent" quiet /></div>{/if}
      </DetailPane>
    {/if}
  </div>

{/snippet}

{#if showCredentials && ws.currentId}
  <Modal title="Site credentials" width={640} onclose={() => { showCredentials = false; liveCreds?.reload(); }}>
    <LazyMount lazy={CredentialsPanel} what="site credentials" variant="panel" props={{ workspaceId: ws.currentId }} />
  </Modal>
{/if}

{#if showSimulators}
  <Modal title="iOS Simulators & Android Emulators" width={680} onclose={() => (showSimulators = false)}>
    <LazyMount lazy={SimulatorPanel} what="simulators" variant="panel"
      props={{ currentUrl: browser.activeTab?.url ?? '', onmirror: mirrorSimulator }} />
  </Modal>
{/if}
<style>
  .browser { display: flex; flex-direction: column; height: 100%; min-height: 0; min-width: 0; font-variant-numeric: tabular-nums; }
  .browser :global(.ph-title) { font-size: var(--fs-xl); font-weight: 600; }
  .browser :global(.dp-views .otab.on) { background: var(--accent-soft); color: var(--accent-text); border-block-end-color: transparent; border-radius: var(--radius-s); }
  .body, .web-pane { flex: 1; display: flex; min-height: 0; min-width: 0; position: relative; }
  @media (max-width: 640px) { .body.sim-split { flex-direction: column; } }
  @media (max-width: 640px), (max-height: 500px) { .web-pane { flex-direction: column; } }
  .web-pane.stack { flex-direction: column; }
  .pane-view { flex: 1; display: flex; flex-direction: column; min-height: 0; }
  .pane-view[hidden] { display: none; }
  .live-host { flex: 1; min-width: 0; min-height: 0; }
</style>
