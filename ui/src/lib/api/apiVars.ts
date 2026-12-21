import { getCollator } from '../intlCache.ts';
// Pure helpers behind the API client's plain-language surface: how a
// `{{variable}}` resolves (for the "variables in this request" line), the
// method/status → tone mapping (one place, like McpPill), collection paths for
// the save sheet, and small URL / cookie parsers. Framework-free so
// `unit/apiVars.test.ts` can exercise it.

import type { ApiAuth, ApiCollection, ApiKeyVal } from './types';

/** Built-ins the daemon generates at send time when no session or environment overrides them. */
export const DYNAMIC_VARS: Record<string, string> = {
  $guid: 'a new random UUID for every send',
  $randomUUID: 'a new random UUID for every send',
  $timestamp: 'the current Unix time in seconds',
  $isoTimestamp: 'the current time as ISO 8601',
  $randomInt: 'a random number from 0 to 999',
};

export interface VarEnv {
  name: string;
  variables: Record<string, string>;
  secret_keys: string[];
}

export type VarKind = 'dynamic' | 'session' | 'env' | 'secret' | 'missing';

export interface VarResolution {
  name: string;
  kind: VarKind;
  /** The value that will be sent (plain variables only). */
  value?: string;
  /** One plain-language sentence: where the value comes from. */
  detail: string;
}

const VAR_RE = /\{\{\s*([^{}]+?)\s*\}\}/g;

/** Unique `{{name}}` references across `texts`, in first-seen order. */
export function varNames(...texts: (string | undefined | null)[]): string[] {
  const seen = new Set<string>();
  for (const t of texts) {
    if (!t) continue;
    for (const m of t.matchAll(VAR_RE)) seen.add(m[1]);
  }
  return [...seen];
}

/** Resolve one variable in exact daemon send-time precedence:
 *  session (runtime) → environment (plain/secret) → built-in dynamics → missing.
 *  Matches `crates/otto-apiclient/src/engine/vars.rs` ("USER/ENV variables win
 *  over the built-in dynamics"). */
export function resolveVarForSend(name: string, runtime: Record<string, string>, env: VarEnv | null): VarResolution {
  if (Object.hasOwn(runtime, name)) return { name, kind: 'session', value: runtime[name], detail: 'Session variable (set by hand or by a script; overrides the environment)' };
  if (env && Object.hasOwn(env.variables, name)) return { name, kind: 'env', value: env.variables[name], detail: `From the “${env.name}” environment` };
  if (env && env.secret_keys.includes(name)) return { name, kind: 'secret', detail: `Secret in “${env.name}”, stored in the macOS Keychain and filled in only when sent` };
  if (Object.hasOwn(DYNAMIC_VARS, name)) return { name, kind: 'dynamic', detail: `Generated when sent: ${DYNAMIC_VARS[name]}` };
  return {
    name,
    kind: 'missing',
    detail: env ? `Not set in “${env.name}”, so it is sent literally as {{${name}}}` : 'No environment is selected, so it is sent literally',
  };
}

/** Legacy resolver kept for backwards-compatible callers; prefer {@link resolveVarForSend}. */
export function resolveVar(name: string, runtime: Record<string, string>, env: VarEnv | null): VarResolution {
  if (Object.hasOwn(DYNAMIC_VARS, name)) return { name, kind: 'dynamic', detail: `Generated when sent: ${DYNAMIC_VARS[name]}` };
  return resolveVarForSend(name, runtime, env);
}

/** Split `s` into plain / `{{var}}` segments for the URL highlight layer. */
export function splitVars(s: string): { text: string; isVar: boolean; name?: string }[] {
  const out: { text: string; isVar: boolean; name?: string }[] = [];
  let last = 0;
  for (const m of s.matchAll(VAR_RE)) {
    const i = m.index ?? 0;
    if (i > last) out.push({ text: s.slice(last, i), isVar: false });
    out.push({ text: m[0], isVar: true, name: m[1] });
    last = i + m[0].length;
  }
  if (last < s.length) out.push({ text: s.slice(last), isVar: false });
  return out;
}

type RequestTextSource = { url: string; headers: ApiKeyVal[]; query: ApiKeyVal[]; body: string; auth: unknown };

/** The texts a request sends, split around the body so the (possibly huge)
 *  body can be scanned on its own schedule: `[...before, body, ...after]`. */
export function requestTextParts(d: RequestTextSource): { before: string[]; body: string; after: string[] } {
  const live = (rows: ApiKeyVal[]) => rows.filter((r) => r.enabled !== false).flatMap((r) => [r.key, r.value]);
  const auth = Object.values((d.auth ?? {}) as Record<string, unknown>).filter((v): v is string => typeof v === 'string');
  return { before: [d.url, ...live(d.query), ...live(d.headers)], body: d.body, after: auth };
}

/** Every text a request sends, for variable discovery. */
export function requestTexts(d: RequestTextSource): string[] {
  const p = requestTextParts(d);
  return [...p.before, p.body, ...p.after];
}

/** `varNames` over the request, with the body's names supplied by the caller
 *  (so a large body is scanned debounced instead of per keystroke). Same
 *  first-seen order as `varNames(...requestTexts(d))`. */
export function requestVarNames(d: RequestTextSource, bodyNames: string[]): string[] {
  const p = requestTextParts(d);
  return [...new Set([...varNames(...p.before), ...bodyNames, ...varNames(...p.after)])];
}

export type MethodTone = 'get' | 'post' | 'put' | 'delete' | 'other';

/** Method → tone: read (success), create (info), change (warning), destroy (danger). */
export function methodTone(method: string): MethodTone {
  switch (method.toUpperCase()) {
    case 'GET': return 'get';
    case 'POST': return 'post';
    case 'PUT':
    case 'PATCH': return 'put';
    case 'DELETE': return 'delete';
    default: return 'other';
  }
}

export type StatusTone = 'ok' | 'redirect' | 'client' | 'server' | 'none';

export function statusTone(status: number | null | undefined): StatusTone {
  if (status == null || status < 100) return 'none';
  if (status < 300) return 'ok';
  if (status < 400) return 'redirect';
  if (status < 500) return 'client';
  return 'server';
}

/** A short word for the status class, so colour is never the only signal. */
export function statusWord(status: number | null | undefined): string {
  switch (statusTone(status)) {
    case 'ok': return 'Success';
    case 'redirect': return 'Redirect';
    case 'client': return 'Client error';
    case 'server': return 'Server error';
    default: return 'No response';
  }
}

const API_VAR_COLLATOR = getCollator();

/** Collections as "Parent / Child" paths in tree order (for pickers). */
export function collectionPaths(collections: ApiCollection[]): { id: string; path: string; depth: number }[] {
  const byParent = new Map<string | null, ApiCollection[]>();
  for (let i = 0; i < collections.length; i++) {
    const c = collections[i];
    const key = c.parent_id ?? null;
    const list = byParent.get(key);
    if (list) list.push(c);
    else byParent.set(key, [c]);
  }
  const out: { id: string; path: string; depth: number }[] = [];
  const walk = (parent: string | null, prefix: string, depth: number): void => {
    const kids = byParent.get(parent);
    if (!kids) return;
    kids.sort((a, b) => a.position - b.position || API_VAR_COLLATOR.compare(a.name, b.name));
    for (let i = 0; i < kids.length; i++) {
      const c = kids[i];
      const path = prefix ? `${prefix} / ${c.name}` : c.name;
      out.push({ id: c.id, path, depth });
      walk(c.id, path, depth + 1);
    }
  };
  walk(null, '', 0);
  return out;
}

/** Host + path of a URL for list rows; falls back to the raw text. */
export function splitUrl(url: string): { host: string; path: string } {
  try {
    const u = new URL(url);
    return { host: u.host, path: `${u.pathname}${u.search}` || '/' };
  } catch {
    return { host: '', path: url };
  }
}

export interface ResponseCookie {
  name: string;
  value: string;
  attributes: string;
}

/** Parse the response's `Set-Cookie` headers. */
export function parseSetCookies(headers: ApiKeyVal[]): ResponseCookie[] {
  return headers
    .filter((h) => h.key.toLowerCase() === 'set-cookie')
    .map((h) => {
      const [pair, ...attrs] = h.value.split(';');
      const eq = pair.indexOf('=');
      return {
        name: (eq < 0 ? pair : pair.slice(0, eq)).trim(),
        value: eq < 0 ? '' : pair.slice(eq + 1).trim(),
        attributes: attrs.map((a) => a.trim()).filter(Boolean).join('; '),
      };
    });
}

/** Substitute the `{{vars}}` that have a known value (session, then the
 *  environment), up to three passes like the daemon (a value may itself hold
 *  a `{{var}}`). Built-ins, secrets and missing names stay as `{{name}}`. */
export function fillKnownVars(s: string, runtime: Record<string, string>, env: VarEnv | null): string {
  let cur = s;
  for (let pass = 0; pass < 3 && cur.includes('{{'); pass++) {
    const next = cur.replace(VAR_RE, (whole, name: string) => {
      const r = resolveVarForSend(name, runtime, env);
      return r.value !== undefined ? r.value : whole;
    });
    if (next === cur) break;
    cur = next;
  }
  return cur;
}

/** Fallback for mixed good and bad escapes. Consume one Unicode scalar at a
 * time so a damaged byte can't swallow an adjacent multibyte sequence. */
function decodeSegment(text: string, onBad?: (offset: number) => void): string {
  const input = text.replace(/\+/g, ' ');
  if (!input.includes('%')) return input;
  try { return decodeURIComponent(input); } catch { /* isolate the bad bytes */ }
  let result = '';
  for (let i = 0; i < input.length;) {
    if (input[i] === '%') {
      const byte = Number.parseInt(input.slice(i + 1, i + 3), 16);
      const width = byte >= 240 ? 4 : byte >= 224 ? 3 : byte >= 192 ? 2 : 1;
      try {
        result += decodeURIComponent(input.slice(i, i + width * 3));
        i += width * 3;
        continue;
      } catch { onBad?.(i); }
    }
    result += input[i++];
  }
  return result;
}

export function decodeDisplayPart(s: string, onBad?: (offset: number) => void): string {
  let offset = 0;
  return splitVars(s).map(seg => {
    const decoded = seg.isVar ? seg.text : decodeSegment(seg.text, i => onBad?.(offset + i));
    offset += seg.text.length;
    return decoded;
  }).join('');
}

/** One query component, form-encoded the way the daemon sends it (reqwest →
 *  application/x-www-form-urlencoded: space → `+`, only `*-._` and
 *  alphanumerics stay bare). A `{{var}}` left unresolved stays readable. */
function encodeQueryPart(s: string): string {
  return splitVars(s)
    .map((seg) => (seg.isVar ? seg.text : new URLSearchParams([['', seg.text]]).toString().slice(1)))
    .join('');
}

/** How a credential value reads in the URL preview: never the value itself. */
export const MASKED_VALUE = '••••';

/** The URL the request is sent to: `url` plus the ENABLED, named query rows
 *  appended (after any `?…` already in the URL, before a `#fragment`), each
 *  key/value encoded, then — like the daemon's `apply_auth` — an API key sent
 *  "in query" as `name=••••` (its value is masked whatever it is: the preview
 *  is copyable and must never carry a credential). Variables with a known
 *  value are filled in when `runtime`/`env` are given; the rest show as
 *  `{{name}}`. */
export function fullRequestUrl(
  url: string,
  query: ApiKeyVal[],
  runtime: Record<string, string> = {},
  env: VarEnv | null = null,
  auth: ApiAuth | null = null,
): string {
  const base = fillKnownVars(url.trim(), runtime, env);
  const component = (row: ApiKeyVal, part: 'key' | 'value') => {
    const raw = row.query_format?.[part];
    if (typeof raw === 'string' && !/[&#\s]/.test(raw) && (part !== 'key' || !raw.includes('=')) &&
        !row[part].includes('{{') && decodeDisplayPart(raw) === row[part]) return raw;
    return encodeQueryPart(fillKnownVars(row[part], runtime, env));
  };
  const pairs = query
    .filter(r => r.enabled !== false && (r.key.trim() || r.query_format))
    .map(r => component(r, 'key') + (r.query_format?.bare && !r.value ? '' : '=' + component(r, 'value')));
  if (auth?.type === 'api_key' && auth.in === 'query' && auth.key.trim() !== '') {
    pairs.push(`${encodeQueryPart(fillKnownVars(auth.key, runtime, env))}=${MASKED_VALUE}`);
  }
  if (pairs.length === 0) return base;
  const hash = base.indexOf('#');
  const head = hash < 0 ? base : base.slice(0, hash);
  const frag = hash < 0 ? '' : base.slice(hash);
  const q = head.indexOf('?');
  const sep = q < 0 ? '?' : head.endsWith('?') || head.endsWith('&') ? '' : '&';
  return `${head}${sep}${pairs.join('&')}${frag}`;
}
