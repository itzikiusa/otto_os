// Auth-expiry preflight and placeholder helpers extracted from AskBar.svelte.

import type { BrowserPage, BrowserTab } from '../../lib/api/types';
import { nativeBrowser, nativeBrowserAvailable } from '../../lib/nativeBrowser';
import { browserLive } from '../../lib/stores/browserLive.svelte';
import { checkLoginExpiryPreflight, type AuthExpiryPreflight } from './handoffPreview';
import { livePageText, remoteLiveAuthPreflight } from './livePageText';
import type { ExtendedBrowserPage } from './readerDiagnostics';

export async function evaluateLiveAuthPreflight(input: {
  tab: BrowserTab | null | undefined;
  currentUrl: string;
  requestedUrl: string;
  wsId: string | null | undefined;
}): Promise<AuthExpiryPreflight> {
  const { tab, currentUrl, requestedUrl, wsId } = input;
  if (tab?.mode === 'live' && browserLive.renderer === 'remote') {
    const remotePre = await remoteLiveAuthPreflight(wsId, tab, requestedUrl || currentUrl);
    if (remotePre) {
      return {
        ...remotePre,
        severity: remotePre.severity === 'warning' ? 'expiring_soon' : remotePre.severity,
      };
    }
  }
  const liveTxt = (await livePageText(tab)) ?? '';
  let hasPwd = false;
  if (tab?.mode === 'live' && nativeBrowserAvailable) {
    try {
      const res = await nativeBrowser.eval(
        tab.id,
        '!!document.querySelector(\'input[type="password"]\')',
      );
      hasPwd = res === 'true' || res === '"true"';
    } catch {
      hasPwd = false;
    }
  }
  return checkLoginExpiryPreflight({
    requestedUrl: requestedUrl || currentUrl,
    finalUrl: currentUrl,
    pageTitle: tab?.title || '',
    pageText: liveTxt,
    hasPasswordInput: hasPwd,
  });
}

export function resolveAskBarAuthPreflight(input: {
  tab: BrowserTab | null | undefined;
  liveAuthCheck: AuthExpiryPreflight | null;
  requestedUrl: string;
  url: string;
  page: BrowserPage | null;
}): AuthExpiryPreflight {
  const { tab, liveAuthCheck, requestedUrl, url, page } = input;
  if (tab?.mode === 'live' && liveAuthCheck && liveAuthCheck.sourceUrl === (requestedUrl || url)) {
    return liveAuthCheck;
  }
  const ext = page as ExtendedBrowserPage | null;
  if (ext?.auth_status && ext.url === url) {
    return {
      sourceUrl: ext.auth_status.source_url,
      domain: ext.auth_status.domain,
      expired: ext.auth_status.expired,
      severity: ext.auth_status.severity,
      redirectedToLogin: ext.auth_status.redirected_to_login,
      reason: ext.auth_status.reason,
      actionHint: ext.auth_status.action_hint,
    };
  }
  return checkLoginExpiryPreflight({
    requestedUrl: requestedUrl || url,
    finalUrl: page?.url || url,
    pageTitle: page?.title || tab?.title || '',
    pageText: page?.markdown || '',
    hasPasswordInput: /type\s*=\s*["']password["']/i.test(page?.html || ''),
  });
}

export function askBarPlaceholder(input: {
  hasTarget: boolean;
  unboundHint: string;
  url: string;
  draftMode: boolean;
  justMarked: boolean;
  draftTitle?: string;
  excerptPreview: string;
  live: boolean;
}): string {
  if (!input.hasTarget) return input.unboundHint;
  if (!input.url) return 'Open a page first.';
  if (input.draftMode) {
    const title = input.draftTitle ?? 'thread';
    if (input.justMarked) return `Add note about the marked passage to “${title}” draft… (⏎ to attach)`;
    if (input.excerptPreview) return `Add note about the selection to “${title}” draft… (⏎ to attach)`;
    return `Add page context or note to “${title}” draft… (⏎ to attach)`;
  }
  if (!input.live) return 'The attached session is not live — resume it to ask.';
  if (input.justMarked) return 'Ask about the element you just marked… (⏎ to send)';
  return 'Ask the agent about this page… (⏎ to send, ⇧⏎ for a new line)';
}
