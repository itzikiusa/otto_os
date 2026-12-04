// Excalidraw images out of the autosave body (perf R2).
//
// The daemon stores a scene's pasted images ONCE in a content-addressed file
// store and keeps `otto-canvas-file:<sha256>` refs in the document. The editor
// reads the doc with refs (`GET /canvas/scenes/{id}?files=ref`), resolves each
// ref once through the immutable `GET /canvas/files/{sha}` (the webview's HTTP
// cache serves a reopened board), and autosaves refs back — so a board with a
// 3 MB screenshot autosaves a few KB instead of re-sending (and main-thread
// stringifying) the base64 every 700 ms. A file the server hasn't seen yet
// goes inline exactly once; its sha (sha256 of the data-URL text, the same
// digest the server uses) is learned after that save lands.
//
// The pure helpers here are unit-tested (ui/unit/canvasFiles.test.ts, via
// canvasFileRefs.ts + canvasFileCache.ts); the fetch/digest ones are thin wrappers.

import { authedText } from '../../lib/api/client';
import { FileCache } from './canvasFileCache';
import { markUnloaded, refSha, type ExFile } from './canvasFileRefs';

export { FILE_REF_PREFIX, refSha, filesForSave, sha256Hex } from './canvasFileRefs';

// One fetch per sha while a board uses it, bounded to 64 MB (LRU) and released
// when the last board using it unmounts (the HTTP cache covers a reopen).
const cache = new FileCache((sha) => authedText(`/canvas/files/${sha}`));

/** A file's data URL by sha for `owner` (authed; cached; a failure is not cached). */
export function fetchFile(sha: string, owner: unknown): Promise<string> {
  return cache.get(sha, owner);
}

/** A board unmounted: free the files no other open board uses. */
export function releaseFiles(owner: unknown): void {
  cache.release(owner);
}

export interface ResolveFilesOptions {
  /** Max concurrent image fetches (default 4). */
  concurrency?: number;
  /** Called incrementally as each small batch of resolved files arrives. */
  onBatch?: (files: ExFile[]) => void;
  /** Called with file IDs whose fetch failed. */
  onFailed?: (failedIds: string[]) => void;
}

const DEFAULT_CONCURRENCY = 4;

/**
 * Resolve a scene's `files` map for Excalidraw with bounded concurrency and
 * incremental batch callbacks so slow images never block earlier ones.
 * Failed fetches are remembered (`markUnloaded`) so saves preserve their ref,
 * and reported via `opts.onFailed` for user-triggered retry.
 */
export async function resolveFiles(
  files: Record<string, ExFile> | null | undefined,
  known: Map<string, string>,
  owner: unknown,
  skip: ReadonlySet<string> = new Set(),
  opts: ResolveFilesOptions = {},
): Promise<ExFile[]> {
  const entries = Object.entries(files ?? {}).filter(([id, f]) => {
    if (!f || typeof f !== 'object') return false;
    const sha = refSha(f.dataURL);
    if (sha) known.set(id, sha); // held server-side, even when we skip the fetch
    return !skip.has(id);
  });

  const concurrency = Math.max(1, opts.concurrency ?? DEFAULT_CONCURRENCY);
  const resolved: ExFile[] = [];
  const failedIds: string[] = [];

  // Process in bounded waves so each completed batch is registered incrementally.
  for (let i = 0; i < entries.length; i += concurrency) {
    const slice = entries.slice(i, i + concurrency);
    const wave = await Promise.all(
      slice.map(async ([id, f]) => {
        const sha = refSha(f.dataURL);
        if (!sha) return f;
        try {
          return { ...f, dataURL: await fetchFile(sha, owner) };
        } catch {
          markUnloaded(known, id, f);
          failedIds.push(id);
          return null;
        }
      }),
    );
    const batch = wave.filter((f): f is ExFile => f !== null);
    if (batch.length) {
      resolved.push(...batch);
      opts.onBatch?.(batch);
    }
  }
  opts.onFailed?.(failedIds);
  return resolved;
}
