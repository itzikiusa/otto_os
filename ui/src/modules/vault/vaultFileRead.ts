// Reading a non-note file for the viewer, for the first time or again behind what is shown.
import { authedResponse } from '../../lib/api/client';

const MAX_TEXT_FILE = 10_000_000;
const BLOB_RE = /\.(png|jpe?g|gif|webp|svg|avif|bmp|ico|pdf)$/i;

export interface VaultFileRead { etag: string | null; text: string | null; blobUrl: string | null; size: number; error: string }

const tooLarge = (size: number): string => `File is too large to display (${(size / 1024 / 1024).toFixed(1)} MB)`;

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
