// OT-14.26: Load large pull requests file by file while accounting for every
// omitted path and validating response revision metadata against the expected
// PR head/base SHA before rendering patch content.
import type { DiffResp, FileDiff } from '../../lib/api/types';
import { formatNumber } from '../../lib/intlCache.ts';
import { plural } from '../../lib/plural.ts';
import { sameHead } from './pr-merge-gate.ts';

export type OmittedPathReason =
  | 'provider_truncation'
  | 'binary_file'
  | 'generated_file'
  | 'patch_byte_cap'
  | 'file_limit_cap';

export interface OmittedPathEntry {
  path: string;
  reason: OmittedPathReason;
  detail?: string;
}

export interface LargePrManifest {
  expectedHeadSha: string;
  expectedBaseSha?: string | null;
  /** Total files changed in the PR as reported by PR metadata (may exceed `files.length` if truncated). */
  reportedTotalFiles: number;
  /** True when `reportedTotalFiles` came from an authoritative provider total (false when truncated without a total). */
  reportedTotalKnown?: boolean;
  /** File metadata entries returned by the manifest/summary response. */
  files: readonly FileDiff[];
  /** True when the provider or daemon marked the diff/manifest truncated. */
  truncated: boolean;
  /** Explicit paths omitted by the provider/daemon (with reasons). */
  omittedPaths?: readonly OmittedPathEntry[];
}

export interface OmissionLedger {
  reportedTotalFiles: number;
  manifestFileCount: number;
  loadedCount: number;
  deferredCount: number;
  omittedEntries: OmittedPathEntry[];
  /** Count of files omitted by provider list truncation whose individual paths were not even listed. */
  providerTruncatedUnlistedCount: number;
  /** True when provider truncation occurred without an authoritative total_files count, so the unlisted count is unknown. */
  unlistedCountUnknown: boolean;
  totalOmitted: number;
  /** Every file accounted for: loaded + deferred + omitted (explicit + unlisted provider truncation). */
  totalAccounted: number;
  truncated: boolean;
  byReason: Record<OmittedPathReason, number>;
  summaryLine: string;
}

export type RevisionMismatchKind = 'head_mismatch' | 'base_mismatch' | 'both_mismatch';

export interface RevisionMismatchError {
  kind: RevisionMismatchKind;
  path: string;
  expectedHeadSha: string;
  responseHeadSha: string | null;
  expectedBaseSha: string | null;
  responseBaseSha: string | null;
  message: string;
}

export interface PatchFetchResult {
  file: FileDiff | null;
  responseHeadSha?: string | null;
  responseBaseSha?: string | null;
}

export type LoadSelectedPatchResult =
  | { ok: true; file: FileDiff | null; fromCache: boolean }
  | { ok: false; kind: 'revision_mismatch'; mismatch: RevisionMismatchError }
  | { ok: false; kind: 'error'; error: unknown };

export interface ManifestWindowSlice {
  totalMatched: number;
  start: number;
  end: number;
  items: FileDiff[];
}

/** Optional extended revision / truncation metadata a provider or daemon may attach to DiffResp. */
export interface DiffRespWithRevisionMeta extends DiffResp {
  head_sha?: string | null;
  base_sha?: string | null;
  rev?: string | null;
  total_files?: number | null;
  omitted_paths?: readonly OmittedPathEntry[] | null;
}

const GENERATED_RE =
  /(?:^|\/)(?:package-lock\.json|yarn\.lock|pnpm-lock\.yaml|Cargo\.lock|Gemfile\.lock|poetry\.lock|go\.sum|composer\.lock|.*\.min\.(?:js|css)|.*\.generated\.[^/]+|.*\.pb\.go|.*\.snap)$/i;

export function isGeneratedDiffPath(path: string): boolean {
  return GENERATED_RE.test(path);
}

/** Threshold above which a PR is treated as a large manifest needing explicit omission accounting. */
export const LARGE_PR_FILE_THRESHOLD = 100;

function cleanSha(v: string | null | undefined): string | null {
  if (typeof v !== 'string') return null;
  const t = v.trim();
  return t.length > 0 ? t : null;
}

function shortSha(sha: string | null): string {
  return sha ? sha.slice(0, 7) : 'unknown';
}

/** Validate that a patch response's revision metadata matches the expected PR head/base SHA. */
export function validatePatchRevision(params: {
  path: string;
  expectedHeadSha: string | null | undefined;
  expectedBaseSha?: string | null;
  responseHeadSha?: string | null;
  responseBaseSha?: string | null;
}): RevisionMismatchError | null {
  const expHead = cleanSha(params.expectedHeadSha);
  const resHead = cleanSha(params.responseHeadSha);
  const expBase = cleanSha(params.expectedBaseSha);
  const resBase = cleanSha(params.responseBaseSha);

  const headBad = expHead !== null && resHead !== null && !sameHead(expHead, resHead);
  const baseBad = expBase !== null && resBase !== null && !sameHead(expBase, resBase);

  if (!headBad && !baseBad) return null;

  const kind: RevisionMismatchKind =
    headBad && baseBad ? 'both_mismatch' : headBad ? 'head_mismatch' : 'base_mismatch';

  const message =
    kind === 'both_mismatch'
      ? `Provider returned ${params.path} for head ${shortSha(resHead)} / base ${shortSha(resBase)}, expected ${shortSha(expHead)} / ${shortSha(expBase)}. Refusing to display mismatched patch.`
      : kind === 'head_mismatch'
        ? `Provider returned ${params.path} for commit ${shortSha(resHead)}, expected PR head ${shortSha(expHead)}. Refusing to display stale patch.`
        : `Provider returned ${params.path} against base ${shortSha(resBase)}, expected base ${shortSha(expBase)}. Refusing to display mismatched patch.`;

  return {
    kind,
    path: params.path,
    expectedHeadSha: expHead ?? '',
    responseHeadSha: resHead,
    expectedBaseSha: expBase,
    responseBaseSha: resBase,
    message,
  };
}

/** Extract optional revision & truncation metadata from a `DiffResp` payload. */
export function extractDiffRevisionMeta(resp: DiffResp | null | undefined): {
  headSha: string | null;
  baseSha: string | null;
  reportedTotalFiles: number;
  reportedTotalKnown: boolean;
  omittedPaths: OmittedPathEntry[];
} {
  if (!resp) {
    return { headSha: null, baseSha: null, reportedTotalFiles: 0, reportedTotalKnown: false, omittedPaths: [] };
  }
  const ext = resp as DiffRespWithRevisionMeta;
  const headSha = cleanSha(ext.head_sha) ?? cleanSha(ext.rev);
  const baseSha = cleanSha(ext.base_sha);
  const hasExplicitTotal =
    typeof ext.total_files === 'number' && Number.isInteger(ext.total_files) && ext.total_files >= resp.files.length;
  const reportedTotalFiles = hasExplicitTotal ? (ext.total_files as number) : resp.files.length;
  const reportedTotalKnown = hasExplicitTotal || !resp.truncated;
  const omittedPaths = Array.isArray(ext.omitted_paths) ? [...ext.omitted_paths] : [];
  return { headSha, baseSha, reportedTotalFiles, reportedTotalKnown, omittedPaths };
}

/** Build a LargePrManifest directly from a DiffResp + expected revision SHAs. */
export function manifestFromDiffResp(
  diff: DiffResp,
  expectedHeadSha: string,
  expectedBaseSha?: string | null,
): LargePrManifest {
  const meta = extractDiffRevisionMeta(diff);
  return {
    expectedHeadSha,
    expectedBaseSha: expectedBaseSha ?? meta.baseSha,
    reportedTotalFiles: meta.reportedTotalFiles,
    reportedTotalKnown: meta.reportedTotalKnown,
    files: diff.files,
    truncated: !!diff.truncated || meta.reportedTotalFiles > diff.files.length || meta.omittedPaths.length > 0,
    omittedPaths: meta.omittedPaths,
  };
}

/** Human-readable label for each omitted-path reason. */
export function omittedReasonLabel(reason: OmittedPathReason): string {
  switch (reason) {
    case 'provider_truncation':
      return 'Provider truncation';
    case 'binary_file':
      return 'Binary file';
    case 'generated_file':
      return 'Generated file';
    case 'patch_byte_cap':
      return 'Patch size cap';
    case 'file_limit_cap':
      return 'File limit cap';
  }
}

/**
 * Account for every path in a large PR manifest: loaded patches, deferred
 * on-demand paths, explicitly omitted paths (binary / generated / byte-cap /
 * provider truncation), and unlisted paths dropped by provider truncation.
 *
 * Accepts either a `ReadonlyMap<string, FileDiff>` (the viewer's actual loaded
 * file responses, classifying capped / unavailable responses by their real
 * flags instead of treating map membership as a loaded patch — OT-14.26) or a
 * legacy `ReadonlySet<string>` of verified loaded paths.
 */
export function buildOmissionLedger(
  manifest: LargePrManifest,
  loadedFiles: ReadonlyMap<string, FileDiff> | ReadonlySet<string>,
): OmissionLedger {
  const loadedMap = loadedFiles instanceof Map ? (loadedFiles as ReadonlyMap<string, FileDiff>) : null;
  const loadedSet = loadedFiles instanceof Set ? (loadedFiles as ReadonlySet<string>) : null;
  const byReason: Record<OmittedPathReason, number> = {
    provider_truncation: 0,
    binary_file: 0,
    generated_file: 0,
    patch_byte_cap: 0,
    file_limit_cap: 0,
  };

  const omittedEntries: OmittedPathEntry[] = [];
  const explicitOmittedSet = new Set<string>();
  const manifestPaths = new Set<string>();

  for (const entry of manifest.omittedPaths ?? []) {
    if (!entry.path || explicitOmittedSet.has(entry.path)) continue;
    explicitOmittedSet.add(entry.path);
    omittedEntries.push(entry);
    byReason[entry.reason] += 1;
  }

  let loadedCount = 0;
  let deferredCount = 0;

  for (const f of manifest.files) {
    manifestPaths.add(f.path);
    const fetched = loadedMap?.get(f.path);
    const eff = fetched ?? f;
    const hasLoadedPatch =
      fetched !== undefined
        ? !eff.is_binary && !eff.hunks_omitted && !(eff.too_large && eff.hunks.length === 0)
        : loadedSet !== null && loadedSet.has(f.path)
          ? !eff.is_binary && !(eff.too_large && eff.hunks.length === 0)
          : !eff.hunks_omitted && !eff.too_large && !eff.is_binary && eff.hunks.length > 0;

    if (hasLoadedPatch) {
      loadedCount += 1;
      continue;
    }

    if (explicitOmittedSet.has(f.path)) {
      continue;
    }

    if (eff.is_binary) {
      omittedEntries.push({ path: f.path, reason: 'binary_file', detail: 'Binary content omitted from text diff' });
      byReason.binary_file += 1;
      continue;
    }

    if (eff.too_large) {
      omittedEntries.push({ path: f.path, reason: 'patch_byte_cap', detail: 'Patch exceeded per-file byte cap (load anyway available)' });
      byReason.patch_byte_cap += 1;
      continue;
    }

    // A fetched file whose response still came back with `hunks_omitted` and no hunks
    // (e.g. provider returned null / unavailable patch) is omitted, not loaded or deferred.
    if (fetched !== undefined && eff.hunks_omitted && eff.hunks.length === 0) {
      omittedEntries.push({ path: f.path, reason: 'provider_truncation', detail: 'Patch unavailable from provider for this path' });
      byReason.provider_truncation += 1;
      continue;
    }

    if (isGeneratedDiffPath(f.path) && eff.hunks_omitted) {
      omittedEntries.push({ path: f.path, reason: 'generated_file', detail: 'Generated file deferred by default' });
      byReason.generated_file += 1;
      continue;
    }

    // Standard summary-mode entry: indexed and ready to load on demand.
    deferredCount += 1;
  }

  // Count how many distinct paths from the PR are NOT even listed in manifest.files or omittedPaths.
  let extraOmittedNotInManifest = 0;
  for (const p of explicitOmittedSet) {
    if (!manifestPaths.has(p)) extraOmittedNotInManifest += 1;
  }
  const knownDistinctPaths = manifestPaths.size + extraOmittedNotInManifest;
  const reportedTotalFiles = Math.max(manifest.reportedTotalFiles, knownDistinctPaths);
  const providerTruncatedUnlistedCount = Math.max(0, reportedTotalFiles - knownDistinctPaths);
  const unlistedCountUnknown =
    manifest.truncated &&
    providerTruncatedUnlistedCount === 0 &&
    manifest.reportedTotalKnown === false;
  if (providerTruncatedUnlistedCount > 0) {
    byReason.provider_truncation += providerTruncatedUnlistedCount;
  }

  const totalOmitted = omittedEntries.length + providerTruncatedUnlistedCount;
  const totalAccounted = loadedCount + deferredCount + totalOmitted;
  const truncated = manifest.truncated || providerTruncatedUnlistedCount > 0 || byReason.provider_truncation > 0;

  const parts: string[] = [
    `Showing ${formatNumber(loadedCount)} loaded ${loadedCount === 1 ? 'patch' : 'patches'}`,
  ];
  if (deferredCount > 0) parts.push(`${formatNumber(deferredCount)} deferred`);
  if (totalOmitted > 0) {
    if (providerTruncatedUnlistedCount > 0 && omittedEntries.length === 0) {
      parts.push(`${formatNumber(providerTruncatedUnlistedCount)} omitted by provider truncation`);
    } else if (providerTruncatedUnlistedCount > 0) {
      parts.push(`${formatNumber(totalOmitted)} omitted (${formatNumber(providerTruncatedUnlistedCount)} unlisted by provider truncation)`);
    } else {
      parts.push(`${formatNumber(totalOmitted)} omitted`);
    }
  }
  if (unlistedCountUnknown) {
    parts.push('additional unlisted files unknown (provider truncated)');
  }

  return {
    reportedTotalFiles,
    manifestFileCount: manifest.files.length,
    loadedCount,
    deferredCount,
    omittedEntries,
    providerTruncatedUnlistedCount,
    unlistedCountUnknown,
    totalOmitted,
    totalAccounted,
    truncated,
    byReason,
    summaryLine: parts.join(' · '),
  };
}

/** Virtual/windowed slice over large manifests (5,000+ files) with optional substring filter. */
export function sliceManifestWindow(
  files: readonly FileDiff[],
  startIndex: number,
  windowSize: number,
  query = '',
): ManifestWindowSlice {
  const q = query.trim().toLowerCase();
  const safeStart = Math.max(0, Math.floor(startIndex));
  const safeSize = Math.max(1, Math.floor(windowSize));

  if (!q) {
    const end = Math.min(files.length, safeStart + safeSize);
    return {
      totalMatched: files.length,
      start: Math.min(safeStart, files.length),
      end,
      items: files.slice(safeStart, end),
    };
  }

  const matched: FileDiff[] = [];
  for (let i = 0; i < files.length; i++) {
    const f = files[i];
    if (f.path.toLowerCase().includes(q) || (f.old_path && f.old_path.toLowerCase().includes(q))) {
      matched.push(f);
    }
  }
  const end = Math.min(matched.length, safeStart + safeSize);
  return {
    totalMatched: matched.length,
    start: Math.min(safeStart, matched.length),
    end,
    items: matched.slice(safeStart, end),
  };
}

/** Search and filter the omitted-path ledger. */
export function filterOmittedLedger(
  entries: readonly OmittedPathEntry[],
  query = '',
  reasonFilter: OmittedPathReason | 'all' = 'all',
): OmittedPathEntry[] {
  const q = query.trim().toLowerCase();
  return entries.filter((e) => {
    if (reasonFilter !== 'all' && e.reason !== reasonFilter) return false;
    if (!q) return true;
    return e.path.toLowerCase().includes(q) || (e.detail?.toLowerCase().includes(q) ?? false);
  });
}

export interface LargePrPatchLoaderOptions {
  expectedHeadSha: string;
  expectedBaseSha?: string | null;
  /** Maximum number of file patches kept in the LRU cache (default 32). */
  maxCachedPatches?: number;
  fetchFilePatch: (file: FileDiff, opts: { full: boolean; signal: AbortSignal }) => Promise<PatchFetchResult>;
  onRevisionMismatch?: (mismatch: RevisionMismatchError) => void;
}

export interface LargePrPatchLoader {
  loadSelected: (
    file: FileDiff,
    opts?: { full?: boolean; signal?: AbortSignal },
  ) => Promise<LoadSelectedPatchResult>;
  getCached: (path: string, full?: boolean) => FileDiff | null;
  loadedPaths: () => ReadonlySet<string>;
  stats: () => {
    cachedCount: number;
    maxCachedPatches: number;
    fetchCount: number;
    cacheHits: number;
    evictions: number;
    mismatchCount: number;
  };
  lastMismatch: () => RevisionMismatchError | null;
  clearMismatch: () => void;
  resetForRevision: (nextHeadSha: string, nextBaseSha?: string | null) => void;
}

/**
 * On-demand single-file patch loader with O(1) LRU cache and strict revision
 * validation: only fetches the selected file and refuses to cache or render
 * any patch returned for a different commit/base revision.
 */
export function createLargePrPatchLoader(options: LargePrPatchLoaderOptions): LargePrPatchLoader {
  const maxCachedPatches = Math.max(1, options.maxCachedPatches ?? 32);
  let expectedHeadSha = options.expectedHeadSha;
  let expectedBaseSha = options.expectedBaseSha ?? null;

  // Map preserves insertion order: oldest = first key (LRU), newest = last key (MRU).
  const cache = new Map<string, FileDiff>();
  const inflight = new Map<string, Promise<LoadSelectedPatchResult>>();
  let fetchCount = 0;
  let cacheHits = 0;
  let evictions = 0;
  let mismatchCount = 0;
  let latestMismatch: RevisionMismatchError | null = null;
  let generation = 0;

  const cacheKey = (path: string, full: boolean): string => (full ? `${path}\u0000full` : path);

  function promote(key: string, val: FileDiff): void {
    cache.delete(key);
    cache.set(key, val);
    while (cache.size > maxCachedPatches) {
      const oldestKey = cache.keys().next().value;
      if (oldestKey === undefined) break;
      cache.delete(oldestKey);
      evictions += 1;
    }
  }

  function getCached(path: string, full = false): FileDiff | null {
    const key = cacheKey(path, full);
    const hit = cache.get(key) ?? (!full ? cache.get(cacheKey(path, true)) : undefined) ?? null;
    if (hit) {
      cache.delete(key);
      cache.set(key, hit);
    }
    return hit;
  }

  async function loadSelected(
    file: FileDiff,
    opts?: { full?: boolean; signal?: AbortSignal },
  ): Promise<LoadSelectedPatchResult> {
    const full = opts?.full ?? false;
    const key = cacheKey(file.path, full);

    const hit = getCached(file.path, full);
    if (hit) {
      cacheHits += 1;
      return { ok: true, file: hit, fromCache: true };
    }

    const existing = inflight.get(key);
    if (existing) return existing;

    const myGen = generation;
    const ctl = new AbortController();
    const externalSignal = opts?.signal;
    if (externalSignal) {
      if (externalSignal.aborted) ctl.abort();
      else externalSignal.addEventListener('abort', () => ctl.abort(), { once: true });
    }

    fetchCount += 1;
    const reqHead = expectedHeadSha;
    const reqBase = expectedBaseSha;

    const task: Promise<LoadSelectedPatchResult> = options
      .fetchFilePatch(file, { full, signal: ctl.signal })
      .then((res): LoadSelectedPatchResult => {
        if (myGen !== generation) {
          return { ok: false, kind: 'error', error: new Error('Revision changed while patch was loading') };
        }
        const mismatch = validatePatchRevision({
          path: file.path,
          expectedHeadSha: reqHead,
          expectedBaseSha: reqBase,
          responseHeadSha: res.responseHeadSha,
          responseBaseSha: res.responseBaseSha,
        });
        if (mismatch) {
          mismatchCount += 1;
          latestMismatch = mismatch;
          options.onRevisionMismatch?.(mismatch);
          return { ok: false, kind: 'revision_mismatch', mismatch };
        }
        if (res.file) {
          promote(key, res.file);
        }
        return { ok: true, file: res.file, fromCache: false };
      })
      .catch((error): LoadSelectedPatchResult => ({ ok: false, kind: 'error', error }))
      .finally(() => {
        if (inflight.get(key) === task) inflight.delete(key);
      });

    inflight.set(key, task);
    return task;
  }

  return {
    loadSelected,
    getCached,
    loadedPaths: () => {
      const set = new Set<string>();
      for (const k of cache.keys()) set.add(k.split('\u0000')[0]);
      return set;
    },
    stats: () => ({
      cachedCount: cache.size,
      maxCachedPatches,
      fetchCount,
      cacheHits,
      evictions,
      mismatchCount,
    }),
    lastMismatch: () => latestMismatch,
    clearMismatch: () => {
      latestMismatch = null;
    },
    resetForRevision: (nextHeadSha: string, nextBaseSha?: string | null) => {
      generation += 1;
      expectedHeadSha = nextHeadSha;
      expectedBaseSha = nextBaseSha ?? null;
      cache.clear();
      inflight.clear();
      latestMismatch = null;
    },
  };
}

/** Custom error class thrown when a wrapped DiffFileLoader detects a revision mismatch. */
export class PatchRevisionMismatchError extends Error {
  readonly mismatch: RevisionMismatchError;
  constructor(mismatch: RevisionMismatchError) {
    super(mismatch.message);
    this.name = 'PatchRevisionMismatchError';
    this.mismatch = mismatch;
  }
}

/** Extract a structured `RevisionMismatchError` from either `PatchRevisionMismatchError` or `DiffRevisionMismatchError`. */
export function extractRevisionMismatch(err: unknown): RevisionMismatchError | null {
  if (err instanceof PatchRevisionMismatchError) return err.mismatch;
  if (err && typeof err === 'object' && 'mismatch' in err) {
    const m = (err as { mismatch?: unknown }).mismatch;
    if (
      m &&
      typeof m === 'object' &&
      typeof (m as RevisionMismatchError).kind === 'string' &&
      typeof (m as RevisionMismatchError).path === 'string' &&
      typeof (m as RevisionMismatchError).message === 'string'
    ) {
      return m as RevisionMismatchError;
    }
  }
  return null;
}

/** True when DiffViewer is in selected-file-only mode (large/truncated PR or single-file reader):
 *  automatic neighbour prefetch and unselected viewport loads MUST stay disabled (OT-14.26). */
export function isSelectedFileOnlyMode(params: {
  prMode: boolean;
  fileCount: number;
  truncated?: boolean | null;
  reader?: string | null;
}): boolean {
  if (!params.prMode) return false;
  return Boolean(params.reader) || Boolean(params.truncated) || params.fileCount >= LARGE_PR_FILE_THRESHOLD;
}

/** Whether DiffViewer may schedule automatic neighbour prefetching around the current file. */
export function shouldAutoPrefetchNeighbors(params: {
  prMode: boolean;
  fileCount: number;
  truncated?: boolean | null;
  reader?: string | null;
  search: string;
}): boolean {
  if (!params.prMode || params.fileCount === 0) return false;
  if (isSelectedFileOnlyMode(params)) return false;
  return true;
}

/** Whether a pending diff row inside the rendered viewport may trigger an automatic `loadFile`.
 *  In selected-file mode, ONLY the explicitly selected / opened file may load. */
export function shouldViewportLoadFile(params: {
  selectedFileMode: boolean;
  path: string;
  selectedPath: string | null;
  explicitlyExpanded: boolean;
}): boolean {
  if (!params.selectedFileMode) return true;
  if (params.selectedPath !== null) return params.selectedPath === params.path;
  return params.explicitlyExpanded;
}

/**
 * Wrap a `DiffFileLoader` so any response carrying `head_sha`/`rev`/`base_sha`
 * metadata (either rejected by `diff-load.ts` on the raw envelope OR attached
 * to the returned `FileDiff`) throws `PatchRevisionMismatchError` instead of
 * rendering stale hunks.
 */
export function wrapDiffFileLoaderWithRevisionCheck(
  inner: (file: FileDiff, opts: { full: boolean; signal: AbortSignal }) => Promise<FileDiff | null>,
  getExpected: () => { headSha: string; baseSha?: string | null },
): (file: FileDiff, opts: { full: boolean; signal: AbortSignal }) => Promise<FileDiff | null> {
  return async (file, opts) => {
    let fd: FileDiff | null;
    try {
      fd = await inner(file, opts);
    } catch (e) {
      const m = extractRevisionMismatch(e);
      if (m) throw new PatchRevisionMismatchError(m);
      throw e;
    }
    if (!fd) return null;
    const ext = fd as FileDiff & { head_sha?: string | null; base_sha?: string | null; rev?: string | null };
    const exp = getExpected();
    const mismatch = validatePatchRevision({
      path: file.path,
      expectedHeadSha: exp.headSha,
      expectedBaseSha: exp.baseSha,
      responseHeadSha: ext.head_sha ?? ext.rev ?? null,
      responseBaseSha: ext.base_sha ?? null,
    });
    if (mismatch) throw new PatchRevisionMismatchError(mismatch);
    return fd;
  };
}

/** Format a compact count of omitted reasons for badges. */
export function omittedReasonCountText(reason: OmittedPathReason, count: number): string {
  return `${formatNumber(count)} ${omittedReasonLabel(reason).toLowerCase()}`;
}

/** Format a concise header label for a large PR manifest. */
export function largePrHeaderLabel(ledger: OmissionLedger): string {
  return `${plural(ledger.reportedTotalFiles, 'changed file')} · ${ledger.summaryLine}`;
}
