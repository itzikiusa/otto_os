// The side pane's half of the side-by-side protocol (lib/sidePane.ts): runs
// only in the embedded document (`?embed=1`, a native child or browser iframe).
// It tells the host where this pane is, hands the host the navigations and
// keys that belong to the window, and takes the host's navigate / workspace /
// menu / command requests. The host's half is stores/sidePane.svelte.ts.

import { isEmbedded, isNativePane, nativePaneContext } from './desktop';
import { nativePane, startNativePaneState } from './nativePane';
import { router } from './router.svelte';
import { embedChrome } from './stores/embedChrome.svelte';
import {
  SIDE_NS,
  isSameOrigin,
  paneKey,
  readHostMsg,
  targetOrigin,
  type GuestMsg,
  type HostMsg,
} from './sidePane';

type Payload<T> = T extends unknown ? Omit<T, 'ns'> : never;

/** Post to the host window (a no-op outside the side pane). */
export function postToHost(msg: Payload<GuestMsg>): void {
  if (!isEmbedded) return;
  if (isNativePane) {
    void nativePane.toHost({ ns: SIDE_NS, ...msg }).catch(() => {});
    return;
  }
  try {
    window.parent.postMessage({ ns: SIDE_NS, ...msg }, targetOrigin(window.location.origin));
  } catch {
    /* host gone (window closing) */
  }
}

/** The host's primary module key, as last reported (fallback for reads of
 *  the host's location failing). */
let hostPrimary: string | null = null;

/** Which module the MAIN pane shows right now — read straight from the host's
 *  location (same origin, always current), else its last report. */
export function hostPrimaryKey(): string | null {
  if (isNativePane) return hostPrimary;
  try {
    return paneKey(window.parent.location.hash);
  } catch {
    return hostPrimary;
  }
}

/**
 * The id of the window hosting this pane (lib/win.ts `windowId` over there):
 * `embedSrc` drops `?win=` from the iframe URL, so read it from the same-origin
 * parent — its injected Rune label, else its `?win=`, else `main`. The agent
 * UI-control `hello` frame reports it so the daemon can pair a side pane with
 * its window. Null outside the side pane (or if the parent can't be read).
 */
export function hostWindowId(): string | null {
  if (!isEmbedded) return null;
  if (nativePaneContext) return nativePaneContext.host;
  try {
    const p = window.parent as Window & { __OTTO_WIN__?: string };
    const fromRune = typeof p.__OTTO_WIN__ === 'string' ? p.__OTTO_WIN__ : '';
    return fromRune || new URLSearchParams(p.location.search).get('win') || 'main';
  } catch {
    return null;
  }
}

export interface GuestHooks {
  /** A native menu item the host forwarded because this pane has focus. */
  runMenu: (id: string) => void;
  /** The host switched workspace. */
  selectWorkspace: (id: string) => void;
  /** Run one of this pane's ⌘K commands (the host mirrors them). */
  runCommand: (id: string, target: string) => void;
}

/**
 * Wire the side pane up: a router delegate that hands the main pane's module
 * back to the host (so it never opens twice), the host message listener and a
 * focus reporter (the host draws the focused pane's bar as active). Returns
 * the teardown.
 */
export function startGuest(hooks: GuestHooks): () => void {
  if (!isEmbedded) return () => {};
  router.setDelegate({
    claims: (route) => {
      const primary = hostPrimaryKey();
      return primary !== null && paneKey(route) === primary;
    },
    deliver: (route) => postToHost({ type: 'open-in-main', route }),
  });

  const receive = (data: unknown): void => {
    const msg: HostMsg | null = readHostMsg(data);
    if (!msg) return;
    switch (msg.type) {
      case 'navigate':
        router.go(msg.route);
        break;
      case 'host':
        hostPrimary = msg.primary;
        embedChrome.padTraffic = msg.padTraffic;
        break;
      case 'workspace':
        hooks.selectWorkspace(msg.id);
        break;
      case 'run-command':
        hooks.runCommand(msg.id, msg.target);
        break;
      case 'menu':
        hooks.runMenu(msg.id);
        break;
    }
  };
  const onMessage = (e: MessageEvent): void => {
    if (!isNativePane && e.source === window.parent && isSameOrigin(e.origin)) receive(e.data);
  };
  let stopped = false;
  let unlisten: (() => void) | undefined;
  const ready = (): void => postToHost({ type: 'ready', route: window.location.hash.replace(/^#\/?/, '') });
  if (isNativePane) {
    void nativePane.onGuest(receive).then(async (stop) => {
      if (stopped) { stop(); return; }
      unlisten = stop;
      await startNativePaneState();
      if (!stopped) ready();
    }).catch(() => {});
  } else {
    window.addEventListener('message', onMessage);
    ready();
  }
  const onFocus = (): void => postToHost({ type: 'focus' });
  window.addEventListener('focus', onFocus);
  // A click on a non-focusable surface still moves focus into this document;
  // report it on pointerdown too so the active-pane bar follows the click.
  window.addEventListener('pointerdown', onFocus, true);
  return () => {
    stopped = true;
    unlisten?.();
    router.setDelegate(null);
    window.removeEventListener('message', onMessage);
    window.removeEventListener('focus', onFocus);
    window.removeEventListener('pointerdown', onFocus, true);
  };
}
