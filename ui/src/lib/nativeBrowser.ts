// Control for the native in-app browser: one web view of macOS PER TAB, laid
// over the Browser page. No-ops on the plain web build, where a live tab is
// streamed from the daemon instead. Contract: docs/contracts/desktop.md
// ("Browser tabs").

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

/** How the page's connection stands. `exception`: the person went past a
 *  certificate error; `mixed`: encrypted, with parts that are not. */
export type PageSecurity = 'secure' | 'mixed' | 'insecure' | 'exception' | 'file' | 'none';

export type PageErrorReason =
  | 'certificate' | 'client-certificate' | 'tls' | 'dns' | 'refused' | 'offline' | 'lost' | 'timeout'
  | 'redirects' | 'insecure' | 'file' | 'crashed' | 'stopped' | 'other';

export interface PageDownload {
  id: string;
  state: 'active' | 'done' | 'failed' | 'cancelled';
  name: string;
  /** The site it came from. */
  from: string;
  received: number;
  /** 0 when the site did not say. */
  total: number;
  detail: string;
}

export type PageChord =
  | 'find' | 'find-next' | 'find-previous' | 'address' | 'reload' | 'print'
  | 'zoom-in' | 'zoom-out' | 'zoom-reset' | 'back' | 'forward';

/** What a tab's page reports (`otto://browser-page`). `url` is the address of
 *  the document on screen, never of one still loading; `from`: who opened a
 *  page that has no address yet. */
export type PageEvent =
  | { kind: 'state'; url: string; from?: string; title: string; loading: boolean; progress: number; back: boolean; forward: boolean; security: PageSecurity }
  | { kind: 'committed'; url: string }
  /** The address asked for brought no page: a download, an empty answer, or
   *  the person stopped it. `url` is still on screen. */
  | { kind: 'stayed'; url: string }
  | { kind: 'icon'; url: string; icon: string }
  | { kind: 'error'; reason: PageErrorReason; url: string; host: string; detail: string; proceed: boolean }
  | { kind: 'open'; url: string; background?: boolean; private?: boolean }
  | { kind: 'open-file'; path: string }
  | { kind: 'outside'; path: string }
  | { kind: 'adopted'; tab: string; url: string; from?: string; private?: boolean }
  | { kind: 'closed' | 'changed' | 'missing' }
  | { kind: 'blocked'; scheme: string }
  | { kind: 'chord'; chord: PageChord }
  | ({ kind: 'download' } & PageDownload);

/** Why a local page may read only itself. */
export type FileAlone = 'wide' | 'downloaded' | 'shared';

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const core = await import('#desktop/core');
  return core.invoke<T>(cmd, args);
}

async function call<T = void>(cmd: string, args?: Record<string, unknown>): Promise<T | undefined> {
  if (!isDesktopApp) return undefined;
  try {
    return await invoke<T>(cmd, args);
  } catch {
    return undefined;
  }
}

/** Per-window listen: the shell sends a tab's events to its OWN window only
 *  (multi-window) — a global listener would receive every window's. */
async function listen<T>(event: string, cb: (payload: T) => void): Promise<() => void> {
  if (!isDesktopApp) return () => {};
  try {
    const { getCurrentWebviewWindow } = await import('#desktop/webviewWindow');
    return await getCurrentWebviewWindow().listen<T>(event, (e) => cb(e.payload));
  } catch {
    return () => {};
  }
}

export const nativeBrowser = {
  /** Create-or-navigate tab `id`'s web view and position it at `r`. */
  open: (id: string, url: string, r: Rect) => call('browser_open', { id, url, ...r }),
  /** As `open`, for a caller that handles page events. Rejects with the reason. */
  openTab: (id: string, url: string, r: Rect, opts: { private: boolean }) =>
    invoke<void>('browser_open', { id, url, tabs: true, private: opts.private, ...r }),
  /** Show a loaded tab at `r` without loading anything. Rejects when it is gone. */
  attach: (id: string, r: Rect) => invoke<void>('browser_attach', { id, ...r }),
  /** Show a local HTML file as a normal page. Rejects with the reason. */
  openFile: (id: string, path: string, r: Rect, neighbours: boolean) =>
    invoke<{ path: string; folder: string | null; alone: FileAlone | null }>('browser_open_file', { id, path, neighbours, ...r }),
  /** Run one page action (`find`, `zoom`, `print`, …) and get its answer.
   *  Rejects with the reason it could not run. */
  act: <T = unknown>(id: string, action: string, value: unknown = null) =>
    invoke<T>('browser_action', { id, action, value }),
  /** Stop a download, or show a finished one in Finder. */
  download: (download: string, action: 'cancel' | 'reveal') => invoke<void>('browser_download', { download, action }),
  /** Keep tab `id`'s web view aligned with the panel rect. */
  bounds: (id: string, r: Rect) => call('browser_bounds', { id, ...r }),
  navigate: (id: string, url: string) => call('browser_navigate', { id, url }),
  /** Run `js` in tab `id`'s live web view; resolves with its stringified
   *  result (or undefined off the desktop app / on a dispatch failure). */
  eval: (id: string, js: string) => call<string>('browser_eval', { id, js }),
  reload: (id: string) => call('browser_reload', { id }),
  show: (id: string) => call('browser_show', { id }),
  hide: (id: string) => call('browser_hide', { id }),
  /** Hide every tab's web view (overlay open / panel not visible). */
  hideAll: () => call('browser_hide_all'),
  close: (id: string) => call('browser_close', { id }),
  /** Destroy every tab's web view (panel unmount). */
  closeAll: () => call('browser_close_all'),
  /** Toggle the web inspector (console / network / elements) for tab `id`. */
  devtools: (id: string) => call('browser_devtools', { id }),
  /** Everything a page reports, with its tab's id. Returns an unlisten fn. */
  onPage: (cb: (id: string, event: PageEvent) => void) =>
    listen<[string, PageEvent]>('otto://browser-page', ([id, event]) => cb(id, event)),
  /** The address of each document a tab shows (`[tabId, url]`), so the address
   *  bar follows links and never names a page that did not arrive. Returns an
   *  unlisten fn. */
  onUrlChange: (cb: (id: string, url: string) => void) =>
    listen<[string, string]>('otto://browser-url', ([id, url]) => cb(id, url)),
};
