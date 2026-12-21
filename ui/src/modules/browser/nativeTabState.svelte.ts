import { untrack } from 'svelte';
import { pollWhileVisible } from '../../lib/poll';
import { ui } from '../../lib/stores/ui.svelte';
import { browser } from '../../lib/stores/browser.svelte';
import { announce } from '../../lib/announce.svelte';
import { ctxMenu } from '../../lib/contextmenu.svelte';
import { nativeBrowser, nativeBrowserAvailable, type Rect } from '../../lib/nativeBrowser';
import { drainOverlayTick, injectLiveOverlay } from './autofillRunner';
import type { BrowserTab } from '../../lib/api/types';
import type { ReaderMarkResolution } from './ReaderView.svelte';
import { liveWebviews, nativeEventHub } from './liveWebviews';
import type { createReaderPageState } from './readerPageState.svelte';

/** Keep native overlay and webview lifetime bound to the owning view. */
export function createNativeTabState(
  tab: () => BrowserTab | null,
  host: () => HTMLDivElement | null,
  updateAddress: (url: string) => void,
  reader: ReturnType<typeof createReaderPageState>,
) {
  const activeLive = $derived(tab());
  const liveHostEl = $derived(host());
  const announcedLiveAmbiguous = new Set<string>();
  function hostRect(): Rect | null {
    if (!liveHostEl) return null;
    const r = liveHostEl.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return null;
    // The native WKWebView page-zoom magnifies the whole SPA from the
    // window's top-left without reflowing, so getBoundingClientRect() (CSS
    // px) must be scaled by the zoom factor to land in window-logical points,
    // which is what the child webview is positioned in.
    const z = ui.zoom || 1;
    return { x: r.left * z, y: r.top * z, width: r.width * z, height: r.height * z };
  }

  // Show active live webview; hide only previously shown native webview (no broadcast hide IPC).
  let shownNativeId: string | null = null;
  $effect(() => {
    if (!nativeBrowserAvailable) return;
    const active = activeLive;
    const overlay = ui.overlayOpen || ctxMenu.open;
    const targetId = active && !overlay ? active.id : null;
    if (shownNativeId && shownNativeId !== targetId) { void nativeBrowser.hide(shownNativeId); shownNativeId = null; }
    if (!active || overlay) return;
    const r = hostRect();
    if (!r) return;
    shownNativeId = active.id;
    if (liveWebviews.action(active.id, active.url) === 'navigate') {
      liveWebviews.set(active.id, active.url);
      void nativeBrowser.open(active.id, active.url, r).then(() => injectOverlay(active.id));
    } else {
      void nativeBrowser.open(active.id, active.url, r);
    }
  });

  // Coalesce native webview bounds IPC to at most once per animation frame.
  $effect(() => {
    if (!nativeBrowserAvailable || !activeLive || !liveHostEl) return;
    const id = activeLive.id;
    const _z = ui.zoom;
    let rafId = 0, lastBounds = '';
    const sync = (): void => {
      if (rafId) return;
      rafId = requestAnimationFrame(() => { rafId = 0; const r = hostRect(); if (!r) return; const k = `${Math.round(r.x)},${Math.round(r.y)},${Math.round(r.width)},${Math.round(r.height)}`; if (k !== lastBounds) { lastBounds = k; void nativeBrowser.bounds(id, r); } });
    };
    const ro = new ResizeObserver(sync);
    ro.observe(liveHostEl);
    window.addEventListener('resize', sync);
    sync();
    return () => { if (rafId) cancelAnimationFrame(rafId); ro.disconnect(); window.removeEventListener('resize', sync); };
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
      const res = await drainOverlayTick(id, url);
      if (!res || activeLive?.id !== id || activeLive?.url !== url) return;
      const marks = browser.annotations.filter((a) => a.url === url);
      if (marks.length === 0) {
        if (Object.keys(reader.liveMarkResolutions).length > 0) reader.liveMarkResolutions = {};
        return;
      }
      const tools = await import('./annotationTools');
      if (activeLive?.id !== id || activeLive?.url !== url) return;
      const nextRes: Record<string, ReaderMarkResolution> = {};
      let announcement: string | null = null;
      for (const a of marks) {
        const stat = res.matches[a.selector];
        const matchedTexts = stat ? stat.previews : [];
        const multiMatch = tools.evaluateSelectorMultiMatch({
          sourceUrl: a.url,
          activePageUrl: url,
          selector: a.selector,
          matchedTexts,
          totalMatchCount: stat ? stat.count : 0,
        });
        if (multiMatch.ambiguousMultiMatch) {
          const key = `${url}\u001f${a.id}:${multiMatch.matchCount}`;
          if (!announcedLiveAmbiguous.has(key)) {
            announcedLiveAmbiguous.add(key);
            if (!announcement && multiMatch.notification) announcement = multiMatch.notification;
          }
        }
        const liveComparison = tools.compareReaderToLiveDom({
          sourceUrl: a.url,
          activePageUrl: url,
          selector: a.selector,
          readerText: a.text || a.excerpt,
          liveText: stat ? stat.firstText : null,
          liveTag: stat ? stat.firstTag : null,
          matchCount: stat ? stat.count : 0,
        });
        nextRes[a.id] = {
          reanchor: {
            sourceUrl: a.url,
            activePageUrl: url,
            boundToActivePage: true,
            status: !stat || stat.count === 0 ? 'unresolved' : stat.count === 1 ? 'selector_intact' : 'ambiguous',
            originalSelector: a.selector,
            resolvedSelector: stat && stat.count > 0 ? a.selector : null,
            confidence: stat && stat.count === 1 ? 100 : stat && stat.count > 1 ? 60 : 0,
            matchedText: stat?.firstText?.slice(0, 160) ?? null,
            candidateCount: stat?.count ?? 0,
            matchedBy: stat && stat.count > 0 ? 'selector' : 'none',
          },
          multiMatch,
          liveComparison,
        };
      }
      reader.liveMarkResolutions = nextRes;
      reader.onReaderResolutionsChange(url, nextRes);
      if (announcement) announce(announcement);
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
    // while the Otto window is hidden (SB-14) — one catch-up tick on return.
    const p = pollWhileVisible(() => untrack(() => pollOverlay(id, url)), { ms: 700, floorMs: 500, maxBackoff: 4 });
    return () => p.stop();
  });

  // In-page navigations and `window.open()` via one ref-counted native event
  // hub, so several mounted BrowserViews never duplicate tabs or overlays.
  $effect(() => {
    if (!nativeBrowserAvailable) return;
    return nativeEventHub.attach(nativeBrowser, {
      onUrlChange(id, url) {
        liveWebviews.set(id, url); // keep the driver effect from re-navigating (loop)
        browser.trackLiveNav(id, url);
        void injectOverlay(id); // in-page nav reloaded the DOM — re-arm the picker
      },
      onLocalUrlChange(id, url) {
        if (id === browser.activeId) updateAddress(url);
      },
      onNewTab(url) {
        void browser.openLiveTab(url);
      },
    });
  });

  // Destroy the native webview of a live tab closed via ✕. Never closeAll()/
  // hideAll(): another native-browser host (right panel) shares the window.
  let knownLiveIds = new Set<string>();
  $effect(() => {
    if (!nativeBrowserAvailable) return;
    const current = new Set(browser.tabs.filter((t) => t.mode === 'live').map((t) => t.id));
    for (const id of knownLiveIds) {
      if (!current.has(id)) {
        void nativeBrowser.close(id);
        liveWebviews.forget(id);
      }
    }
    knownLiveIds = current;
  });

  // Cap live native webviews (perf SB-14): keep the most recently shown few;
  // a closed one re-opens at the tab's URL (in-page state lost, like Safari).
  const MAX_LIVE_WEBVIEWS = 4;
  $effect(() => {
    if (!nativeBrowserAvailable) return;
    const id = activeLive?.id;
    if (!id) return;
    untrack(() => liveWebviews.touch(id, MAX_LIVE_WEBVIEWS).forEach((old) => void nativeBrowser.close(old)));
  });

  // Hide currently shown native webview on unmount; prune closed tabs' reader history.
  $effect(() => () => { if (nativeBrowserAvailable && shownNativeId) { void nativeBrowser.hide(shownNativeId); shownNativeId = null; } });

  return {
    get pickMode() { return pickMode; },
    resetPicking() { pickMode = false; },
    togglePick,
  };
}
