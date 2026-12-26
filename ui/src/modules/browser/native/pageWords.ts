// What the browser says about a page's address and its connection. Plain data,
// so the words are tested without a view.
import type { PageErrorReason, PageSecurity } from '../../../lib/nativeBrowser';
import type { IconName } from '../../../lib/components/Icon.svelte';
import { withoutLogin } from '../../../lib/webAddress.ts';
import { sameLiveUrl } from '../liveWebviews.ts';

export interface PageProblem {
  reason: PageErrorReason;
  url: string;
  host: string;
  /** WebKit's own words, shown small. */
  detail: string;
  /** The person may go on anyway (a certificate, once, until Otto quits). */
  proceed: boolean;
}

/** What the address field says about a native tab. The address is that of the
 *  document on screen (or of the failure Otto itself shows). An address that
 *  was only asked for is `pending`: a page could otherwise ask for a bank, never
 *  arrive, and stand under the bank's name. */
export function addressOf(
  page: { url: string; loading: boolean; from?: string; problem: PageProblem | null } | undefined, asked: string,
): { address: string; pending: string; from: string } {
  const address = withoutLogin(page ? page.problem?.url || page.url : '');
  const pending = (page ? page.loading && !page.problem : true) && !!asked && !sameLiveUrl(address, withoutLogin(asked));
  let host = asked;
  try { host = new URL(asked).host || asked; } catch { /* as it is */ }
  return { address, pending: pending ? host : '', from: page && !page.problem && address === 'about:blank' ? page.from ?? '' : '' };
}

export const SECURITY: Record<PageSecurity, { icon: IconName; tone: 'ok' | 'warn' | 'dim'; label: string; words: string }> = {
  secure: { icon: 'lock', tone: 'dim', label: 'Secure', words: 'The connection to this site is encrypted.' },
  mixed: { icon: 'warning', tone: 'warn', label: 'Partly secure', words: 'Some parts of this page were loaded without encryption.' },
  insecure: { icon: 'unlock', tone: 'warn', label: 'Not secure', words: 'The connection is not encrypted. Others on the network can read what you send.' },
  exception: { icon: 'warning', tone: 'warn', label: 'Certificate not trusted', words: 'You opened this site past a certificate error. It stays allowed until Otto quits.' },
  file: { icon: 'file', tone: 'dim', label: 'File on this Mac', words: 'This page is a file on this Mac.' },
  none: { icon: 'globe', tone: 'dim', label: 'No page', words: 'No page is loaded.' },
};

/** Addresses on this Mac are not encrypted and do not need to be. */
export function securityOf(security: PageSecurity, url: string): (typeof SECURITY)[PageSecurity] {
  if (security === 'insecure' && isLoopback(url)) {
    return { icon: 'globe', tone: 'dim', label: 'This Mac', words: 'This page comes from this Mac. Nothing crosses the network.' };
  }
  return SECURITY[security];
}

export function isLoopback(url: string): boolean {
  try {
    const host = new URL(url).hostname;
    return host === 'localhost' || host.endsWith('.localhost') || host === '[::1]' || /^127(?:\.\d{1,3}){3}$/.test(host);
  } catch {
    return false;
  }
}
