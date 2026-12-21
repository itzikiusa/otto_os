import { safeJsonParse } from '../../lib/safeJson.ts';

const LIMIT = 256 * 1024 * 1024;
const MAX_PART = 8 * 1024 * 1024;
const MIN_PART = 1024 * 1024;

interface Part { hash: string; size: number }
interface Manifest {
  otto_parts: 1;
  parts: Part[];
  digest: string;
  base?: string;
}
export interface VerifiedArchive {
  blob: Blob;
  manifest: Manifest;
}
type Progress = (count: number) => void;
type Save = (blob: Blob, name: string, signal: AbortSignal) => Promise<boolean>;

async function sha(blob: Blob): Promise<string> {
  if (!globalThis.crypto?.subtle) throw new Error('Open Otto on this Mac to verify archive parts.');
  const hash = await crypto.subtle.digest('SHA-256', await blob.arrayBuffer());
  return Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, '0')).join('');
}

function signature(parts: Part[]): Promise<string> {
  return sha(new Blob([parts.map(p => p.hash + '/' + p.size).join('\n')]));
}

// Content-defined boundaries allow unchanged regions to match the prior
// export even if an earlier table grew. Never buffer more than one part.
export async function saveParts(stream: ReadableStream<Uint8Array>, save: Save, signal: AbortSignal,
  progress: Progress, base?: VerifiedArchive) {
  const reader = stream.getReader();
  const parts: Part[] = [];
  const prior = new Set(base?.manifest.parts.map(p => p.hash));
  const sent = new Set<string>();
  const buffer = new Uint8Array(MAX_PART);
  let used = 0, total = 0, rolling = 0, reused = 0, last = 0;
  const flush = async () => {
    if (!used) return;
    const blob = new Blob([buffer.subarray(0, used)], { type: 'application/octet-stream' });
    const hash = await sha(blob);
    signal.throwIfAborted();
    if (prior.has(hash)) reused += used;
    else if (!sent.has(hash)) {
      if (!await save(blob, hash + '.ottopart', signal)) throw new Error('Part save canceled. No manifest was published.');
      sent.add(hash);
    }
    parts.push({ hash, size: used });
    used = rolling = 0;
    progress(parts.length);
  };
  try {
    for (;;) {
      signal.throwIfAborted();
      const { done, value } = await reader.read();
      if (done) break;
      if ((total += value.length) > LIMIT) throw new Error('Archive exceeds 256 MiB.');
      if (value.length) last = value[value.length - 1];
      for (const byte of value) {
        buffer[used++] = byte;
        rolling = (rolling << 1) + Math.imul(byte + 1, 0x9e3779b1) | 0;
        if (used >= MAX_PART || (used >= MIN_PART && !(rolling & 0x3fffff))) await flush();
      }
    }
    if (!total || last !== 125) throw new Error('Incomplete archive. No manifest was published.');
    await flush();
    const manifest: Manifest = { otto_parts: 1, parts, digest: await signature(parts), base: base?.manifest.digest };
    signal.throwIfAborted();
    const name = 'otto-' + manifest.digest.slice(0, 12) + '.manifest.json';
    if (!await save(new Blob([JSON.stringify(manifest)], { type: 'application/json' }), name, signal)) {
      throw new Error('Saving the manifest was canceled.');
    }
    return { count: parts.length, reused, name };
  } finally {
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

// The archive stays local until the last part and ordered manifest pass.
// A base archive is only needed for blocks omitted by an incremental export.
export async function verifyParts(files: File[], signal: AbortSignal, progress: Progress,
  base?: VerifiedArchive): Promise<VerifiedArchive> {
  const manifests = files.filter(f => f.name.endsWith('.manifest.json'));
  if (manifests.length !== 1 || manifests[0].size > 128 * 1024) throw new Error('Choose one manifest and its parts together.');
  const manifest = safeJsonParse<Manifest | null>(await manifests[0].text(), null);
  if (!manifest || manifest.otto_parts !== 1 || !Array.isArray(manifest.parts)
    || !manifest.parts.length || manifest.parts.length > 256
    || !manifest.parts.every(p => p && typeof p.hash === 'string' && /^[a-f0-9]{64}$/.test(p.hash)
      && Number.isInteger(p.size) && p.size > 0 && p.size <= MAX_PART)
    || manifest.parts.reduce((n, p) => n + p.size, 0) > LIMIT
    || await signature(manifest.parts) !== manifest.digest) {
    throw new Error('Damaged or unsupported manifest. Select the original export.');
  }
  const available = new Map<string, Blob>(files.map(f => [f.name, f]));
  if (base && base.manifest.digest === manifest.base) {
    let offset = 0;
    for (const part of base.manifest.parts) {
      available.set(part.hash + '.ottopart', base.blob.slice(offset, offset + part.size));
      offset += part.size;
    }
  }
  const verified: Blob[] = [];
  for (const part of manifest.parts) {
    signal.throwIfAborted();
    const file = available.get(part.hash + '.ottopart');
    const label = 'Part ' + (verified.length + 1) + ' (' + part.hash.slice(0, 12) + '…)';
    if (!file) throw new Error(label + ' is missing. Include the original or verify the base snapshot first.');
    if (file.size !== part.size || await sha(file) !== part.hash) throw new Error(label + ' is damaged. Replace it and retry.');
    verified.push(file);
    progress(verified.length);
  }
  signal.throwIfAborted();
  return { manifest, blob: new Blob(verified, { type: 'application/json' }) };
}
