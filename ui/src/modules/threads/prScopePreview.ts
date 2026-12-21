// Exact PR & Commit byte-scope preview model for Threads (OT-13.26).
// Separates committed PR changes against the intended PR base (`base...head`),
// staged hunks entering the next commit (index), and unstaged/untracked edits
// excluded from both (worktree), with exact UTF-8 byte counts, explicit
// error/truncation visibility, and ownership warnings while preserving unrelated staging.
import type { DiffLine, DiffResp, FileDiff, Hunk } from '../../lib/api/types';
import type {
  FileEditOwner,
  OwnershipAlert,
  OwnershipAnalysis,
  OwnershipCounts,
  OwnershipKind,
  StageState,
} from './changesOwnership.ts';

export interface PatchByteMetrics {
  hunkCount: number;
  addedLines: number;
  deletedLines: number;
  /** Exact UTF-8 byte count of changed (+ / -) payload lines in these hunks. */
  changedBytes: number;
  /** Canonical unified hunk preview lines (headers + diff lines). */
  patchPreview: string;
}

export interface PrCommittedFilePreview {
  path: string;
  added: number | null;
  deleted: number | null;
  status: string;
  /** Full patch metrics for committed PR changes against the selected PR base. */
  bytes: PatchByteMetrics | null;
  isBinary: boolean;
}

import type {
  PrComparisonState,
  PrScopeSelection,
  PrScopeDriftCheck,
} from '../../lib/prScopeSelection';
export {
  setPendingPrScopeSelection,
  peekPendingPrScopeSelection,
  clearPendingPrScopeSelection,
  validatePrScopeTransition,
  type PrComparisonState,
  type PrScopeSelection,
  type PrScopeDriftCheck,
} from '../../lib/prScopeSelection';

export interface PrComparisonTarget {
  baseRef: string | null;
  headRef: string;
  target: string | null;
  state: Exclude<PrComparisonState, 'error'>;
}

export interface PrCommittedComparison {
  state: PrComparisonState;
  baseRef: string | null;
  headRef: string;
  target: string | null;
  error: string | null;
  truncated: boolean;
}

export interface PrScopeFilePreview {
  path: string;
  kind: string;
  stageState: StageState;
  ownershipKind: OwnershipKind;
  owners: FileEditOwner[];
  ambiguousOwnership: boolean;
  ambiguousReason: string | null;
  /** Staged hunks in git index (enter the next commit; untouched by direct PR open). */
  stagedBytes: PatchByteMetrics | null;
  /** Unstaged working-tree hunks (excluded from commit and PR unless staged). */
  unstagedBytes: PatchByteMetrics | null;
}

export interface PrScopePreview {
  aheadCommits: number;
  upstream: string | null;
  branch: string | null;
  /** Exact PR base vs pinned head comparison status (never collapses errors to empty). */
  committedComparison: PrCommittedComparison;
  /** Committed files entering the PR against the selected PR base (even when already pushed). */
  committedFiles: PrCommittedFilePreview[];
  /** Staged working-tree files (enter next commit; NOT yet in PR until committed). */
  stagedFiles: PrScopeFilePreview[];
  /** Partially staged files containing BOTH staged hunks and unstaged edits. */
  mixedFiles: PrScopeFilePreview[];
  /** Purely unstaged / untracked files (excluded from commit and PR). */
  unstagedFiles: PrScopeFilePreview[];
  /** Every file with ambiguous ownership (mixed staged+agent or multi-agent). */
  ambiguousFiles: PrScopeFilePreview[];
  truncation: {
    committed: boolean;
    staged: boolean;
    worktree: boolean;
    any: boolean;
  };
  totals: {
    committedBytes: number;
    committedAdded: number;
    committedDeleted: number;
    stagedBytes: number;
    stagedAdded: number;
    stagedDeleted: number;
    unstagedBytes: number;
    unstagedAdded: number;
    unstagedDeleted: number;
  };
  counts: OwnershipCounts;
  alerts: OwnershipAlert[];
  /** Explicit guarantee: previewing or opening a PR does not mutate unrelated staging. */
  preservesUnrelatedStaging: true;
}

const utf8Bytes = (s: string): number => new TextEncoder().encode(s).byteLength;

function formatDiffLine(ln: DiffLine): string {
  const sig = ln.origin === 'add' ? '+' : ln.origin === 'del' ? '-' : ' ';
  return `${sig}${ln.content.replace(/\n$/, '')}`;
}

function isSameBranchTrackingUpstream(upstream: string | null | undefined, branch: string | null | undefined): boolean {
  if (!upstream || !branch) return false;
  const slash = upstream.indexOf('/');
  return slash > 0 && upstream.slice(slash + 1) === branch;
}

/** Resolve the exact `range:<base>...<head>` comparison target for a PR using
 *  the selected PR base branch (or repo default base) and pinned HEAD SHA,
 *  independently of whether the branch is already pushed to its tracking branch. */
export function resolvePrComparisonTarget(opts: {
  selectedBase?: string | null;
  defaultBase?: string | null;
  upstream?: string | null;
  branch?: string | null;
  headSha?: string | null;
}): PrComparisonTarget {
  const branch = opts.branch?.trim() || null;
  const headRef = opts.headSha?.trim() || branch || 'HEAD';
  const explicitBase = opts.selectedBase?.trim() || opts.defaultBase?.trim() || null;
  const fallbackBase =
    !explicitBase && opts.upstream?.trim() && !isSameBranchTrackingUpstream(opts.upstream.trim(), branch)
      ? opts.upstream.trim()
      : null;
  const baseRef = explicitBase ?? fallbackBase;

  if (!baseRef) {
    return { baseRef: null, headRef, target: null, state: 'unavailable' };
  }
  if ((branch && baseRef === branch) || baseRef === headRef) {
    return { baseRef, headRef, target: null, state: 'same_branch' };
  }
  return {
    baseRef,
    headRef,
    target: `range:${baseRef}...${headRef}`,
    state: 'ready',
  };
}

/** Measure exact UTF-8 byte count, line totals, and canonical patch preview of
 *  the changed hunks in a `FileDiff`. */
export function extractHunkBytes(file: FileDiff | null | undefined): PatchByteMetrics | null {
  if (!file || file.hunks.length === 0) return null;
  let addedLines = 0;
  let deletedLines = 0;
  let changedBytes = 0;
  const previewParts: string[] = [];
  for (const h of file.hunks as readonly Hunk[]) {
    previewParts.push(h.header);
    for (const ln of h.lines) {
      if (ln.origin === 'add') {
        addedLines++;
        changedBytes += utf8Bytes(ln.content);
      } else if (ln.origin === 'del') {
        deletedLines++;
        changedBytes += utf8Bytes(ln.content);
      }
      previewParts.push(formatDiffLine(ln));
    }
  }
  return {
    hunkCount: file.hunks.length,
    addedLines,
    deletedLines,
    changedBytes,
    patchPreview: previewParts.join('\n'),
  };
}

/** Build an exact PR & Commit scope preview separating committed PR changes
 *  (`base...head`), staged hunks entering the next commit (index), and unstaged
 *  edits excluded from both (worktree) — with exact UTF-8 byte metrics,
 *  truncation/error surfacing, and ownership warnings. */
export function buildPrScopePreview(opts: {
  analysis: OwnershipAnalysis;
  stagedDiff?: DiffResp | null;
  worktreeDiff?: DiffResp | null;
  workingDiff?: DiffResp | null;
  committedDiff?: DiffResp | null;
  committedError?: string | null;
  prBase?: string | null;
  pinnedHead?: string | null;
  aheadCommits: number;
  upstream: string | null;
  branch: string | null;
}): PrScopePreview {
  const stagedMap = new Map<string, FileDiff>((opts.stagedDiff?.files ?? []).map((f) => [f.path, f]));
  const worktreeMap = new Map<string, FileDiff>((opts.worktreeDiff?.files ?? []).map((f) => [f.path, f]));
  const workingMap = new Map<string, FileDiff>((opts.workingDiff?.files ?? []).map((f) => [f.path, f]));

  const stagedFiles: PrScopeFilePreview[] = [];
  const mixedFiles: PrScopeFilePreview[] = [];
  const unstagedFiles: PrScopeFilePreview[] = [];
  const ambiguousFiles: PrScopeFilePreview[] = [];

  let committedBytesTotal = 0;
  let committedAddedTotal = 0;
  let committedDeletedTotal = 0;
  let stagedBytesTotal = 0;
  let stagedAddedTotal = 0;
  let stagedDeletedTotal = 0;
  let unstagedBytesTotal = 0;
  let unstagedAddedTotal = 0;
  let unstagedDeletedTotal = 0;

  for (const row of opts.analysis.rows) {
    const stagedMetrics = row.staged ? extractHunkBytes(stagedMap.get(row.path)) : null;
    const unstagedSource = row.untracked ? (worktreeMap.get(row.path) ?? workingMap.get(row.path)) : worktreeMap.get(row.path);
    const unstagedMetrics = row.unstaged ? extractHunkBytes(unstagedSource) : null;

    if (stagedMetrics) {
      stagedBytesTotal += stagedMetrics.changedBytes;
      stagedAddedTotal += stagedMetrics.addedLines;
      stagedDeletedTotal += stagedMetrics.deletedLines;
    }
    if (unstagedMetrics) {
      unstagedBytesTotal += unstagedMetrics.changedBytes;
      unstagedAddedTotal += unstagedMetrics.addedLines;
      unstagedDeletedTotal += unstagedMetrics.deletedLines;
    }

    const preview: PrScopeFilePreview = {
      path: row.path,
      kind: row.kind,
      stageState: row.stageState,
      ownershipKind: row.ownershipKind,
      owners: row.owners,
      ambiguousOwnership: row.ambiguousOwnership,
      ambiguousReason: row.ambiguousReason,
      stagedBytes: stagedMetrics,
      unstagedBytes: unstagedMetrics,
    };

    if (row.stageState === 'staged') stagedFiles.push(preview);
    else if (row.stageState === 'mixed') mixedFiles.push(preview);
    else unstagedFiles.push(preview);
    if (row.ambiguousOwnership) ambiguousFiles.push(preview);
  }

  const comparisonTarget = resolvePrComparisonTarget({
    selectedBase: opts.prBase,
    upstream: opts.upstream,
    branch: opts.branch,
    headSha: opts.pinnedHead,
  });
  const committedErr = opts.committedError?.trim() || null;
  const committedTruncated = Boolean(opts.committedDiff?.truncated);
  const stagedTruncated = Boolean(opts.stagedDiff?.truncated);
  const worktreeTruncated = Boolean(opts.worktreeDiff?.truncated || opts.workingDiff?.truncated);

  const committedState: PrComparisonState = committedErr
    ? 'error'
    : opts.committedDiff
      ? 'ready'
      : comparisonTarget.state === 'same_branch'
        ? 'same_branch'
        : 'unavailable';

  const committedComparison: PrCommittedComparison = {
    state: committedState,
    baseRef: comparisonTarget.baseRef,
    headRef: comparisonTarget.headRef,
    target: comparisonTarget.target,
    error: committedErr,
    truncated: committedTruncated,
  };

  const committedFiles: PrCommittedFilePreview[] = (opts.committedDiff?.files ?? []).map((f) => {
    const bytes = extractHunkBytes(f);
    const added = bytes ? bytes.addedLines : (f.added ?? null);
    const deleted = bytes ? bytes.deletedLines : (f.deleted ?? null);
    if (bytes) committedBytesTotal += bytes.changedBytes;
    if (added != null) committedAddedTotal += added;
    if (deleted != null) committedDeletedTotal += deleted;
    return {
      path: f.path,
      added,
      deleted,
      status: f.status ?? 'modified',
      bytes,
      isBinary: Boolean(f.is_binary),
    };
  });

  const alerts: OwnershipAlert[] = [...opts.analysis.alerts];
  if (committedState === 'error') {
    alerts.unshift({
      id: 'pr-base-comparison-error',
      tone: 'warn',
      title: 'Committed PR comparison failed',
      detail: committedErr ?? 'Couldn’t compare the pinned HEAD against the selected PR base branch.',
      paths: [],
    });
  } else if (committedState === 'unavailable') {
    alerts.unshift({
      id: 'pr-base-comparison-unavailable',
      tone: 'warn',
      title: 'PR base comparison unavailable',
      detail: 'Select a base branch to verify the exact committed patch entering this pull request.',
      paths: [],
    });
  }
  const truncatedScopes: string[] = [];
  if (committedTruncated) truncatedScopes.push('committed PR diff');
  if (stagedTruncated) truncatedScopes.push('staged index diff');
  if (worktreeTruncated) truncatedScopes.push('unstaged worktree diff');
  if (truncatedScopes.length > 0) {
    alerts.unshift({
      id: 'pr-scope-truncated',
      tone: 'warn',
      title: 'Diff preview truncated by size cap',
      detail: `Some hunks were omitted from ${truncatedScopes.join(', ')}. Inspect full files before opening a PR.`,
      paths: [],
    });
  }

  return {
    aheadCommits: opts.aheadCommits,
    upstream: opts.upstream,
    branch: opts.branch,
    committedComparison,
    committedFiles,
    stagedFiles,
    mixedFiles,
    unstagedFiles,
    ambiguousFiles,
    truncation: {
      committed: committedTruncated,
      staged: stagedTruncated,
      worktree: worktreeTruncated,
      any: committedTruncated || stagedTruncated || worktreeTruncated,
    },
    totals: {
      committedBytes: committedBytesTotal,
      committedAdded: committedAddedTotal,
      committedDeleted: committedDeletedTotal,
      stagedBytes: stagedBytesTotal,
      stagedAdded: stagedAddedTotal,
      stagedDeleted: stagedDeletedTotal,
      unstagedBytes: unstagedBytesTotal,
      unstagedAdded: unstagedAddedTotal,
      unstagedDeleted: unstagedDeletedTotal,
    },
    counts: opts.analysis.counts,
    alerts,
    preservesUnrelatedStaging: true,
  };
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

// ── OT-13.26: Carry chosen PR base + pinned head from scope modal into CreatePr ──
