import { mount } from 'svelte';
import { onPwaReplacement } from './lib/pwaEdits';
import { toasts } from './lib/toast.svelte';
import './lib/tokens.css';
import './app.css';
import App from './App.svelte';
import { mockEnabled } from './lib/api/mockGate';
import { setToken, getToken, baseUrl } from './lib/api/client';
import { isEmbedded } from './lib/desktop';
import { installMacFunctionKeyGuard } from './lib/macFunctionKeyGuard';
import { fitToVisualViewport } from './lib/viewportFit';
import { composerTraceOn } from './lib/composerTrace';
import { installAppInactive } from './lib/appInactive';

import { installBuiltinPlugins } from './lib/stores/builtinPlugins.svelte';

installBuiltinPlugins();
installMacFunctionKeyGuard(document);
installAppInactive(document, window, isEmbedded);
// The composer trace, when this device switched it on (lib/composerTrace.ts).
if (composerTraceOn()) void import('./lib/composerTraceRecorder').then((m) => m.startComposerTrace());
// Touch devices (phones, tablets, and hybrid tablets with an attached keyboard):
// keep `#app` pinned to the visible viewport and undo any horizontal/vertical pan,
// and keep a drag under the keyboard from panning it in the first place.
if (
  window.matchMedia('(pointer: coarse)').matches ||
  window.matchMedia('(any-pointer: coarse)').matches ||
  navigator.maxTouchPoints > 0
) {
  fitToVisualViewport(window, document.documentElement);
  // Install the gesture guard alongside boot. Non-touch windows never need
  // its listeners. Keep viewport sizing and the first paint synchronous.
  void import('./lib/holdTouchScroll').then(({ holdTouchScroll }) => holdTouchScroll(document));
}

if (mockEnabled()) {
  // The fixtures load only in mock mode — and before `mount`, below.
  const { setupMock } = await import('./lib/api/mock');
  setupMock();
  // mock auth: ensure a token exists so the shell loads straight away
  if (!getToken()) setToken('mock-token');
}

// OS text prediction / autocorrect (the macOS WebKit candidate bubble) is
// noise in an app where people type paths, flags, identifiers and slash
// commands — switch it off on every text field as it gains focus, so new
// inputs anywhere in the app inherit the rule without per-field attributes.
document.addEventListener(
  'focusin',
  (e) => {
    const el = e.target;
    if (!(el instanceof HTMLTextAreaElement) && !(el instanceof HTMLInputElement)) return;
    if (el instanceof HTMLInputElement && !['text', 'search', 'url', 'email', ''].includes(el.type)) return;
    if (el.dataset.keepAutocorrect === 'true') return;
    el.setAttribute('autocorrect', 'off');
    el.setAttribute('autocapitalize', 'off');
    el.spellcheck = false;
    if (!el.getAttribute('autocomplete')) el.setAttribute('autocomplete', 'off');
  },
  true,
);

// ── Last-resort self-heal ────────────────────────────────────────────────────
// Svelte's `effect_update_depth_exceeded` (an effect that keeps re-scheduling
// itself) throws out of the scheduler and ABORTS the reactive flush: stores
// keep updating but nothing re-renders, every button looks dead, and the only
// way out was a manual reload. Seen live twice on the chat view, both times
// right after a connectivity blip (daemon unreachable → sockets dropped →
// reconnect storm), never reproduced in dev mode. Until the looping effect is
// found: record it (daemon log + localStorage), then reload ONCE — the hash
// route, composer drafts (sessionStorage) and view choices (localStorage) all
// survive a reload, so the user lands back where they were with a live UI.
// A second hit within RELOAD_GUARD_MS is NOT reloaded (no reload loops); it is
// still reported.
const CRASH_KEY = 'otto_ui_last_crash';
const RELOAD_STAMP = 'otto_ui_crash_reload_at';
const RELOAD_GUARD_MS = 60_000;
let healing = false;

function crashKind(msg: string): string | null {
  if (/effect_update_depth_exceeded/.test(msg)) return 'effect_loop';
  if (/Maximum call stack size exceeded/.test(msg)) return 'stack_overflow';
  return null;
}

function reportFatal(kind: string, message: string, stack: string): void {
  const route = location.hash || '';
  let lastReload = 0;
  try {
    lastReload = Number(sessionStorage.getItem(RELOAD_STAMP) ?? 0);
  } catch {
    /* storage unavailable */
  }
  const reload = !healing && Date.now() - lastReload > RELOAD_GUARD_MS;
  const action = reload ? 'reloaded' : 'reload_suppressed';
  const record = { at: new Date().toISOString(), kind, message, stack, route, action };
  try {
    localStorage.setItem(CRASH_KEY, JSON.stringify(record));
  } catch {
    /* quota / private mode */
  }
  console.error(`[otto] fatal UI error (${kind}) — ${action}`, record);
  // keepalive: the report must survive the reload that follows.
  const token = getToken();
  void fetch(`${baseUrl()}/api/v1/client/errors`, {
    method: 'POST',
    keepalive: true,
    headers: { 'Content-Type': 'application/json', ...(token ? { Authorization: `Bearer ${token}` } : {}) },
    body: JSON.stringify({ kind, message: message.slice(0, 2000), stack: stack.slice(0, 4000), route, action }),
  }).catch(() => {});
  if (!reload) return;
  healing = true;
  try {
    sessionStorage.setItem(RELOAD_STAMP, String(Date.now()));
  } catch {
    /* ignore */
  }
  // Let the report leave and the console line land before the page goes.
  setTimeout(() => window.location.reload(), 250);
}

window.addEventListener('error', (e) => {
  const err = e.error as { message?: string; stack?: string } | undefined;
  const msg = String(err?.message ?? e.message ?? '');
  const kind = crashKind(msg);
  if (kind) reportFatal(kind, msg, String(err?.stack ?? ''));
});
window.addEventListener('unhandledrejection', (e) => {
  const r = e.reason as { message?: string; stack?: string } | undefined;
  const msg = String(r?.message ?? r ?? '');
  const kind = crashKind(msg);
  if (kind) reportFatal(kind, msg, String(r?.stack ?? ''));
});

const app = mount(App, {
  target: document.getElementById('app')!,
});

// Lazy-load Cousine font faces out of the entry CSS/JS closure: eager only
// after mount when the user picked Cousine or RTL/bidi mode, else on idle so
// Hebrew terminal fallback and the Settings picker still have it ready.
const loadCousineFonts = (): void => {
  void import('@fontsource/cousine/hebrew.css').catch(() => {});
  void import('@fontsource/cousine/latin.css').catch(() => {});
};
const scheduleIdle = (fn: () => void, timeout: number): void => {
  const w = window as Window & { requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number };
  if (w.requestIdleCallback) w.requestIdleCallback(fn, { timeout });
  else setTimeout(fn, Math.min(timeout, 1500));
};
let needCousineNow = false;
try {
  needCousineNow =
    localStorage.getItem('otto_term_font') === 'cousine' ||
    localStorage.getItem('otto_direction') === 'rtl' ||
    localStorage.getItem('otto_term_rtl_bidi') === '1';
} catch {
  /* storage unavailable */
}
if (needCousineNow) loadCousineFonts();
else scheduleIdle(loadCousineFonts, 2500);

// One-time sweep of retired per-session Terminal · Chat / Split keys.
// Inlined and version-gated so subsequent launches skip scanning localStorage
// and never pull transcript.svelte into boot.
const RETIRED_VIEW_SWEPT_KEY = 'otto_retired_view_swept_v1';
scheduleIdle(() => {
  try {
    if (localStorage.getItem(RETIRED_VIEW_SWEPT_KEY) === '1') return;
    const retiredRe = /(^|::)otto_session_(view|split_frac):/;
    const stale: string[] = [];
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i);
      if (k && retiredRe.test(k)) stale.push(k);
    }
    for (const k of stale) localStorage.removeItem(k);
    localStorage.setItem(RETIRED_VIEW_SWEPT_KEY, '1');
  } catch {
    /* storage unavailable — nothing to clean up */
  }
}, 4000);

// Register the PWA service worker (no-op in dev if sw.js isn't served).
// Always review local work before replacing the app. Only the small
// controller listener is eager. Phone and editor features stay lazy.
// The side-by-side pane (an iframe of this window, `?embed=1`) leaves the
// service worker to its host: a new worker taking control reloads the host,
// and the pane with it — a second reload from inside the pane would drop it
// back to its boot state mid-use.
// FIRST install is not an update: nothing stale was serving this page, yet
// sw.js's `clients.claim()` still fires `controllerchange` — reloading then
// rebooted every fresh visit mid-boot (aborting its in-flight /auth/me and
// doubling time-to-shell). Only a worker REPLACING one that already
// controlled this page reloads.
if ('serviceWorker' in navigator && !isEmbedded) {
  const loadUpdateNotice = () => import('./modules/phone/PwaUpdate.svelte');
  onPwaReplacement(navigator.serviceWorker, () => {
    void loadUpdateNotice()
      .then(({ default: PwaUpdate }) => mount(PwaUpdate, { target: document.body }))
      .catch(() => {
        // A deploy can retire the old chunk URL. Never reload blindly.
        toasts.warn('Otto update ready', 'Save your work and finish pending actions before reloading manually.');
      });
  });
  window.addEventListener('load', () => {
    navigator.serviceWorker
      .register('/sw.js')
      .then((reg) => {
        // Keep the old shell's review UI available even if a later deploy
        // prunes its hashed assets. Do this after registration, off the
        // startup path, without mounting anything or polling editors.
        scheduleIdle(() => { void loadUpdateNotice().catch(() => {}); }, 5000);
        // Proactively check for an updated SW on each load.
        void reg.update().catch(() => {});
      })
      .catch(() => {});
  });
}

export default app;
