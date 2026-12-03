// Module pages, one lazily loaded chunk each (r3-09-01).
//
// The shell (App.svelte) used to import every page statically, so every
// document — the main window, each pop-out and the side-by-side pane — parsed
// the whole app (~8 MB JS) before its first paint. Now the shell chrome is the
// only eager code and each page is its own chunk:
//
// - A pop-out / side pane loads just the module it shows (plus whatever it
//   navigates to).
// - The main window warms the user's top visible pages at idle after its
//   first paint (`prefetchPagesWhenIdle`, planned by lib/prefetchPlan.ts —
//   not on a phone / remote daemon) and any page on sidebar hover/focus
//   (`installNavPrefetch`), so a click normally finds its chunk evaluated.
// - A navigation never shows a blank or a spinner: the router holds the
//   CURRENT route (and so the current page) until the next page's chunk is in
//   (`router.setPrepare`, installed by the shell). The URL moves at once; the
//   page swaps in the same frame its code is ready.
//
// This file must stay tiny and import no page: the entry (App.svelte at the
// root) uses it to start the first page's chunk alongside the shell's.

import { startMeasurement } from '../lib/telemetry';
import { loadErrorText } from '../lib/loadError';
import { reloadForStaleChunk } from '../lib/staleChunk';
import type { Component } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { auth } from '../lib/stores/auth.svelte';
import { ui } from '../lib/stores/ui.svelte';
import { toasts } from '../lib/toast.svelte';
import { routeAllowed } from '../lib/sidebar';
import { knownRoute } from '../lib/routeKeys';
import { LIGHT_HOME, lightMode, lightRouteAllowed } from '../lib/lightMode.svelte';

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type PageComponent = Component<any>;
type Loader = () => Promise<{ default: PageComponent }>;

/** Page key → its chunk. A key is the route's first segment, except the
 *  aliases resolved by {@link pageKeyOf}. Order = idle prefetch order (the
 *  sidebar's default order, most-used first). */
const LOADERS: Record<string, Loader> = {
  // The right activity panel belongs to the Agents page (the only page that
  // shows it) and starts loading with it: its Git/Files/Browser/API tabs pull
  // in CodeMirror, xterm and the git views — too much for the shell's closure,
  // and too much to hold the default route's first paint for (~540 KB). The
  // Drawer shows a placeholder until `loadedRightPanel()` lands.
  agents: () => {
    void ensureRightPanel();
    return import('../modules/agents/AgentsPage.svelte');
  },
  threads: () => import('../modules/threads/ThreadsPage.svelte'),
  home: () => import('../modules/home/HomePage.svelte'),
  ide: () => import('../modules/ide/IdePage.svelte'),
  git: () => import('../modules/git/GitPage.svelte'),
  // The connection list (`#/connections`, the sidebar entry) is its own small
  // chunk; `#/database/<connection>` is the workbench.
  connections: () => import('../modules/connections/ConnectionsPage.svelte'),
  database: () => import('../modules/database/DatabasePage.svelte'),
  vault: () => import('../modules/vault/VaultPage.svelte'),
  // The old Scratches page: forwards to the IDE's Scratches project.
  workbench: () => import('../modules/ide/ScratchesRedirect.svelte'),
  api: () => import('../modules/api/ApiPage.svelte'),
  rooms: () => import('./RoomsRoute.svelte'),
  workflows: () => import('../modules/workflows/WorkflowsPage.svelte'),
  'scheduled-tasks': () => import('../modules/scheduled-tasks/ScheduledTasksPage.svelte'),
  'personal-agents': () => import('../modules/personal-agents/PersonalAgentsPage.svelte'),
  loops: () => import('../modules/loops/LoopsPage.svelte'),
  product: () => import('../modules/product/ProductPage.svelte'),
  design: () => import('../modules/design-hall/DesignHallPage.svelte'),
  // Canvas folded into Design Hall: `#/canvas` forwards to a scene's Hall
  // mirror or the Whiteboard studio (CanvasPage.svelte is kept, unmounted).
  canvas: () => import('../modules/canvas/CanvasRedirect.svelte'),
  browser: () => import('../modules/browser/BrowserView.svelte'),
  mcp: () => import('../modules/mcp/McpPage.svelte'),
  brokers: () => import('../modules/brokers/BrokersPage.svelte'),
  kubernetes: () => import('../modules/kubernetes/KubernetesPage.svelte'),
  containers: () => import('../modules/containers/ContainersPage.svelte'),
  // CI (`#/jenkins` is its 0.7.1-rc.1 name: routeKeys.ts renamedRoute).
  ci: () => import('../modules/ci/CiPage.svelte'),
  aws: () => import('../modules/aws/AwsPage.svelte'),
  insights: () => import('../modules/insights/InsightsPage.svelte'),
  usage: () => import('../modules/usage/UsagePage.svelte'),
  'skills-eval': () => import('../modules/skills-lab/SkillsLabPage.svelte'),
  settings: () => import('../modules/settings/Settings.svelte'),
  walkthroughs: () => import('../modules/help/Walkthroughs.svelte'),
  plugin: () => import('./PluginRoute.svelte'),
  snip: () => import('../modules/snip/SnipEditor.svelte'),
  // An unknown or role-locked route (pageKeyOf): "Page not found" / no access.
  'route-gate': () => import('./RouteGate.svelte'),
};

/** The page an unknown or locked route shows. */
export const ROUTE_GATE = 'route-gate';

let rightPanel = $state<PageComponent | null>(null);
let rightPanelErr = $state<string | null>(null);
let rightPanelLoad: Promise<void> | null = null;
let retryRightPanelOnOpen = false;

/** Load (once) the shell's right activity panel (RightPanel.svelte). */
function loadRightPanel(): Promise<void> {
  if (rightPanel) return Promise.resolve();
  rightPanelErr = null;
  retryRightPanelOnOpen = false;
  return (rightPanelLoad ??= import('./RightPanel.svelte').then(
    (m) => {
      rightPanel = m.default;
      rightPanelErr = null;
      retryRightPanelOnOpen = false;
    },
    (e: unknown) => {
      rightPanelLoad = null;
      const msg = loadErrorText(e);
      rightPanelErr = msg;
      retryRightPanelOnOpen = !ui.rightOpenNow;
      void reloadForStaleChunk();
      if (ui.rightOpenNow) {
        toasts.push('error', 'Couldn’t load the Side panel', msg, 10_000, {
          action: { label: 'Retry', run: () => void retryRightPanel() },
        });
      }
      throw e;
    },
  ));
}

/** Start (once) the right panel's chunk; never throws — a failed load records
 *  its error, surfaces Retry, and automatically retries on a fresh drawer open. */
export function ensureRightPanel(): Promise<void> {
  if (rightPanel) return Promise.resolve();
  if (rightPanelErr !== null && !retryRightPanelOnOpen) return Promise.resolve();
  return loadRightPanel().catch(() => {});
}

/** Explicitly retry loading the Side panel after a chunk load failure. */
export function retryRightPanel(): Promise<void> {
  rightPanelErr = null;
  retryRightPanelOnOpen = false;
  return loadRightPanel().catch(() => {});
}

/** Last chunk-load error for the Side panel, or null when healthy/loading. */
export function rightPanelError(): string | null {
  return rightPanelErr;
}

/** The right activity panel once loaded (reactive), else null. Tracking
 *  `ui.rightOpenNow` while unloaded ensures closing/reopening the drawer
 *  re-runs the shell's load effect after a failed first load. */
export function loadedRightPanel(): PageComponent | null {
  if (rightPanel) return rightPanel;
  if (rightPanelErr !== null) {
    if (!ui.rightOpenNow) retryRightPanelOnOpen = true;
    else if (retryRightPanelOnOpen) void ensureRightPanel();
  } else {
    void ui.rightOpenNow;
  }
  return null;
}

/** Routes the shell never renders as a page (the root App handles them). */
const NOT_SHELL = new Set(['s', 'bar', 'tray', 'clipboard', 'room', 'room-host']);

/** The page a route shows, or null for a route outside the shell:
 *  the bare route and a plugin route without a slug are Agents. An unknown module, or one the signed-in user's
 *  role / a disabled feature hides (the sidebar's own gate), is the route
 *  gate — never a silent Agents, never a page that only fails with 403s. */
export function pageKeyOf(parts: readonly string[]): string | null {
  const m = (parts[0] ?? '').split('?')[0] ?? '';
  if (NOT_SHELL.has(m)) return null;
  // The phone's light version (lib/lightMode.svelte.ts) lands on Threads and
  // gates every module it hides — so a hidden page's chunk never loads, not
  // even from a deep link, a hover or a prefetch plan.
  const light = lightMode.active;
  if (m === '' || (m === 'plugin' && !parts[1])) return light ? LIGHT_HOME : 'agents';
  if (light && knownRoute(m) && !lightRouteAllowed(m)) return ROUTE_GATE;
  const key = m;
  // A known non-page route (`projects` redirects) keeps the old Agents fallback.
  if (!(key in LOADERS) || key === ROUTE_GATE) return knownRoute(m) ? 'agents' : ROUTE_GATE;
  return routeLocked(parts) ? ROUTE_GATE : key;
}

/** Locked only once the user's access is actually known (no flash of "no
 *  access" while capabilities load, or after they failed to). */
function routeLocked(parts: readonly string[]): boolean {
  if (auth.phase !== 'ready' || !auth.me || auth.capabilitiesError) return false;
  return !routeAllowed(parts.join('/'), (f) => auth.can(f, 'view'));
}

/** Resolved pages (reactive: the shell re-renders when one lands). */
const resolved = new SvelteMap<string, PageComponent>();
/** Pages whose chunk failed to load (reactive, for the inline error). */
const failed = new SvelteMap<string, string>();
/** One promise per page, so prefetch, hover and navigation share a request. */
const pending = new Map<string, Promise<PageComponent>>();

/** The page component when its chunk is in, else undefined. */
export function loadedPage(key: string): PageComponent | undefined {
  return resolved.get(key);
}

/** Why the page's chunk failed to load, if it did. */
export function pageError(key: string): string | undefined {
  return failed.get(key);
}

/** Load (once) and return a page's component. A failed load is forgotten so
 *  a later call (Retry, the next hover) tries again. */
export function loadPage(key: string): Promise<PageComponent> {
  const hit = resolved.get(key);
  if (hit) return Promise.resolve(hit);
  let p = pending.get(key);
  if (!p) {
    const load = LOADERS[key];
    if (!load) return Promise.reject(new Error(`no page "${key}"`));
    failed.delete(key);
    const measured = startMeasurement('ui.chunk', key);
    p = load().then(
      (m) => {
        measured?.finish();
        resolved.set(key, m.default);
        pending.delete(key);
        return m.default;
      },
      (e: unknown) => {
        measured?.finish('error');
        pending.delete(key);
        failed.set(key, loadErrorText(e));
        throw e;
      },
    );
    pending.set(key, p);
  }
  return p;
}

/** Load the page being SHOWN; never throws. A failure reloads once — usually
 *  a deploy since this tab opened (lib/staleChunk.ts). Prefetches never do. */
export function showPage(key: string): Promise<void> {
  return loadPage(key).then(
    () => {},
    () => void reloadForStaleChunk(),
  );
}

/** Warm a route's page; never throws. */
export function preloadRoute(parts: readonly string[]): Promise<void> {
  const key = pageKeyOf(parts);
  return key ? loadPage(key).then(() => undefined, () => undefined) : Promise.resolve();
}

/** The router's prepare hook: null when the route can render now, else the
 *  promise the router waits on before it switches (see router.setPrepare). */
export function prepareRoute(parts: readonly string[]): Promise<void> | null {
  const key = pageKeyOf(parts);
  if (!key || resolved.has(key)) return null;
  return preloadRoute(parts);
}

// ── background prefetch ─────────────────────────────────────────────────────

type IdleWindow = Window & {
  requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number;
  cancelIdleCallback?: (id: number) => void;
};

/** Input-quiet window the timer fallback waits for (perf F9). */
const INPUT_QUIET_MS = 800;
const IDLE_INPUT_EVENTS = ['pointerdown', 'keydown', 'wheel'] as const;
/** `performance.now()` of the last click / key / wheel while an idle callback is pending. */
let lastInput = -Infinity;
let idleWaiters = 0;
const noteIdleInput = (): void => {
  lastInput = performance.now();
};

function attachIdleInput(): void {
  if (idleWaiters++ === 0 && typeof window !== 'undefined') {
    for (const type of IDLE_INPUT_EVENTS) {
      window.addEventListener(type, noteIdleInput, { capture: true, passive: true });
    }
  }
}

function detachIdleInput(): void {
  if (idleWaiters > 0 && --idleWaiters === 0 && typeof window !== 'undefined') {
    for (const type of IDLE_INPUT_EVENTS) {
      window.removeEventListener(type, noteIdleInput, { capture: true });
    }
  }
}

/** Run `cb` when the main thread is idle. WKWebView has no
 *  requestIdleCallback, so it falls back to a short timer — deferred while
 *  the person is clicking or typing, with input listeners attached ONLY while
 *  an idle callback is pending and detached as soon as it fires or cancels. */
function whenIdle(cb: () => void, timeout: number): () => void {
  const w = window as IdleWindow;
  if (w.requestIdleCallback) {
    const id = w.requestIdleCallback(cb, { timeout });
    return () => w.cancelIdleCallback?.(id);
  }
  let t: ReturnType<typeof setTimeout> | null = null;
  let done = false;
  const cleanup = (): void => {
    if (done) return;
    done = true;
    if (t !== null) {
      clearTimeout(t);
      t = null;
    }
    detachIdleInput();
  };
  attachIdleInput();
  const attempt = (): void => {
    t = null;
    if (done) return;
    const quiet = performance.now() - lastInput;
    if (quiet < INPUT_QUIET_MS) {
      t = setTimeout(attempt, INPUT_QUIET_MS - quiet);
      return;
    }
    cleanup();
    cb();
  };
  t = setTimeout(attempt, 120);
  return cleanup;
}

/**
 * Warm `keys` (see lib/prefetchPlan.ts — the visible modules, capped) after
 * the first paint, one chunk per idle slot so a prefetch never lands as one
 * long frame. Returns a stop function. The main window only: a pop-out or
 * side pane shows one module, so it loads just that one (hover prefetch still
 * covers anything it links to).
 */
export function prefetchPagesWhenIdle(keys: readonly string[], startDelayMs = 400): () => void {
  const queue = keys.filter((k) => k in LOADERS && k !== 'snip' && k !== 'plugin');
  let cancel: (() => void) | null = null;
  let stopped = false;
  const next = (): void => {
    if (stopped) return;
    const key = queue.shift();
    if (!key) return;
    if (resolved.has(key)) return next();
    cancel = whenIdle(() => {
      void loadPage(key)
        .catch(() => {})
        .then(() => next());
    }, 1000);
  };
  const t = setTimeout(next, startDelayMs);
  return () => {
    stopped = true;
    clearTimeout(t);
    cancel?.();
  };
}

/** The route id a sidebar/bottom-nav control navigates to (`data-nav-id`). */
function navIdAt(target: EventTarget | null): string | null {
  const el = (target as Element | null)?.closest?.('[data-nav-id]');
  return el ? (el as HTMLElement).dataset.navId ?? null : null;
}

/** Hover-intent delay before prefetching a hovered nav item, avoiding wasted
 *  chunk downloads/parses when sweeping the pointer across the sidebar while
 *  warming chunks before a click lands. */
export const NAV_HOVER_INTENT_MS = 20;

/** Hover-intent (20 ms), immediate `pointerdown`, and keyboard `focusin` on any
 *  `[data-nav-id]` control warm that page's chunk idempotently per module ID. */
export function installNavPrefetch(): () => void {
  let hoverTimer: ReturnType<typeof setTimeout> | null = null;
  let hoveredId: string | null = null;

  const clearHover = (): void => {
    if (hoverTimer !== null) {
      clearTimeout(hoverTimer);
      hoverTimer = null;
    }
    hoveredId = null;
  };

  const warmNow = (id: string): void => {
    const parts = id.split('/');
    const key = pageKeyOf(parts);
    if (!key || resolved.has(key) || pending.has(key)) return;
    void loadPage(key).catch(() => {});
  };

  const onPointerOver = (e: Event): void => {
    const id = navIdAt(e.target);
    if (!id) {
      clearHover();
      return;
    }
    if (id === hoveredId) return;
    clearHover();
    const parts = id.split('/');
    const key = pageKeyOf(parts);
    if (!key || resolved.has(key) || pending.has(key)) return;
    hoveredId = id;
    hoverTimer = setTimeout(() => {
      hoverTimer = null;
      hoveredId = null;
      void loadPage(key).catch(() => {});
    }, NAV_HOVER_INTENT_MS);
  };

  const onPointerOut = (e: Event): void => {
    if (!hoveredId) return;
    const related = (e as PointerEvent).relatedTarget ?? null;
    if (navIdAt(related) !== hoveredId) clearHover();
  };

  const onImmediate = (e: Event): void => {
    clearHover();
    const id = navIdAt(e.target);
    if (id) warmNow(id);
  };

  document.addEventListener('pointerover', onPointerOver, { passive: true });
  document.addEventListener('pointerout', onPointerOut, { passive: true });
  document.addEventListener('pointerdown', onImmediate, { passive: true });
  document.addEventListener('focusin', onImmediate);
  return () => {
    clearHover();
    document.removeEventListener('pointerover', onPointerOver);
    document.removeEventListener('pointerout', onPointerOut);
    document.removeEventListener('pointerdown', onImmediate);
    document.removeEventListener('focusin', onImmediate);
  };
}
