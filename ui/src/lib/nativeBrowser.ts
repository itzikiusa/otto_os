// Control for the native in-app browser — one Rune child webview PER TAB,
// overlaid on the Browser panel. No-ops on the plain web build, where the panel
// falls back to a single <iframe>.

import { isDesktopApp as desktopAvailable, isEmbedded } from './desktop';

// Embedded panes use the browser renderer: nested native children would remain
// attached to the old window when the enclosing pane moves.
const isDesktopApp = desktopAvailable && !isEmbedded;

export const nativeBrowserAvailable = isDesktopApp;

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

async function call<T = void>(cmd: string, args?: Record<string, unknown>): Promise<T | undefined> {
  if (!isDesktopApp) return undefined;
  try {
    const { invoke } = await import('#desktop/core');
    return await invoke<T>(cmd, args);
  } catch {
    return undefined;
  }
}

export const nativeBrowser = {
  /** Create-or-navigate tab `id`'s webview and position it at `r`. */
  open: (id: string, url: string, r: Rect) => call('browser_open', { id, url, ...r }),
  /** Keep tab `id`'s webview aligned with the panel rect. */
  bounds: (id: string, r: Rect) => call('browser_bounds', { id, ...r }),
  navigate: (id: string, url: string) => call('browser_navigate', { id, url }),
  /** Run `js` in tab `id`'s live webview; resolves with its stringified
   *  result (or undefined off Rune / on a dispatch failure). */
  eval: (id: string, js: string) => call<string>('browser_eval', { id, js }),
  reload: (id: string) => call('browser_reload', { id }),
  show: (id: string) => call('browser_show', { id }),
  hide: (id: string) => call('browser_hide', { id }),
  /** Hide every tab's webview (overlay open / panel not visible). */
  hideAll: () => call('browser_hide_all'),
  close: (id: string) => call('browser_close', { id }),
  /** Destroy every tab's webview (panel unmount). */
  closeAll: () => call('browser_close_all'),
  /** Toggle the web inspector (console / network / elements) for tab `id`. */
  devtools: (id: string) => call('browser_devtools', { id }),
  /**
   * Subscribe to new-tab requests — fired when a page inside any tab does
   * `window.open()` / `target=_blank` (the native popup is suppressed). Returns
   * an unlisten fn. No-op off Rune.
   */
  onNewTab: async (cb: (url: string) => void): Promise<() => void> => {
    if (!isDesktopApp) return () => {};
    try {
      // Per-window listen: the shell emits browser events to the OWNING window
      // only (multi-window) — a global listener would receive every window's.
      const { getCurrentWebviewWindow } = await import('#desktop/webviewWindow');
      return await getCurrentWebviewWindow().listen<string>('otto://browser-new-tab', (e) =>
        cb(e.payload),
      );
    } catch {
      return () => {};
    }
  },
  /**
   * Subscribe to per-tab navigation — fired on every committed navigation in a
   * tab (payload `[tabId, url]`), so the address bar tracks in-page link clicks.
   * Replaces polling `url()` (which panics on a not-yet-loaded webview). Returns
   * an unlisten fn. No-op off Rune.
   */
  onUrlChange: async (cb: (id: string, url: string) => void): Promise<() => void> => {
    if (!isDesktopApp) return () => {};
    try {
      // Per-window listen — same scoping rationale as onNewTab.
      const { getCurrentWebviewWindow } = await import('#desktop/webviewWindow');
      return await getCurrentWebviewWindow().listen<[string, string]>('otto://browser-url', (e) =>
        cb(e.payload[0], e.payload[1]),
      );
    } catch {
      return () => {};
    }
  },
};
