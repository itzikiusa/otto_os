<script lang="ts">
  import { transcript as transcriptStore } from '../lib/stores/transcript.svelte';
  import { runtimeDrafts } from '../lib/stores/runtimeDrafts.svelte';
  import { NO_WORKSPACE } from '../lib/labels';
  import { toastError } from '../lib/toastError';
  import { onMount, untrack } from 'svelte';
  import { installShell } from './installShell.svelte';
  // Main shell (post-auth): rail/navigator + tab bar + module router +
  // right panel + status bar + palette + global keys.
  //
  // Special case: `router.module === 's'` is the guest share view — it renders
  // SharePage full-screen and skips all the usual shell chrome entirely.
  import Rail from './Rail.svelte';
  import Navigator from './Navigator.svelte';
  import TabBar from './TabBar.svelte';
  import BottomNav from './BottomNav.svelte';
  import Drawer from './Drawer.svelte';
  import PhoneNavDrawer from './PhoneNavDrawer.svelte';
  import { DRAWER_LEFT_WIDTH } from '../lib/components/side/paneKeys';
  import Skeleton from '../lib/components/Skeleton.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import LoadState from '../lib/components/LoadState.svelte';
  import LazyMount from '../lib/components/LazyMount.svelte'; import { whenIdle } from '../lib/lazy-component.svelte';
  import {
    SharePageChunk, HandoverChunk, AttachIssueChunk, AttachProductStoryChunk,
    BroadcastModalChunk, NewSessionChunk, NewWorkspaceChunk, SlackSendChunk,
    PaletteChunk, TriageBarChunk, ShortcutsOverlayChunk, FloatingBarChunk, UpdateHostChunk, FindInPageChunk,
  } from './overlays.svelte';
  import { triage } from './triage.svelte';
  import { loadErrorText } from '../lib/loadError';
  import { announceShown } from '../lib/announce.svelte';
  import StatusBar from './StatusBar.svelte';
  import CapsBanner from './CapsBanner.svelte';
  import { barStore } from '../lib/stores/bar.svelte';
  import { confirmer } from '../lib/confirm.svelte';
  import { serviceHealth } from '../lib/stores/serviceHealth.svelte';
  import ConfirmDialog from '../lib/components/ConfirmDialog.svelte';
  import { slackSend } from '../lib/slackSend.svelte';
  import ContextMenu from '../lib/components/ContextMenu.svelte';
  import { findInPage } from '../lib/findinpage.svelte';
  let findEverOpened = $state(false); $effect(() => { if (findInPage.open) findEverOpened = true; });
  import { plugins } from '../lib/stores/plugins.svelte';
  import { router } from '../lib/router.svelte';
  import { navPending } from '../lib/navPending.svelte';
  import { startSnip } from '../lib/snip';
  import { ui, isTauri } from '../lib/stores/ui.svelte';
  import { SIDE_PANEL } from '../lib/rightTabs';
  import { rightPanel } from '../lib/stores/rightPanel.svelte';
  import { startWindowDrag, windowDrag } from '../lib/windowDrag';
  import { isPopout, isEmbedded, popoutTitle, currentRoute, closePopoutWindow } from '../lib/desktop';
  import SidePane from './SidePane.svelte';
  import {
    pageKeyOf,
    loadedPage,
    loadPage, showPage,
    pageError,
    prepareRoute,
    prefetchPagesWhenIdle,
    ensureRightPanel,
    installNavPrefetch,
    loadedRightPanel,
  } from './pages.svelte';
  import AgentDrivingBar from '../lib/components/AgentDrivingBar.svelte';
  import { uiControl } from '../lib/stores/uiControl.svelte';
  // Agent UI control: every module's `ui_*` handlers, registered before the
  // events socket introduces this document (`hello.capabilities`).
  import '../lib/uiCommands/index';
  import SplitDivider from './SplitDivider.svelte';
  import { sidePane } from '../lib/stores/sidePane.svelte'; import { ideWindowTitle } from '../modules/ide/store/ideWindowTitle.svelte';
  import { startGuest, postToHost } from '../lib/embedGuest';
  import { embeddedKeyTarget, paneKey, routeOf, clampShare } from '../lib/sidePane';
  import { nativePane } from '../lib/nativePane';
  import { paneWindowAction, showPaneDisplays } from '../lib/nativePaneMenu';
  import { ctxMenu } from '../lib/contextmenu.svelte'; import { copyText } from '../lib/clipboard';
  import { viewport } from '../lib/stores/viewport.svelte';
  import { lightMode } from '../lib/lightMode.svelte';
  import { resyncViewportFit } from '../lib/viewportFit';
  import { ws, LS_ATTENTION } from '../lib/stores/workspace.svelte';
  import { git } from '../lib/stores/git.svelte';
  import { auth, impersonationStartedMs } from '../lib/stores/auth.svelte';
  import { openSessionDeepLink } from '../lib/deepLinkOpen';
  import PhoneHandoffHost from '../lib/components/PhoneHandoffHost.svelte';
  import { events } from '../lib/events.svelte';
  import { dismissTopDialog, installKeyMap, modalKeyVerdict, routeFind, type KeyAction } from '../lib/keys';
  import { attachMenuBridge, attachCloseHandler, handleMenu } from '../lib/menu';
  import { gcWindowKeys } from '../lib/win';
  import { openExternal, isExternalUrl } from '../lib/external';
  import { registry, type Command } from '../lib/commands.svelte';
  import { availableModules, groupLabel, moduleLabel, resolveOrder, visibleOrder } from '../lib/sidebar';
  import { BOOT_PREFETCH_CAP, prefetchQueue, shouldPrefetch } from '../lib/prefetchPlan';
  import { api, baseUrl, getToken } from '../lib/api/client';
  import type { Session } from '../lib/api/types';
  import { toasts } from '../lib/toast.svelte';
  import { now } from '../lib/stores/now.svelte';
  import { notifications } from '../lib/stores/notifications.svelte';

  // Effects that used to sit between the imports, in their original order.
  // Transcript store: follows page visibility; reset on unmount.
  $effect(() => {
    const onVis = (): void => transcriptStore.setVisible(!document.hidden);
    onVis();
    document.addEventListener('visibilitychange', onVis);
    return () => {
      document.removeEventListener('visibilitychange', onVis);
      transcriptStore.reset();
    };
  });
  // Old bookmarks lead to the workspace's existing context editor.
  $effect(() => { if (router.module === 'projects') router.go('settings/context-soul'); });
  // Transcript cache identity: daemon + signed-in user.
  $effect(() => { const identity = JSON.stringify([baseUrl(), auth.me?.id ?? '']); transcriptStore.setIdentity(identity); runtimeDrafts.setIdentity(identity); });

  const moduleName = $derived(router.module === '' ? 'agents' : router.module);

  // Overlay close handlers, shared by each dialog's `onclose` and its
  // LazyMount `onerror` (a failed chunk resets the flag so the next open retries).
  function closeSessionAction(): void {
    sessionAction = null;
  }
  function closeNewSession(): void {
    ui.newSessionOpen = false;
    ui.newSessionScratch = false;
  }
  function closeNewWorkspace(): void {
    ui.newWorkspaceOpen = false;
  }

  // ---- module pages: one lazy chunk each (shell/pages.svelte.ts) ----
  // The router holds the current route until the next page's chunk is in
  // (`prepareRoute`), so `pageKey` only ever names a page that can render now:
  // the old page keeps painting until the new one mounts in the same frame.
  // A pop-out / side pane loads only what it shows; the main window warms the
  // rest at idle after first paint and on sidebar hover/focus.
  const pageKey = $derived(pageKeyOf(router.parts) ?? 'agents');
  const Page = $derived(loadedPage(pageKey));
  const pageFailed = $derived(Page ? undefined : pageError(pageKey));
  $effect(() => {
    router.setPrepare(prepareRoute);
    return () => router.setPrepare(null);
  });
  $effect(() => {
    // The first page normally arrives with the shell (the root App preloads
    // it); a deep link to a page whose load failed retries from here.
    if (!untrack(() => loadedPage(pageKey))) void showPage(pageKey);
  });
  $effect(() => installNavPrefetch());
  // Boot timing marks (perf F1: e2e/desktop-boot-perf.spec.ts budgets them).
  // Once per document: `otto:shell-mounted` on the shell's first effect,
  // `otto:page-painted` after the frame that first paints a page.
  $effect(() => {
    if (!performance.getEntriesByName('otto:shell-mounted').length) performance.mark('otto:shell-mounted');
  });
  let pagePaintMarked = false;
  $effect(() => {
    if (!Page || pagePaintMarked) return;
    pagePaintMarked = true;
    requestAnimationFrame(() => setTimeout(() => performance.mark('otto:page-painted'), 0));
  });
  // The Agents loader starts the right panel's chunk without waiting on it;
  // re-ask while it's on screen so a failed load retries.
  $effect(() => {
    if (showRightPanel && !loadedRightPanel()) void ensureRightPanel();
  });
  $effect(() => {
    if (isEmbedded || isPopout) return;
    // Planned once per shell: the visible, permitted modules (Favorites
    // first), capped — and nothing on a phone / Save-Data / remote daemon.
    const queue = untrack(() => {
      const conn = (navigator as Navigator & { connection?: { saveData?: boolean } }).connection;
      if (!shouldPrefetch({ isPhone: viewport.isPhone, saveData: conn?.saveData, base: baseUrl(), href: location.href })) return [];
      const visible = visibleOrder(resolveOrder(splitModules, ui.sidebarOrder), ui.sidebarHidden).map((m) => m.id);
      return prefetchQueue(visible, ui.sidebarFavorites, (id) => pageKeyOf(id.split('/')), { cap: BOOT_PREFETCH_CAP, skip: [pageKey] });
    });
    return queue.length ? prefetchPagesWhenIdle(queue) : undefined;
  });
  const compactShell = $derived(!viewport.isDesktop && !isPopout && !isEmbedded);
  // A tablet shows the Rail unless the person expanded the Navigator (persisted, viewport.tabletNavFolded).
  const navFolded = $derived(compactShell && viewport.isTablet && viewport.tabletNavFolded);
  // The page draws its own PageHeader (the first registered header, in the
  // centre column — not one inside the right panel's browser tab).
  // Never a class the compact layout toggles in the same update (`.mcenter`):
  // read before the DOM catches up, it stayed false after a resize to a phone
  // and the shell bar sat above the page's own header (two rows).
  const pageTitled = $derived(compactShell && !!uiControl.barOwner?.closest('[data-shell-center]'));

  // Native sidebar vibrancy (desktop shell): the window has an NSVisualEffect
  // view behind the page, so the document goes transparent and ONLY chrome
  // lets it through — the sidebar's `.sidebar-material` 78% tint and the
  // titlebar strips — while `.center` / right panel / status bar stay opaque.
  // Off for the full-screen routes (snip editor, share view) and under
  // reduced transparency (CSS below).
  const vibrant = $derived(
    isTauri &&
      !isEmbedded &&
      (viewport.isDesktop || isPopout) &&
      router.module !== 'snip' &&
      router.module !== 's',
  );
  $effect(() => {
    document.documentElement.classList.toggle('otto-vibrant', vibrant);
    return () => document.documentElement.classList.remove('otto-vibrant');
  });
  // Phone top-bar title: the registry label ("Mission Control", "Skills Lab"),
  // a plugin's own name, never the raw route id.
  const moduleTitle = $derived(
    moduleName === 'plugin'
      ? (plugins.list.find((p) => p.slug === router.parts[1])?.name ?? 'Plugin')
      : moduleLabel(moduleName),
  );
  // Browser/PWA tab, history entries and the window list name the page, not
  // just "Otto". Not in a pop-out (its title comes from the shell) or the
  // embedded side pane (its document title is never shown).
  $effect(() => {
    if (isEmbedded || isPopout) return;
    const page = moduleName === 'agents' ? (ws.activeSession?.title ?? 'Agents') : moduleName === 'ide' && ideWindowTitle.project ? `${ideWindowTitle.project} — IDE` : moduleTitle;
    document.title = page ? `${page} — Otto` : 'Otto';
  });
  // Navigation / rotation / mode switches dismiss overlays and reset drifted shell scroll.
  $effect.pre(() => { void [router.parts.join('/'), viewport.mode, viewport.isShort, lightMode.active]; ui.resetDrawers(compactShell); });
  let prevModule = '';
  $effect(() => { const mod = router.module; if (prevModule && prevModule !== mod) { window.getSelection()?.removeAllRanges(); if (untrack(() => findInPage.open)) findInPage.hide(); } prevModule = mod; });
  $effect(() => { void [router.parts.join('/'), viewport.mode, viewport.isShort, lightMode.active]; resyncViewportFit(); const raf = requestAnimationFrame(() => resyncViewportFit()); return () => cancelAnimationFrame(raf); });

  // The Side panel (Git/Files/Notes/…, plus a page's own tabs) is on every
  // page, pop-out windows included (a popped-out page keeps its tools; e2e
  // desktop-rpanel-tabs): beside an agent session it follows the session,
  // elsewhere a workspace folder (stores/rightPanel.svelte.ts). The
  // side-by-side pane's document keeps the old rule — only beside an agent
  // session — so a split never shows two rails.
  const showRightPanel = $derived(!isEmbedded || rightPanel.session);

  // ---- "needs you" raise/lower flag (lib/attention.ts) ----
  // The operator is present while this window is visible and focused. Focus
  // moving INTO an iframe of this window (file preview, Outputs, Browser,
  // canvas) blurs the window but the operator is still here:
  // `document.hasFocus()` is true while a nested frame has focus, so a blur
  // is re-checked a tick later instead of trusted.
  $effect(() => {
    let blurTimer: ReturnType<typeof setTimeout> | undefined;
    const sync = (): void => {
      const present = document.visibilityState === 'visible' && document.hasFocus();
      ws.operatorPresent = present;
      document.documentElement.classList.toggle('window-unfocused', !present);
    };
    const onVis = (): void => sync();
    const onFocus = (e: Event): void => {
      clearTimeout(blurTimer);
      if (e.type === 'focus') {
        const present = document.visibilityState === 'visible';
        ws.operatorPresent = present;
        document.documentElement.classList.toggle('window-unfocused', !present);
      } else blurTimer = setTimeout(sync, 0);
    };
    sync();
    // Another window lowered / raised a flag: adopt it.
    const onStorage = (e: StorageEvent): void => {
      if (e.storageArea === localStorage && e.key === LS_ATTENTION) ws.reloadAttention();
    };
    document.addEventListener('visibilitychange', onVis);
    window.addEventListener('focus', onFocus);
    window.addEventListener('blur', onFocus);
    window.addEventListener('storage', onStorage);
    return () => {
      clearTimeout(blurTimer);
      document.documentElement.classList.remove('window-unfocused');
      document.removeEventListener('visibilitychange', onVis);
      window.removeEventListener('focus', onFocus);
      window.removeEventListener('blur', onFocus);
      window.removeEventListener('storage', onStorage);
    };
  });
  // LOWER: entering / focusing a session (even doing nothing) puts its flag
  // down and answers its waiting/idle notices; it stays down until the next
  // turn end or prompt.
  $effect(() => {
    const id = moduleName === 'threads' ? ws.activeThreadId : moduleName === 'agents' ? ws.activeSessionId : null;
    if (!id || !ws.operatorPresent) return;
    untrack(() => {
      ws.clearNeedsYou(id, notifications.sessionNoticeAt(id));
      void notifications.markSessionSeen(id);
    });
  });
  // A flag restored from STORAGE is settled once its session's status is
  // known: working again or exited means it's stale (the live
  // `session_status` rule, applied once to loaded rows). Flags raised in this
  // run — e.g. a permission prompt while the status still reads working — are
  // never touched here.
  $effect(() => {
    void ws.needsYou;
    const known = ws.restoredFlagIds().map((id) => [id, ws.statusMap[id]] as const).filter(([, st]) => st !== undefined);
    if (known.length) untrack(() => known.forEach(([id, st]) => ws.settleRestoredFlag(id, st)));
  });

  // Load the runtime plugin list once authenticated (drives the sidebar). Reads
  // auth.phase only; the write to plugins.list isn't read here, so no loop.
  $effect(() => {
    if (auth.phase === 'ready') {
      plugins.load();
    }
  });

  // ---- impersonation countdown ---
  // Counts down the 30-minute impersonation token from when THIS tab started
  // it (kept in sessionStorage next to the admin token — see
  // `impersonationStartedMs`). Unknown start (an older build's session) →
  // the conservative "30 min from this load".
  const IMP_DURATION_MS = 30 * 60 * 1000;
  const impLoadedAt = Date.now();

  const impSecsLeft = $derived.by(() => {
    if (!auth.isImpersonating) return 0;
    void now(); // reactive tick
    const startMs = impersonationStartedMs() ?? impLoadedAt;
    const elapsed = Date.now() - startMs;
    return Math.max(0, Math.ceil((IMP_DURATION_MS - elapsed) / 1000));
  });

  /** What the polite sr-only region says: thresholds only (5 min, 1 min,
   *  expired), so the ticking countdown is never spoken every second. The
   *  string changes only at an edge, and an unchanged string isn't re-read. */
  const impAnnounce = $derived.by(() => {
    if (!auth.isImpersonating) return '';
    if (impSecsLeft <= 0) return 'Impersonation session may have expired';
    if (impSecsLeft <= 60) return '1 minute of impersonation left';
    if (impSecsLeft <= 300) return '5 minutes of impersonation left';
    return '';
  });

  function fmtImpCountdown(s: number): string {
    if (s <= 0) return '0:00';
    const m = Math.floor(s / 60);
    const sec = s % 60;
    return `${m}:${sec.toString().padStart(2, '0')}`;
  }

  // ---- route → store sync (one-way; avoids route↔store loop) ----
  // `#/agents/<sessionId>` (navigateToSession, Back/Forward, a phone QR) →
  // the store's pane/tab state, after switching to the session's workspace
  // when it isn't this one (lib/deepLinkOpen). ONE-WAY: opening never re-navigates.
  $effect(() => {
    const sessionId = router.parts[1];
    const module = router.module;
    if (module === 'agents' && sessionId) {
      // React ONLY to route changes. `activeSessionId` is read untracked: it
      // changes whenever you focus a different pane (focusedPane moves), and if
      // this effect tracked it, focusing pane B would re-fire here with the URL
      // still on pane A and "restore" A into the focused pane — clobbering the
      // click. Reading it untracked lets focusPane move the frame freely; a real
      // route change (tab/navigator/back-forward) still falls through to sync.
      if (untrack(() => ws.activeSessionId) !== sessionId) void openSessionDeepLink(ws, sessionId, router.remembered ? () => { if (router.parts[1] === sessionId) router.replace('agents'); } : undefined);
    }
  });

  // ---- `?` shortcuts cheat-sheet + focused-session action modals ----
  let shortcutsOpen = $state(false);
  // Session-scoped modals the palette opens against the active session. They
  // mirror the per-pane ⋯ menu but target ws.activeSession globally.
  let sessionAction: { kind: 'handover' | 'attach-issue' | 'attach-product'; sessionId: string } | null =
    $state(null);

  function openSessionAction(kind: 'handover' | 'attach-issue' | 'attach-product'): void {
    const s = ws.activeSession;
    if (!s) return;
    sessionAction = { kind, sessionId: s.id };
  }

  async function renameActiveSession(): Promise<void> {
    const s = ws.activeSession;
    if (!s) return;
    const next = await confirmer.promptText('Rename session', {
      title: 'Rename session',
      confirmLabel: 'Rename',
      initial: s.title,
      placeholder: 'Session name',
    });
    if (!next || next === s.title) return;
    try {
      await ws.renameSession(s.id, next);
    } catch (e) {
      toastError('Couldn’t rename the session', e);
    }
  }

  // ---- mobile action bar helpers ----
  // These are the SAME actions the keyboard map calls (App.svelte:187-270).
  // `?` (no modifier, not while typing) opens the shortcuts cheat-sheet. The
  // global keymap in lib/keys.ts only handles modifier chords, so `?` lives here.
  $effect(() => {
    function onHelpKey(e: KeyboardEvent): void {
      if (e.key !== '?' || e.metaKey || e.ctrlKey || e.altKey) return;
      // A module that owns `?` (e.g. the Kubernetes workspace) handles it first
      // in the capture phase and marks it consumed.
      if (e.defaultPrevented) return;
      const el = document.activeElement as HTMLElement | null;
      const typing =
        !!el &&
        (el.tagName === 'INPUT' ||
          el.tagName === 'TEXTAREA' ||
          el.isContentEditable ||
          !!el.closest('.cm-editor'));
      if (typing || ui.overlayOpen) return;
      e.preventDefault();
      // In the side-by-side pane the sheet belongs to the window.
      if (isEmbedded) postToHost({ type: 'key', action: 'shortcuts' });
      else shortcutsOpen = true;
    }
    window.addEventListener('keydown', onHelpKey);
    return () => window.removeEventListener('keydown', onHelpKey);
  });

  // Reload scoped data when impersonation changes the effective identity.
  // Keep this separate from the once-per-window event/native subscriptions.
  let workspaceLoadError = $state<string | null>(null);
  let workspaceLoading = $state(false);
  let workspaceLoadGeneration = 0;
  async function loadWorkspaces(): Promise<void> {
    const generation = ++workspaceLoadGeneration;
    const token = getToken();
    const current = () => generation === workspaceLoadGeneration && token === getToken();
    workspaceLoading = true;
    try {
      await ws.load();
      if (current()) workspaceLoadError = null;
    } catch (error) {
      if (current()) workspaceLoadError = loadErrorText(error);
    } finally {
      if (current()) workspaceLoading = false;
    }
  }
  $effect(() => {
    if (auth.me?.id) untrack(() => {
      workspaceLoadError = null;
      void loadWorkspaces();
    });
    return () => { ++workspaceLoadGeneration; };
  });

  // ---- boot ----
  $effect(() => {
    events.start();
    let disposed = false;
    let unlistenMenu: (() => void) | null = null;
    let unlistenClose: (() => void) | null = null;
    // Once per WINDOW, never in the side-by-side pane (an iframe of this
    // window): window-key GC and the native menu bridge (the host forwards
    // the pane its menu items — a second listener would run each one twice).
    if (!isEmbedded) {
      void gcWindowKeys();
      void attachMenuBridge().then((fn) => (disposed ? fn() : (unlistenMenu = fn)));
      void attachCloseHandler().then((fn) => (disposed ? fn() : (unlistenClose = fn)));
    }

    // Suppress native WKWebView menu outside editable controls / .allow-native-menu; offer Copy on selected text.
    function suppressNativeMenu(e: MouseEvent): void {
      const target = e.target as Element | null;
      if (e.defaultPrevented || !target || target.closest('input, textarea, [contenteditable], .allow-native-menu')) return;
      const sel = window.getSelection()?.toString() ?? '';
      if (sel.trim()) ctxMenu.show(e, [{ label: 'Copy', icon: 'copy', hint: '⌘C', action: () => void copyText(sel) }]);
      else e.preventDefault();
    }
    window.addEventListener('contextmenu', suppressNativeMenu);

    // External links: a `<a target="_blank">` to an http(s) URL won't reach the
    // system browser inside the Tauri webview, so intercept those clicks and
    // hand them to the shell `open` command. Internal hash routes are untouched.
    function onLinkClick(e: MouseEvent): void {
      if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey) return;
      const a = (e.target as Element | null)?.closest?.('a');
      if (!a) return;
      const href = a.getAttribute('href');
      if (a.target === '_blank' && isExternalUrl(href)) {
        e.preventDefault();
        void openExternal(href);
      }
    }
    window.addEventListener('click', onLinkClick, { capture: true });

    return () => {
      disposed = true;
      events.stop();
      unlistenMenu?.();
      unlistenClose?.();
      window.removeEventListener('contextmenu', suppressNativeMenu);
      window.removeEventListener('click', onLinkClick, { capture: true });
    };
  });

  // Automatic network work belongs to the visible Git page. Leaving it stops
  // queued/background work; returning resumes due repos with the same backoff.
  $effect(() => {
    if (moduleName !== 'git') return;
    let stopped = false;
    void untrack(() => git.initializeOpenTabs()).then(() => {
      if (!stopped) git.startAutoFetch();
    });
    const wake = (): void => git.requestAutoFetch();
    window.addEventListener('focus', wake);
    document.addEventListener('visibilitychange', wake);
    return () => {
      stopped = true;
      window.removeEventListener('focus', wake);
      document.removeEventListener('visibilitychange', wake);
      git.stopAutoFetch();
    };
  });

  // keep git store in sync with workspace (eager status only on Git surfaces; idle list elsewhere)
  $effect(() => {
    const wid = ws.currentId; if (!wid) return;
    const rootPath = ws.current?.root_path;
    if (moduleName === 'git' || moduleName === 'threads' || (ui.rightOpenNow && ui.rightTabNow === 'git')) {
      void git.loadRepos(wid, false, rootPath).then(() => { if (git.primary && !git.primaryStatus) void git.selectPrimary(git.primary); }); return;
    }
    // Defer cold-boot repo enumeration off non-Git pages so startup doesn't
    // hammer Git when the user never visits Git; lazy surfaces load on demand.
    return whenIdle(() => {
      if (ws.currentId === wid && !document.hidden) void git.loadRepos(wid, false, rootPath, { fetchPrimaryStatus: false });
    }, 15_000);
  });
  $effect(() => {
    const retry = (): void => { if (git.reposError && ws.currentId) void git.loadRepos(ws.currentId, false, ws.current?.root_path, { fetchPrimaryStatus: moduleName === 'git' || moduleName === 'threads' || (ui.rightOpenNow && ui.rightTabNow === 'git') }); };
    window.addEventListener('focus', retry); return () => window.removeEventListener('focus', retry);
  });

  // ---- keyboard map ----
  // One dispatcher for the key map, the side-by-side pane (which hands the
  // window its window-level chords) and nothing else.
  function runKeyAction(action: KeyAction | 'shortcuts', index?: number): void {
    // A dialog is up: ⌘W closes it, window verbs never act behind it.
    const verdict =
      ui.paletteOpen && ui.modalCount === 0 && (action === 'palette' || action === 'askOtto')
        ? 'run'
        : modalKeyVerdict(action, ui.modalCount > 0 || ui.paletteOpen);
    if (verdict === 'dismiss') {
      if (ui.paletteOpen && ui.modalCount === 0) {
        ui.paletteOpen = false;
        return;
      }
      return dismissTopDialog();
    }
    if (verdict === 'drop') return;
    switch (action) {
      case 'shortcuts':
        shortcutsOpen = true;
        break;
      case 'toggleSidePane':
        if (sidePane.route !== null && sidePane.active) sidePane.close();
        else openSidePicker();
        break;
      case 'palette':
        // Desktop: ⌘K focuses the floating bar (the one command surface).
        // Phone/tablet, pop-outs and a hidden bar keep the palette sheet.
        if (ui.paletteOpen) ui.paletteOpen = false;
        else if (barStore.mounted || (!isPopout && !isEmbedded && viewport.isDesktop && barStore.pref !== 'hidden' && !FloatingBarChunk.error)) barStore.requestFocus();
        else ui.openPalette('commands');
        break;
      case 'askOtto':
        ui.openPalette('english');
        break;
      case 'settings':
        router.openModule('settings');
        break;
      case 'updateCLIs':
        void updateAllCLIs();
        break;
      case 'snip':
        void startSnip();
        break;
      case 'triage': triage.toggle(); break;
      case 'broadcast':
        ui.openBroadcast();
        break;
      case 'hardReload':
        // Full UI refresh, like a browser hard reload. Sessions, workspaces,
        // and everything else live in the daemon (the active workspace + open
        // panes are restored from localStorage), so nothing is lost — this just
        // re-fetches fresh state and clears any stale in-memory UI.
        window.location.reload();
        break;
      case 'toggleRail':
        if (viewport.navDrawer) ui.navDrawerOpen = !ui.navDrawerOpen;
        else if (viewport.isTablet) viewport.toggleTabletRail(navFolded);
        else ui.toggleRail();
        break;
      case 'toggleRight':
        ui.toggleRight();
        break;
      case 'newSession':
        ui.newSessionOpen = true;
        break;
      case 'closeTab':
        // Off the Agents page there is no tab to close: a pop-out closes itself.
        if (!ws.closeActiveTab()) void closePopoutWindow();
        break;
      case 'reopenTab':
        void ws.reopenClosedTab();
        break;
      case 'nextTab':
        ws.cycleTab(1);
        break;
      case 'prevTab':
        ws.cycleTab(-1);
        break;
      case 'nextSession':
        ws.cycleTab(1);
        break;
      case 'prevSession':
        ws.cycleTab(-1);
        break;
      case 'jumpSession':
        if (index) ws.focusSessionByIndex(index);
        break;
      case 'splitVertical':
        ws.split('col');
        break;
      case 'splitHorizontal':
        ws.split('row');
        break;
      case 'find':
        routeFind(() => findInPage.show());
        break;
      case 'appZoomIn':
        ui.zoomIn();
        break;
      case 'appZoomOut':
        ui.zoomOut();
        break;
      case 'appZoomReset':
        ui.zoomReset();
        break;
      case 'termZoomIn':
        ui.termZoomIn();
        break;
      case 'termZoomOut':
        ui.termZoomOut();
        break;
      case 'termZoomReset':
        ui.termZoomReset();
        break;
      case 'navBack':
        router.back();
        break;
      case 'navForward':
        router.forward();
        break;
    }
  }
  $effect(() => {
    return installKeyMap((action, _e, index) => {
      if (isEmbedded) {
        // A dialog open in the pane owns its chords (see runKeyAction).
        if (ui.modalCount > 0 || ui.paletteOpen) return runKeyAction(action, index);
        // The side pane: pane verbs run here, window verbs in the host.
        const target = embeddedKeyTarget(action, paneKey(router.parts.join('/')));
        if (target === 'host') postToHost({ type: 'key', action, ...(index ? { index } : {}) });
        else if (target === 'close-pane') postToHost({ type: 'close' });
        else runKeyAction(action, index);
        return;
      }
      runKeyAction(action, index);
    });
  });

  // ---- update CLIs helper (shared by palette + any future callers) ----
  async function updateAllCLIs(): Promise<void> {
    const wsId = ws.currentId;
    if (!wsId) { toasts.error(NO_WORKSPACE); return; }
    // One chord (⌘U) used to launch a global install with no way back — ask.
    const ok = await confirmer.ask(
      'Otto opens an "Update CLIs" session that installs the latest Claude Code, Codex and other agent CLIs on this Mac. Running sessions keep their current version until they restart.',
      { title: 'Update all agent CLIs?', confirmLabel: 'Update', danger: false },
    );
    if (!ok) return;
    try {
      const session = await api.post<Session>(`/workspaces/${wsId}/providers/update`, {});
      ws.addSession(session);
      toasts.info('Updating CLIs…', 'Watch the Update CLIs session for progress');
    } catch (e) {
      toastError('Couldn’t update the CLIs', e);
    }
  }

  // ---- palette sources + one-shot installers (installShell.svelte.ts) ----
  onMount(() =>
    installShell({
      moduleName: () => moduleName,
      openShortcuts: () => (shortcutsOpen = true),
      updateAllCLIs,
    }),
  );

  // ---- palette commands: focused session ----
  // Lifecycle verbs for the currently-active session (mirrors the per-pane ⋯
  // menu, which is otherwise undiscoverable). Registered only when a session is
  // focused; the closures act on ws.activeSession at run time. Hand over is
  // agent-only, matching the ⋯ menu.
  // Keyed on id + kind (all the commands use): a status flip replaces the
  // session object and would otherwise re-register them.
  const focusedKey = $derived(ws.activeSession ? `${ws.activeSession.id}\u0001${ws.activeSession.kind}` : '');
  $effect(() => {
    void focusedKey;
    const active = untrack(() => ws.activeSession);
    if (!active) return registry.register('focused-session', []);
    const isAgent = active.kind === 'agent';
    const cmds = [
      { id: 'focus.restart', title: 'Restart focused session', group: 'Session', keywords: 'reload reboot relaunch active current', run: () => void ws.requestRestart(active.id) },
      { id: 'focus.archive', title: 'Archive focused session', group: 'Session', keywords: 'close hide stash active current', run: () => void ws.requestArchive(active.id).catch((e: unknown) => toastError('Couldn’t archive the session', e)) },
      { id: 'focus.rename', title: 'Rename focused session…', group: 'Session', keywords: 'title name active current', run: () => void renameActiveSession() },
      ...(isAgent
        ? [{ id: 'focus.handover', title: 'Hand over focused session…', group: 'Session', keywords: 'handoff transfer pass context active current', run: () => openSessionAction('handover') }]
        : []),
      { id: 'focus.attach-issue', title: 'Attach issue to focused session…', group: 'Session', keywords: 'jira linear issue ticket link story active current', run: () => openSessionAction('attach-issue') },
      { id: 'focus.attach-product', title: 'Attach product story to focused session…', group: 'Session', keywords: 'product story link context active current', run: () => openSessionAction('attach-product') },
    ];
    return registry.register('focused-session', cmds);
  });

  // Apply the persisted zoom via native WKWebView page-zoom in Tauri (crisp;
  // CSS `zoom` would blur the terminal). Re-runs whenever the zoom changes.
  $effect(() => {
    void ui.zoom; // track
    void ui.applyNativeZoom();
  });

  // ---- side by side ----------------------------------------------------
  // The content column splits into the main pane and a side pane (another
  // document: lib/sidePane.ts, stores/sidePane.svelte.ts). Desktop main
  // window only; the entry points are the sidebar rows' context menu and
  // ⌥-click, ⌘\ and the ⌘K commands below.
  const splitModules = $derived.by(() => {
    const pluginEntries = plugins.list
      .filter((p) => auth.canPlugin(p.slug, 'view'))
      .map((p) => ({ id: `plugin/${p.slug}`, icon: p.icon, label: p.name }));
    return availableModules((f) => auth.can(f, 'view'), pluginEntries);
  });

  /** A pane's display name for a route: the sidebar label (a plugin's own
   *  name), or the route's name when it has no entry (Database, Settings…). */
  function paneMeta(route: string): { label: string } {
    const key = paneKey(route);
    const first = routeOf(route).split('/')[0] || 'agents';
    const m = splitModules.find((x) => x.id === key);
    return { label: m && (first === key || first === 'plugin') ? m.label : moduleLabel(first) };
  }
  const mainMeta = $derived(paneMeta(router.parts.join('/')));
  const sideMeta = $derived(sidePane.route === null ? null : paneMeta(sidePane.route));

  /** ⌘\ / "Open side pane…": pick a module for the side pane (the main pane's
   *  own module is left out; the pane's current one is checked). */
  function openSidePicker(): void {
    if (!sidePane.supported) return;
    const primary = sidePane.primaryKey;
    const current = sidePane.active ? sidePane.key : null;
    const items = splitModules
      .filter((m) => m.id !== primary)
      .map((m) => ({
        label: m.label,
        icon: m.icon,
        checked: m.id === current,
        action: () => sidePane.open(m.id, { label: m.label }),
      }));
    ctxMenu.showAt(null, items, { filter: true, filterPlaceholder: 'Open side by side…', maxVisible: 12 });
  }

  /** The pane handed back a route of the main pane's module. A session the
   *  pane just created may not be in this window's list yet — load it first
   *  so the route→store sync can open its tab. */
  async function openInMain(route: string): Promise<void> {
    const m = /^agents\/([^/?]+)/.exec(route);
    if (m && !ws.getSession(m[1])) await ws.ensureSession(m[1]);
    router.go(route);
  }

  // Host: the pane's messages, focus tracking and the router delegate.
  $effect(() =>
    sidePane.listen({
      runKey: (action, index) => {
        const run = () => runKeyAction(action as KeyAction | 'shortcuts', index);
        if (sidePane.nativeState) void nativePane.focus('primary').then(run).catch(() => {});
        else run();
      },
      openInMain: (route) => void openInMain(route),
      selectWorkspace: (id) => {
        if (ws.currentId !== id && ws.workspaces.some((w) => w.id === id)) void ws.select(id);
      },
    }),
  );

  // The host's workspace, applied once this pane's list knows it.
  let guestWorkspace = $state<string | null>(null);
  $effect(() => {
    const id = guestWorkspace;
    if (!id || !ws.listSettled) return;
    guestWorkspace = null;
    if (ws.currentId !== id && ws.workspaces.some((w) => w.id === id)) void ws.select(id);
  });

  // Host → pane: which module the main pane shows, and its workspace (the
  // pane follows a workspace switch).
  $effect(() => {
    void sidePane.primaryKey;
    void sidePane.placement;
    void sidePane.nativeState?.mode;
    void ui.railExpanded;
    const wsId = ws.currentId;
    if (!sidePane.active || sidePane.status !== 'ready') return;
    sidePane.postHost();
    if (wsId) sidePane.post({ type: 'workspace', id: wsId });
  });

  // The split container's width: the pane only shows while two panes fit.
  let splitWidth = $state(0);
  $effect(() => {
    sidePane.width = splitWidth;
  });
  const sideShare = $derived(clampShare(sidePane.share, splitWidth));

  // ⌘K: the side-by-side verbs.
  $effect(() => {
    if (!sidePane.supported) return registry.register('split', []);
    const cmds: Command[] = [
      { id: 'split.pick', title: 'Open side pane…', group: 'Pane', shortcut: '⌘\\', keywords: 'split side by side two panes pane module picker compare', run: () => openSidePicker() },
      ...splitModules
        .filter((m) => m.id !== sidePane.primaryKey && m.id !== (sidePane.active ? sidePane.key : null))
        .map((m) => ({
          id: `split.open-${m.id}`,
          title: `Open ${m.label} side by side`,
          group: 'Pane',
          detail: groupLabel(m.group),
          keywords: `split side by side pane ${m.id.replace(/[-/]/g, ' ')} ${m.keywords ?? ''}`,
          run: () => sidePane.open(m.id, { label: m.label }),
        })),
    ];
    if (sidePane.active && sideMeta) {
      const side = sideMeta.label;
      if (isTauri) {
        if (sidePane.detached) cmds.push(
          { id: 'split.return', title: 'Return to split', group: 'Pane', keywords: 'pane window attach restore', run: () => sidePane.returnToSplit() },
          { id: 'split.top', title: 'Toggle pane keep on top', group: 'Pane', keywords: 'pane window float', run: () => paneWindowAction('toggle-top') },
          { id: 'split.fill', title: 'Fill display with pane', group: 'Pane', keywords: 'pane window maximize', run: () => paneWindowAction('maximize') },
          { id: 'split.fullscreen', title: 'Toggle pane fullscreen', group: 'Pane', keywords: 'pane window fullscreen', run: () => paneWindowAction('toggle-fullscreen') },
          { id: 'split.display', title: 'Move pane to display…', group: 'Pane', keywords: 'pane window monitor', run: () => showPaneDisplays() },
        );
        else cmds.push(
          { id: 'split.detach-primary', title: 'Detach main pane', group: 'Pane', keywords: 'pane window float display', run: () => sidePane.detachPane('primary') },
          { id: 'split.detach-side', title: 'Detach side pane', group: 'Pane', keywords: 'pane window float display', run: () => sidePane.detachPane('side') },
        );
      }
      cmds.push(
        { id: 'split.close', title: 'Close side pane', group: 'Pane', shortcut: '⌘\\', keywords: `split side by side ${side}`, run: () => sidePane.close() },
        { id: 'split.swap', title: 'Swap panes', group: 'Pane', keywords: `split side by side flip ${side}`, run: () => sidePane.swap() },
        { id: 'split.promote', title: `Open ${side} in main pane`, group: 'Pane', keywords: 'split side by side promote maximize', run: () => sidePane.promote() },
        { id: 'split.reset', title: 'Reset split to 50/50', group: 'Pane', keywords: 'split side by side divider equal half', run: () => sidePane.resetSplit() },
        sidePane.focused
          ? { id: 'split.focus-main', title: `Focus ${mainMeta.label} (main pane)`, group: 'Pane', keywords: 'split pane switch', run: () => sidePane.focusMain() }
          : { id: 'split.focus-side', title: `Focus ${side} (side pane)`, group: 'Pane', keywords: 'split pane switch', run: () => sidePane.focusPane() },
      );
    }
    return registry.register('split', cmds);
  });

  // ⌘K: the side pane's own commands, mirrored (they run in the pane). Ids the
  // window already has — the shell registers the same set in both documents —
  // stay the window's.
  $effect(() => {
    const remote = sidePane.active ? sidePane.commands : [];
    const label = sideMeta?.label ?? 'Side pane';
    const own = new Set(untrack(() => registry.all).filter((c) => !c.id.startsWith('side:')).map((c) => c.id));
    return registry.register(
      'side-pane-commands',
      remote
        .filter((c) => !own.has(c.id))
        .map((c) => ({
          ...c,
          id: `side:${c.id}`,
          detail: c.detail ? `${c.detail} · ${label}` : label,
          run: () => sidePane.post({ type: 'run-command', id: c.id }),
        })),
    );
  });

  // All windows: reapply appearance tokens immediately on cross-window storage writes; split panes also sync tab layout.
  $effect(() => {
    const onStorage = (e: StorageEvent): void => {
      if (e.storageArea !== localStorage) return;
      if (ui.reloadAppearance(e.key)) return;
      if ((isEmbedded || sidePane.route !== null) && ws.ownsLayoutKey(e.key) && paneKey(router.parts.join('/')) !== 'agents') ws.adoptPersistedLayout();
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  });

  // ---- the side pane's own half (embedded document only) ----
  $effect(() => {
    if (!isEmbedded) return;
    // A fresh pane never opens on a leftover right panel; ⌘J still toggles it.
    ui.rightOpen = false;
    const stop = startGuest({
      runMenu: (id) => handleMenu(id),
      selectWorkspace: (id) => {
        // The host can name its workspace before this pane's own list landed:
        // hold it until the list settles instead of selecting an unknown id.
        guestWorkspace = id;
      },
      runCommand: (id) => void registry.all.find((c) => c.id === id)?.run(),
    });
    return stop;
  });
  $effect(() => {
    if (!isEmbedded) return;
    void router.parts.join('/');
    postToHost({ type: 'route', route: currentRoute() });
  });
  $effect(() => {
    const id = ws.currentId;
    if (isEmbedded && id) postToHost({ type: 'workspace', id });
  });
  $effect(() => {
    if (!isEmbedded) return;
    const list = registry.all.map(({ id, title, group, detail, keywords, shortcut }) => ({ id, title, group, detail, keywords, shortcut }));
    const t = setTimeout(() => postToHost({ type: 'commands', list }), 150);
    return () => clearTimeout(t);
  });
</script>

{#if router.module === 's'}
  <!-- Guest share view: full-screen terminal, no shell chrome. (The root App
       normally renders it before the shell ever loads.) -->
  <LazyMount lazy={SharePageChunk} what="the shared session" props={{ sessionId: router.parts[1] ?? '' }} />
{:else if router.module === 'snip'}
  <!-- Snip annotation editor: full-screen canvas, no shell chrome (it gets its
       own Tauri window; in a browser it takes over the current one). Stays
       behind the login gate — the image fetch needs the bearer token. Keyed by
       id: the image loads on mount, so an unkeyed editor surviving a
       snip→snip route change would keep drawing (and auto-copying!) the OLD
       image onto the new snip. -->
  {#if Page}
    {#key router.parts[1]}
      <Page />
    {/key}
  {/if}
  <!-- Its "Delete…" asks first — the shell's own dialog host isn't mounted here. -->
  <ConfirmDialog />
{:else}
<!-- One content mount across desktop/tablet/phone. Changing the surrounding
     chrome must preserve each page's unsaved draft, selection and focus. -->
{#snippet centerContent()}
  <!-- Always mounted (a region inserted with its text is often silent); the
       banner below is a plain region, its countdown visible but not live. -->
  <div class="sr-only" role="status">{impAnnounce}</div>
  {#if auth.isImpersonating}
    <div class="provider-banner impersonation-banner" role="region" aria-label="Impersonation">
      <span>
        Acting as <strong>{auth.me?.username ?? '…'}</strong>
        <span class="imp-real"> (you are <strong>{auth.realUser?.username ?? '…'}</strong>)</span>
      </span>
      <span class="grow"></span>
      {#if impSecsLeft > 0}
        <span class="imp-countdown" class:imp-urgent={impSecsLeft < 120}>
          {fmtImpCountdown(impSecsLeft)} remaining
        </span>
      {:else}
        <span class="imp-countdown imp-urgent">Session may have expired</span>
      {/if}
      <button
        class="pb-dismiss"
        onclick={() => {
          void auth.stopImpersonating().catch((e: unknown) => {
            toastError('Couldn’t exit impersonation', e);
          });
        }}
      >Stop impersonating</button>
    </div>
  {/if}
  {#if serviceHealth.visible}
    <div class="provider-banner" use:announceShown={{ text: 'A request to your Git provider failed with a gateway error. Local work remains available.', assertive: true }}>
      <Icon name="warning" size={14} />
      <span>A request to your Git provider failed with a <strong>gateway error</strong>. Local work remains available.</span>
      <span class="grow"></span>
      <button class="pb-dismiss" onclick={() => serviceHealth.dismiss()} aria-label="Dismiss notice" title="Dismiss notice"><Icon name="x" size={12} /></button>
    </div>
  {/if}
  <!-- A phone (or one on its side) shows one session at a time (#/agents is the list): no strip. -->
  {#if moduleName === 'agents' && !viewport.navDrawer}
    <TabBar />
  {/if}
  {#if workspaceLoadError}
    <div data-testid="workspace-load-error">
      <LoadState what="workspaces" variant="compact" error={workspaceLoadError}
        loading={workspaceLoading} empty onretry={() => void loadWorkspaces()} />
    </div>
  {/if}
  {#if !uiControl.barOwner}
    <!-- Pages without a PageHeader (Agents, Browser…): the agent-driving
         strip sits above the page instead of under its toolbar. -->
    <AgentDrivingBar />
  {/if}
  {#if navPending.slow}
    <!-- Zero-height anchor: the bar overlays the content's top edge without
         shifting it (perf F7). -->
    <div class="nav-pending-slot">
      <div class="nav-pending-bar" role="progressbar" aria-label="Loading page" data-testid="nav-pending-bar"></div>
    </div>
  {/if}
  <div class="content" id="app-content" tabindex="-1">
    <!-- #app-content: focusAppContent() target. The page for the current route (shell/pages.svelte.ts). A component swap is
         the only remount on navigation: connections ↔ database share one
         page and stay mounted, and so does any page across its own sub-routes.
         Rooms and plugins key their inner view by id (RoomsRoute /
         PluginRoute) because that state belongs to one room / plugin. -->
    {#if Page}
      <Page />
    {:else if pageFailed}
      <LoadState
        variant="page"
        what="this page"
        error="Otto may have been updated in the background. Retry, or reload Otto to pick up the new version."
        empty
        onretry={() => void loadPage(pageKey).catch(() => {})}
      >
        {#snippet errorActions()}<button class="btn" onclick={() => location.reload()}>Reload Otto</button>{/snippet}
      </LoadState>
    {/if}
  </div>
{/snippet}

<!-- A stable shell hosts desktop and compact chrome. Pop-out windows keep
     the desktop presentation at any width, minus sidebar and status bar. -->
<!-- App zoom: Tauri uses the native WKWebView page-zoom (applyNativeZoom). In a
     BROWSER we used to apply CSS `zoom:${ui.zoom}` here, but CSS zoom (a) stretches
     the WebGL terminal canvas (oversized + clipped fit) and (b) breaks click
     hit-testing + absolutely-positioned popover/dropdown coordinates. So in the
     browser we DON'T CSS-zoom — users scale crisply with the browser's own zoom
     (⌘+/−), which re-rasterizes everything (terminal included) and keeps
     coordinates correct. ui.zoom still drives native zoom inside Tauri. -->
<div class="shell" class:vibrant class:embedded={isEmbedded} class:mobile={compactShell} class:tablet={compactShell && viewport.isTablet} class:short={compactShell && viewport.isShort} class:bnav={compactShell && viewport.isPhone} class:page-titled={pageTitled}>
  <!-- Phone and tablet: ONE header row (design.md §7.1, decision 12). A page's PageHeader IS the
       top bar (☰ or ‹ Back on a phone, title, actions, Side panel); a page without one keeps this
       bar with the same contents. History arrows stay in the Rail / Navigator. A narrow Mac
       window keeps the bar for its traffic lights. -->
  {#if compactShell && !(pageTitled && !isTauri)}
  <header class="mtopbar" class:tauri-top={isTauri} data-tauri-drag-region use:windowDrag={isTauri}>
    {#if viewport.navDrawer}
      <button
        class="mtop-btn"
        onclick={() => (ui.navDrawerOpen = !ui.navDrawerOpen)}
        title="Open navigator"
        aria-label="Open navigator"
        aria-haspopup="dialog"
        aria-expanded={ui.navDrawerOpen}
      >
        <Icon name="sidebar" size={20} />
      </button>
    {/if}
    <!-- Agents: the pane header (‹ · word · title) names the session; the bar says where you are. -->
    <span class="mtop-title">{moduleTitle}</span>
    <span class="grow"></span>
    <!-- The bell lives in the Navigator / Rail, and on a phone at the top of the drawer
         (BottomNav's "Menu" tab carries the unread dot). -->
    {#if showRightPanel}
      <button
        class="mtop-btn"
        class:active={ui.rightOpenNow}
        onclick={() => ui.toggleRight()}
        title={SIDE_PANEL}
        aria-label={SIDE_PANEL}
        aria-expanded={ui.rightOpenNow}
      >
        <Icon name="panel" size={20} />
      </button>
    {/if}
  </header>


  {/if}
  {#if isPopout && isTauri && !isEmbedded}
    <!-- Pop-out title strip: the overlaid traffic lights sit in it and it
         drags the window (double-click zooms), like a unified title bar. -->
    <!-- Window chrome: a pointer-only drag strip (presentation). -->
    <div class="popout-titlebar sidebar-material" role="presentation" data-tauri-drag-region onmousedown={startWindowDrag}>
      <span class="popout-title">{popoutTitle()}</span>
    </div>
  {/if}
  <div class="shell-main" class:mbody={compactShell}>
    {#if !isPopout && !isEmbedded && !viewport.navDrawer}
    <div class="sidebar" class:msidebar={compactShell} class:mfolded={navFolded} class:tauri-top={isTauri && !compactShell}>
      <!-- Draggable titlebar strip over the overlaid traffic-lights inset, so the
           window can be moved by dragging the top-left (the native title bar is
           hidden by `titleBarStyle: Overlay`). The empty 26px inset has no
           interactive content, so this never steals clicks. -->
      {#if isTauri && !compactShell}
        <div class="titlebar-drag" role="presentation" data-tauri-drag-region onmousedown={startWindowDrag}></div>
      {/if}
      {#if compactShell ? !navFolded : ui.railExpanded}
        <Navigator />
      {:else}
        <Rail />
      {/if}
    </div>
    {/if}

    <!-- Side by side: the content column holds the main pane and, when one
         is open, a divider + the side pane (another document, SidePane.svelte).
         Swap flips their places with CSS order only, so neither reloads. -->
    <div
      class="split"
      class:has-side={!!sideMeta && (sidePane.showing || sidePane.retained)}
      class:swapped={sidePane.showing && sidePane.placement === 'leading'}
      bind:clientWidth={splitWidth}
      style:--side-share={sideShare}
    >
      <div class="primary-pane">
        <div class="primary-row">
          <div class="center" class:mcenter={compactShell} data-shell-center>
            {@render centerContent()}
            {#if !isPopout && !isEmbedded && viewport.isDesktop}
              <!-- The floating "Type or speak… ⌘K" bar (layout.md §7): bottom-
                   centre over the content column, docking into the status bar
                   while you scroll or type elsewhere. -->
              <LazyMount lazy={FloatingBarChunk} what="the command bar" quiet props={{ host: 'app' }} />
            {/if}
          </div>

          <!-- The Side panel (rail + Git/Files/Notes/… content) on every page. In
               every Agents layout — tabbed, split, AND tiled — it tracks the focused
               session (`ws.activeSession`); elsewhere a workspace folder. It belongs
               to the main pane, so a side-by-side split keeps it there. -->
          {#if showRightPanel}
            <Drawer bind:open={() => ui.rightOpenNow, (open) => ui.setRight(open, ui.rightTabNow)} inline={!compactShell} side="right" label={SIDE_PANEL} width={viewport.isPhone ? '100vw' : 'min(92vw, 360px)'}>
              <!-- Its chunk starts with the Agents page, or on first show (pages.svelte.ts). -->
              {@const RightPanel = loadedRightPanel()}
              {#if RightPanel}<RightPanel forceOpen={compactShell} />{:else}<div class="rp-loading" class:rail-slot={!compactShell}>{#if compactShell}<Skeleton rows={4} height={28} label="the {SIDE_PANEL}" />{/if}</div>{/if}
            </Drawer>
          {/if}
        </div>
      </div>
      {#if sidePane.showing && sideMeta}
        <SplitDivider label={`${mainMeta.label} and ${sideMeta.label}`} />
      {/if}
      {#if sideMeta && (sidePane.showing || sidePane.retained)}
        <SidePane label={sideMeta.label} />
      {/if}
    </div>
  </div>

  <CapsBanner />
  {#if compactShell && viewport.isPhone}
    <BottomNav />
  {/if}
  {#if !isPopout && !isEmbedded && (!viewport.navDrawer || events.state !== 'connected')}
    <StatusBar />
  {/if}
</div>
<!-- Phone (and a phone on its side): the ONE drawer — Navigator, workspaces and the old "More"
     rows (PhoneNavDrawer) — opened by the header's ☰ and BottomNav's "Menu"; ui.navDrawerOpen is
     not persisted, closed on load/navigation/rotation. Tablet keeps the Navigator / Rail column. -->
{#if compactShell && viewport.navDrawer}
  <Drawer bind:open={ui.navDrawerOpen} side="left" label="Navigator" width={DRAWER_LEFT_WIDTH} bare>
    <PhoneNavDrawer />
  </Drawer>
{/if}

{#if ui.paletteOpen}<LazyMount lazy={PaletteChunk} what="the command palette" quiet onerror={() => (ui.paletteOpen = false)} />{/if}
{#if triage.open}<LazyMount lazy={TriageBarChunk} what="the triage bar" quiet onerror={() => triage.close()} />{/if}
{#if shortcutsOpen}<LazyMount lazy={ShortcutsOverlayChunk} what="keyboard shortcuts" quiet onerror={() => (shortcutsOpen = false)} props={{ open: true, onclose: () => (shortcutsOpen = false) }} />{/if}

<!-- Focused-session action modals opened from the palette (mirror SessionView). -->
<!-- These dialogs load on first open (their chunks are shared with the
     Agents page, which the main window has already warmed by then). -->
{#if sessionAction?.kind === 'handover'}
  {@const id = sessionAction.sessionId}
  <LazyMount lazy={HandoverChunk} what="the handover dialog" quiet onerror={closeSessionAction} props={{ sessionId: id, onclose: closeSessionAction }} />
{:else if sessionAction?.kind === 'attach-issue'}
  {@const id = sessionAction.sessionId}
  <LazyMount lazy={AttachIssueChunk} what="the attach-issue dialog" quiet onerror={closeSessionAction} props={{ sessionId: id, onclose: closeSessionAction }} />
{:else if sessionAction?.kind === 'attach-product'}
  {@const id = sessionAction.sessionId}
  <LazyMount lazy={AttachProductStoryChunk} what="the attach-story dialog" quiet onerror={closeSessionAction} props={{ sessionId: id, onclose: closeSessionAction }} />
{/if}

{#if ui.broadcastOpen}<LazyMount lazy={BroadcastModalChunk} what="the broadcast dialog" quiet onerror={() => (ui.broadcastOpen = false)} />{/if}
{#if ui.newSessionOpen}<LazyMount lazy={NewSessionChunk} what="the new-session sheet" quiet onerror={closeNewSession} props={{ initialScratch: ui.newSessionScratch, onclose: closeNewSession }} />{/if}
{#if ui.newWorkspaceOpen}<LazyMount lazy={NewWorkspaceChunk} what="the new-workspace dialog" quiet onerror={closeNewWorkspace} props={{ onclose: closeNewWorkspace }} />{/if}
{#if isTauri && !isEmbedded}<LazyMount lazy={UpdateHostChunk} what="updates" quiet />{/if}
<ConfirmDialog />
{#if slackSend.req}<LazyMount lazy={SlackSendChunk} what="the Slack dialog" quiet onerror={() => slackSend.close()} />{/if}
<ContextMenu />
<PhoneHandoffHost />
{#if findEverOpened}<LazyMount lazy={FindInPageChunk} what="find in page" quiet />{/if}
{/if}

<style>
  .rp-loading {
    padding: 12px;
  }
  /* Desktop: hold the rail's 36px while its chunk lands (no layout jump). Not `.rail`: the module nav owns it. */
  .rp-loading.rail-slot {
    width: 36px;
    padding: 0;
    flex-shrink: 0;
    border-inline-start: 1px solid var(--border);
  }
  .shell {
    /* 100% (of #app), NOT 100vh — in the transparent overlay-titlebar
       WKWebView, 100vh resolves to the full screen height, clipping the bottom. */
    height: 100%;
    display: flex;
    flex-direction: column;
    /* Ambient backdrop (tokens.css) lives on the window: sidebar glass blurs it; content stays opaque (.center). */
    background-color: var(--bg);
    background-image: var(--ambient-image);
    background-size: cover;
    background-position: center;
  }
  .shell-main {
    flex: 1;
    display: flex;
    min-width: 0;
    min-height: 0;
  }
  .sidebar {
    height: 100%;
    flex-shrink: 0;
    display: flex;
    position: relative;
  }
  .sidebar.tauri-top {
    /* room for overlaid traffic lights in the Tauri window */
    padding-top: 24px;
  }
  /* Window-drag handle filling the empty 26px traffic-lights inset (Tauri only).
     The sidebar's content is padded below it, so this overlays nothing
     interactive — it just lets you move the window from the top-left titlebar. */
  .titlebar-drag {
    position: absolute;
    top: 0;
    inset-inline: 0;
    height: 26px;
    z-index: 5;
  }
  /* Native vibrancy (see `vibrant` in the script): the document is transparent
     so the window's NSVisualEffectView shows through chrome only; content
     columns keep an opaque background. The traffic-lights strip gets the same
     78% tint as `.sidebar-material` so the sidebar reads as one surface. */
  /* The ambient image stays: a Subtle wash is translucent, so the native
     material shows through it; a Wallpaper paints its own opaque base. */
  :global(html.otto-vibrant),
  :global(html.otto-vibrant body),
  .shell.vibrant {
    background-color: transparent;
  }
  .shell.vibrant .titlebar-drag {
    background: var(--glass-tint-native);
  }
  @media (prefers-reduced-transparency: reduce) {
    :global(html.otto-vibrant body),
    .shell.vibrant {
      background-color: var(--bg);
    }
  }
  :global(html.otto-vibrant[data-transparency='reduced'] body),
  :global(html[data-transparency='reduced']) .shell.vibrant {
    background-color: var(--bg);
  }
  /* Pop-out window title strip (unified title bar: traffic lights at the
     start, centred title). */
  .popout-titlebar {
    flex-shrink: 0;
    height: 28px;
    display: flex;
    align-items: center;
    justify-content: center;
    padding-inline: 80px;
    border-block-end: 1px solid var(--separator);
    user-select: none;
  }
  .popout-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  /* ---------- side by side (desktop) ---------- */
  .split {
    flex: 1;
    min-width: 0;
    display: flex;
  }
  .primary-pane {
    flex: 1 1 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .primary-row {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
  }
  /* A widened right panel never pushes the Agents pane out of its half.
     A class, not `.split:has(.side-pane)`: WebKit re-checks a descendant
     `:has()` on every mutation under `.split` — i.e. every page (r3-03-23). */
  .split.has-side .primary-row :global(.rpanel) {
    max-width: 60%;
  }
  /* Swap: the side pane moves to the leading edge — CSS order only, so
     neither document reloads. */
  .split.swapped > :global(.side-pane) {
    order: -2;
  }
  .split.swapped > :global(.split-divider) {
    order: -1;
  }
  /* The side-by-side pane's own document: opaque page, no ambient art. */
  .shell.embedded {
    background-image: none;
  }
  .center {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    position: relative;
    /* Content is opaque: the ambient backdrop only ever shows through chrome
       (and on Home, which paints it on purpose — HomePage.svelte). */
    background: var(--bg);
  }

  /* ---------- mobile shell (phone ≤640 / tablet 641–1024) ---------- */
  /* Compact chrome changes around the same mounted content tree. */
  .mtopbar {
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--mobile-topbar-h);
    flex-shrink: 0;
    padding: 0 8px;
    border-bottom: 1px solid var(--border);
    background: var(--bg-sidebar);
  }
  .shell.page-titled .mtopbar { height: 38px; }
  .shell.short .mtopbar { height: 36px; } /* phone on its side: every row of height counts */
  .mtopbar.tauri-top {
    height: calc(var(--mobile-topbar-h) + 22px);
    padding-top: 22px;
  }
  .mtop-btn {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    border-radius: var(--radius-s);
    cursor: pointer;
    flex-shrink: 0;
  }
  /* Phone: every app-bar control (menu, back/forward, bell, side panel) is a
     44 px target; on a 38 px titled bar they overhang it a little. */
  .shell.bnav .mtopbar :global(button) {
    min-inline-size: 44px;
    min-block-size: 44px;
  }
  /* …and the bell's count stays on the icon, inside the bar. */
  .shell.bnav .mtopbar :global(.count-bubble) {
    top: 6px;
    inset-inline-end: 4px;
  }
  .mtop-btn:hover {
    background: color-mix(in srgb, var(--text-dim) 14%, transparent);
    color: var(--text);
  }
  .mtop-btn.active {
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  .mtop-title {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* A module page that draws its own PageHeader already titles itself right
     below the bar — don't show the same name twice. (`pageTitled`, not a
     `.shell:has(.mcenter [data-testid=page-header])` rule anchored at the
     root, which WebKit re-evaluates on every DOM mutation in the app.) */
  .shell.page-titled .mtop-title {
    display: none;
  }
  .mbody { flex: 1; display: flex; min-width: 0; min-height: 0; }
  .msidebar {
    height: 100%;
    width: 220px;
    flex-shrink: 0;
    display: flex;
    overflow: hidden;
    border-inline-end: 1px solid var(--border);
  }
  .msidebar.mfolded { width: auto; border-inline-end: 0; } /* tablet, folded: the Rail (own border) */
  .mcenter {
    /* the single content pane fills the remaining width */
    flex: 1;
    min-width: 0;
    /* …and the remaining HEIGHT. Without min-height:0 a flex item refuses to
       shrink below its content's intrinsic height, which breaks the flex height
       chain for nested panes (terminal output, DB results grid, diff viewers),
       collapsing them to ~0 on the narrow mobile shell. Mirrors `.mbody`. */
    min-height: 0;
  }

  /* Upstream/provider outage strip (e.g. Bitbucket 502 / maintenance). */
  .provider-banner {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 14px;
    font-size: var(--fs-s);
    background: color-mix(in srgb, var(--warning) 18%, var(--surface));
    color: var(--text);
    border-bottom: 1px solid color-mix(in srgb, var(--warning) 45%, transparent);
    z-index: 5;
  }
  .pb-dismiss {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    font-size: var(--fs-s);
    padding: 2px 6px;
    border-radius: var(--radius-s);
    line-height: 1;
  }
  .provider-banner > :global(svg) {
    color: var(--warning);
  }
  .pb-dismiss:hover {
    color: var(--text);
    background: color-mix(in srgb, var(--text) 10%, transparent);
  }
  /* Impersonation banner — blue tint to visually differentiate from the
     amber provider-health banner; Stop button is non-destructive styling. */
  .impersonation-banner {
    background: color-mix(in srgb, var(--info) 18%, var(--surface));
    border-bottom-color: color-mix(in srgb, var(--info) 45%, transparent);
  }
  .imp-real {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin-inline-start: 4px;
  }
  .imp-countdown {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    flex-shrink: 0;
  }
  .imp-countdown.imp-urgent {
    color: var(--danger);
    font-weight: 600;
  }
  .content {
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
</style>
