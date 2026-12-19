// Only bundled desktop documents can ask AppKit to save a file. Load
// the native transfer protocol on the first export, including an empty file.
import { invoke } from '#desktop/core';

const CHUNK_BYTES = 256 * 1024;

type Request =
  | { kind: 'choose'; name: string; size: number }
  | { kind: 'chunk'; ticket: string; offset: number; data: string }
  | { kind: 'abort'; ticket: string };

function encode(bytes: Uint8Array): string {
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x4000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x4000));
  }
  return btoa(binary);
}

export async function saveDesktopExport(source: Blob | string, name: string, signal?: AbortSignal): Promise<boolean> {
  if (typeof source === 'string' && !source.startsWith('blob:')) {
    throw new Error('Choose a file that is open in Otto.');
  }
  let blob: Blob;
  if (typeof source === 'string') {
    const response = await fetch(source, { signal });
    if (!response.ok) throw new Error('Reopen the file and try again.');
    blob = await response.blob();
  } else {
    blob = source;
  }
  if (signal?.aborted) return false;
  const send = <T>(request: Request): Promise<T> => invoke<T>('save_export', { request });
  const ticket = await send<string | null>({ kind: 'choose', name, size: blob.size });
  if (ticket === null) return false; // The person dismissed Save.
  let finished = false;
  try {
    let offset = 0;
    // Also confirm an empty file with one zero-length chunk.
    do {
      if (signal?.aborted) return false;
      const part = blob.slice(offset, offset + CHUNK_BYTES);
      const bytes = new Uint8Array(await part.arrayBuffer());
      if (signal?.aborted) return false;
      const complete = await send<boolean>({ kind: 'chunk', ticket, offset, data: encode(bytes) });
      offset += bytes.length;
      if (complete !== (offset === blob.size)) throw new Error('The export ended early. Try again.');
    } while (offset < blob.size);
    finished = true;
    return true;
  } finally {
    if (!finished) await send({ kind: 'abort', ticket }).catch(() => {});
  }
}
