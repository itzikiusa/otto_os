// Opening external URLs in the system browser.
//
// In a Rune WKWebView a plain `<a target="_blank">` does NOT open the OS
// browser — the webview tries to open a (blocked) in-app window, so the click
// appears to do nothing. We route external links through the native
// `open_url` command. On the plain web build we fall back to window.open.

import { isEmbedded } from './desktop';
import { postToHost } from './embedGuest';
import { toastError } from './toastError';
import { runtimeCapabilities } from './runtimeCapabilities.ts';

// eslint-disable-next-line no-control-regex
const CTRL_RE = /[\u0000-\u001f\u007f]/;

/** Return trimmed `http(s)://` URL if safe, else `undefined`. Rejects control
 *  characters and non-HTTP(S) schemes (`javascript:`, `file:`, `smb:`, …). */
export function safeHttpUrl(raw: string | null | undefined): string | undefined {
  const href = raw?.trim();
  if (!href || CTRL_RE.test(href)) return undefined;
  return /^https?:\/\//i.test(href) ? href : undefined;
}

/** Return trimmed URL if allowed for `openExternal` (`http:`, `https:`, or
 *  `mailto:`, with no control chars), else `undefined`. */
export function safeExternalUrl(raw: string | null | undefined): string | undefined {
  const href = raw?.trim();
  if (!href || CTRL_RE.test(href)) return undefined;
  return /^(https?:\/\/|mailto:)/i.test(href) ? href : undefined;
}

/** True for absolute http(s) URLs that should be handed to the OS browser. */
export function isExternalUrl(href: string | null | undefined): boolean {
  return safeHttpUrl(href) !== undefined;
}

/** Give views that own their links (Reader, Markdown preview) first refusal.
 *  A capture listener opens a second copy in the OS browser before the view
 *  can navigate its own tab or mark an element for annotation. */
export function listenForExternalLinks(): () => void {
  function onLinkClick(event: MouseEvent): void {
    if (event.defaultPrevented || event.button !== 0 || event.ctrlKey) return;
    // Browsers handle ⌘-click themselves. WKWebView denies new windows.
    if (event.metaKey && !('__OTTO_DESKTOP__' in window)) return;
    const anchor = (event.target as Element | null)?.closest?.('a');
    if (!anchor || anchor.target !== '_blank' || anchor.hasAttribute('download')) return;
    const href = safeHttpUrl(anchor.getAttribute('href'));
    if (!href) return;
    event.preventDefault();
    void openExternal(href);
  }
  window.addEventListener('click', onLinkClick);
  return () => window.removeEventListener('click', onLinkClick);
}

/** Stop the page from sending its address until the returned call. Removing a
 *  referrer <meta> keeps its policy, so the default is written back first. */
function withoutReferrer(): () => void {
  if (typeof document === 'undefined' || !document.head) return () => {};
  const meta = document.createElement('meta');
  meta.name = 'referrer';
  meta.content = 'no-referrer';
  document.head.append(meta);
  return () => {
    meta.content = 'strict-origin-when-cross-origin';
    meta.remove();
  };
}

/** Open `url` in the system browser (Rune: opener `open_url`; web: window.open).
 *  Refuses any URL outside the `http(s):` / `mailto:` allowlist. A desktop
 *  refusal is toasted: window.open can't open anything in the webview (no
 *  new-window handler), so falling back to it only hid the failure. */
export async function openExternal(url: string | null | undefined): Promise<void> {
  const href = safeExternalUrl(url);
  if (!href) return;

  // Side-by-side panes (native views and browser iframes) delegate to the host.
  if (isEmbedded && isExternalUrl(href)) {
    postToHost({ type: 'open-external', url: href });
    return;
  }

  const caps = runtimeCapabilities();
  if (caps.nativeBridge) {
    try {
      const { invoke } = await import('#desktop/core');
      await invoke('plugin:opener|open_url', { url: href });
    } catch (e) {
      toastError('Couldn’t open the link', e);
    }
    return;
  }

  // A synthetic `<a target=_blank>` click would run our listener recursively.
  // No 'noopener' feature: with it window.open always returns null, hiding a
  // blocked popup. Cut the opener by hand instead, and keep this page's
  // address (a private host name) out of the other site's Referer.
  let opened: Window | null = null;
  const restore = withoutReferrer();
  try {
    opened = window.open(href, '_blank');
  } catch {
    opened = null;
  } finally {
    restore();
  }
  if (opened) {
    try { opened.opener = null; } catch { /* cross-origin already */ }
    return;
  }
  // A paired Otto window's shell hands the link to the system browser but
  // window.open still returns null there; a browser simply blocked it.
  const [{ toasts }, { copyWithToast }] = await Promise.all([import('./toast.svelte'), import('./clipboard')]);
  const title = caps.bareWebView ? 'Opening in your browser' : 'Couldn’t open the link';
  const body = caps.bareWebView
    ? 'If nothing opened, copy the link and paste it into a browser.'
    : 'The browser blocked a new window. Copy the link instead.';
  toasts.push(caps.bareWebView ? 'info' : 'warn', title, body, 8000, {
    action: {
      label: 'Copy link',
      run: async () => {
        await copyWithToast(href, 'link');
      },
    },
  });
}
