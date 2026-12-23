import { safeJsonParse, safeJsonParseArray } from '../../safeJson.ts';
// curl import / export for the API client. Split out of apiClient.svelte.ts
// (arch-6-03): `toCurl` is pure (a draft → a shell command, secrets masked);
// `importCurl` asks the daemon to parse a command and places the result as a
// draft through the store (the store forwards both names).

import { api } from '../../api/client';
import { toasts } from '../../toast.svelte';
import { loadErrorText } from '../../loadError';
import type { ImportCurlReq, ParsedCurl } from '../../api/types';
import { isSecretRef } from '../../api/types';
import { signedTokenHeader } from '../../api/apiSecretShapes';
import type { ApiClientStore } from '../apiClient.svelte';
import { defaultSettings, liveKv, secretMasked, type ApiDraft, type ApiSettings } from './model';
import { newId } from '../../id';

/** Extract curl transport settings (`-k`/`--insecure`, `-L`/`--location`,
 *  `-m`/`--max-time`, and bundled short flags like `-kL`) from raw curl text. */
function parseCurlSettings(raw: string): ApiSettings | undefined {
  const s = defaultSettings();
  let touched = false;
  if (/(?:^|\s)(?:--insecure|-[a-zA-Z]*k[a-zA-Z]*)(?=\s|$)/.test(raw)) {
    s.verify_ssl = false;
    touched = true;
  }
  if (/(?:^|\s)(?:--location|-[a-zA-Z]*L[a-zA-Z]*)(?=\s|$)/.test(raw)) {
    s.follow_redirects = true;
    touched = true;
  }
  const m = raw.match(/(?:^|\s)(?:--max-time(?:=|\s+)|-[a-zA-Z]*m\s*)(\d+(?:\.\d+)?)(?=\s|$)/);
  if (m) {
    const secs = Number(m[1]);
    if (Number.isFinite(secs) && secs > 0) {
      s.timeout_ms = Math.round(secs * 1000);
      touched = true;
    }
  }
  return touched ? s : undefined;
}

/** The store members `importCurl` reads and calls. */
export type CurlHost = Pick<ApiClientStore, 'workspaceOwner' | 'placeDraft' | 'isDirty' | 'draft'>;

const imports = new WeakMap<CurlHost, symbol>();

/** Parse a curl command (daemon) and fill the draft with the result. */
export async function importCurl(host: CurlHost, curl: string): Promise<boolean> {
  if (!curl.trim()) return false;
  const owns = host.workspaceOwner(), tabId = host.draft.tabId;
  const token = Symbol();
  imports.set(host, token);
  const current = () => owns() && imports.get(host) === token && host.draft.tabId === tabId;
  const req: ImportCurlReq = { curl };
  try {
    const p = await api.post<ParsedCurl>('/api-client/import-curl', req);
    if (!current()) return false;
    const settings = parseCurlSettings(curl);
    // Fills the current tab only while it holds nothing unsaved; otherwise
    // the import opens in a new tab (placeDraft).
    host.placeDraft({
      tabId: newId(),
      requestId: null,
      name: host.isDirty(host.draft) ? '' : host.draft.name,
      kind: 'http',
      method: p.method,
      url: p.url,
      headers: p.headers,
      query: p.query,
      body_mode: p.body_mode,
      body: p.body,
      auth: p.auth,
      ...(settings ? { settings } : {}),
      proto: '',
      grpc_method: '',
    });
    toasts.success('Imported curl', `${p.method} ${p.url}`);
    return true;
  } catch (e) {
    if (!current()) return false;
    toasts.error('Couldn’t import curl', loadErrorText(e));
    return false;
  }
}

const SENSITIVE_HEADER_RE = /^(?:authorization|proxy-authorization|cookie|set-cookie|x-api-key|x-auth-token)$/i;

/** Build a curl command string from a draft (for "Copy as curl"). */
export function toCurl(draft: ApiDraft): string {
  const sh = (s: string): string => `'${s.replace(/'/g, `'\\''`)}'`;
  const parts: string[] = ['curl'];
  if (draft.settings?.verify_ssl === false) parts.push('-k');
  if (draft.settings?.follow_redirects === true) parts.push('-L');
  if (draft.settings?.timeout_ms != null && draft.settings.timeout_ms > 0) {
    parts.push('--max-time', String(draft.settings.timeout_ms / 1000));
  }
  const hasBody = draft.body_mode !== 'none' && draft.body.length > 0;
  // curl infers POST for --data and -F unless the method is explicit.
  if (draft.method && (draft.method.toUpperCase() !== 'GET' || hasBody)) {
    parts.push('-X', draft.method.toUpperCase());
  }

  // URL with enabled query params appended.
  const a = draft.auth;
  const pairs = liveKv(draft.query).map((q) => `${encodeURIComponent(q.key)}=${encodeURIComponent(q.value)}`);
  if (a.type === 'api_key' && a.in === 'query' && a.key) {
    pairs.push(`${encodeURIComponent(a.key)}=${encodeURIComponent(secretMasked(a.value))}`);
  }
  const hash = draft.url.indexOf('#');
  const head = hash < 0 ? draft.url : draft.url.slice(0, hash);
  const fragment = hash < 0 ? '' : draft.url.slice(hash);
  const sep = !head.includes('?') ? '?' : /[?&]$/.test(head) ? '' : '&';
  parts.push(sh(pairs.length ? head + sep + pairs.join('&') + fragment : draft.url));

  // Headers (mask sensitive literal credentials unless templated with {{var}}).
  for (const h of liveKv(draft.headers)) {
    const val = SENSITIVE_HEADER_RE.test(h.key.trim()) && h.value && !h.value.includes('{{') ? '***' : h.value;
    parts.push('-H', sh(`${h.key}: ${val}`));
  }

  // Auth. Keychain-backed members render as `***` — a copied snippet must
  // never leak a resolved secret.
  if (a.type === 'bearer' && (isSecretRef(a.token) || a.token)) {
    parts.push('-H', sh(`Authorization: Bearer ${secretMasked(a.token)}`));
  } else if (a.type === 'oauth2' && (isSecretRef(a.access_token) || a.access_token)) {
    parts.push('-H', sh(`Authorization: ${a.token_type || 'Bearer'} ${secretMasked(a.access_token)}`));
  } else if (a.type === 'basic') {
    parts.push('-u', sh(`${a.username}:${secretMasked(a.password)}`));
  } else if (a.type === 'api_key' && a.key && a.in === 'header') {
    parts.push('-H', sh(`${a.key}: ${secretMasked(a.value)}`));
  } else if (a.type === 'jwt') {
    parts.push('-H', sh(signedTokenHeader(a).join(': ')));
  }

  // Body.
  if (hasBody) {
    if (draft.body_mode === 'json') {
      if (!liveKv(draft.headers).some((h) => h.key.toLowerCase() === 'content-type')) {
        parts.push('-H', sh('Content-Type: application/json'));
      }
      parts.push('--data', sh(draft.body));
    } else if (draft.body_mode === 'graphql') {
      if (!liveKv(draft.headers).some((h) => h.key.toLowerCase() === 'content-type')) {
        parts.push('-H', sh('Content-Type: application/json'));
      }
      let variables: unknown = {};
      if (draft.graphql_variables?.trim()) {
        variables = safeJsonParse<unknown>(draft.graphql_variables, {});
      }
      parts.push('--data', sh(JSON.stringify({ query: draft.body, variables })));
    } else if (draft.body_mode === 'multipart') {
      // multipart/form-data → -F per field; files as -F key=@filename.
      try {
        const rows = safeJsonParseArray<{ key: string; type?: string; value: string; filename?: string }>(draft.body, []);
        for (const r of rows) {
          if (!r.key) continue;
          if (r.type === 'file') parts.push('-F', sh(`${r.key}=@${r.filename || 'file'}`));
          else parts.push('-F', sh(`${r.key}=${r.value}`));
        }
      } catch {
        parts.push('--data', sh(draft.body));
      }
    } else if (draft.body_mode === 'form') {
      parts.push('--data', sh(draft.body));
    } else {
      parts.push('--data', sh(draft.body));
    }
  }

  return parts.join(' ');
}
