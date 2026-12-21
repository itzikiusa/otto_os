// Never append layers or an unredacted source to the PNG. Keep only local
// geometry for new snips, plus the previous flattened base for legacy edits.
// The server export must still match before we reapply anything to an image.
import type { Anno } from './annotations';

type Project = { fingerprint: string; layers: Anno[]; legacy?: Blob };
const store = 'layers';

async function access(key: string, write?: Project | null): Promise<Project | undefined> {
  if (!key) throw new Error('No account for local layers');
  const database = await new Promise<IDBDatabase>((resolve, reject) => {
    const req = indexedDB.open('otto-snip-projects', 1);
    req.onupgradeneeded = () => req.result.createObjectStore(store);
    req.onerror = req.onblocked = () => reject(new Error('Local storage unavailable'));
    req.onsuccess = () => resolve(req.result);
  });
  try {
    return await new Promise<Project | undefined>((resolve, reject) => {
      const tx = database.transaction(store, write === undefined ? 'readonly' : 'readwrite');
      const records = tx.objectStore(store);
      const read = write === undefined ? records.get(key) : null;
      if (write) records.put(write, key);
      if (write === null) records.delete(key);
      tx.oncomplete = () => resolve(read?.result);
      tx.onabort = () => reject(tx.error);
    });
  } finally { database.close(); }
}

export async function pngFingerprint(image: Blob): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', await image.arrayBuffer());
  return Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, '0')).join('');
}

export function layerCounters(layers: readonly Anno[]) {
  let nextId = 1, nextBadge = 1;
  for (const layer of layers) {
    nextId = Math.max(nextId, layer.id + 1);
    if (layer.tool === 'badge' && layer.n) nextBadge = Math.max(nextBadge, layer.n + 1);
  }
  return { nextId, nextBadge };
}

export type RestoreLayers = (layers: Anno[], counters: ReturnType<typeof layerCounters>, stale: () => boolean) => Promise<void>;

export class EditableLayers {
  private key: string;
  private legacy?: Blob;
  constructor(user: string | undefined, snip: string) {
    this.key = user ? JSON.stringify([user, snip]) : '';
  }

  async reopen(flat: Blob): Promise<{ layers: Anno[]; base?: Blob } | null> {
    const project = await access(this.key).catch(() => undefined);
    if (project && Array.isArray(project.layers) && project.fingerprint === await pngFingerprint(flat).catch(() => null)) {
      this.legacy = project.legacy;
      return { layers: project.layers, base: project.legacy };
    }
    this.legacy = flat;
    return null;
  }

  // The caller owns the flattened object URL. Return a replacement only
  // after the restored annotations and their correct base are both ready.
  async restoreImage(url: string, original: () => Promise<string>, restore: RestoreLayers, stale: () => boolean): Promise<string> {
    const flat = await fetch(url).then(response => response.blob());
    const found = await this.reopen(flat);
    if (!found || stale()) return url;
    const base = found.base ? URL.createObjectURL(found.base) : await original();
    try {
      await restore(found.layers, layerCounters(found.layers), stale);
      return base;
    } catch (error) {
      URL.revokeObjectURL(base);
      throw error;
    }
  }

  async save(flat: Blob, layers: Anno[]): Promise<void> {
    await access(this.key, { fingerprint: await pngFingerprint(flat), layers, legacy: this.legacy });
  }

  async remove(): Promise<void> { await access(this.key, null); }
}
