// Opening external URLs in the system browser.
//
// In a Rune WKWebView a plain `<a target="_blank">` does NOT open the OS
// browser — the webview tries to open a (blocked) in-app window, so the click
// appears to do nothing. We route external links through the native
// `open_url` command. On the plain web build we fall back to window.open.

import { isEmbedded } from './desktop';
import { postToHost } from './embedGuest';
import { toastError } from './toastError';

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

  if ('__OTTO_DESKTOP__' in window) {
    try {
      const { invoke } = await import('#desktop/core');
      await invoke('plugin:opener|open_url', { url: href });
    } catch (e) {
      toastError('Couldn’t open the link', e);
    }
    return;
  }

  // A synthetic `<a target=_blank>` click would run our listener recursively.
  window.open(href, '_blank', 'noopener,noreferrer');
}
