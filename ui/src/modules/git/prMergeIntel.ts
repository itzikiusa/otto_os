// Pass 5 PR Merge Intelligence, Synthetic Merge CI, Duplicate Patches & Revert Evidence.
// Pure TypeScript (unit-tested directly by `node --test`).
// Covers:
//   - OT-14.19: Explain when CI ran against a synthetic merge commit
//   - OT-14.20: Show the effect of each allowed merge strategy on commit history
//   - OT-14.21: Detect a PR that duplicates a patch already merged elsewhere
//   - OT-14.22: Link a reverted PR to its original acceptance evidence
import type { FileDiff, MergeStrategy, PrCommit } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import { sameHead } from './pr-merge-gate.ts';
import {
  createRevisionPin,
  evaluateRevisionPin,
  shortRevision,
  type RevisionGuardVerdict,
  type RevisionPin,
} from './prRevisionGuard.ts';

// ── OT-14.19: Explain when CI ran against a synthetic merge commit ──────────

export type SyntheticMergeCiStatus =
  | 'synthetic_merge_current'
  | 'synthetic_merge_stale'
  | 'branch_head_only'
  | 'unknown';

export interface SyntheticMergeCiExplanation {
  status: SyntheticMergeCiStatus;
  isSyntheticMerge: boolean;
  isStale: boolean;
  revisionPin: RevisionPin;
  prHeadSha: string | null;
  testedSha: string | null;
  mergeCommitSha: string | null;
  targetBaseSha: string | null;
  ciRefName: string | null;
  headline: string;
  explanation: string;
  reproduceCommand: string | null;
}

export function explainSyntheticMergeCi(input: {
  provider: string | null | undefined;
  prNumber: number;
  prHeadSha: string | null | undefined;
  targetBranch: string;
  targetBaseSha?: string | null;
  testedSha?: string | null;
  testedMergeCommitSha?: string | null;
  liveMergeCommitSha?: string | null;
  ciRefName?: string | null;
}): SyntheticMergeCiExplanation {
  const provider = (input.provider ?? 'github').toLowerCase();
  const prHead = input.prHeadSha?.trim() || null;
  const tested = input.testedSha?.trim() || null;
  const testedMerge = input.testedMergeCommitSha?.trim() || null;
  const liveMerge = input.liveMergeCommitSha?.trim() || null;
  const baseSha = input.targetBaseSha?.trim() || null;
  const refName = input.ciRefName?.trim() || null;
  const pin = createRevisionPin(prHead, baseSha);

  const refLooksSynthetic =
    refName !== null &&
    /(?:refs\/pull\/\d+\/merge|refs\/merge-requests\/\d+\/(?:merge|train)|pr-merge)/i.test(refName);

  const shaDiffersFromHead =
    prHead !== null &&
    ((testedMerge !== null && !sameHead(testedMerge, prHead)) ||
      (tested !== null &&
        !sameHead(tested, prHead) &&
        ((liveMerge !== null && sameHead(tested, liveMerge)) || refLooksSynthetic)));

  const isSynthetic = refLooksSynthetic || testedMerge !== null || shaDiffersFromHead;

  if (!isSynthetic) {
    if (prHead && tested && sameHead(prHead, tested)) {
      return {
        status: 'branch_head_only',
        isSyntheticMerge: false,
        isStale: false,
        revisionPin: pin,
        prHeadSha: prHead,
        testedSha: tested,
        mergeCommitSha: liveMerge,
        targetBaseSha: baseSha,
        ciRefName: refName,
        headline: `CI ran directly on PR head ${shortRevision(prHead)}`,
        explanation: `Checks executed on the PR branch commit itself without merging ${input.targetBranch} first.`,
        reproduceCommand: null,
      };
    }
    return {
      status: 'unknown',
      isSyntheticMerge: false,
      isStale: false,
      revisionPin: pin,
      prHeadSha: prHead,
      testedSha: tested,
      mergeCommitSha: liveMerge,
      targetBaseSha: baseSha,
      ciRefName: refName,
      headline: 'CI target commit not reported',
      explanation: 'The provider didn’t report whether checks ran on the PR head or a synthetic merge commit.',
      reproduceCommand: null,
    };
  }

  const testedSyntheticSha =
    testedMerge ?? (tested && prHead && !sameHead(tested, prHead) ? tested : liveMerge);
  const isStale =
    (testedSyntheticSha !== null && liveMerge !== null && !sameHead(testedSyntheticSha, liveMerge)) ||
    (tested !== null &&
      prHead !== null &&
      testedMerge === null &&
      !refLooksSynthetic &&
      !sameHead(tested, liveMerge ?? '') &&
      !sameHead(tested, prHead));

  const forgeRef =
    refName ??
    (provider === 'gitlab'
      ? `refs/merge-requests/${input.prNumber}/merge`
      : `refs/pull/${input.prNumber}/merge`);

  const reproduceCommand =
    provider === 'gitlab'
      ? `git fetch origin merge-requests/${input.prNumber}/merge && git checkout FETCH_HEAD`
      : provider === 'github'
        ? `git fetch origin pull/${input.prNumber}/merge && git checkout FETCH_HEAD`
        : `git fetch origin ${input.targetBranch} && git merge --no-commit --no-ff origin/${input.targetBranch}`;

  if (isStale) {
    return {
      status: 'synthetic_merge_stale',
      isSyntheticMerge: true,
      isStale: true,
      revisionPin: pin,
      prHeadSha: prHead,
      testedSha: testedSyntheticSha,
      mergeCommitSha: liveMerge,
      targetBaseSha: baseSha,
      ciRefName: forgeRef,
      headline: `CI ran on an outdated synthetic merge commit (${shortRevision(testedSyntheticSha)})`,
      explanation: `CI tested an earlier ephemeral merge (${shortRevision(testedSyntheticSha)} via ${forgeRef}), which no longer matches the current merge preview (${shortRevision(liveMerge)}) for PR head ${shortRevision(prHead)} + ${input.targetBranch}. Re-run CI or reconfirm before merging.`,
      reproduceCommand,
    };
  }

  return {
    status: 'synthetic_merge_current',
    isSyntheticMerge: true,
    isStale: false,
    revisionPin: pin,
    prHeadSha: prHead,
    testedSha: testedSyntheticSha,
    mergeCommitSha: liveMerge ?? testedSyntheticSha,
    targetBaseSha: baseSha,
    ciRefName: forgeRef,
    headline: `CI ran on synthetic merge commit ${shortRevision(testedSyntheticSha)}`,
    explanation: `Instead of testing raw PR head ${shortRevision(prHead)}, CI tested the forge’s temporary merge commit (${forgeRef}) combining PR head ${shortRevision(prHead)} with ${input.targetBranch}${baseSha ? ` (${shortRevision(baseSha)})` : ''}. That is why the CI commit SHA differs from your branch tip.`,
    reproduceCommand,
  };
}

// ── OT-14.20: Show the effect of each allowed merge strategy on commit history ─

export interface MergeStrategyHistoryEffect {
  strategy: MergeStrategy;
  label: string;
  /** True when allowed, false when disallowed, null when repo strategy policy is unknown. */
  allowed: boolean;
  /** 'allowed' | 'disallowed' | 'unknown' (OT-14.20). */
  availability: 'allowed' | 'disallowed' | 'unknown';
  disallowedReason: string | null;
  createsMergeCommit: boolean;
  preservesCommitShas: boolean;
  linearHistory: boolean;
  /** Resulting commits added on target, or null when PR commit count is unknown (OT-14.20). */
  resultingCommitsOnTarget: number | null;
  failsIfBehindTarget: boolean;
  summary: string;
  historyPreview: string[];
  warnings: string[];
}

export interface MergeStrategyHistoryMatrix {
  revisionPin: RevisionPin;
  commitCount: number | null;
  commitCountKnown: boolean;
  strategyAvailabilityKnown: boolean;
  sourceBranch: string;
  targetBranch: string;
  effects: MergeStrategyHistoryEffect[];
}

export interface PinnedPrCommitsState {
  headSha: string | null;
  commits: readonly PrCommit[] | null;
}

/** Clear cached PR commits whenever the modal probes a new head SHA (OT-14.20). */
export function clearPinnedPrCommitsForHead(
  state: PinnedPrCommitsState,
  nextHeadSha: string | null | undefined,
): PinnedPrCommitsState {
  const next = (nextHeadSha ?? '').trim();
  if (!next || !state.headSha || !sameHead(state.headSha, next)) {
    return { headSha: null, commits: null };
  }
  return state;
}

/** Accept a `/prs/{n}/commits` response ONLY when it matches `expectedHeadSha`
 *  (the returned commit list contains `expectedHeadSha` when non-empty).
 *  Prevents a stale H1 commit list from persisting after a 409 / H2 probe when
 *  H2 commit fetches fail (OT-14.20). */
export function acceptPinnedPrCommits(
  expectedHeadSha: string | null | undefined,
  commits: readonly PrCommit[] | null | undefined,
): PinnedPrCommitsState {
  const want = (expectedHeadSha ?? '').trim();
  if (!want || !Array.isArray(commits) || commits.length === 0) {
    return { headSha: null, commits: null };
  }
  const matchesHead = commits.some((c) => Boolean(c.sha && sameHead(c.sha, want)));
  if (!matchesHead) {
    return { headSha: null, commits: null };
  }
  return { headSha: want, commits };
}

/** Resolve the verified commit count for `currentHeadSha` — returns `null`
 *  (unknown) whenever no matching commit list was loaded for that exact head (OT-14.20). */
export function resolvePinnedPrCommitCount(
  state: PinnedPrCommitsState,
  currentHeadSha: string | null | undefined,
): number | null {
  const want = (currentHeadSha ?? '').trim();
  if (!want || !state.headSha || !state.commits) return null;
  return sameHead(state.headSha, want) ? state.commits.length : null;
}

export function describeMergeStrategyEffects(input: {
  provider: string | null | undefined;
  sourceBranch: string;
  targetBranch: string;
  headSha: string | null | undefined;
  commitCount: number | null | undefined;
  allowedStrategies?: readonly MergeStrategy[] | null;
  behindTarget?: boolean;
}): MergeStrategyHistoryMatrix {
  const provider = (input.provider ?? 'github').toLowerCase();
  const pin = createRevisionPin(input.headSha);
  const commitCountKnown =
    typeof input.commitCount === 'number' && Number.isInteger(input.commitCount) && input.commitCount > 0;
  const count = commitCountKnown ? (input.commitCount as number) : null;
  const headShort = shortRevision(input.headSha);
  const strategyAvailabilityKnown =
    Array.isArray(input.allowedStrategies) && input.allowedStrategies.length > 0;
  const allowedSet = strategyAvailabilityKnown
    ? new Set<MergeStrategy>(input.allowedStrategies!)
    : null;
  const availFor = (s: MergeStrategy): 'allowed' | 'disallowed' | 'unknown' =>
    !allowedSet ? 'unknown' : allowedSet.has(s) ? 'allowed' : 'disallowed';
  const isAllowed = (s: MergeStrategy): boolean => !allowedSet || allowedSet.has(s);
  const countText = count !== null ? plural(count, 'original commit') : 'an unknown number of commits';
  const countCommits = count !== null ? plural(count, 'commit') : 'PR commits (count unknown)';

  const effects: MergeStrategyHistoryEffect[] = [
    {
      strategy: 'merge',
      label: 'Merge commit',
      allowed: isAllowed('merge'),
      availability: availFor('merge'),
      disallowedReason: isAllowed('merge') ? null : 'Disabled by repository merge settings.',
      createsMergeCommit: true,
      preservesCommitShas: true,
      linearHistory: false,
      resultingCommitsOnTarget: count !== null ? count + 1 : null,
      failsIfBehindTarget: false,
      summary: `Preserves ${count !== null ? `all ${countText}` : countText} and adds 1 two-parent merge commit on ${input.targetBranch}.`,
      historyPreview: [
        `${input.targetBranch} ← M (merge ${input.sourceBranch}@${headShort})`,
        `  ├─ previous ${input.targetBranch} tip`,
        `  └─ ${count !== null ? plural(count, 'branch commit') : 'branch commits (count unknown)'} (SHAs unchanged)`,
      ],
      warnings: [],
    },
    {
      strategy: 'squash',
      label: 'Squash and merge',
      allowed: isAllowed('squash'),
      availability: availFor('squash'),
      disallowedReason: isAllowed('squash') ? null : 'Disabled by repository merge settings.',
      createsMergeCommit: false,
      preservesCommitShas: false,
      linearHistory: true,
      resultingCommitsOnTarget: 1,
      failsIfBehindTarget: false,
      summary: `Collapses ${countCommits} into 1 new commit on ${input.targetBranch} with a new SHA.`,
      historyPreview: [
        `${input.targetBranch} ← S (1 squashed commit from ${headShort})`,
        `  └─ linear history · original ${count !== null ? plural(count, 'commit SHA') : 'commit SHAs'} rewritten`,
      ],
      warnings:
        count === null || count > 1
          ? ['Do not keep committing to the same source branch after squash-merging; downstream stacked branches must be rebased.']
          : [],
    },
    provider === 'bitbucket'
      ? {
          strategy: 'rebase',
          label: 'Fast-forward',
          allowed: isAllowed('rebase'),
          availability: availFor('rebase'),
          disallowedReason: isAllowed('rebase') ? null : 'Disabled by repository merge settings.',
          createsMergeCommit: false,
          preservesCommitShas: true,
          linearHistory: true,
          resultingCommitsOnTarget: count,
          failsIfBehindTarget: true,
          summary: `Advances ${input.targetBranch} directly to ${headShort} with no merge commit (existing SHAs kept).`,
          historyPreview: [
            `${input.targetBranch} → ${headShort} (${count !== null ? plural(count, 'existing commit') : 'existing commits, count unknown'}, linear)`,
            `  └─ 0 merge commits · requires ${input.sourceBranch} to be up to date`,
          ],
          warnings: input.behindTarget
            ? [`Will fail because ${input.sourceBranch} is behind ${input.targetBranch}; rebase or update the branch first.`]
            : [],
        }
      : {
          strategy: 'rebase',
          label: 'Rebase and merge',
          allowed: isAllowed('rebase'),
          availability: availFor('rebase'),
          disallowedReason: isAllowed('rebase') ? null : 'Disabled by repository merge settings.',
          createsMergeCommit: false,
          preservesCommitShas: false,
          linearHistory: true,
          resultingCommitsOnTarget: count,
          failsIfBehindTarget: false,
          summary: `Replays ${count !== null ? `all ${plural(count, 'commit')}` : 'PR commits (count unknown)'} linearly onto ${input.targetBranch} with ${count !== null ? plural(count, 'new commit SHA') : 'new commit SHAs'}.`,
          historyPreview: [
            `${input.targetBranch} ← ${count !== null ? plural(count, 'replayed commit') : 'replayed commits (count unknown)'} (no merge commit)`,
            `  └─ linear history · every commit receives a new SHA`,
          ],
          warnings: [
            'Commit signatures and original SHAs change because each commit is rewritten onto the target tip.',
          ],
        },
  ];

  return {
    revisionPin: pin,
    commitCount: count,
    commitCountKnown,
    strategyAvailabilityKnown,
    sourceBranch: input.sourceBranch,
    targetBranch: input.targetBranch,
    effects,
  };
}

// ── OT-14.21: Detect a PR that duplicates a patch already merged elsewhere ──

export interface MergedPatchCandidate {
  id: string;
  label: string;
  prNumber?: number | null;
  mergeCommitSha: string;
  mergedAt?: string | null;
  url?: string | null;
  files: readonly Pick<FileDiff, 'path' | 'hunks' | 'fingerprint'>[];
}

export interface DuplicatePatchMatch {
  candidate: MergedPatchCandidate;
  kind: 'exact_duplicate' | 'partial_duplicate' | 'cherry_pick_trailer';
  overlapRatio: number;
  duplicatedPaths: string[];
  novelPaths: string[];
  detail: string;
}

export interface DuplicatePatchReport {
  revisionPin: RevisionPin;
  status: 'exact_duplicate' | 'partial_duplicate' | 'distinct' | 'unknown';
  matches: DuplicatePatchMatch[];
  /** Paths present in both PR and a merged candidate whose patch hunks/fingerprints were unavailable (OT-14.21). */
  unavailablePatchPaths: string[];
  headline: string;
}

/**
 * Compute a normalized content-based patch ID for a file's hunks/fingerprint.
 * Returns `null` when BOTH `hunks` and `fingerprint` are absent (unloaded/omitted
 * patch) so two unloaded patches at the same path are NEVER treated as equal
 * duplicates (OT-14.21).
 */
export function computeNormalizedFilePatchId(file: Pick<FileDiff, 'path' | 'hunks' | 'fingerprint'>): string | null {
  const lines: string[] = [];
  for (const h of file.hunks ?? []) {
    for (const l of h.lines ?? []) {
      if (l.origin === 'add' || l.origin === 'del') {
        lines.push(`${l.origin === 'add' ? '+' : '-'}${l.content.trimEnd()}`);
      }
    }
  }
  if (lines.length === 0) {
    const fp = (file.fingerprint ?? '').trim();
    return fp ? `fp:${file.path}:${fp}` : null;
  }
  const payload = `${file.path}\n${lines.join('\n')}`;
  let hash = 0x811c9dc5;
  for (let i = 0; i < payload.length; i++) {
    hash ^= payload.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return `pid:${file.path}:${(hash >>> 0).toString(16).padStart(8, '0')}`;
}

const CHERRY_PICK_RE = /\(cherry picked from commit ([0-9a-f]{7,40})\)/i;

export function detectDuplicateMergedPatch(input: {
  headSha: string;
  files: readonly Pick<FileDiff, 'path' | 'hunks' | 'fingerprint'>[];
  commits?: readonly Pick<PrCommit, 'sha' | 'subject'>[];
  mergedCandidates: readonly MergedPatchCandidate[];
}): DuplicatePatchReport {
  const pin = createRevisionPin(input.headSha);
  if (input.files.length === 0 || input.mergedCandidates.length === 0) {
    return {
      revisionPin: pin,
      status: 'distinct',
      matches: [],
      unavailablePatchPaths: [],
      headline: 'No duplicate merged patch detected.',
    };
  }

  const prPatchIds = new Map<string, string | null>();
  for (const f of input.files) prPatchIds.set(f.path, computeNormalizedFilePatchId(f));

  const cherryPickedShas = new Set<string>();
  for (const c of input.commits ?? []) {
    const m = CHERRY_PICK_RE.exec(c.subject);
    if (m) cherryPickedShas.add(m[1].toLowerCase());
  }

  const matches: DuplicatePatchMatch[] = [];
  const unavailableSet = new Set<string>();

  for (const cand of input.mergedCandidates) {
    const candIds = new Map<string, string | null>();
    for (const f of cand.files) candIds.set(f.path, computeNormalizedFilePatchId(f));

    const duplicatedPaths: string[] = [];
    const novelPaths: string[] = [];
    const candUnavailable: string[] = [];
    for (const [path, pid] of prPatchIds) {
      if (!candIds.has(path)) {
        novelPaths.push(path);
        continue;
      }
      const cpid = candIds.get(path) ?? null;
      if (pid === null || cpid === null) {
        // Same path touched by both, but patch content/fingerprint is unavailable on at least one side.
        candUnavailable.push(path);
        unavailableSet.add(path);
      } else if (cpid === pid) {
        duplicatedPaths.push(path);
      } else {
        novelPaths.push(path);
      }
    }

    const overlapRatio = prPatchIds.size > 0 ? duplicatedPaths.length / prPatchIds.size : 0;
    const isCherryPick = [...cherryPickedShas].some((s) => sameHead(s, cand.mergeCommitSha));

    if (
      duplicatedPaths.length === prPatchIds.size &&
      duplicatedPaths.length > 0 &&
      candUnavailable.length === 0
    ) {
      matches.push({
        candidate: cand,
        kind: 'exact_duplicate',
        overlapRatio: 1,
        duplicatedPaths,
        novelPaths: [],
        detail: `All ${plural(duplicatedPaths.length, 'changed file')} match patch already merged in ${cand.label} (${shortRevision(cand.mergeCommitSha)}).`,
      });
    } else if (duplicatedPaths.length > 0) {
      matches.push({
        candidate: cand,
        kind: 'partial_duplicate',
        overlapRatio,
        duplicatedPaths,
        novelPaths,
        detail: `${plural(duplicatedPaths.length, 'file')} already merged in ${cand.label}; ${plural(novelPaths.length, 'file')} remain novel.`,
      });
    } else if (isCherryPick) {
      matches.push({
        candidate: cand,
        kind: 'cherry_pick_trailer',
        overlapRatio,
        duplicatedPaths,
        novelPaths,
        detail: `Commit message cites cherry-pick from already-merged ${cand.label} (${shortRevision(cand.mergeCommitSha)}).`,
      });
    }
  }

  matches.sort((a, b) => b.overlapRatio - a.overlapRatio);
  const unavailablePatchPaths = [...unavailableSet].sort();
  const status: DuplicatePatchReport['status'] =
    matches.some((m) => m.kind === 'exact_duplicate')
      ? 'exact_duplicate'
      : matches.length > 0
        ? 'partial_duplicate'
        : unavailablePatchPaths.length > 0
          ? 'unknown'
          : 'distinct';

  const headline =
    status === 'exact_duplicate'
      ? `Duplicates patch already merged in ${matches[0].candidate.label}`
      : status === 'partial_duplicate'
        ? `Partially overlaps already-merged ${matches[0].candidate.label}`
        : status === 'unknown'
          ? `Patch comparison unknown (${plural(unavailablePatchPaths.length, 'shared path')} missing hunk data)`
          : 'No duplicate merged patch detected.';

  return { revisionPin: pin, status, matches, unavailablePatchPaths, headline };
}

export function verifyDuplicateActionRevision(
  report: DuplicatePatchReport,
  liveHeadSha: string | null | undefined,
): RevisionGuardVerdict {
  return evaluateRevisionPin(report.revisionPin, liveHeadSha, undefined, 'duplicate PR action');
}

/** True when any file in a summary-loaded diff lacks hunk & fingerprint data
 *  needed for exact duplicate-patch comparison (OT-14.21). */
export function needsFullPatchForDuplicateCheck(
  files: readonly Pick<FileDiff, 'path' | 'hunks' | 'fingerprint'>[],
): boolean {
  return files.some((f) => computeNormalizedFilePatchId(f) === null);
}

/** Load comparable pinned patch files for the current PR before running
 *  `detectDuplicateMergedPatch`: when the Files tab loaded a summary-only diff
 *  (no hunks/fingerprints), fetches the full pinned PR diff (`?rev=<headSha>`)
 *  so exact and partial duplicate matches work through the summary-loading path
 *  (OT-14.21). */
export async function loadComparablePrPatchFiles(input: {
  repoId: string;
  prNumber: number;
  headSha: string | null | undefined;
  summaryFiles: readonly Pick<FileDiff, 'path' | 'hunks' | 'fingerprint'>[];
  fetchFullDiff: (url: string) => Promise<{ files: readonly Pick<FileDiff, 'path' | 'hunks' | 'fingerprint'>[] } | null>;
}): Promise<readonly Pick<FileDiff, 'path' | 'hunks' | 'fingerprint'>[]> {
  if (input.summaryFiles.length === 0 || !needsFullPatchForDuplicateCheck(input.summaryFiles)) {
    return input.summaryFiles;
  }
  const pin = (input.headSha ?? '').trim();
  const url = `/repos/${encodeURIComponent(input.repoId)}/prs/${input.prNumber}/diff${pin ? `?rev=${encodeURIComponent(pin)}` : ''}`;
  const full = await input.fetchFullDiff(url).catch(() => null);
  if (full && Array.isArray(full.files) && full.files.length > 0) {
    return full.files;
  }
  return input.summaryFiles;
}

// ── OT-14.22: Link a reverted PR to its original acceptance evidence ────────
export {
  linkRevertedPrEvidence,
  resolveRevertedPrEvidence,
  type OriginalPrAcceptanceEvidence,
  type ResolveRevertChecksLike,
  type ResolveRevertLogCommitLike,
  type ResolveRevertOutcome,
  type ResolveRevertPrDetailLike,
  type RevertedPrEvidenceLink,
} from './prMergeIntelHelpers.ts';
