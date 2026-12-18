import { getNumberFormat } from '../intlCache.ts';
// Binary stays base64 in query results, keys and exports. Only opt-in blob
// columns can use this text projection, never arbitrary base64-looking strings.
import { textToBase64 } from '../b64.ts';
import { binaryCellBytes } from './binary-cells.ts';
import { safeJsonParseResult } from '../safeJson.ts';

export interface BlobColumn { binary?: boolean; type_hint?: string | null }
export interface BlobText { source: string; json: boolean }

export function textBlobColumn(col?: BlobColumn): boolean {
  return col?.binary === true && /^(?:(?:tiny|medium|long)?blob|bytea)$/i.test(col.type_hint?.trim() ?? '');
}

// A UTF-8 BOM is data. The decoder would otherwise eat it on the first edit.
// Reject invalid UTF-8, bare surrogates, NUL and binary control bytes.
const controls = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/u;
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
export function blobSource(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  if (value.endsWith('=') && !/(?:[AQgw]==|[AEIMQUYcgkosw048]=)$/.test(value)) return null;
  const bytes = binaryCellBytes(value);
  if (!bytes) return null;
  try {
    const source = decoder.decode(bytes);
    return controls.test(source) ? null : source;
  } catch { return null; }
}

export function blobBase64(source: string): string {
  return textToBase64(source);
}

function withoutBom(source: string): string {
  return source.startsWith('\ufeff') ? source.slice(1) : source;
}

/** Parse only to validate syntax, including scalar JSON. Never serialize
 * the parsed value: doing so rounds numbers and discards duplicate keys. */
export function validJson(source: string): boolean {
  return safeJsonParseResult(withoutBom(source)).ok;
}

// Preserve all original lexemes, including escapes, exponents and key order.
// Bound indentation/output for deep or very large documents. Source always
// remains available when a pretty view would amplify the size too much.
export function prettySource(source: string): string | null {
  const s = withoutBom(source);
  let out = '', indent = '', previous = '';
  const tokens = /"(?:[^"\\]|\\.)*"|[^"\s{}\[\],:]+|[{}\[\],:]/g;
  for (const [token] of s.matchAll(tokens)) {
    const opens = token === '{' || token === '[';
    const closes = token === '}' || token === ']';
    const followingOpen = previous === '{' || previous === '[';
    if (closes) indent = indent.slice(2);
    if (closes ? !followingOpen : followingOpen || previous === ',') out += '\n' + indent;
    out += token === ':' ? ': ' : token;
    if (opens) indent += '  ';
    if (out.length > 1024 * 1024 || indent.length > 128) return null;
    previous = token;
  }
  return out;
}

export function blobForViewer(col: BlobColumn | undefined, value: unknown): BlobText | null {
  if (!textBlobColumn(col)) return null;
  const source = blobSource(value);
  return source === null ? null : { source, json: validJson(source) };
}

export function gridValue(result: { columns: readonly BlobColumn[]; masked?: boolean } | null, ci: number, value: unknown): unknown {
  return !result?.masked && textBlobColumn(result?.columns[ci]) ? blobSource(value) ?? value : value;
}

/** Textarea values always use LF. Restore the corresponding source line
 * endings, using the original convention for any newly inserted lines. */
export function restoreBlobDraft(source: string, draft: string): string {
  if (!source.includes('\r')) return draft;
  const breaks = source.match(/\r\n?|\n/g)!;
  let i = 0;
  return draft.replace(/\r\n?|\n/g, () => breaks[i++] ?? breaks[0]);
}

const BLOB_ENCODER = new TextEncoder();
const BLOB_INT_FMT = getNumberFormat();

export function blobDraftError(draft: string, json: boolean, type?: string | null): string | null {
  if (controls.test(draft)) return 'Text must contain valid UTF-8 without binary controls.';
  if (json && !validJson(draft)) return 'Invalid JSON. Fix the value or choose Text to save plain text.';
  const limit = type?.toUpperCase() === 'TINYBLOB' ? 255 : type?.toUpperCase() === 'BLOB' ? 65535 : null;
  return limit && BLOB_ENCODER.encode(draft).length > limit
    ? `This column holds up to ${BLOB_INT_FMT.format(limit)} bytes. Shorten the value.` : null;
}
