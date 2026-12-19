// Desktop-shell bridge: typed wrappers over the native companion layer in
// apps/desktop/src-tauri (global shortcuts, the ⌥Space assistant bar panel,
// the menu-bar item + popover, pop-out windows). Every call is a no-op (or
// resolves false/null) outside the Rune shell, so callers can use it from
// shared code without their own `isDesktopApp` checks.
//
// Window routes the shell loads (all chromeless):
//   #/bar            — the assistant bar panel (`otto-bar`)
//   #/tray           — the menu-bar popover (`otto-tray`)
//   #/clipboard      — the clipboard-history panel (`otto-clipboard`; its
//                      bridge is modules/clipboard/native.ts)
//   ?popout=1#/<r>   — a pop-out window of route <r> (`popout-<N>`)
//   ?embed=1#/<r>    — the side pane (a movable native view, or a browser iframe)

import { isEmbedSearch } from './sidePane';
import { readNativePaneContext } from './nativePanePolicy';

export const isDesktopApp = typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;

export const nativePaneContext = readNativePaneContext(isDesktopApp,
  typeof window === 'undefined' ? null : (window as { __OTTO_NATIVE_PANE__?: unknown }).__OTTO_NATIVE_PANE__);
export const isNativePane = nativePaneContext !== null;

// A paired computer serves its own browser client. It has neither a native
// bridge nor an iframe parent to receive commands. This is a layout choice
// only. The remote daemon still authenticates and authorizes every request.
const requestedPane = !isDesktopApp && typeof window !== 'undefined' && window.parent === window
  ? new URLSearchParams(window.location.search).get('ottoPane') : null;
export const ottoPane = requestedPane === 'sessions' || requestedPane === 'threads' ? requestedPane : null;
export const paneModule = ottoPane === 'sessions' ? 'agents' : ottoPane;
if (ottoPane) document.documentElement.dataset.ottoPane = ottoPane;

type PopoutInit = { title?: unknown };

/** True inside a pop-out window: the shell hides the sidebar + status bar and
 *  draws a slim title strip. `?popout=1` also works in a plain browser. */
export const isPopout: boolean =
  typeof window !== 'undefined' &&
  (new URLSearchParams(window.location.search).get('popout') === '1' ||
    typeof (window as { __OTTO_POPOUT__?: PopoutInit }).__OTTO_POPOUT__ === 'object');

/** True inside the side-by-side pane: the main window's content column split
 *  in two, the second pane being this app in a same-origin `<iframe>` at
 *  `?embed=1#/<route>` (lib/sidePane.ts). The shell renders chrome-less (no
 *  sidebar, status bar or floating bar) and skips everything that must run
 *  once per WINDOW (native menu bridge, native notifications, route restore,
 *  palette commands…). Native children carry an injected ownership marker
 *  because window.parent remains window even while attached. */
export const isEmbedded: boolean =
  isNativePane || (typeof window !== 'undefined' && window.parent !== window && isEmbedSearch(window.location.search));

/** Close THIS pop-out window (S13-306). ⌘W only closes a session tab while
 *  the Agents page shows; in a pop-out of Git / Vault / any other module it
 *  was a silent no-op, so the standard macOS ⌘W closed nothing. Resolves
 *  whether a close was attempted — never the main window, never a pane. */
export async function closePopoutWindow(): Promise<boolean> {
  if (!isPopout || isEmbedded) return false;
  try {
    if (isDesktopApp) {
      const mod = await import('#desktop/window');
      await mod.getCurrentWindow().close();
    } else {
      window.close(); // a script-opened `?popout=1` browser window
    }
    return true;
  } catch (err) {
    // eslint-disable-next-line no-console
    console.error('[popout] close failed:', err);
    return false;
  }
}

/** Title the shell gave this pop-out (falls back to the document title). */
export function popoutTitle(): string {
  const t = (window as { __OTTO_POPOUT__?: PopoutInit }).__OTTO_POPOUT__?.title;
  return typeof t === 'string' && t.trim() !== '' ? t : document.title || 'Otto';
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import('#desktop/core');
  return invoke<T>(cmd, args);
}

/** The current route without the leading `#/` (what `openPopout` takes). */
export function currentRoute(): string {
  return window.location.hash.replace(/^#\/?/, '');
}

/** Open `route` (e.g. `database/<id>`, `agents/<sid>`) in its own native
 *  window. One window per route: asking again focuses it. Resolves the
 *  window's label (its `window_id`), or null outside the desktop app (the
 *  caller can fall back to `router.go`). */
export async function openPopout(route: string, title?: string): Promise<string | null> {
  if (!isDesktopApp) return null;
  return call<string>('open_popout', { route, title: title ?? null });
}

/** Bring the main Otto window forward (activating the app), optionally at a
 *  route. Hides the bar + tray popover. Outside Rune: navigates in place. */
export async function openInOtto(route?: string): Promise<void> {
  if (!isDesktopApp) {
    if (route) window.location.hash = `#/${route.replace(/^#?\/?/, '')}`;
    return;
  }
  await call<void>('open_in_otto', { route: route ?? null });
}

/** Applied bar frame after the shell clamped it to the screen. */
export interface BarFrame {
  width: number;
  height: number;
  radius: number;
}

export const bar = {
  show: (): Promise<void> => (isDesktopApp ? call<void>('bar_show') : Promise.resolve()),
  hide: (): Promise<void> => (isDesktopApp ? call<void>('bar_hide') : Promise.resolve()),
  toggle: (): Promise<void> => (isDesktopApp ? call<void>('bar_toggle') : Promise.resolve()),
  /** Size the bar window to its content (CSS px). It grows UPWARD from the
   *  pill, capped at 560 px and the screen; `radius` reshapes the native glass
   *  (default: a full pill at pill height, 18 when expanded). */
  resize: (
    height: number,
    opts: { width?: number; radius?: number } = {},
  ): Promise<BarFrame | null> =>
    isDesktopApp
      ? call<BarFrame>('bar_resize', {
          height,
          width: opts.width ?? null,
          radius: opts.radius ?? null,
        })
      : Promise.resolve(null),
};

export const tray = {
  /** Report counts for the menu-bar glyph: dot while work runs, amber when
   *  something needs you. */
  setStatus: (running: number, needsYou: number): Promise<void> =>
    isDesktopApp
      ? call<void>('tray_set_status', {
          running: Math.max(0, Math.floor(running)),
          needsYou: Math.max(0, Math.floor(needsYou)),
        })
      : Promise.resolve(),
  hidePopover: (): Promise<void> =>
    isDesktopApp ? call<void>('tray_popover_hide') : Promise.resolve(),
};

/** One system-wide chord (the Settings UI lists these). `accel` uses the
 *  global-hotkey syntax, e.g. `Alt+Space`, `Cmd+Ctrl+Shift+2`; `''` = off. */
export interface ShortcutBinding {
  id: 'snip' | 'assistant' | 'clipboard' | 'keep-awake' | 'assistant.voice';
  label: string;
  accel: string;
  default: string;
  /** The OS accepted the registration. */
  active: boolean;
  /** Why it isn't active (e.g. another app holds the chord). */
  error: string | null;
}

export const shortcuts = {
  list: (): Promise<ShortcutBinding[]> =>
    isDesktopApp ? call<ShortcutBinding[]>('shortcuts_list') : Promise.resolve([]),
  /** Rejects with a readable message on a clash or an unparseable chord;
   *  nothing is saved unless the OS accepted it. */
  set: (id: ShortcutBinding['id'], accel: string): Promise<void> =>
    isDesktopApp ? call<void>('shortcuts_set', { id, accel }) : Promise.resolve(),
  reset: (id: ShortcutBinding['id']): Promise<void> =>
    isDesktopApp ? call<void>('shortcuts_reset', { id }) : Promise.resolve(),
};

/** Native → page events for the bar / tray windows. */
export type DesktopEvent =
  | 'otto://bar-shown'
  | 'otto://bar-hidden'
  | 'otto://assistant-voice'
  | 'otto://tray-shown'
  | 'otto://clipboard-shown'
  | 'otto://clipboard-changed';

/** Listen for a desktop event on THIS window (the shell targets each event at
 *  one window label). Resolves a no-op unlisten outside Rune. */
export async function onDesktopEvent<T = unknown>(
  name: DesktopEvent,
  cb: (payload: T) => void,
): Promise<() => void> {
  if (!isDesktopApp) return () => {};
  const { getCurrentWebviewWindow } = await import('#desktop/webviewWindow');
  return getCurrentWebviewWindow().listen<T>(name, (e) => cb(e.payload));
}

/** Panel windows (bar, tray) are transparent so the native vibrancy behind
 *  the page shows through: clear the opaque app background for this
 *  document. Call once from the panel page. */
export function useGlassWindow(): void {
  if (typeof document === 'undefined') return;
  document.documentElement.style.background = 'transparent';
  document.body.style.background = 'transparent';
}
