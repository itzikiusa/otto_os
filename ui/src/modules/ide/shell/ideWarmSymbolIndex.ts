// High-performance incremental warm symbol & path index for large repositories (OT-16.03).
// Architecture:
//   1. Double-buffered snapshot isolation: `activeSnapshot` is immutable and served
//      lock-free in O(1) while background delta updates apply in time-sliced chunks.
//   2. Dirty overlay masking: freshly updated/deleted files override the active snapshot
//      immediately without corrupting or duplicating search results mid-reindex.
//   3. Exact + 2-char prefix + 3-char trigram inverted index (`ideWarmSnapshot.ts`)
//      intersecting rarest trigrams first for sub-10ms lookups on 100,000+ entries.
//   4. Versioned, bounded persistent cache serialization/hydration via `safeJsonParseObject`.
// Pure TypeScript (no Svelte runes) so both the IDE UI and `node --test` share it directly.

import type { IdeFsEntry, IdeSearchItem, IdeSymbolNode } from '../store/ideTypes.ts';
import {
  DEFAULT_PERSIST_MAX_BYTES,
  MIN_PERSIST_RETRY_BYTES,
  WARM_INDEX_CACHE_VERSION,
  deserializeWarmCacheJson,
  serializeWarmCache,
  type WarmCacheSerializeOpts,
} from './ideWarmIndexCodec.ts';
import {
  basenameOf,
  buildWarmIndexSnapshot,
  createEmptySnapshot,
  flattenIdeSymbols,
  isWithinScope,
  normalizePathKey,
  queryWarmCandidates,
  scoreWarmMatch,
  type WarmIndexedFile,
  type WarmIndexedSymbol,
  type WarmIndexSnapshot,
} from './ideWarmSnapshot.ts';

export {
  buildWarmIndexSnapshot,
  DEFAULT_PERSIST_MAX_BYTES,
  flattenIdeSymbols,
  WARM_INDEX_CACHE_VERSION,
  type WarmCacheSerializeOpts,
  type WarmIndexedFile,
  type WarmIndexedSymbol,
  type WarmIndexSnapshot,
};

export const WARM_INDEX_STORAGE_PREFIX = 'otto.ide.warmIndex.v1:';
const DEFAULT_CHUNK_SIZE = 2500;
const DEFAULT_SLICE_BUDGET_MS = 8;
const MAX_PRIORITY_PATHS = 2000;

export interface WarmIndexDelta {
  upsertFiles?: readonly WarmIndexedFile[];
  removeFiles?: readonly string[];
  /** Complete symbol replacement for an entire file (e.g. from `/ide/lsp/symbols`). */
  upsertSymbolsByFile?: ReadonlyArray<{ path: string; symbols: readonly WarmIndexedSymbol[] }>;
  /** Partial symbol merge for a file (e.g. query-filtered search hits); preserves existing symbols. */
  mergeSymbolsByFile?: ReadonlyArray<{ path: string; symbols: readonly WarmIndexedSymbol[] }>;
}

export interface WarmIndexStatus {
  rootKey: string;
  phase: 'idle' | 'hydrating' | 'indexing' | 'ready';
  warmReady: boolean;
  indexingInProgress: boolean;
  generation: number;
  indexedFiles: number;
  indexedSymbols: number;
  pendingUpdates: number;
  processedUpdates: number;
  totalBatchUpdates: number;
  progressPct: number;
  lastUpdatedAt: number;
  lastQueryMs: number | null;
  hydratedFromCache: boolean;
}

export interface WarmSearchOptions {
  mode?: 'all' | 'files' | 'symbols';
  limit?: number;
  scopePath?: string | null;
  /** Exclude dependency trees (`node_modules`, `vendor`, `target`, …) BEFORE applying `limit` (OT-16.20). */
  excludeDependencyTrees?: boolean;
}

export interface WarmSearchResult {
  items: IdeSearchItem[];
  elapsedMs: number;
  snapshotGeneration: number;
  fromWarmIndex: boolean;
  indexingInProgress: boolean;
  totalCandidates: number;
  excludedCount?: number;
}

const WARM_DEP_TREE_SEGMENTS = new Set([
  'node_modules',
  'target',
  'vendor',
  '.venv',
  'venv',
  'dist',
  'build',
  '.gradle',
  'pods',
  '.next',
  '.nuxt',
  'coverage',
  '__pycache__',
]);

function isWarmDependencyTreePath(path: string): boolean {
  const parts = path.replace(/\\/g, '/').split('/');
  for (let i = 0; i < parts.length; i++) {
    if (WARM_DEP_TREE_SEGMENTS.has(parts[i].toLowerCase())) return true;
  }
  return false;
}

interface DirtyOverlay {
  upsertedFiles: Map<string, WarmIndexedFile>;
  removedFiles: Set<string>;
  upsertedSymbolsByFile: Map<string, WarmIndexedSymbol[]>;
}

interface QueuedBatchItem {
  kind: 'file' | 'remove' | 'symbols' | 'symbols_merge';
  file?: WarmIndexedFile;
  path: string;
  symbols?: readonly WarmIndexedSymbol[];
}

function mergeFileSymbols(
  existing: readonly WarmIndexedSymbol[] | undefined,
  incoming: readonly WarmIndexedSymbol[],
  path: string,
): WarmIndexedSymbol[] {
  if (!existing || existing.length === 0) {
    return incoming.map((s) => ({ ...s, path }));
  }
  const merged = existing.slice();
  const idxByKey = new Map<string, number>();
  for (let i = 0; i < merged.length; i++) {
    const s = merged[i];
    idxByKey.set(`${s.name.toLowerCase()}\0${s.line}`, i);
  }
  for (let i = 0; i < incoming.length; i++) {
    const raw = incoming[i];
    const next: WarmIndexedSymbol = { ...raw, path };
    const key = `${next.name.toLowerCase()}\0${next.line}`;
    const prevIdx = idxByKey.get(key);
    if (prevIdx !== undefined) {
      const prev = merged[prevIdx];
      merged[prevIdx] = {
        ...prev,
        ...next,
        container: next.container ?? prev.container,
        preview: next.preview || prev.preview,
      };
    } else {
      idxByKey.set(key, merged.length);
      merged.push(next);
    }
  }
  return merged;
}

interface RankedHit {
  score: number;
  item: IdeSearchItem;
}

function nowMs(): number {
  return typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();
}

export class IdeWarmSymbolIndex {
  private activeSnapshot: WarmIndexSnapshot;
  private dirtyOverlay: DirtyOverlay = {
    upsertedFiles: new Map(),
    removedFiles: new Set(),
    upsertedSymbolsByFile: new Map(),
  };
  private stagingFiles = new Map<string, WarmIndexedFile>();
  private stagingSymbolsByFile = new Map<string, WarmIndexedSymbol[]>();
  private stagingDirty = false;
  private pendingQueue: QueuedBatchItem[] = [];
  private queueHead = 0;
  private processedUpdates = 0;
  private totalBatchUpdates = 0;
  private sliceTimer: ReturnType<typeof setTimeout> | null = null;
  private idleResolvers: Array<() => void> = [];
  private listeners = new Set<(status: WarmIndexStatus) => void>();

  private phase: WarmIndexStatus['phase'] = 'idle';
  private lastQueryMs: number | null = null;
  private hydratedFromCache = false;
  private chunkSize: number;
  private sliceBudgetMs: number;
  private priorityPaths = new Set<string>();

  /** Mark a file path as hot/working-set so tight-quota persistence always retains it first. */
  touchPath(path: string): void {
    const norm = normalizePathKey(path);
    if (!norm) return;
    this.priorityPaths.delete(norm);
    this.priorityPaths.add(norm);
    while (this.priorityPaths.size > MAX_PRIORITY_PATHS) {
      const oldest = this.priorityPaths.values().next().value;
      if (oldest === undefined) break;
      this.priorityPaths.delete(oldest);
    }
  }

  constructor(rootKey = '', opts: { chunkSize?: number; sliceBudgetMs?: number } = {}) {
    this.activeSnapshot = createEmptySnapshot(rootKey, 0);
    this.chunkSize = Math.max(100, opts.chunkSize ?? DEFAULT_CHUNK_SIZE);
    this.sliceBudgetMs = Math.max(2, opts.sliceBudgetMs ?? DEFAULT_SLICE_BUDGET_MS);
  }

  get rootKey(): string {
    return this.activeSnapshot.rootKey;
  }

  get generation(): number {
    return this.activeSnapshot.generation;
  }

  getStatus(): WarmIndexStatus {
    const snap = this.activeSnapshot;
    const pending = Math.max(0, this.pendingQueue.length - this.queueHead);
    const indexingInProgress = this.phase === 'indexing' || pending > 0 || this.sliceTimer !== null;
    const total = Math.max(this.totalBatchUpdates, this.processedUpdates + pending);
    const progressPct = indexingInProgress && total > 0
      ? Math.min(99, Math.round((this.processedUpdates / total) * 100))
      : (snap.filePaths.length > 0 || snap.symNames.length > 0 ? 100 : 0);
    return {
      rootKey: snap.rootKey,
      phase: indexingInProgress ? 'indexing' : this.phase,
      warmReady: snap.filePaths.length > 0 || snap.symNames.length > 0 || this.dirtyOverlay.upsertedFiles.size > 0,
      indexingInProgress,
      generation: snap.generation,
      indexedFiles: snap.filePaths.length + this.dirtyOverlay.upsertedFiles.size,
      indexedSymbols: snap.symNames.length,
      pendingUpdates: pending,
      processedUpdates: this.processedUpdates,
      totalBatchUpdates: total,
      progressPct,
      lastUpdatedAt: snap.builtAt,
      lastQueryMs: this.lastQueryMs,
      hydratedFromCache: this.hydratedFromCache,
    };
  }

  subscribe(fn: (status: WarmIndexStatus) => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  private emit(): void {
    if (this.listeners.size === 0) return;
    const status = this.getStatus();
    for (const fn of this.listeners) fn(status);
  }

  private resolveIdleWaiters(): void {
    if (this.idleResolvers.length === 0) return;
    const resolvers = this.idleResolvers;
    this.idleResolvers = [];
    for (let i = 0; i < resolvers.length; i++) resolvers[i]();
  }

  whenIdle(): Promise<void> {
    if (this.sliceTimer === null && this.queueHead >= this.pendingQueue.length && !this.stagingDirty) {
      return Promise.resolve();
    }
    return new Promise((resolve) => this.idleResolvers.push(resolve));
  }

  reset(rootKey: string): void {
    this.cancelPending();
    this.activeSnapshot = createEmptySnapshot(rootKey, 0);
    this.dirtyOverlay = {
      upsertedFiles: new Map(),
      removedFiles: new Set(),
      upsertedSymbolsByFile: new Map(),
    };
    this.stagingFiles.clear();
    this.stagingSymbolsByFile.clear();
    this.priorityPaths.clear();
    this.stagingDirty = false;
    this.processedUpdates = 0;
    this.totalBatchUpdates = 0;
    this.phase = 'idle';
    this.lastQueryMs = null;
    this.hydratedFromCache = false;
    this.emit();
  }

  cancelPending(): void {
    if (this.sliceTimer !== null) {
      clearTimeout(this.sliceTimer);
      this.sliceTimer = null;
    }
    this.pendingQueue = [];
    this.queueHead = 0;
    this.resolveIdleWaiters();
  }

  loadWarmSnapshot(
    rootKey: string,
    files: readonly WarmIndexedFile[],
    symbols: readonly WarmIndexedSymbol[],
    opts: { fromCache?: boolean } = {},
  ): WarmIndexSnapshot {
    this.cancelPending();
    const nextGen = this.activeSnapshot.rootKey === rootKey ? this.activeSnapshot.generation + 1 : 1;
    const snap = buildWarmIndexSnapshot(rootKey, nextGen, files, symbols);
    this.activeSnapshot = snap;
    this.dirtyOverlay = {
      upsertedFiles: new Map(),
      removedFiles: new Set(),
      upsertedSymbolsByFile: new Map(),
    };
    this.syncStagingFromActive();
    this.phase = 'ready';
    this.hydratedFromCache = Boolean(opts.fromCache);
    this.processedUpdates = 0;
    this.totalBatchUpdates = 0;
    this.emit();
    return snap;
  }

  private syncStagingFromActive(): void {
    const snap = this.activeSnapshot;
    this.stagingFiles.clear();
    this.stagingSymbolsByFile.clear();
    for (let i = 0; i < snap.filePaths.length; i++) {
      const p = snap.filePaths[i];
      this.stagingFiles.set(p, { path: p, rev: snap.fileRevs[i] });
    }
    for (let i = 0; i < snap.symNames.length; i++) {
      const path = snap.filePaths[snap.symFileIds[i]];
      if (!path) continue;
      let list = this.stagingSymbolsByFile.get(path);
      if (!list) {
        list = [];
        this.stagingSymbolsByFile.set(path, list);
      }
      list.push({
        name: snap.symNames[i],
        path,
        line: snap.symLines[i],
        column: snap.symCols[i],
        kind: snap.symKinds[i],
        container: snap.symContainers[i],
        preview: snap.symPreviews[i],
      });
    }
    this.stagingDirty = false;
  }

  applyLiveDelta(delta: WarmIndexDelta): void {
    if (delta.removeFiles) {
      for (let i = 0; i < delta.removeFiles.length; i++) {
        const norm = normalizePathKey(delta.removeFiles[i]);
        this.dirtyOverlay.removedFiles.add(norm);
        this.dirtyOverlay.upsertedFiles.delete(norm);
        this.dirtyOverlay.upsertedSymbolsByFile.delete(norm);
      }
    }
    if (delta.upsertFiles) {
      for (let i = 0; i < delta.upsertFiles.length; i++) {
        const f = delta.upsertFiles[i];
        if (!f.path) continue;
        const norm = normalizePathKey(f.path);
        this.dirtyOverlay.removedFiles.delete(norm);
        this.dirtyOverlay.upsertedFiles.set(norm, { ...f, path: norm });
        this.touchPath(norm);
      }
    }
    if (delta.upsertSymbolsByFile) {
      for (let i = 0; i < delta.upsertSymbolsByFile.length; i++) {
        const entry = delta.upsertSymbolsByFile[i];
        if (!entry.path) continue;
        const norm = normalizePathKey(entry.path);
        this.dirtyOverlay.removedFiles.delete(norm);
        this.dirtyOverlay.upsertedSymbolsByFile.set(
          norm,
          entry.symbols.map((s) => ({ ...s, path: norm })),
        );
        this.touchPath(norm);
      }
    }
    this.enqueueUpdates(delta);
  }

  enqueueUpdates(delta: WarmIndexDelta): void {
    let added = 0;
    if (delta.removeFiles) {
      for (let i = 0; i < delta.removeFiles.length; i++) {
        const p = delta.removeFiles[i];
        if (!p) continue;
        const norm = normalizePathKey(p);
        this.dirtyOverlay.removedFiles.add(norm);
        this.dirtyOverlay.upsertedFiles.delete(norm);
        this.dirtyOverlay.upsertedSymbolsByFile.delete(norm);
        this.pendingQueue.push({ kind: 'remove', path: norm });
        added++;
      }
    }
    if (delta.upsertFiles) {
      for (let i = 0; i < delta.upsertFiles.length; i++) {
        const f = delta.upsertFiles[i];
        if (!f.path) continue;
        const norm = normalizePathKey(f.path);
        this.pendingQueue.push({ kind: 'file', path: norm, file: { ...f, path: norm } });
        added++;
      }
    }
    if (delta.upsertSymbolsByFile) {
      for (let i = 0; i < delta.upsertSymbolsByFile.length; i++) {
        const entry = delta.upsertSymbolsByFile[i];
        if (!entry.path) continue;
        const norm = normalizePathKey(entry.path);
        this.pendingQueue.push({ kind: 'symbols', path: norm, symbols: entry.symbols });
        added++;
      }
    }
    if (delta.mergeSymbolsByFile) {
      for (let i = 0; i < delta.mergeSymbolsByFile.length; i++) {
        const entry = delta.mergeSymbolsByFile[i];
        if (!entry.path) continue;
        const norm = normalizePathKey(entry.path);
        this.pendingQueue.push({ kind: 'symbols_merge', path: norm, symbols: entry.symbols });
        added++;
      }
    }
    if (added === 0) return;
    if (this.phase !== 'indexing') {
      this.processedUpdates = 0;
      this.totalBatchUpdates = added;
    } else {
      this.totalBatchUpdates += added;
    }
    this.phase = 'indexing';
    this.emit();
    this.scheduleNextSlice();
  }

  ingestTreeEntries(entries: readonly IdeFsEntry[]): void {
    const files: WarmIndexedFile[] = [];
    for (let i = 0; i < entries.length; i++) {
      const e = entries[i];
      if (e.kind === 'file' && e.path) files.push({ path: e.path, language: e.language });
    }
    if (files.length > 0) this.enqueueUpdates({ upsertFiles: files });
  }

  ingestFileSymbols(path: string, nodes: readonly IdeSymbolNode[]): void {
    if (!path) return;
    const norm = normalizePathKey(path);
    this.applyLiveDelta({
      upsertFiles: [{ path: norm }],
      upsertSymbolsByFile: [{ path: norm, symbols: flattenIdeSymbols(norm, nodes) }],
    });
  }

  ingestSearchItems(items: readonly IdeSearchItem[]): void {
    if (items.length === 0) return;
    const files: WarmIndexedFile[] = [];
    const byFile = new Map<string, WarmIndexedSymbol[]>();
    for (let i = 0; i < items.length; i++) {
      const it = items[i];
      if (!it.path) continue;
      const norm = normalizePathKey(it.path);
      if (it.kind === 'file') {
        files.push({ path: norm });
      } else if (it.kind === 'symbol') {
        files.push({ path: norm });
        let list = byFile.get(norm);
        if (!list) {
          list = [];
          byFile.set(norm, list);
        }
        list.push({
          name: it.preview.trim() || basenameOf(norm),
          path: norm,
          line: Math.max(1, Math.trunc(it.line || 1)),
          column: Math.max(1, Math.trunc(it.column || 1)),
          kind: it.symbol_kind ?? 'symbol',
          container: it.container ?? null,
          preview: it.preview,
        });
      }
    }
    if (files.length === 0 && byFile.size === 0) return;
    this.enqueueUpdates({
      upsertFiles: files,
      mergeSymbolsByFile: [...byFile.entries()].map(([path, symbols]) => ({ path, symbols })),
    });
  }

  private scheduleNextSlice(): void {
    if (this.sliceTimer !== null) return;
    this.sliceTimer = setTimeout(() => {
      this.sliceTimer = null;
      this.processUpdateSlice();
    }, 0);
  }

  private processUpdateSlice(): void {
    const start = nowMs();
    let count = 0;
    while (this.queueHead < this.pendingQueue.length) {
      const item = this.pendingQueue[this.queueHead++];
      if (item.kind === 'remove') {
        this.stagingFiles.delete(item.path);
        this.stagingSymbolsByFile.delete(item.path);
        this.stagingDirty = true;
      } else if (item.kind === 'file' && item.file) {
        this.stagingFiles.set(item.path, item.file);
        this.stagingDirty = true;
      } else if (item.kind === 'symbols' && item.symbols) {
        if (!this.stagingFiles.has(item.path)) this.stagingFiles.set(item.path, { path: item.path });
        this.stagingSymbolsByFile.set(item.path, item.symbols.map((s) => ({ ...s, path: item.path })));
        this.stagingDirty = true;
      } else if (item.kind === 'symbols_merge' && item.symbols) {
        if (!this.stagingFiles.has(item.path)) this.stagingFiles.set(item.path, { path: item.path });
        this.stagingSymbolsByFile.set(
          item.path,
          mergeFileSymbols(this.stagingSymbolsByFile.get(item.path), item.symbols, item.path),
        );
        this.stagingDirty = true;
      }
      this.processedUpdates++;
      count++;
      if (count >= this.chunkSize || (count % 256 === 0 && nowMs() - start >= this.sliceBudgetMs)) {
        break;
      }
    }

    if (this.queueHead < this.pendingQueue.length) {
      if (this.queueHead > 4096) {
        this.pendingQueue = this.pendingQueue.slice(this.queueHead);
        this.queueHead = 0;
      }
      this.emit();
      this.scheduleNextSlice();
      return;
    }

    this.pendingQueue = [];
    this.queueHead = 0;
    if (this.stagingDirty) this.commitStagingSnapshot();
    this.phase = 'ready';
    this.emit();
    this.resolveIdleWaiters();
  }

  private commitStagingSnapshot(): void {
    const files: WarmIndexedFile[] = [];
    for (const f of this.stagingFiles.values()) files.push(f);
    const symbols: WarmIndexedSymbol[] = [];
    for (const list of this.stagingSymbolsByFile.values()) {
      for (let i = 0; i < list.length; i++) symbols.push(list[i]);
    }
    this.activeSnapshot = buildWarmIndexSnapshot(
      this.activeSnapshot.rootKey,
      this.activeSnapshot.generation + 1,
      files,
      symbols,
    );
    this.dirtyOverlay = {
      upsertedFiles: new Map(),
      removedFiles: new Set(),
      upsertedSymbolsByFile: new Map(),
    };
    this.stagingDirty = false;
  }

  /** Lock-free lookup against `activeSnapshot` + `dirtyOverlay`; never blocks on background slices. */
  search(rawQuery: string, opts: WarmSearchOptions = {}): WarmSearchResult {
    const t0 = nowMs();
    const q = rawQuery.trim();
    const mode = opts.mode ?? 'all';
    const limit = Math.max(1, Math.min(200, opts.limit ?? 50));
    const snap = this.activeSnapshot;
    const indexingInProgress = this.phase === 'indexing' || this.queueHead < this.pendingQueue.length;
    if (!q) {
      const elapsedMs = nowMs() - t0;
      this.lastQueryMs = elapsedMs;
      return {
        items: [],
        elapsedMs,
        snapshotGeneration: snap.generation,
        fromWarmIndex: true,
        indexingInProgress,
        totalCandidates: 0,
      };
    }

    const qLower = q.toLowerCase();
    const scopeLower = opts.scopePath ? normalizePathKey(opts.scopePath).toLowerCase() : null;
    const excludeDeps = Boolean(opts.excludeDependencyTrees);
    const ranked: RankedHit[] = [];
    let totalCandidates = 0;
    let excludedCount = 0;

    if (mode === 'all' || mode === 'symbols') {
      const symIds = queryWarmCandidates(snap.symExact, snap.symPrefix2, snap.symTrigrams, qLower);
      totalCandidates += symIds.length;
      for (let i = 0; i < symIds.length; i++) {
        const id = symIds[i];
        const fileId = snap.symFileIds[id];
        const path = snap.filePaths[fileId];
        if (!path || this.dirtyOverlay.removedFiles.has(path) || this.dirtyOverlay.upsertedSymbolsByFile.has(path)) {
          continue;
        }
        if (scopeLower && !isWithinScope(snap.filePathsLower[fileId], scopeLower)) continue;
        const sc = scoreWarmMatch(snap.symNamesLower[id], snap.symNames[id], qLower);
        if (sc < 0) continue;
        if (excludeDeps && isWarmDependencyTreePath(path)) {
          excludedCount++;
          continue;
        }
        ranked.push({
          score: sc + 40,
          item: {
            kind: 'symbol',
            path,
            line: snap.symLines[id],
            column: snap.symCols[id],
            preview: snap.symPreviews[id],
            symbol_kind: snap.symKinds[id],
            container: snap.symContainers[id],
          },
        });
      }

      for (const [path, symList] of this.dirtyOverlay.upsertedSymbolsByFile) {
        if (this.dirtyOverlay.removedFiles.has(path)) continue;
        if (scopeLower && !isWithinScope(path.toLowerCase(), scopeLower)) continue;
        const depExcluded = excludeDeps && isWarmDependencyTreePath(path);
        for (let i = 0; i < symList.length; i++) {
          const s = symList[i];
          const sc = scoreWarmMatch(s.name.toLowerCase(), s.name, qLower);
          if (sc < 0) continue;
          totalCandidates++;
          if (depExcluded) {
            excludedCount++;
            continue;
          }
          ranked.push({
            score: sc + 45,
            item: {
              kind: 'symbol',
              path,
              line: Math.max(1, Math.trunc(s.line || 1)),
              column: Math.max(1, Math.trunc(s.column || 1)),
              preview: s.preview || s.name,
              symbol_kind: s.kind ?? 'symbol',
              container: s.container ?? null,
            },
          });
        }
      }
    }

    if (mode === 'all' || mode === 'files') {
      const fileIds = queryWarmCandidates(snap.fileExact, snap.filePrefix2, snap.fileTrigrams, qLower);
      totalCandidates += fileIds.length;
      for (let i = 0; i < fileIds.length; i++) {
        const id = fileIds[i];
        const path = snap.filePaths[id];
        if (!path || this.dirtyOverlay.removedFiles.has(path) || this.dirtyOverlay.upsertedFiles.has(path)) {
          continue;
        }
        if (scopeLower && !isWithinScope(snap.filePathsLower[id], scopeLower)) continue;
        const sc = scoreWarmMatch(snap.fileNamesLower[id], snap.fileNames[id], qLower);
        if (sc < 0) continue;
        if (excludeDeps && isWarmDependencyTreePath(path)) {
          excludedCount++;
          continue;
        }
        ranked.push({
          score: sc,
          item: { kind: 'file', path, preview: snap.fileNames[id] },
        });
      }

      for (const [path] of this.dirtyOverlay.upsertedFiles) {
        if (this.dirtyOverlay.removedFiles.has(path)) continue;
        if (scopeLower && !isWithinScope(path.toLowerCase(), scopeLower)) continue;
        const base = basenameOf(path);
        const sc = scoreWarmMatch(base.toLowerCase(), base, qLower);
        if (sc < 0) continue;
        totalCandidates++;
        if (excludeDeps && isWarmDependencyTreePath(path)) {
          excludedCount++;
          continue;
        }
        ranked.push({ score: sc + 5, item: { kind: 'file', path, preview: base } });
      }
    }

    ranked.sort((a, b) => b.score - a.score || a.item.path.localeCompare(b.item.path));
    const topItems = ranked.slice(0, limit).map((r) => r.item);
    for (let i = 0; i < Math.min(topItems.length, 5); i++) {
      if (topItems[i].path) this.touchPath(topItems[i].path);
    }
    const elapsedMs = nowMs() - t0;
    this.lastQueryMs = elapsedMs;
    return {
      items: topItems,
      elapsedMs,
      snapshotGeneration: snap.generation,
      fromWarmIndex: true,
      indexingInProgress,
      totalCandidates,
      excludedCount,
    };
  }

  serializeCache(opts: WarmCacheSerializeOpts = {}): string {
    const snap = this.activeSnapshot;
    return serializeWarmCache(
      {
        rootKey: snap.rootKey,
        filePaths: snap.filePaths,
        fileRevs: snap.fileRevs,
        symNames: snap.symNames,
        symFileIds: snap.symFileIds,
        symLines: snap.symLines,
        symCols: snap.symCols,
        symKinds: snap.symKinds,
        symContainers: snap.symContainers,
        priorityPaths: this.priorityPaths,
      },
      opts,
    );
  }

  hydrateFromCacheJson(raw: string | null | undefined, expectedRootKey?: string): boolean {
    if (!raw) return false;
    this.phase = 'hydrating';
    const decoded = deserializeWarmCacheJson(raw, expectedRootKey);
    if (!decoded) {
      this.phase = this.activeSnapshot.filePaths.length > 0 ? 'ready' : 'idle';
      return false;
    }
    this.loadWarmSnapshot(decoded.rootKey, decoded.files, decoded.symbols, { fromCache: true });
    return true;
  }

  persistToStorage(
    storage: Pick<Storage, 'setItem'> | null | undefined,
    opts: WarmCacheSerializeOpts = {},
  ): boolean {
    if (!storage || !this.activeSnapshot.rootKey) return false;
    const key = `${WARM_INDEX_STORAGE_PREFIX}${this.activeSnapshot.rootKey}`;
    let budget = Math.max(MIN_PERSIST_RETRY_BYTES, Math.floor(opts.maxBytes ?? DEFAULT_PERSIST_MAX_BYTES));
    for (let attempt = 0; attempt < 5; attempt++) {
      const serialized = this.serializeCache({ ...opts, maxBytes: budget });
      try {
        storage.setItem(key, serialized);
        return true;
      } catch {
        const nextBudget = Math.floor(Math.min(budget, serialized.length) * 0.55);
        if (nextBudget < MIN_PERSIST_RETRY_BYTES || nextBudget >= budget) break;
        budget = nextBudget;
      }
    }
    return false;
  }

  hydrateFromStorage(
    storage: Pick<Storage, 'getItem'> | null | undefined,
    rootKey: string,
  ): boolean {
    if (!storage || !rootKey) return false;
    try {
      return this.hydrateFromCacheJson(storage.getItem(`${WARM_INDEX_STORAGE_PREFIX}${rootKey}`), rootKey);
    } catch {
      return false;
    }
  }
}
