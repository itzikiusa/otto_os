// Pure Git branch & file-history intelligence (OT-13.04, OT-13.05, OT-13.06).
// Zero Svelte, zero DOM, zero raw JSON.parse — directly unit-tested in
// ui/unit/p5GitWorktrees.test.ts and consumed by BranchCleanup, FileHistoryPanel,
// and ComparePane.

import type { RefBranch } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';

// ── OT-13.04: Explain why a branch is marked landed after a squash merge ────

export type BranchLandedMechanism =
  | 'direct_merge'
  | 'squash_merge'
  | 'patch_equivalent'
  | 'not_landed';

export interface SquashLandedExplanation {
  branch: string;
  base: string;
  landed: boolean;
  mechanism: BranchLandedMechanism;
  matchingCommitSha?: string | null;
  matchingCommitSubject?: string | null;
  patchId?: string | null;
  badgeLabel: string;
  reason: string;
  safeToDelete: boolean;
}

export interface SquashLandedEvidenceInput {
  branch: string;
  base: string;
  branchTipSha?: string;
  mergeBaseSha?: string;
  mergedIntoBase?: boolean;
  mergedInto?: string[];
  branchPatchId?: string | null;
  matchingBaseCommit?: { sha: string; subject: string; patchId?: string | null } | null;
  upstreamGone?: boolean;
}

/** Build a clear human explanation of why a branch is marked landed (including
 *  squash-merge patch-id equivalence where `git branch --merged` alone says no). */
export function explainSquashLandedBranch(input: SquashLandedEvidenceInput): SquashLandedExplanation {
  const { branch, base } = input;
  if (input.mergedIntoBase || (input.mergedInto && input.mergedInto.includes(base))) {
    return {
      branch,
      base,
      landed: true,
      mechanism: 'direct_merge',
      matchingCommitSha: input.matchingBaseCommit?.sha ?? null,
      matchingCommitSubject: input.matchingBaseCommit?.subject ?? null,
      patchId: input.branchPatchId ?? null,
      badgeLabel: `merged into ${base}`,
      reason: `All commits on “${branch}” are direct ancestors of ${base}. Safe to delete.`,
      safeToDelete: true,
    };
  }

  if (input.matchingBaseCommit) {
    const shortSha = input.matchingBaseCommit.sha.slice(0, 8);
    const pid = input.matchingBaseCommit.patchId ?? input.branchPatchId ?? null;
    const pidText = pid ? ` (patch-id ${pid.slice(0, 8)})` : '';
    return {
      branch,
      base,
      landed: true,
      mechanism: 'squash_merge',
      matchingCommitSha: input.matchingBaseCommit.sha,
      matchingCommitSubject: input.matchingBaseCommit.subject,
      patchId: pid,
      badgeLabel: `squash-landed in ${base}`,
      reason: `Squash-merged into ${base} as ${shortSha} “${input.matchingBaseCommit.subject}”${pidText}. Branch tip is not an ancestor because commits were squashed, but the net diff matches.`,
      safeToDelete: true,
    };
  }

  if (input.branchPatchId === null && input.mergeBaseSha && input.branchTipSha && input.mergeBaseSha !== input.branchTipSha) {
    return {
      branch,
      base,
      landed: true,
      mechanism: 'patch_equivalent',
      matchingCommitSha: null,
      matchingCommitSubject: null,
      patchId: null,
      badgeLabel: `no net diff vs ${base}`,
      reason: `“${branch}” produces no net file changes relative to ${base} (already applied or reverted).`,
      safeToDelete: true,
    };
  }

  if (input.upstreamGone) {
    return {
      branch,
      base,
      landed: false,
      mechanism: 'not_landed',
      matchingCommitSha: null,
      matchingCommitSubject: null,
      patchId: input.branchPatchId ?? null,
      badgeLabel: 'upstream gone (verify squash)',
      reason: `Remote branch for “${branch}” was deleted (often after a GitHub/GitLab squash merge), but its local tip is not a direct ancestor of ${base}. Verify patch equivalence before force-deleting.`,
      safeToDelete: false,
    };
  }

  return {
    branch,
    base,
    landed: false,
    mechanism: 'not_landed',
    matchingCommitSha: null,
    matchingCommitSubject: null,
    patchId: input.branchPatchId ?? null,
    badgeLabel: 'unmerged',
    reason: `“${branch}” still has commits not yet merged or squash-matched into ${base}.`,
    safeToDelete: false,
  };
}

/** Lightweight explanation derived directly from a `RefBranch` row in BranchCleanup. */
export function explainBranchRowLanded(
  b: RefBranch,
  base: string | null,
  squashMatch?: { sha: string; subject: string; patchId?: string | null } | null,
): SquashLandedExplanation | null {
  if (b.remote) return null;
  const targetBase = base || 'main';
  if (!b.merged_into_base && !(b.merged_into?.length) && !squashMatch && !b.upstream_gone) {
    return null;
  }
  return explainSquashLandedBranch({
    branch: b.name,
    base: targetBase,
    branchTipSha: b.sha,
    mergedIntoBase: b.merged_into_base,
    mergedInto: b.merged_into,
    matchingBaseCommit: squashMatch ?? null,
    upstreamGone: b.upstream_gone,
  });
}

// ── OT-13.05: Trace a renamed file through folder moves in history ──────────

export interface FileRenameStep {
  sha: string;
  shortSha: string;
  timestamp: number;
  author: string;
  subject: string;
  status: 'added' | 'modified' | 'deleted' | 'renamed' | 'copied' | string;
  previousPath: string | null;
  path: string;
  similarityPct: number | null;
  folderMoved: boolean;
}

export interface FileRenameTrail {
  currentPath: string;
  steps: FileRenameStep[];
  /** Chronological path chain from oldest path to current path. */
  chronologicalPaths: string[];
  renameCount: number;
  folderMoveCount: number;
  summary: string;
}

function parentFolder(path: string): string {
  const idx = path.lastIndexOf('/');
  return idx === -1 ? '' : path.slice(0, idx);
}

/** Parse output of `git log --follow -M --name-status --format=%x1e%H%x1f%h%x1f%at%x1f%an%x1f%s -- <path>`. */
export function parseFollowNameStatus(currentPath: string, raw: string): FileRenameTrail {
  const steps: FileRenameStep[] = [];
  const seen = new Set<string>();
  const reversePaths: string[] = [];
  let renameCount = 0;
  let folderMoveCount = 0;

  for (const record of raw.split('\x1e')) {
    const trimmed = record.trim();
    if (!trimmed) continue;
    const lines = trimmed.split('\n');
    const header = lines[0]?.split('\x1f') ?? [];
    if (header.length < 5) continue;
    const [sha, shortSha, tsRaw, author, subject] = header;
    const timestamp = Number.parseInt(tsRaw, 10) || 0;

    for (const statusLine of lines.slice(1)) {
      if (!statusLine.trim()) continue;
      const cols = statusLine.split('\t');
      if (cols.length < 2) continue;
      const rawStatus = cols[0];
      let status: FileRenameStep['status'] = rawStatus;
      let previousPath: string | null = null;
      let path = cols[1];
      let similarityPct: number | null = null;

      if (rawStatus.startsWith('R') && cols.length >= 3) {
        status = 'renamed';
        previousPath = cols[1];
        path = cols[2];
        const parsedPct = Number.parseInt(rawStatus.slice(1), 10);
        similarityPct = Number.isFinite(parsedPct) ? parsedPct : null;
      } else if (rawStatus.startsWith('A')) {
        status = 'added';
      } else if (rawStatus.startsWith('M')) {
        status = 'modified';
      } else if (rawStatus.startsWith('D')) {
        status = 'deleted';
      } else if (rawStatus.startsWith('C')) {
        status = 'copied';
      }

      const folderMoved = previousPath !== null && parentFolder(previousPath) !== parentFolder(path);
      if (previousPath !== null) renameCount++;
      if (folderMoved) folderMoveCount++;

      if (!seen.has(path)) {
        seen.add(path);
        reversePaths.push(path);
      }
      if (previousPath && !seen.has(previousPath)) {
        seen.add(previousPath);
        reversePaths.push(previousPath);
      }

      steps.push({
        sha,
        shortSha,
        timestamp,
        author,
        subject,
        status,
        previousPath,
        path,
        similarityPct,
        folderMoved,
      });
    }
  }

  const chronologicalPaths = [...reversePaths].reverse();
  if (chronologicalPaths.length === 0 && currentPath) {
    chronologicalPaths.push(currentPath);
  }

  const summary =
    renameCount === 0
      ? `No renames recorded for ${currentPath}`
      : folderMoveCount > 0
        ? `Renamed ${renameCount}× (${folderMoveCount} folder ${folderMoveCount === 1 ? 'move' : 'moves'}) across ${chronologicalPaths.length} paths`
        : `Renamed ${renameCount}× within the same folder`;

  return {
    currentPath,
    steps,
    chronologicalPaths,
    renameCount,
    folderMoveCount,
    summary,
  };
}

/** Human label for a single rename step (highlights folder move vs same-folder rename). */
export function formatRenameStepLabel(step: Pick<FileRenameStep, 'previousPath' | 'path' | 'folderMoved' | 'similarityPct'>): string {
  if (!step.previousPath) return step.path;
  const kind = step.folderMoved ? 'Moved' : 'Renamed';
  const sim = step.similarityPct !== null ? ` (${step.similarityPct}%)` : '';
  return `${kind}${sim}: ${step.previousPath} → ${step.path}`;
}

export interface DaemonRenameStep {
  sha: string;
  short_sha: string;
  timestamp: number;
  author: string;
  subject: string;
  status: string;
  previous_path?: string | null;
  path: string;
  similarity_pct?: number | null;
  folder_moved: boolean;
}

export interface DaemonRenameTrace {
  current_path: string;
  steps: DaemonRenameStep[];
  distinct_paths: string[];
  rename_count: number;
  folder_move_count: number;
  summary: string;
}

/** Build the paginated daemon rename-trace URL for File History (OT-13.05). */
export function fileRenamesPageUrl(
  repoId: string,
  path: string,
  limit: number,
  skip = 0,
): string {
  const params = new URLSearchParams({ path, limit: String(limit) });
  if (skip > 0) params.set('skip', String(skip));
  return `/repos/${encodeURIComponent(repoId)}/file-history/renames?${params.toString()}`;
}

/** Merge a newly loaded page of daemon rename steps into an existing trace so
 *  pre-move commits on page 2+ retain their exact historical path (OT-13.05). */
export function mergeDaemonRenameTraces(
  existing: DaemonRenameTrace | null,
  nextPage: DaemonRenameTrace | null,
): DaemonRenameTrace | null {
  if (!existing) return nextPage;
  if (!nextPage) return existing;
  const seenShas = new Set(existing.steps.map((s) => s.sha));
  const mergedSteps = [...existing.steps];
  for (const step of nextPage.steps) {
    if (!seenShas.has(step.sha)) {
      seenShas.add(step.sha);
      mergedSteps.push(step);
    }
  }
  const distinctPaths = [...existing.distinct_paths];
  const seenPaths = new Set(distinctPaths);
  for (const p of nextPage.distinct_paths) {
    if (!seenPaths.has(p)) {
      seenPaths.add(p);
      distinctPaths.push(p);
    }
  }
  const renameCount = mergedSteps.filter(
    (s) => Boolean(s.previous_path && s.previous_path !== s.path),
  ).length;
  const folderMoveCount = mergedSteps.filter(
    (s) => Boolean(s.previous_path && s.previous_path !== s.path && s.folder_moved),
  ).length;
  return {
    current_path: existing.current_path || nextPage.current_path,
    steps: mergedSteps,
    distinct_paths: distinctPaths,
    rename_count: renameCount,
    folder_move_count: folderMoveCount,
    summary: existing.summary || nextPage.summary,
  };
}

/** Build the commit diff request URL using the resolved historical path for
 *  `sha` (or full commit diff filtered to both names on a rename hop, OT-13.05). */
export function buildHistoricalCommitDiffUrl(
  repoId: string,
  currentPath: string,
  sha: string,
  step: Pick<FileRenameStep, 'path' | 'previousPath'> | null,
): { url: string; isRename: boolean; historicalPath: string } {
  const isRename = Boolean(step?.previousPath && step.previousPath !== step.path);
  const historicalPath = step?.path ?? currentPath;
  const url = isRename
    ? `/repos/${repoId}/diff?target=${encodeURIComponent(`commit:${sha}`)}`
    : `/repos/${repoId}/diff?target=${encodeURIComponent(`commit:${sha}`)}&path=${encodeURIComponent(historicalPath)}`;
  return { url, isRename, historicalPath };
}

// ── OT-13.06: Compare branch differences excluding patch-equivalent cherry-picks

export interface CherryCompareCommit {
  sha: string;
  shortSha: string;
  author: string;
  timestamp: number;
  subject: string;
  side: 'base' | 'head' | 'cherry_equivalent';
}

export interface CherryAwareComparison {
  base: string;
  head: string;
  uniqueToBase: CherryCompareCommit[];
  uniqueToHead: CherryCompareCommit[];
  excludedCherryPicks: CherryCompareCommit[];
  totalBeforeExclusion: number;
  summary: string;
}

/** Parse output of `git log --left-right --cherry-mark --no-merges --format=%m%x1f%H%x1f%h%x1f%an%x1f%at%x1f%s base...head`. */
export function parseLeftRightCherryLog(
  base: string,
  head: string,
  raw: string,
): CherryAwareComparison {
  const uniqueToBase: CherryCompareCommit[] = [];
  const uniqueToHead: CherryCompareCommit[] = [];
  const excludedCherryPicks: CherryCompareCommit[] = [];

  for (const line of raw.split('\n')) {
    if (!line.trim()) continue;
    const parts = line.split('\x1f');
    if (parts.length < 6) continue;
    const [mark, sha, shortSha, author, tsRaw, subject] = parts;
    const side: CherryCompareCommit['side'] =
      mark === '<' ? 'base' : mark === '>' ? 'head' : 'cherry_equivalent';
    const commit: CherryCompareCommit = {
      sha,
      shortSha,
      author,
      timestamp: Number.parseInt(tsRaw, 10) || 0,
      subject,
      side,
    };
    if (side === 'base') uniqueToBase.push(commit);
    else if (side === 'head') uniqueToHead.push(commit);
    else excludedCherryPicks.push(commit);
  }

  return buildCherryComparison(base, head, uniqueToBase, uniqueToHead, excludedCherryPicks);
}

export function buildCherryComparison(
  base: string,
  head: string,
  uniqueToBase: CherryCompareCommit[],
  uniqueToHead: CherryCompareCommit[],
  excludedCherryPicks: CherryCompareCommit[],
): CherryAwareComparison {
  const totalBeforeExclusion =
    uniqueToBase.length + uniqueToHead.length + excludedCherryPicks.length;
  const summary =
    excludedCherryPicks.length > 0
      ? `${uniqueToHead.length} unique on ${head} · ${uniqueToBase.length} unique on ${base} (${plural(excludedCherryPicks.length, 'patch-equivalent cherry-pick')} excluded)`
      : `${uniqueToHead.length} unique on ${head} · ${uniqueToBase.length} unique on ${base} (no patch-equivalent cherry-picks)`;
  return {
    base,
    head,
    uniqueToBase,
    uniqueToHead,
    excludedCherryPicks,
    totalBeforeExclusion,
    summary,
  };
}
