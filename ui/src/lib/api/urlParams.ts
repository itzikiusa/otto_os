// Pure bidirectional URL <-> query-params helpers for the API request builder.
//
// `draft.url` holds the base URL (no duplicated query string) while `draft.query`
// holds the structured rows (enabled and disabled). The URL input bar ALWAYS
// displays `composeDisplayUrl(draft.url, draft.query)` so query parameters are
// never hidden from the address bar, and editing/pasting `?a=1&b=2` in the URL
// bar immediately syncs `draft.url` and `draft.query` via `syncUrlToParams`
// without losing disabled rows or encoding `{{var}}` templates.

import type { ApiKeyVal } from './types';
import { decodeDisplayPart, splitVars } from './apiVars.ts';
export { decodeDisplayPart };

/** Characters that would break query parsing or whitespace display if left raw.
 *  Common readable punctuation like `:`, `,`, `/`, `@` stays unencoded in the
 *  address bar; `{{var}}` tokens are preserved verbatim. */
const UNSAFE_QUERY_CHARS = /[\s%&=+#?]/g;

function encodeSegment(text: string): string {
  return text.replace(UNSAFE_QUERY_CHARS, (ch) => encodeURIComponent(ch));
}

/** Encode one query key/value for display in the URL bar, keeping `{{var}}`
 *  templates readable (never `%7B%7Bvar%7D%7D`). */
export function encodeDisplayPart(s: string): string {
  if (!s) return '';
  return splitVars(s)
    .map((seg) => (seg.isVar ? seg.text : encodeSegment(seg.text)))
    .join('');
}

export function queryWarnings(row: ApiKeyVal): string[] {
  const warnings: string[] = [];
  for (const part of ['key', 'value'] as const) {
    const raw = row.query_format?.[part];
    if (typeof raw !== 'string') continue;
    const at: number[] = [];
    if (decodeDisplayPart(raw, i => at.push(i + 1)) === row[part] && at.length) {
      warnings.push(`Invalid escape in ${part} at ${at.length > 1 ? 'characters' : 'character'} ${at.slice(0, 5).join(', ')}${at.length > 5 ? '…' : ''}. Original encoding kept.`);
    }
  }
  return warnings;
}

/** Editing the other column or enabling a disabled row must not rewrite its
 * spelling. Drop obsolete raw values immediately, including on secret edits. */
export function editQueryRow(row: ApiKeyVal, patch: Partial<ApiKeyVal>): ApiKeyVal {
  const next = { ...row, ...patch };
  if (!row.query_format) return next;
  const format = { ...row.query_format };
  if (next.key !== row.key) delete format.key;
  if (next.value !== row.value) {
    delete format.value;
    delete format.bare;
  }
  if (!Object.keys(format).length && next.key.trim()) delete next.query_format;
  else next.query_format = format;
  return next;
}

function displayPart(row: ApiKeyVal, part: 'key' | 'value'): string {
  const raw = row.query_format?.[part];
  return typeof raw === 'string' && !/[&#]/.test(raw) && (part !== 'key' || !raw.includes('=')) &&
    decodeDisplayPart(raw) === row[part] ? raw : encodeDisplayPart(row[part]);
}

/** Compose the full display URL shown in the URL input bar: `baseUrl` plus all
 *  enabled, non-empty `queryRows` as `?k=v&...` (before any `#fragment`),
 *  preserving `{{var}}` templates unencoded. */
export function composeDisplayUrl(baseUrl: string, queryRows: readonly ApiKeyVal[]): string {
  const pairs = queryRows
    .filter(r => r.enabled !== false && (r.key.trim() || r.query_format))
    .map(r => displayPart(r, 'key') + (r.query_format?.bare && !r.value ? '' : '=' + displayPart(r, 'value')));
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
  const parsed: ApiKeyVal[] = [];

  if (qIdx >= 0) {
    const qs = beforeHash.slice(qIdx + 1);
    for (const part of qs.split('&')) {
      const eq = part.indexOf('=');
      const rawKey = eq < 0 ? part : part.slice(0, eq);
      const rawVal = eq < 0 ? '' : part.slice(eq + 1);
      const key = decodeDisplayPart(rawKey);
      const value = decodeDisplayPart(rawVal);
      const row: ApiKeyVal = { key, value, enabled: true };
      const format: NonNullable<ApiKeyVal['query_format']> = {};
      if (eq < 0) format.bare = true;
      // The renderer and form encoder have different canonical spellings.
      // Keep only components that either would change.
      const preserve = (s: string, raw: string) => raw !== encodeDisplayPart(s) ||
        (!s.includes('{{') && raw !== new URLSearchParams([['', s]]).toString().slice(1));
      if (preserve(key, rawKey)) format.key = rawKey;
      if (preserve(value, rawVal)) format.value = rawVal;
      if (!key.trim() || Object.keys(format).length) row.query_format = format;
      parsed.push(row);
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
      query.push(next);
    }
  }
  while (idx < parsed.length) {
    const next = parsed[idx++];
    query.push(next);
  }

  return { baseUrl, query };
}
