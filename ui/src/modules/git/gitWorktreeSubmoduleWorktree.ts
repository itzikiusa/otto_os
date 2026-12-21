// Pure Submodule, Worktree & First-Push intelligence (OT-13.07 .. OT-13.11).
// Zero Svelte, zero DOM, zero raw JSON.parse — unit-tested in
// ui/unit/p5GitWorktrees.test.ts and consumed by submoduleFollow,
// GitPanelWorktrees, and PushReview.

import type { WorktreeInfo } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';

// ── OT-13.07: Preview submodule pointer changes with nested commit summaries ─

export interface NestedSubmoduleCommit {
  sha: string;
  shortSha: string;
  author: string;
  subject: string;
}

export type SubmodulePointerDirection =
  | 'forward'
  | 'rewind'
  | 'diverged'
  | 'initialized'
  | 'removed'
  | 'unchanged';

export interface SubmodulePointerPreview {
  path: string;
  oldSha: string;
  newSha: string;
  direction: SubmodulePointerDirection;
  staged: boolean;
  nestedCommits: NestedSubmoduleCommit[];
  summary: string;
}

const ZERO_OID = '0000000000000000000000000000000000000000';

/** Parse `git diff --raw --no-abbrev` lines for 160000 gitlink entries. */
export function parseSubmodulePointerDiffs(
  rawDiff: string,
  staged: boolean,
  nestedByPath: Readonly<
    Record<
      string,
      {
        direction?: SubmodulePointerDirection;
        resolvedNewSha?: string;
        commits: NestedSubmoduleCommit[];
      }
    >
  > = {},
): SubmodulePointerPreview[] {
  const out: SubmodulePointerPreview[] = [];
  for (const line of rawDiff.split('\n')) {
    if (!line.startsWith(':')) continue;
    const tab = line.indexOf('\t');
    if (tab < 0) continue;
    const meta = line.slice(1, tab).trim().split(/\s+/);
    const path = line.slice(tab + 1).trim();
    if (meta.length < 5 || !path) continue;
    const [oldMode, newMode, oldSha, rawNewSha] = meta;
    if (oldMode !== '160000' && newMode !== '160000') continue;

    const nested = nestedByPath[path];
    // For unstaged submodule changes, `git diff --raw` emits ZERO_OID while
    // keeping mode 160000; honor `resolvedNewSha` from the submodule HEAD.
    const newSha =
      newMode === '160000' && rawNewSha === ZERO_OID && nested?.resolvedNewSha
        ? nested.resolvedNewSha
        : rawNewSha;

    let direction: SubmodulePointerDirection;
    if (oldMode === '000000' || oldSha === ZERO_OID) direction = 'initialized';
    else if (newMode === '000000' || newSha === ZERO_OID) direction = 'removed';
    else if (oldSha === newSha) direction = 'unchanged';
    else direction = nested?.direction ?? 'forward';

    const commits = nested?.commits ?? [];
    const arrow = direction === 'rewind' ? '↶' : direction === 'diverged' ? '⇄' : '→';
    const commitNote = commits.length
      ? plural(commits.length, 'nested commit')
      : direction === 'initialized'
        ? 'submodule added'
        : direction === 'removed'
          ? 'submodule removed'
          : 'no nested log available';

    out.push({
      path,
      oldSha,
      newSha,
      direction,
      staged,
      nestedCommits: commits,
      summary: `${path}: ${oldSha.slice(0, 7)} ${arrow} ${newSha.slice(0, 7)} (${commitNote})`,
    });
  }
  return out;
}

// ── OT-13.08: Flag a dirty submodule before parent checkout ─────────────────

export interface SubmoduleDirtyState {
  path: string;
  recordedSha: string;
  pointerChanged: boolean;
  stagedCount: number;
  unstagedCount: number;
  untrackedCount: number;
  statusUnavailable?: boolean;
}

export interface DirtySubmoduleCheckoutAssessment {
  targetRef: string;
  hasDirtySubmodules: boolean;
  hasUnavailableSubmodules: boolean;
  blockingPaths: string[];
  unavailablePaths: string[];
  entries: (SubmoduleDirtyState & { dirty: boolean; summary: string })[];
  warningTitle: string;
  warningDetail: string;
}

/** Assess submodule dirty status before parent branch checkout so uncommitted
 *  nested edits (including untracked files even when the gitlink is unchanged)
 *  are flagged explicitly and unavailable status is surfaced separately. */
export function assessDirtySubmodulesBeforeCheckout(
  targetRef: string,
  submodules: SubmoduleDirtyState[],
): DirtySubmoduleCheckoutAssessment {
  const blockingPaths: string[] = [];
  const unavailablePaths: string[] = [];
  const entries = submodules.map((s) => {
    const unavailable = Boolean(s.statusUnavailable);
    const dirty = !unavailable && (s.stagedCount > 0 || s.unstagedCount > 0 || s.untrackedCount > 0);
    if (dirty) blockingPaths.push(s.path);
    else if (unavailable) unavailablePaths.push(s.path);
    const parts: string[] = [];
    if (s.stagedCount) parts.push(`${s.stagedCount} staged`);
    if (s.unstagedCount) parts.push(`${s.unstagedCount} unstaged`);
    if (s.untrackedCount) parts.push(`${s.untrackedCount} untracked`);
    const summary = unavailable
      ? `${s.path}: status unavailable (cannot verify cleanliness)`
      : dirty
        ? `${s.path}: ${parts.join(', ')}`
        : s.pointerChanged
          ? `${s.path}: pointer differs from parent commit (clean)`
          : `${s.path}: clean`;
    return { ...s, dirty, summary };
  });

  const hasDirtySubmodules = blockingPaths.length > 0;
  const hasUnavailableSubmodules = unavailablePaths.length > 0;
  const warningTitle = hasDirtySubmodules
    ? `${plural(blockingPaths.length, 'dirty submodule')} before checkout`
    : hasUnavailableSubmodules
      ? `${plural(unavailablePaths.length, 'submodule')} status unavailable before checkout`
      : 'Submodules clean';
  const warningDetail = hasDirtySubmodules
    ? `Switching parent checkout to “${targetRef}” leaves local edits inside ${blockingPaths.join(', ')}. Commit or stash nested submodule changes first to avoid orphaned or overwritten work.`
    : hasUnavailableSubmodules
      ? `Couldn’t verify nested worktree status for ${unavailablePaths.join(', ')} before switching to “${targetRef}”. Check those submodules manually.`
      : `All initialized submodules are clean for checkout to “${targetRef}”.`;

  return {
    targetRef,
    hasDirtySubmodules,
    hasUnavailableSubmodules,
    blockingPaths,
    unavailablePaths,
    entries,
    warningTitle,
    warningDetail,
  };
}

// ── OT-13.09: Show disk usage attributable to each worktree's build outputs ─

export interface BuildArtifactDirStat {
  name: string;
  relPath: string;
  bytes: number;
  fileCount: number;
}

export interface WorktreeBuildDiskUsage {
  path: string;
  branch: string | null;
  isMain: boolean;
  totalBuildBytes: number;
  categories: BuildArtifactDirStat[];
  sharePct: number;
  formattedTotal: string;
  breakdownLabel: string;
}

export function formatDiskBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ['KiB', 'MiB', 'GiB', 'TiB'];
  let val = bytes / 1024;
  let unit = 0;
  while (val >= 1024 && unit < units.length - 1) {
    val /= 1024;
    unit++;
  }
  return `${val >= 10 ? val.toFixed(0) : val.toFixed(1)} ${units[unit]}`;
}

/** Attribute build-output disk usage across worktrees with relative share % and
 *  concise category summaries (e.g. `target 1.2 GiB · node_modules 340 MiB`). */
export function attributeWorktreeBuildDiskUsage(
  rows: { path: string; branch: string | null; isMain: boolean; categories: BuildArtifactDirStat[] }[],
): WorktreeBuildDiskUsage[] {
  const totals = rows.map((r) => ({
    ...r,
    sortedCats: [...r.categories].filter((c) => c.bytes > 0).sort((a, b) => b.bytes - a.bytes),
    totalBuildBytes: r.categories.reduce((sum, c) => sum + Math.max(0, c.bytes), 0),
  }));
  const grandTotal = totals.reduce((sum, r) => sum + r.totalBuildBytes, 0);

  return totals.map((r) => {
    const sharePct = grandTotal > 0 ? Math.min(100, Math.round((r.totalBuildBytes * 100) / grandTotal)) : 0;
    const topCats = r.sortedCats.slice(0, 3).map((c) => `${c.name} ${formatDiskBytes(c.bytes)}`);
    return {
      path: r.path,
      branch: r.branch,
      isMain: r.isMain,
      totalBuildBytes: r.totalBuildBytes,
      categories: r.sortedCats,
      sharePct,
      formattedTotal: formatDiskBytes(r.totalBuildBytes),
      breakdownLabel: topCats.length ? topCats.join(' · ') : 'No build outputs',
    };
  });
}

// ── OT-13.10: Link a locked worktree to its owning agent ────────────────────

export interface AgentWorktreeOwnerSession {
  sessionId: string;
  agentName: string;
  provider: string;
  status: 'running' | 'idle' | 'closed' | 'stopped' | string;
  worktreePath: string;
}

export type LockedWorktreeOwnershipStatus = 'active' | 'stopped' | 'orphaned' | 'unknown';

export interface LockedWorktreeOwnerLink {
  path: string;
  branch: string | null;
  locked: boolean;
  lockReason: string | null;
  owner: AgentWorktreeOwnerSession | null;
  ownershipStatus: LockedWorktreeOwnershipStatus;
  isOrphanedLock: boolean;
  badgeLabel: string;
  guidance: string;
}

function normWtPath(p: string): string {
  return p.replace(/\/+$/, '');
}

/** Extract an Otto agent/session token from a git worktree lock reason string. */
export function extractLockOwnerToken(lockReason: string | null | undefined): string | null {
  if (!lockReason) return null;
  for (const prefix of ['otto-agent:', 'agent:', 'session:', 'session_id=']) {
    const idx = lockReason.indexOf(prefix);
    if (idx >= 0) {
      const rest = lockReason.slice(idx + prefix.length);
      const token = rest.split(/[\s,;)]/)[0]?.trim();
      if (token) return token;
    }
  }
  return null;
}

/** Correlate a locked worktree with its owning agent session (by path, lock
 *  reason tag, or `otto/subagent/<short>` branch prefix). When `sessionsKnown`
 *  is `false` (session list failed to load or is unavailable), reports
 *  `ownershipStatus: 'unknown'` instead of falsely labeling the lock orphaned. */
export function correlateLockedWorktreeOwner(
  wt: Pick<WorktreeInfo, 'path' | 'branch' | 'locked' | 'lock_reason'>,
  sessions: readonly AgentWorktreeOwnerSession[],
  sessionsKnown = true,
): LockedWorktreeOwnerLink | null {
  if (!wt.locked) return null;
  const targetPath = normWtPath(wt.path);
  const reasonToken = extractLockOwnerToken(wt.lock_reason);
  const branchShort = wt.branch?.startsWith('otto/subagent/')
    ? wt.branch.slice('otto/subagent/'.length)
    : null;

  if (!sessionsKnown) {
    return {
      path: wt.path,
      branch: wt.branch,
      locked: true,
      lockReason: wt.lock_reason,
      owner: null,
      ownershipStatus: 'unknown',
      isOrphanedLock: false,
      badgeLabel: reasonToken ? `Locked · ${reasonToken} (unverified)` : 'Locked · owner unverified',
      guidance: wt.lock_reason
        ? `Locked with reason “${wt.lock_reason}” — live agent session data is unavailable, so ownership cannot be verified yet.`
        : 'Locked worktree — live agent session data is unavailable, so ownership cannot be verified yet.',
    };
  }

  // OT-13.10: Strict priority order — explicit lock-reason owner ID ALWAYS wins
  // over path/prefix heuristics (multiple sessions in the same directory must
  // never shadow the explicit lock owner). When an explicit reason token is
  // present and does not match any session, do NOT misattribute to an unrelated
  // session sharing the directory.
  let owner: AgentWorktreeOwnerSession | null = null;
  if (reasonToken !== null) {
    owner =
      sessions.find((s) => s.sessionId === reasonToken) ??
      sessions.find((s) => s.agentName === reasonToken) ??
      sessions.find((s) => s.sessionId.startsWith(reasonToken)) ??
      null;
  } else {
    if (branchShort !== null) {
      owner = sessions.find((s) => s.sessionId.startsWith(branchShort)) ?? null;
    }
    if (!owner) {
      owner =
        sessions.find(
          (s) =>
            normWtPath(s.worktreePath) === targetPath &&
            s.status !== 'closed' &&
            s.status !== 'stopped',
        ) ??
        sessions.find((s) => normWtPath(s.worktreePath) === targetPath) ??
        null;
    }
  }

  const isStopped =
    owner !== null && (owner.status === 'closed' || owner.status === 'stopped');
  const isOrphanedLock = !owner || isStopped;

  if (owner && !isOrphanedLock) {
    return {
      path: wt.path,
      branch: wt.branch,
      locked: true,
      lockReason: wt.lock_reason,
      owner,
      ownershipStatus: 'active',
      isOrphanedLock: false,
      badgeLabel: `Locked · ${owner.agentName}`,
      guidance: `Owned by active agent ${owner.agentName} (${owner.provider}, session ${owner.sessionId}).`,
    };
  }
  if (owner) {
    return {
      path: wt.path,
      branch: wt.branch,
      locked: true,
      lockReason: wt.lock_reason,
      owner,
      ownershipStatus: 'stopped',
      isOrphanedLock: true,
      badgeLabel: `Locked · ${owner.agentName} (stopped)`,
      guidance: `Lock left by stopped agent ${owner.agentName} (${owner.sessionId}). Review changes before unlocking.`,
    };
  }
  return {
    path: wt.path,
    branch: wt.branch,
    locked: true,
    lockReason: wt.lock_reason,
    owner: null,
    ownershipStatus: 'orphaned',
    isOrphanedLock: true,
    badgeLabel: reasonToken ? `Locked · ${reasonToken}` : 'Locked · no active agent',
    guidance: wt.lock_reason
      ? `Locked with reason “${wt.lock_reason}” (no active Otto agent matched).`
      : 'Locked without an attached Otto agent session.',
  };
}

// ── OT-13.11: Preview the tracking relationship created by a first push ─────

export interface FirstPushTrackingInput {
  localBranch: string;
  existingUpstream: string | null;
  targetRemote: string;
  targetRemoteBranch?: string | null;
  /** `true` = remote branch verified present; `false` = verified absent (new branch);
   *  `null` = remote destination existence is unknown / unverified (OT-13.11). */
  remoteBranchExists: boolean | null;
  commitsAhead: number;
}

export interface FirstPushTrackingPreview {
  localBranch: string;
  trackingRef: string;
  isFirstPush: boolean;
  willSetUpstream: boolean;
  remoteBranchExists: boolean | null;
  remoteBranchState: 'exists' | 'new' | 'unknown';
  commitsAhead: number;
  gitCommand: string;
  summary: string;
}

/** Preview the exact upstream tracking link (`local -> remote/branch`) a first
 *  push will establish before the user confirms pushing. */
export function buildFirstPushTrackingPreview(
  input: FirstPushTrackingInput,
): FirstPushTrackingPreview {
  const remote = input.targetRemote || 'origin';
  const remoteBranch = (input.targetRemoteBranch || input.localBranch).trim();
  const trackingRef = `${remote}/${remoteBranch}`;
  const isFirstPush = !input.existingUpstream;
  const willSetUpstream = isFirstPush;
  const sameName = remoteBranch === input.localBranch;

  const gitCommand = willSetUpstream
    ? sameName
      ? `git push --set-upstream ${remote} ${input.localBranch}`
      : `git push --set-upstream ${remote} ${input.localBranch}:${remoteBranch}`
    : `git push ${remote} ${input.localBranch}`;

  const remoteBranchState: 'exists' | 'new' | 'unknown' =
    input.remoteBranchExists === true
      ? 'exists'
      : input.remoteBranchExists === false
        ? 'new'
        : 'unknown';

  const commitText = plural(input.commitsAhead, 'outgoing commit');
  const summary = !isFirstPush
    ? `Already tracks ${input.existingUpstream} (${commitText}).`
    : remoteBranchState === 'exists'
      ? `First push will set upstream ${input.localBranch} → ${trackingRef} (links to existing remote branch; ${commitText}).`
      : remoteBranchState === 'new'
        ? `First push will create ${trackingRef} and track it from ${input.localBranch} (${commitText}).`
        : `First push will set upstream ${input.localBranch} → ${trackingRef} (remote branch existence unknown until push; ${commitText}).`;

  return {
    localBranch: input.localBranch,
    trackingRef,
    isFirstPush,
    willSetUpstream,
    remoteBranchExists: input.remoteBranchExists,
    remoteBranchState,
    commitsAhead: input.commitsAhead,
    gitCommand,
    summary,
  };
}
