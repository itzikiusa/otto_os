// Browser API — reader/annotate tabs + on-demand page fetch.
// Mirrors docs/contracts/api.md "Browser (reader/annotate tabs + on-demand
// page fetch)" + crates/otto-server/src/routes/browser.rs.
//
// Tab/annotation list+create and the page/query/summarize/vault-save fetches
// are workspace-scoped (`/workspaces/{wid}/browser/...`); tab/annotation
// mutation-by-id (PATCH/DELETE/send) are not (`/browser/tabs/{id}`,
// `/browser/annotations/{id}`) — matches the route table exactly.

import { api } from './client';
import type {
  BrowserAnnotation,
  BrowserAskReq,
  BrowserCreateCredentialReq,
  BrowserCredential,
  BrowserFileTicket,
  BrowserHistoryEntry,
  BrowserPage,
  BrowserPatchCredentialReq,
  BrowserRevealCredentialResp,
  BrowserSummarizeResp,
  BrowserTab,
  BrowserVaultSaveResp,
  StatusPageItem,
  StatusPageView,
} from './types';

const enc = encodeURIComponent;
const base = (ws: string) => `/workspaces/${enc(ws)}/browser`;

export function listTabs(ws: string) {
  return api.get<BrowserTab[]>(`${base(ws)}/tabs`);
}

export function createTab(ws: string, url: string) {
  return api.post<BrowserTab>(`${base(ws)}/tabs`, { url });
}

export function navigateTab(
  id: string,
  body: { url?: string; title?: string; mode?: 'reader' | 'live' },
) {
  return api.patch<BrowserTab>(`/browser/tabs/${enc(id)}`, body);
}

export function closeTab(id: string) {
  return api.del<void>(`/browser/tabs/${enc(id)}`);
}

export function getPage(ws: string, url: string, opts: { fresh?: boolean } = {}) {
  // `include_html=0`: the reader only renders `markdown` (html is up to 2 MB).
  // `fresh=1` bypasses the daemon's one-minute page cache (an explicit retry).
  const fresh = opts.fresh ? '&fresh=1' : '';
  return api.get<BrowserPage>(`${base(ws)}/page?url=${enc(url)}&include_html=0${fresh}`);
}

export function listAnnotations(ws: string, url?: string) {
  const qs = url ? `?url=${enc(url)}` : '';
  return api.get<BrowserAnnotation[]>(`${base(ws)}/annotations${qs}`);
}

export function createAnnotation(
  ws: string,
  body: {
    url: string;
    selector: string;
    excerpt: string;
    text: string;
    comment?: string;
    color?: string;
    tab_id?: string;
  },
) {
  return api.post<BrowserAnnotation>(`${base(ws)}/annotations`, body);
}

export function updateAnnotation(id: string, comment: string) {
  return api.patch<BrowserAnnotation>(`/browser/annotations/${enc(id)}`, { comment });
}

export function deleteAnnotation(id: string) {
  return api.del<void>(`/browser/annotations/${enc(id)}`);
}

export function summarize(ws: string, url: string, signal?: AbortSignal) {
  return api.post<BrowserSummarizeResp>(`${base(ws)}/summarize`, { url }, signal);
}

export function sendAnnotation(ws: string, id: string, sessionId: string) {
  return api.post<void>(`${base(ws)}/annotations/${enc(id)}/send`, { session_id: sessionId });
}

/** Submit one "ask" turn into an agent session: page URL + the given marks
 *  (fenced server-side) + the user's question. */
export function ask(ws: string, body: BrowserAskReq) {
  return api.post<void>(`${base(ws)}/ask`, body);
}

export function vaultSave(ws: string, body: { url: string; vault_id: number; summary?: string }) {
  return api.post<BrowserVaultSaveResp>(`${base(ws)}/vault-save`, body);
}

// ---------------------------------------------------------------------------
// History — the caller's own, in this workspace. A person only.
// ---------------------------------------------------------------------------

export function listHistory(ws: string, opts: { q?: string; limit?: number; offset?: number } = {}, signal?: AbortSignal) {
  const qs = new URLSearchParams();
  if (opts.q) qs.set('q', opts.q);
  if (opts.limit) qs.set('limit', String(opts.limit));
  if (opts.offset) qs.set('offset', String(opts.offset));
  const tail = qs.toString();
  return api.get<BrowserHistoryEntry[]>(`${base(ws)}/history${tail && `?${tail}`}`, signal);
}

/** `retitle` names a visit already recorded instead of counting another. */
export function recordVisit(ws: string, visit: { url: string; title?: string; retitle?: boolean }) {
  return api.post<void>(`${base(ws)}/history`, visit);
}

/** Everything since `since` (RFC 3339), or all of it. */
export function clearHistory(ws: string, since?: string) {
  return api.del<void>(`${base(ws)}/history${since ? `?since=${enc(since)}` : ''}`);
}

export function deleteVisit(id: string) {
  return api.del<void>(`/browser/history/${enc(id)}`);
}

// ---------------------------------------------------------------------------
// Local pages and the pages pinned to Home
// ---------------------------------------------------------------------------

/** An address below the daemon's own for one HTML file on its machine.
 *  `neighbours`: the person allowed the folder of a page that starts alone. */
export function fileTicket(path: string, neighbours: boolean, signal?: AbortSignal) {
  return api.post<BrowserFileTicket>('/browser/file-ticket', { path, neighbours }, signal);
}

export function listStatusPages(ws: string, signal?: AbortSignal) {
  return api.bg.get<StatusPageItem[]>(`${base(ws)}/status-pages`, signal);
}

export function pinStatusPage(ws: string, body: { path?: string; url?: string; title?: string }) {
  return api.post<StatusPageItem>(`${base(ws)}/status-pages`, body);
}

export function unpinStatusPage(id: string) {
  return api.del<void>(`/browser/status-pages/${enc(id)}`);
}

export function viewStatusPage(id: string, signal?: AbortSignal) {
  return api.post<StatusPageView>(`/browser/status-pages/${enc(id)}/view`, undefined, signal);
}

// ---------------------------------------------------------------------------
// Credentials — keychain-backed site credentials. List/get NEVER carry a
// password (the wire type has no such field); only `revealCredential` does.
// ---------------------------------------------------------------------------

export function listCredentials(ws: string) {
  return api.get<BrowserCredential[]>(`${base(ws)}/credentials`);
}

export function createCredential(ws: string, body: BrowserCreateCredentialReq) {
  return api.post<BrowserCredential>(`${base(ws)}/credentials`, body);
}

export function updateCredential(id: string, body: BrowserPatchCredentialReq) {
  return api.patch<BrowserCredential>(`/browser/credentials/${enc(id)}`, body);
}

export function deleteCredential(id: string) {
  return api.del<void>(`/browser/credentials/${enc(id)}`);
}

/** Caller must have already confirmed with the user (a confirm dialog) —
 *  this always sends `confirm: true`, which is what makes the server return
 *  the plaintext password instead of a 400. */
export function revealCredential(id: string) {
  return api.post<BrowserRevealCredentialResp>(`/browser/credentials/${enc(id)}/reveal`, {
    confirm: true,
  });
}
