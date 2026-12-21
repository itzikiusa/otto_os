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
import type { ApiClientStore } from '../apiClient.svelte';
import { defaultSettings, liveKv, secretMasked, type ApiDraft, type ApiSettings } from './model';
import { newId } from '../../id';

// Follow rest.rs's curl parser. Skip values (even ones beginning with "-")
// before inspecting flags. Nothing from a value goes into a diagnostic.
const valueFlags = new Set([
  '-X', '-H', '-d', '-u', '-F', '-A', '-e', '-b', '-m',
  '--request', '--header', '--data', '--data-raw', '--data-ascii', '--data-binary',
  '--data-urlencode', '--json', '--form', '--form-string', '--user', '--oauth2-bearer',
  '--user-agent', '--referer', '--url-query', '--cookie', '--max-time', '--url',
]);
const ignoredValues = new Set(`--output --connect-timeout --proxy --write-out --upload-file --cert
  --key --cookie-jar --cacert --capath --resolve --connect-to --retry --retry-delay --retry-max-time
  --max-redirs --limit-rate --interface --local-port --range --proto --proto-redir --cert-type
  --key-type --pass --dns-servers --ciphers --tls-max --config --unix-socket --abstract-unix-socket
  --noproxy --proxy-user --proxy-header --expect100-timeout --speed-time --speed-limit --keepalive-time
  --trace --trace-ascii --stderr --dump-header --variable --hsts --alt-svc --etag-save --etag-compare
  --aws-sigv4 --request-target --quote --time-cond --ftp-port --max-filesize --happy-eyeballs-timeout-ms
  --create-file-mode --output-dir --sasl-authzid --login-options --mail-from --mail-rcpt --krb --delegation
  --proxy-cacert --proxy-cert --proxy-key -c -o -x -w -T -E -r -K -U -y -Y -D -Q -z -P`.split(/\s+/));

function curlTokens(text: string): string[] {
  const tokens: string[] = [];
  let token = '', quote = '', started = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === '\\' && quote !== "'") {
      const next = text[++i];
      if (next === '\r' && text[i + 1] === '\n') i++;
      if (next && next !== '\n' && next !== '\r') { token += next; started = true; }
    } else if (quote) {
      if (ch === quote.at(-1)) quote = '';
      else token += ch;
    } else if (ch === '$' && text[i + 1] === "'") {
      quote = "$'"; started = true; i++;
    } else if (ch === '"' || ch === "'") {
      quote = ch; started = true;
    } else if (/\s/.test(ch)) {
      if (started) tokens.push(token);
      token = ''; started = false;
    } else { token += ch; started = true; }
  }
  if (started) tokens.push(token);
  return tokens;
}

export function curlPreview(raw: string): { skipped: string[]; settings?: ApiSettings } {
  const tokens = curlTokens(raw);
  const skipped = new Set<string>();
  let settings: ApiSettings | undefined;
  for (let i = 0; i < tokens.length; i++) {
    const token = tokens[i];
    if (!token.startsWith('-')) continue;
    const long = token.startsWith('--');
    const eq = token.indexOf('=');
    for (let j = 1; j < token.length; j++) {
      const flag = long ? token.slice(0, eq < 0 ? undefined : eq) : '-' + token[j];
      const hasValue = valueFlags.has(flag) || ignoredValues.has(flag);
      const attached = long ? (eq < 0 ? undefined : token.slice(eq + 1)) : token.slice(j + 1) || undefined;
      const value = hasValue ? attached ?? tokens[++i] ?? '' : '';
      if (flag === '-k' || flag === '--insecure') (settings ??= defaultSettings()).verify_ssl = false;
      else if (flag === '-L' || flag === '--location') (settings ??= defaultSettings()).follow_redirects = true;
      else if (flag === '-m' || flag === '--max-time') {
        const ms = Math.round(Number(value) * 1000);
        if (ms > 0 && Number.isSafeInteger(ms)) (settings ??= defaultSettings()).timeout_ms = ms;
        else skipped.add(flag);
      } else if (flag === '-b' || flag === '--cookie') {
        if (!value.includes('=')) skipped.add(flag + ' (cookie file)');
      } else if (/^(-d|--data(-binary|-ascii|-urlencode)?|--json|-H|--header)$/.test(flag) && value.startsWith('@')) {
        skipped.add(flag + ' (file contents)');
      } else if (!valueFlags.has(flag) && !['-G', '--get', '-I', '--head'].includes(flag)) {
        skipped.add(/^--?[a-zA-Z0-9.-]+$/.test(flag) ? flag : 'Unknown option');
      }
      if (long || hasValue) break;
    }
  }
  return { skipped: [...skipped], settings };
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
    const { settings, skipped } = curlPreview(curl);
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
    if (skipped.length) toasts.info('Imported curl with skipped options', skipped.join(', '));
    else toasts.success('Imported curl', p.method);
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
