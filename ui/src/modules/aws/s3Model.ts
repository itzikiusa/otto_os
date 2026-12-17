// Pure S3 object-index memoization and capped webview download helpers.

import { ApiError, getToken, laneFetch } from '../../lib/api/client';
import type { Problem, S3Object } from '../../lib/api/types';

export type S3Row =
  | { kind: 'folder'; name: string; lower: string; key: string }
  | { kind: 'file'; name: string; lower: string; key: string; obj: S3Object };

export interface S3BaseIndex {
  rows: S3Row[];
  keys: ReadonlySet<string>;
}

/** Max size buffered into an in-webview JS Blob (100 MiB). Larger objects use
 *  daemon download-to-folder or direct presigned download so WKWebView memory
 *  never buffers up to 2 GiB. */
export const BLOB_DOWNLOAD_CAP = 100 * 1024 * 1024;

export function s3Leaf(key: string): string {
  const trimmed = key.endsWith('/') ? key.slice(0, -1) : key;
  return trimmed.slice(trimmed.lastIndexOf('/') + 1) || key;
}

/** Build the deduplicated row array + key index ONCE per loaded page set.
 *  Never depends on the live filter text, so keystrokes don't re-index 100k rows. */
export function buildS3BaseIndex(
  prefixes: readonly string[],
  objects: readonly S3Object[],
  currentPrefix: string,
): S3BaseIndex {
  const keys = new Set<string>();
  const rows: S3Row[] = [];
  for (const p of prefixes) {
    if (keys.has(p)) continue;
    keys.add(p);
    const name = s3Leaf(p);
    rows.push({ kind: 'folder', name, lower: name.toLowerCase(), key: p });
  }
  for (const o of objects) {
    if (o.key === currentPrefix || keys.has(o.key)) continue;
    keys.add(o.key);
    const name = s3Leaf(o.key);
    rows.push({ kind: 'file', name, lower: name.toLowerCase(), key: o.key, obj: o });
  }
  return { rows, keys };
}

/** Merge active server prefix-search results against a stable base index
 *  without rebuilding the base `Set` or remapping base rows. */
export function mergeS3SearchRows(
  base: S3BaseIndex,
  searchPrefixes: readonly string[],
  searchObjects: readonly S3Object[],
  currentPrefix: string,
): S3Row[] {
  if (searchPrefixes.length === 0 && searchObjects.length === 0) return base.rows;
  const extraFolders: S3Row[] = [];
  const extraFiles: S3Row[] = [];
  const seenExtra = new Set<string>();
  for (const p of searchPrefixes) {
    if (base.keys.has(p) || seenExtra.has(p)) continue;
    seenExtra.add(p);
    const name = s3Leaf(p);
    extraFolders.push({ kind: 'folder', name, lower: name.toLowerCase(), key: p });
  }
  for (const o of searchObjects) {
    if (o.key === currentPrefix || base.keys.has(o.key) || seenExtra.has(o.key)) continue;
    seenExtra.add(o.key);
    const name = s3Leaf(o.key);
    extraFiles.push({ kind: 'file', name, lower: name.toLowerCase(), key: o.key, obj: o });
  }
  if (extraFolders.length === 0 && extraFiles.length === 0) return base.rows;
  return base.rows.concat(extraFolders, extraFiles);
}

/** Stream an S3 download into a JS Blob with a strict client-side byte cap so a
 *  missing or stale size metadata never buffers hundreds of MiB in the webview. */
export async function downloadS3BlobCapped(
  path: string,
  maxBytes: number,
  onProgress?: (received: number, total: number | null) => void,
  signal?: AbortSignal,
): Promise<{ blob: Blob; filename: string | null; contentType: string }> {
  const token = getToken();
  const headers: Record<string, string> = token ? { Authorization: `Bearer ${token}` } : {};
  const sep = path.includes('?') ? '&' : '?';
  const cappedPath = `${path}${sep}max_bytes=${encodeURIComponent(String(maxBytes))}`;
  const resp = await laneFetch('long', cappedPath, { headers, signal });
  if (!resp.ok) {
    let problem: Problem = { code: 'internal', message: resp.statusText };
    try {
      problem = await resp.json();
    } catch {
      // non-JSON error body
    }
    throw new ApiError(resp.status, problem);
  }
  const contentType = resp.headers.get('content-type') ?? 'application/octet-stream';
  const lenHeader = resp.headers.get('content-length');
  const total = lenHeader ? Number(lenHeader) : null;
  if (total !== null && Number.isFinite(total) && total > maxBytes) {
    await resp.body?.cancel().catch(() => {});
    throw new Error(`Object exceeds the ${Math.round(maxBytes / 1_048_576)} MB in-browser download cap.`);
  }
  const disp = resp.headers.get('content-disposition') ?? '';
  // The daemon quotes the literal key leaf. Percent decoding applies only
  // to an RFC 5987 extended value, never to the ordinary filename parameter.
  const extended = /(?:^|;)\s*filename\*=UTF-8''([^;]+)/i.exec(disp);
  const plain = /(?:^|;)\s*filename=(?:"([^"]*)"|([^;]+))/i.exec(disp);
  let filename = plain?.[1] ?? plain?.[2]?.trim() ?? null;
  if (extended) {
    try { filename = decodeURIComponent(extended[1].trim()); } catch { /* keep the literal fallback */ }
  }
  if (!resp.body) {
    const blob = await resp.blob();
    if (blob.size > maxBytes) {
      throw new Error(`Object exceeds the ${Math.round(maxBytes / 1_048_576)} MB in-browser download cap.`);
    }
    onProgress?.(blob.size, blob.size);
    return { blob, filename, contentType };
  }
  const reader = resp.body.getReader();
  const chunks: BlobPart[] = [];
  let received = 0;
  let finished = false;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) { finished = true; break; }
      received += value.byteLength;
      if (received > maxBytes) {
        throw new Error(`Object exceeded the ${Math.round(maxBytes / 1_048_576)} MB in-browser download cap.`);
      }
      chunks.push(value);
      onProgress?.(received, total);
    }
  } finally {
    if (!finished) await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
  return { blob: new Blob(chunks, { type: contentType }), filename, contentType };
}

/** The daemon caps previews in bytes, possibly inside a field. Never count
 *  that final fragment or a newline inside a quoted field as a record. */
export function s3CsvPreview(text: string, sep: ',' | '\t', truncated: boolean, limit = 200) {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = '';
  let quoted = false;
  let started = false;
  let clipped = false;
  function completeRecord() {
    // Stop retaining records at the display limit, but scan the rest of the
    // bounded preview for a truncated final field.
    if (rows.length <= limit) rows.push([...row, field]);
    else clipped = true;
  }
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c !== '"') field += c;
      else if (text[i + 1] === '"') { field += '"'; i++; }
      else quoted = false;
    } else if (c === '\n' || c === '\r') {
      if (!started) continue;
      completeRecord();
      field = '';
      row = [];
      started = false;
      continue;
    } else if (c === sep) {
      row.push(field);
      field = '';
    } else if (c === '"' && field === '') quoted = true;
    else field += c;
    started = true;
  }
  const partial = started && (truncated || quoted);
  if (started && !partial) completeRecord();
  return { rows, clipped, partial };
}
