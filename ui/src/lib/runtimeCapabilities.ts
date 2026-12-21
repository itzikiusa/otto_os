// What the window running this UI can actually do. A paired ("remote") Otto
// window is a bare WKWebView with no desktop bridge: its shell saves downloads
// from the daemon origin into ~/Downloads and hands new-window http(s) links to
// the system browser, but `window.open` there always returns null.

export interface RuntimeCapabilities {
  /** The Rune desktop bridge (`__OTTO_DESKTOP__`): native save panel + opener. */
  nativeBridge: boolean;
  /** A WKWebView without the bridge (a paired Otto window). */
  bareWebView: boolean;
  /** An `<a download>` click saves a file somewhere. */
  downloads: boolean;
  /** `window.open` returns a window the page can see. */
  popups: boolean;
}

interface Env {
  window?: object;
  navigator?: { userAgent?: string };
  document?: { createElement(tag: string): object };
}

export function runtimeCapabilities(env: Env = globalThis as Env): RuntimeCapabilities {
  const nativeBridge = !!env.window && '__OTTO_DESKTOP__' in env.window;
  const ua = env.navigator?.userAgent ?? '';
  // WKWebView reports AppleWebKit without the "Safari/" token every browser sends.
  const bareWebView = !nativeBridge && /AppleWebKit\//.test(ua) && !/Safari\//.test(ua);
  let anchorDownload = false;
  try {
    anchorDownload = !!env.document && 'download' in env.document.createElement('a');
  } catch {
    anchorDownload = false;
  }
  return {
    nativeBridge,
    bareWebView,
    downloads: nativeBridge || anchorDownload,
    popups: !nativeBridge && !bareWebView,
  };
}

export const CANNOT_SAVE = 'This window cannot save files. Open Otto in a browser or on the host Mac.';
