// Reading a non-note file for the viewer, for the first time or again behind what is shown.
import { authedResponse } from '../../lib/api/client';

/** Text files bigger than this lose the rich views (pretty JSON, OpenAPI,
 * syntax highlight) and render in the virtualized plain-text viewer instead. */
export const RICH_TEXT_MAX = 2_000_000;
/** Absolute ceiling for loading a text file into the webview at all (10 MB). */
const MAX_TEXT_FILE = 10_000_000;
const BLOB_RE = /\.(png|jpe?g|gif|webp|svg|avif|bmp|ico|pdf)$/i;

export interface VaultFileRead { etag: string | null; text: string | null; blobUrl: string | null; size: number; error: string }

const tooLarge = (size: number): string => `File is too large to display (${(size / 1024 / 1024).toFixed(1)} MB)`;

/** What the store shows of the open file. */
export interface VaultFileView {
  fileText: string | null; fileBlobUrl: string | null; fileSize: number; fileError: string; fileEtag: string | null;
  /** A newer version waiting for the reader. */
  fileUpdate: VaultFileRead | null;
}

/** Shown in a frame: new content reloads it, and the reader's place (and a page's state) is gone. */
const FRAMED_RE = /\.(html?|pdf)$/i;

export function showFileRead(v: VaultFileView, read: VaultFileRead): void {
  if (v.fileUpdate !== read) dropFileUpdate(v);
  if (v.fileBlobUrl) URL.revokeObjectURL(v.fileBlobUrl);
  v.fileUpdate = null;
  v.fileText = read.text; v.fileBlobUrl = read.blobUrl; v.fileSize = read.size; v.fileError = read.error; v.fileEtag = read.etag;
}

export function dropFileUpdate(v: VaultFileView): void {
  if (v.fileUpdate?.blobUrl) URL.revokeObjectURL(v.fileUpdate.blobUrl);
  v.fileUpdate = null;
}

/** The first read is shown; a later one of a framed file waits until the reader asks for it. */
export function takeFileRead(v: VaultFileView, path: string, read: VaultFileRead): void {
  if (!FRAMED_RE.test(path) || (v.fileText === null && v.fileBlobUrl === null)) return showFileRead(v, read);
  dropFileUpdate(v);
  if (read.etag === null || read.etag !== v.fileEtag) v.fileUpdate = read;
  else if (read.blobUrl) URL.revokeObjectURL(read.blobUrl); // changed back
}

/** The whole file, `'same'` when it still is what `known` names, or null when `current()`
 *  says another read took over. The caller owns (and revokes) `blobUrl`. */
export async function readVaultFile(asset: string, path: string, known: string | null, current: () => boolean): Promise<VaultFileRead | 'same' | null> {
  const resp = await authedResponse(asset);
  const etag = resp.headers.get('etag');
  const same = etag !== null && etag === known;
  if (same || !current()) { void resp.body?.cancel(); return current() ? 'same' : null; }
  const read: VaultFileRead = { etag, text: null, blobUrl: null, size: 0, error: '' };
  if (BLOB_RE.test(path)) {
    const blob = await resp.blob();
    return current() ? { ...read, blobUrl: URL.createObjectURL(blob) } : null;
  }
  const declared = Number(resp.headers.get('content-length') ?? 0);
  if (Number.isFinite(declared) && declared > MAX_TEXT_FILE) {
    void resp.body?.cancel();
    return { ...read, size: declared, error: tooLarge(declared) };
  }
  const text = await resp.text();
  if (!current()) return null;
  return text.length > MAX_TEXT_FILE ? { ...read, size: text.length, error: tooLarge(text.length) } : { ...read, text, size: text.length };
}
