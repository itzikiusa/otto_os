/**
 * Bounded, lifecycle-safe Blob URL manager for the Clipboard History panel.
 *
 * - Deduplicates in-flight reads per key so rapid selection changes never
 *   start duplicate IPC transfers or overwrite an unrevoked Blob URL.
 * - Guards publication against a monotonic epoch (for full clear/dispose) and
 *   a full-image epoch (for hiding the panel) so late responses never leak URLs.
 * - Enforces a byte budget on cached full-size preview images (`f:<id>`) while
 *   keeping the currently selected preview pinned.
 * - Caps concurrent background thumbnail/icon reads.
 */

export const MAX_FULL_PREVIEW_BYTES = 24 * 1024 * 1024;
export const MAX_FULL_PREVIEW_COUNT = 6;
const MAX_CONCURRENT_LOADS = 4;

interface FullEntry {
  key: string;
  bytes: number;
}

export interface BlobMap {
  has(key: string): boolean;
  get(key: string): string | undefined;
  set(key: string, value: string): unknown;
  delete(key: string): boolean;
  entries(): IterableIterator<[string, string]>;
  values(): IterableIterator<string>;
  clear(): void;
}

export function createClipBlobStore(
  urls: BlobMap,
  opts: {
    createUrl?: (buf: ArrayBuffer) => string;
    revokeUrl?: (url: string) => void;
    maxFullBytes?: number;
    maxFullCount?: number;
  } = {},
) {
  const createUrl = opts.createUrl ?? ((buf: ArrayBuffer) => URL.createObjectURL(new Blob([buf], { type: 'image/png' })));
  const revokeUrl = opts.revokeUrl ?? ((url: string) => URL.revokeObjectURL(url));
  const maxFullBytes = opts.maxFullBytes ?? MAX_FULL_PREVIEW_BYTES;
  const maxFullCount = opts.maxFullCount ?? MAX_FULL_PREVIEW_COUNT;

  const inflight = new Map<string, Promise<void>>();
  const fullLru: FullEntry[] = [];
  let fullBytesTotal = 0;
  let globalEpoch = 0;
  let fullEpoch = 0;
  let activePinnedKey: string | null = null;
  let disposed = false;

  let activeLoads = 0;
  const queue: Array<() => void> = [];

  function withConcurrency(task: () => Promise<void>): Promise<void> {
    if (activeLoads < MAX_CONCURRENT_LOADS) {
      activeLoads++;
      return task().finally(() => {
        activeLoads--;
        const next = queue.shift();
        if (next) next();
      });
    }
    return new Promise<void>((resolve, reject) => {
      queue.push(() => {
        activeLoads++;
        task()
          .then(resolve, reject)
          .finally(() => {
            activeLoads--;
            const next = queue.shift();
            if (next) next();
          });
      });
    });
  }

  function removeFullRecord(key: string): void {
    const idx = fullLru.findIndex((x) => x.key === key);
    if (idx >= 0) {
      fullBytesTotal -= fullLru[idx].bytes;
      fullLru.splice(idx, 1);
    }
  }

  function touchFullRecord(key: string, bytes: number): void {
    removeFullRecord(key);
    fullLru.push({ key, bytes });
    fullBytesTotal += bytes;
  }

  function evictFullOverBudget(): void {
    while (
      fullLru.length > 1 &&
      (fullBytesTotal > maxFullBytes || fullLru.length > maxFullCount)
    ) {
      const idx = fullLru.findIndex((x) => x.key !== activePinnedKey);
      if (idx < 0) break;
      const [victim] = fullLru.splice(idx, 1);
      fullBytesTotal -= victim.bytes;
      const old = urls.get(victim.key);
      if (old) {
        urls.delete(victim.key);
        revokeUrl(old);
      }
    }
  }

  function setActiveFullKey(key: string | null): void {
    activePinnedKey = key;
    if (key) {
      const idx = fullLru.findIndex((x) => x.key === key);
      if (idx >= 0) {
        const [item] = fullLru.splice(idx, 1);
        fullLru.push(item);
      }
    }
  }

  function publish(key: string, buf: ArrayBuffer, isFull: boolean, myGlobalEpoch: number, myFullEpoch: number): void {
    if (disposed || myGlobalEpoch !== globalEpoch) return;
    if (isFull && myFullEpoch !== fullEpoch) return;

    const existing = urls.get(key);
    if (existing) {
      revokeUrl(existing);
    }
    const url = createUrl(buf);
    urls.set(key, url);
    if (isFull) {
      touchFullRecord(key, buf.byteLength);
      evictFullOverBudget();
    }
  }

  function load(
    key: string,
    fetcher: () => Promise<ArrayBuffer>,
    optsLoad: { isFull?: boolean; priority?: boolean } = {},
  ): Promise<void> {
    if (disposed || urls.has(key)) {
      if (optsLoad.isFull && urls.has(key)) setActiveFullKey(key);
      return Promise.resolve();
    }
    const existingInflight = inflight.get(key);
    if (existingInflight) return existingInflight;

    const isFull = optsLoad.isFull === true;
    const myGlobalEpoch = globalEpoch;
    const myFullEpoch = fullEpoch;

    const run = () =>
      fetcher().then((buf) => {
        publish(key, buf, isFull, myGlobalEpoch, myFullEpoch);
      });

    const p = (optsLoad.priority ? run() : withConcurrency(run)).finally(() => {
      if (inflight.get(key) === p) inflight.delete(key);
    });
    inflight.set(key, p);
    return p;
  }

  function pruneStale(keepKeys: Set<string>): void {
    for (const [k, u] of [...urls.entries()]) {
      if (!keepKeys.has(k)) {
        revokeUrl(u);
        urls.delete(k);
        removeFullRecord(k);
      }
    }
  }

  function releaseFullPreviews(): void {
    fullEpoch++;
    activePinnedKey = null;
    for (const entry of [...fullLru]) {
      const u = urls.get(entry.key);
      if (u) {
        revokeUrl(u);
        urls.delete(entry.key);
      }
    }
    fullLru.length = 0;
    fullBytesTotal = 0;
  }

  function clearAll(): void {
    globalEpoch++;
    fullEpoch++;
    activePinnedKey = null;
    inflight.clear();
    queue.length = 0;
    for (const u of urls.values()) revokeUrl(u);
    urls.clear();
    fullLru.length = 0;
    fullBytesTotal = 0;
  }

  function dispose(): void {
    disposed = true;
    clearAll();
  }

  return {
    load,
    setActiveFullKey,
    pruneStale,
    releaseFullPreviews,
    clearAll,
    dispose,
    stats: () => ({ fullBytesTotal, fullCount: fullLru.length, inflightCount: inflight.size }),
  };
}
