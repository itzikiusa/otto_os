// Pure bidirectional URL <-> query-params helpers for the API request builder.
//
// `draft.url` holds the base URL (no duplicated query string) while `draft.query`
// holds the structured rows (enabled and disabled). The URL input bar ALWAYS
// displays `composeDisplayUrl(draft.url, draft.query)` so query parameters are
// never hidden from the address bar, and editing/pasting `?a=1&b=2` in the URL
// bar immediately syncs `draft.url` and `draft.query` via `syncUrlToParams`
// without losing disabled rows or encoding `{{var}}` templates.

import type { ApiKeyVal } from '../../lib/api/types';

/** Characters that would break query parsing or whitespace display if left raw.
 *  Common readable punctuation like `:`, `,`, `/`, `@` stays unencoded in the
 *  address bar; `{{var}}` tokens are preserved verbatim. */
const UNSAFE_QUERY_CHARS = /[\s%&=+#?]/g;
const VAR_RE = /\{\{\s*([^{}]+?)\s*\}\}/g;

function splitTemplate(s: string): { text: string; isVar: boolean }[] {
  const out: { text: string; isVar: boolean }[] = [];
  let last = 0;
  for (const m of s.matchAll(VAR_RE)) {
    const i = m.index ?? 0;
    if (i > last) out.push({ text: s.slice(last, i), isVar: false });
    out.push({ text: m[0], isVar: true });
    last = i + m[0].length;
  }
  if (last < s.length) out.push({ text: s.slice(last), isVar: false });
  return out;
}

function encodeSegment(text: string): string {
  return text.replace(UNSAFE_QUERY_CHARS, (ch) => encodeURIComponent(ch));
}

/** Encode one query key/value for display in the URL bar, keeping `{{var}}`
 *  templates readable (never `%7B%7Bvar%7D%7D`). */
export function encodeDisplayPart(s: string): string {
  if (!s) return '';
  return splitTemplate(s)
    .map((seg) => (seg.isVar ? seg.text : encodeSegment(seg.text)))
    .join('');
}

function safeDecodeSegment(text: string): string {
  // Replace `+` with space (form-encoded query strings pasted from browsers or
  // curl), then decode valid `%XX` sequences while leaving malformed `%` intact.
  const plusAsSpace = text.replace(/\+/g, ' ');
  if (!plusAsSpace.includes('%')) return plusAsSpace;
  try {
    return decodeURIComponent(plusAsSpace);
  } catch {
    return plusAsSpace.replace(/%[0-9A-Fa-f]{2}/g, (seq) => {
      try {
        return decodeURIComponent(seq);
      } catch {
        return seq;
      }
    });
  }
}

/** Decode one query key/value parsed from the URL bar, leaving `{{var}}`
 *  templates untouched. */
export function decodeDisplayPart(s: string): string {
  if (!s) return '';
  return splitTemplate(s)
    .map((seg) => (seg.isVar ? seg.text : safeDecodeSegment(seg.text)))
    .join('');
}

/** Compose the full display URL shown in the URL input bar: `baseUrl` plus all
 *  enabled, non-empty `queryRows` as `?k=v&...` (before any `#fragment`),
 *  preserving `{{var}}` templates unencoded. */
export function composeDisplayUrl(baseUrl: string, queryRows: readonly ApiKeyVal[]): string {
  const pairs = queryRows
    .filter((r) => r.enabled !== false && r.key.trim() !== '')
    .map((r) => `${encodeDisplayPart(r.key)}=${encodeDisplayPart(r.value)}`);
  if (pairs.length === 0) return baseUrl;

  const hashIdx = baseUrl.indexOf('#');
  const head = hashIdx < 0 ? baseUrl : baseUrl.slice(0, hashIdx);
  const frag = hashIdx < 0 ? '' : baseUrl.slice(hashIdx);
  const qIdx = head.indexOf('?');
  const sep = qIdx < 0 ? '?' : head.endsWith('?') || head.endsWith('&') ? '' : '&';
  return `${head}${sep}${pairs.join('&')}${frag}`;
}

export interface SyncedUrlParams {
  baseUrl: string;
  query: ApiKeyVal[];
}

/** Split a typed/pasted `rawUrl` into its base URL (keeping any `#fragment`)
 *  and query rows, updating enabled rows in `existingRows` in-place while
 *  preserving every disabled row (`enabled === false`) in its original order. */
export function syncUrlToParams(rawUrl: string, existingRows: readonly ApiKeyVal[]): SyncedUrlParams {
  const hashIdx = rawUrl.indexOf('#');
  const beforeHash = hashIdx < 0 ? rawUrl : rawUrl.slice(0, hashIdx);
  const frag = hashIdx < 0 ? '' : rawUrl.slice(hashIdx);
  const qIdx = beforeHash.indexOf('?');

  const baseUrl = (qIdx < 0 ? beforeHash : beforeHash.slice(0, qIdx)) + frag;
  const parsed: { key: string; value: string }[] = [];

  if (qIdx >= 0) {
    const qs = beforeHash.slice(qIdx + 1);
    for (const part of qs.split('&')) {
      if (part === '') continue;
      const eq = part.indexOf('=');
      const rawKey = eq < 0 ? part : part.slice(0, eq);
      const rawVal = eq < 0 ? '' : part.slice(eq + 1);
      const key = decodeDisplayPart(rawKey);
      if (key.trim() === '') continue;
      parsed.push({ key, value: decodeDisplayPart(rawVal) });
    }
  }

  // Update enabled slots in-place; preserve disabled rows untouched.
  const query: ApiKeyVal[] = [];
  let idx = 0;
  for (const row of existingRows) {
    if (row.enabled === false) {
      query.push(row);
    } else if (idx < parsed.length) {
      const next = parsed[idx++];
      query.push({ key: next.key, value: next.value, enabled: true });
    }
  }
  while (idx < parsed.length) {
    const next = parsed[idx++];
    query.push({ key: next.key, value: next.value, enabled: true });
  }

  return { baseUrl, query };
}
