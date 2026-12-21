import { safeJsonParse } from '../../lib/safeJson.ts';
// "Ask about this page" on a LIVE tab: the agent can't fetch a logged-in page
// itself, so the ask carries what the tab shows. The desktop webview is read
// here (`browser_eval`). A streamed (remote Chromium) tab sends no text: the
// daemon reads the title and visible text from the caller's own live session
// for that URL (api.md `POST …/browser/ask`). Either way the daemon caps it
// and fences it as untrusted page content (`build_ask_block`).

import { nativeBrowser, nativeBrowserAvailable } from '../../lib/nativeBrowser';
import { browserLive } from '../../lib/stores/browserLive.svelte';
import type { BrowserLiveSelection, BrowserTab } from '../../lib/api/types';

/** Same cap as the daemon's `SUMMARIZE_MAX_CHARS`. */
export const LIVE_TEXT_MAX = 30_000;

/** The page's visible text, capped in the page so a huge DOM never crosses IPC whole. */
export const LIVE_TEXT_JS = `(function(){var b=document.body;return b?String(b.innerText||'').slice(0,${LIVE_TEXT_MAX}):'';})()`;

/** Active live renderer selection + active URL/title (never reads password fields; OT-03.31). */
export const LIVE_SELECTION_JS =
  `(function(){var e=document.activeElement;var t='';` +
  `if(!(e&&e.tagName==='INPUT'&&String(e.type||'').toLowerCase()==='password')){` +
  `if(e&&typeof e.selectionStart==='number'&&typeof e.selectionEnd==='number'&&e.selectionEnd>e.selectionStart&&typeof e.value==='string'){t=e.value.slice(e.selectionStart,e.selectionEnd);}` +
  `else{var s=window.getSelection?window.getSelection():null;t=s?String(s.toString?s.toString():s):'';}}` +
  `return JSON.stringify({text:String(t||'').trim().slice(0,${LIVE_TEXT_MAX}),url:String(location.href||''),title:String(document.title||'').slice(0,1024)});})()`;

export interface LivePageSelection {
  text: string;
  url: string;
  title?: string;
}

/** `browser_eval` resolves with the value raw or JSON-encoded — take either. */
export function decodeEvalText(raw: unknown): string {
  const s = typeof raw === 'string' ? raw : '';
  try {
    const v: unknown = safeJsonParse<unknown>(s, null);
    if (typeof v === 'string') return v;
  } catch {
    /* not JSON: the raw text itself */
  }
  return s;
}

/** Decode a live selection payload from `browser_eval` or a daemon JSON response. */
export function decodeEvalSelection(raw: unknown, fallbackUrl = '', fallbackTitle?: string): LivePageSelection | null {
  let obj: { text?: unknown; selected_text?: unknown; url?: unknown; title?: unknown } | null = null;
  if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
    obj = raw as { text?: unknown; selected_text?: unknown; url?: unknown; title?: unknown };
  } else if (typeof raw === 'string') {
    const unwrapped = decodeEvalText(raw).trim();
    if (!unwrapped) return null;
    const parsed = safeJsonParse<unknown>(unwrapped, null);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      obj = parsed as { text?: unknown; selected_text?: unknown; url?: unknown; title?: unknown };
    } else {
      const text = unwrapped.slice(0, LIVE_TEXT_MAX).trim();
      return text ? { text, url: fallbackUrl, ...(fallbackTitle ? { title: fallbackTitle } : {}) } : null;
    }
  }
  if (!obj) return null;
  const rawText = typeof obj.text === 'string' ? obj.text : (typeof obj.selected_text === 'string' ? obj.selected_text : '');
  const text = rawText.trim().slice(0, LIVE_TEXT_MAX);
  if (!text) return null;
  const url = typeof obj.url === 'string' && obj.url.trim() ? obj.url.trim() : fallbackUrl;
  const title = typeof obj.title === 'string' && obj.title.trim() ? obj.title.trim() : fallbackTitle;
  return { text, url, ...(title ? { title } : {}) };
}

/** The active live tab's visible text in the desktop webview, or undefined
 *  (a reader tab, a streamed tab — the daemon reads that one itself — or a
 *  page that didn't answer). */
export async function livePageText(tab: BrowserTab | null | undefined): Promise<string | undefined> {
  if (!tab || tab.mode !== 'live' || !nativeBrowserAvailable || browserLive.renderer !== 'native') return undefined;
  const text = decodeEvalText(await nativeBrowser.eval(tab.id, LIVE_TEXT_JS)).trim();
  return text ? text.slice(0, LIVE_TEXT_MAX) : undefined;
}

/** Capture the active text selection and live URL from a Live tab (native
 *  webview via `browser_eval`, or streamed Chromium via optional callback /
 *  daemon live selection endpoint; OT-03.31). Returns `null` when empty. */
export async function livePageSelection(
  tab: BrowserTab | null | undefined,
  opts?: { remoteSelection?: (tab: BrowserTab) => Promise<unknown> | unknown },
): Promise<LivePageSelection | null> {
  if (!tab || tab.mode !== 'live') return null;
  if (nativeBrowserAvailable && browserLive.renderer === 'native') {
    try {
      const raw = await nativeBrowser.eval(tab.id, LIVE_SELECTION_JS);
      return decodeEvalSelection(raw, tab.url, tab.title);
    } catch {
      return null;
    }
  }
  if (opts?.remoteSelection) {
    try {
      return decodeEvalSelection(await opts.remoteSelection(tab), tab.url, tab.title);
    } catch {
      return null;
    }
  }
  if (browserLive.renderer === 'remote') {
    try {
      const { api } = await import('../../lib/api/client');
      // Each capture must observe the current selection, even during another read.
      const res = await api.bg.get<BrowserLiveSelection | undefined>(
        `/browser/tabs/${encodeURIComponent(tab.id)}/live/selection`,
        undefined,
        { noDedupe: true },
      );
      return decodeEvalSelection(res, tab.url, tab.title);
    } catch {
      return null;
    }
  }
  return null;
}

export interface RemoteAuthPreflightResp {
  source_url: string;
  domain: string;
  expired: boolean;
  severity: 'ok' | 'warning' | 'expired';
  redirected_to_login: boolean;
  reason: string;
  action_hint: string;
}

/** Query the daemon's owner-scoped streamed-Chromium authentication preflight
 *  BEFORE starting a reading/ask task (OT-23.17). Detects when a streamed tab's
 *  body changed to "Your session has expired" with title & URL unchanged. */
export async function remoteLiveAuthPreflight(
  workspaceId: string | null | undefined,
  tab: BrowserTab | null | undefined,
  requestedUrl?: string,
  opts?: {
    fetchAuthPreflight?: (
      wsId: string,
      url: string,
      requestedUrl?: string,
    ) => Promise<RemoteAuthPreflightResp | null>;
  },
): Promise<{
  sourceUrl: string;
  domain: string;
  expired: boolean;
  severity: 'ok' | 'warning' | 'expired';
  redirectedToLogin: boolean;
  reason: string;
  actionHint: string;
} | null> {
  if (!workspaceId || !tab || tab.mode !== 'live' || browserLive.renderer !== 'remote') return null;
  const targetUrl = tab.url?.trim();
  if (!targetUrl) return null;
  try {
    let raw: RemoteAuthPreflightResp | null;
    if (opts?.fetchAuthPreflight) {
      raw = await opts.fetchAuthPreflight(workspaceId, targetUrl, requestedUrl);
    } else {
      const { api } = await import('../../lib/api/client');
      const reqParam =
        requestedUrl && requestedUrl.trim() && requestedUrl.trim() !== targetUrl
          ? `&requested_url=${encodeURIComponent(requestedUrl.trim())}`
          : '';
      raw = await api.bg.get<RemoteAuthPreflightResp>(
        `/workspaces/${encodeURIComponent(workspaceId)}/browser/auth-preflight?url=${encodeURIComponent(targetUrl)}${reqParam}`,
      );
    }
    if (!raw || typeof raw.expired !== 'boolean') return null;
    return {
      sourceUrl: raw.source_url || requestedUrl || targetUrl,
      domain: raw.domain || '',
      expired: raw.expired,
      severity: raw.severity || (raw.expired ? 'expired' : 'ok'),
      redirectedToLogin: !!raw.redirected_to_login,
      reason: raw.reason || '',
      actionHint: raw.action_hint || '',
    };
  } catch {
    return null;
  }
}
