// OT-13.27: Keep an unreviewed base-branch update distinct from a push to the
// PR branch. Identifies changed integration results (merge commit, mergeability,
// behind count, freshness) and reports whether CI tested the current
// (headSha + baseSha) / mergeCommitSha combination before the user confirms.
import { plural } from '../../lib/plural.ts';
import {
  sameHead,
  unseenDetailText,
  unseenHead,
  unseenText,
  type AncestryCommit,
  type TrustedHeadComparison,
  type UnseenHead,
} from './pr-merge-gate.ts';

/** Distinct revision-movement states before confirming a PR merge. */
export type MergeRevisionChangeKind =
  | 'unchanged'
  | 'unread'
  | 'pr_head_pushed'
  | 'base_branch_advanced'
  | 'both_advanced';

/** Whether CI verified the current (headSha + baseSha) / mergeCommitSha combination. */
export type CombinedCiCoverage =
  | 'current_combination'
  | 'head_only_stale_base'
  | 'stale_head'
  | 'unknown';

export type BranchFreshness = 'fresh' | 'behind' | 'unknown';

/** Concrete integration-result changes observed between review time and merge confirmation. */
export interface IntegrationDelta {
  mergeCommitChanged: boolean;
  reviewedMergeCommitSha: string | null;
  liveMergeCommitSha: string | null;
  mergeableChanged: boolean;
  reviewedMergeable: boolean | null;
  liveMergeable: boolean | null;
  behindCountChanged: boolean;
  reviewedBehindBy: number | null;
  liveBehindBy: number | null;
  freshnessChanged: boolean;
  reviewedFreshness: BranchFreshness | null;
  liveFreshness: BranchFreshness | null;
  /** Human-readable list of every detected integration change. */
  summary: string[];
}

/** Evidence about which revision / combination CI actually executed against. */
export interface CiCombinationEvidence {
  /** PR head SHA CI ran against, when reported. */
  testedSha?: string | null;
  /** Base/target branch SHA CI ran against, when reported. */
  testedBaseSha?: string | null;
  /** Synthetic merge-commit SHA CI ran against (e.g. GitHub refs/pull/N/merge), when reported. */
  testedMergeCommitSha?: string | null;
  /** Aggregate CI state ('success' | 'failure' | 'pending' | 'none' | 'unknown'). */
  ciState?: string | null;
  /** Number of reported check runs / statuses. */
  totalChecks?: number;
}

/** Where a base/target branch SHA came from. Local-only refs may be stale
 *  compared to the remote forge (OT-13.27). */
export type BaseRevisionSource = 'forge' | 'local_fallback' | 'unavailable';

export interface RevisionChangeInput {
  reviewedHead: string | null;
  liveHead: string | null;
  reviewedBase?: string | null;
  liveBase?: string | null;
  /** Source of `reviewedBase` (defaults to `'forge'` when omitted for back-compat). */
  reviewedBaseSource?: BaseRevisionSource;
  /** Source of `liveBase` (defaults to `'forge'` when omitted for back-compat). */
  liveBaseSource?: BaseRevisionSource;
  targetBranch?: string | null;
  reviewedMergeCommitSha?: string | null;
  liveMergeCommitSha?: string | null;
  reviewedMergeable?: boolean | null;
  liveMergeable?: boolean | null;
  reviewedBehindBy?: number | null;
  liveBehindBy?: number | null;
  reviewedFreshness?: BranchFreshness | null;
  liveFreshness?: BranchFreshness | null;
  commits?: readonly AncestryCommit[] | null;
  comparison?: TrustedHeadComparison | null;
  ci?: CiCombinationEvidence | null;
}

/** Whether the target/base branch revision identity could be verified between review and merge. */
export type BaseIdentityStatus =
  | 'verified_unchanged'
  | 'verified_moved'
  | 'inferred_moved'
  | 'unverifiable_local_only'
  | 'unavailable';

export interface RevisionChangeAssessment {
  kind: MergeRevisionChangeKind;
  /** Head-only review gate state (exact backward compatibility with UnseenHead). */
  head: UnseenHead;
  /** True when the target/base branch advanced since review time. */
  baseMoved: boolean;
  /** Explicit target-base identity availability / comparison status (OT-13.27). */
  baseIdentityStatus: BaseIdentityStatus;
  baseIdentityLabel: string;
  reviewedBase: string | null;
  liveBase: string | null;
  targetBranch: string;
  integration: IntegrationDelta;
  ciCoverage: CombinedCiCoverage;
  ciCoverageLabel: string;
  ciCoverageDetail: string;
  /** True when Merge must wait for an explicit user acknowledgment checkbox. */
  requiresAck: boolean;
  ackLabel: string;
  headline: string;
  detail: string;
}

/** Optional provider fields that newer daemons / forges may attach to PR / checks / readiness payloads. */
export interface PrRevisionMeta {
  headSha: string | null;
  baseSha: string | null;
  mergeCommitSha: string | null;
  mergeable: boolean | null;
  behindBy: number | null;
  freshness: BranchFreshness | null;
  ci: CiCombinationEvidence;
}

function cleanSha(v: unknown): string | null {
  if (typeof v !== 'string') return null;
  const t = v.trim();
  return t.length > 0 ? t : null;
}

function cleanInt(v: unknown): number | null {
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 ? v : null;
}

function shortSha(sha: string | null): string {
  return sha ? sha.slice(0, 7) : 'unknown';
}

/** Extract optional base/merge-commit/CI-combination metadata from PR, readiness, and checks payloads. */
export function extractPrRevisionMeta(
  detail: Record<string, unknown> | null | undefined,
  readiness?: Record<string, unknown> | null,
  checks?: Record<string, unknown> | null,
): PrRevisionMeta {
  const d = detail ?? {};
  const r = readiness ?? {};
  const c = checks ?? {};
  const ciObj = (c.ci && typeof c.ci === 'object' ? (c.ci as Record<string, unknown>) : {}) as Record<string, unknown>;
  const checkArr = Array.isArray(c.checks) ? c.checks : [];

  const headSha = cleanSha(d.head_sha);
  const baseSha = cleanSha(d.base_sha) ?? cleanSha(r.base_sha) ?? cleanSha(c.base_sha);
  const mergeCommitSha =
    cleanSha(d.merge_commit_sha) ?? cleanSha(r.merge_commit_sha) ?? cleanSha(c.merge_commit_sha);
  const mergeable =
    typeof r.mergeable === 'boolean'
      ? r.mergeable
      : typeof d.mergeable === 'boolean'
        ? d.mergeable
        : null;
  const behindBy = cleanInt(r.behind_by) ?? cleanInt(d.behind_by);
  const rawFresh = r.branch_freshness;
  const freshness: BranchFreshness | null =
    rawFresh === 'fresh' || rawFresh === 'behind' || rawFresh === 'unknown' ? rawFresh : null;

  const ci: CiCombinationEvidence = {
    testedSha: cleanSha(c.head_sha) ?? cleanSha(c.tested_sha) ?? cleanSha(ciObj.head_sha),
    testedBaseSha: cleanSha(c.tested_base_sha) ?? cleanSha(ciObj.base_sha),
    testedMergeCommitSha: cleanSha(c.tested_merge_commit_sha) ?? cleanSha(ciObj.merge_commit_sha),
    ciState: typeof ciObj.state === 'string' ? ciObj.state : null,
    totalChecks: checkArr.length,
  };

  return { headSha, baseSha, mergeCommitSha, mergeable, behindBy, freshness, ci };
}

/** Find a target branch tip SHA from local git log entries carrying `refs` (e.g. `origin/main` or `main`). */
export function findTargetBranchSha(
  commits: readonly { sha: string; refs?: readonly string[] }[] | null | undefined,
  targetBranch: string | null | undefined,
): string | null {
  const branch = (targetBranch ?? '').trim();
  if (!branch || !commits || commits.length === 0) return null;
  let localMatch: string | null = null;
  for (const c of commits) {
    const refs = c.refs ?? [];
    for (const raw of refs) {
      const ref = raw.replace(/^HEAD\s*->\s*/, '').trim();
      if (ref === `origin/${branch}` || ref === `refs/remotes/origin/${branch}`) {
        return cleanSha(c.sha);
      }
      if (!localMatch && (ref === branch || ref === `refs/heads/${branch}`)) {
        localMatch = cleanSha(c.sha);
      }
    }
  }
  return localMatch;
}

function buildIntegrationDelta(input: RevisionChangeInput, targetBranch: string): IntegrationDelta {
  const reviewedMergeCommitSha = cleanSha(input.reviewedMergeCommitSha);
  const liveMergeCommitSha = cleanSha(input.liveMergeCommitSha);
  const mergeCommitChanged =
    reviewedMergeCommitSha !== null &&
    liveMergeCommitSha !== null &&
    !sameHead(reviewedMergeCommitSha, liveMergeCommitSha);

  const reviewedMergeable = input.reviewedMergeable ?? null;
  const liveMergeable = input.liveMergeable ?? null;
  const mergeableChanged =
    reviewedMergeable !== null && liveMergeable !== null && reviewedMergeable !== liveMergeable;

  const reviewedBehindBy = cleanInt(input.reviewedBehindBy);
  const liveBehindBy = cleanInt(input.liveBehindBy);
  const behindCountChanged =
    reviewedBehindBy !== null && liveBehindBy !== null && reviewedBehindBy !== liveBehindBy;

  const reviewedFreshness = input.reviewedFreshness ?? null;
  const liveFreshness = input.liveFreshness ?? null;
  const freshnessChanged =
    reviewedFreshness !== null &&
    liveFreshness !== null &&
    reviewedFreshness !== 'unknown' &&
    liveFreshness !== 'unknown' &&
    reviewedFreshness !== liveFreshness;

  const summary: string[] = [];
  if (mergeCommitChanged) {
    summary.push(`Merge commit changed (${shortSha(reviewedMergeCommitSha)} → ${shortSha(liveMergeCommitSha)})`);
  }
  if (mergeableChanged) {
    summary.push(
      liveMergeable === false
        ? 'Mergeability changed: conflicts introduced against updated base'
        : 'Mergeability changed: PR is now mergeable',
    );
  }
  if (behindCountChanged && reviewedBehindBy !== null && liveBehindBy !== null) {
    summary.push(`Behind ${targetBranch}: ${reviewedBehindBy} → ${plural(liveBehindBy, 'commit')}`);
  }
  if (freshnessChanged && !behindCountChanged) {
    summary.push(
      liveFreshness === 'behind'
        ? `Branch is now behind ${targetBranch}`
        : `Branch is now up to date with ${targetBranch}`,
    );
  }

  return {
    mergeCommitChanged,
    reviewedMergeCommitSha,
    liveMergeCommitSha,
    mergeableChanged,
    reviewedMergeable,
    liveMergeable,
    behindCountChanged,
    reviewedBehindBy,
    liveBehindBy,
    freshnessChanged,
    reviewedFreshness,
    liveFreshness,
    summary,
  };
}

function evaluateCiCoverage(
  kind: MergeRevisionChangeKind,
  liveHead: string | null,
  reviewedHead: string | null,
  liveBase: string | null,
  liveMergeCommitSha: string | null,
  ci: CiCombinationEvidence | null | undefined,
  targetBranch: string,
): { coverage: CombinedCiCoverage; label: string; detail: string } {
  const testedSha = cleanSha(ci?.testedSha);
  const testedBaseSha = cleanSha(ci?.testedBaseSha);
  const testedMergeSha = cleanSha(ci?.testedMergeCommitSha);
  const ciState = ci?.ciState ?? null;
  const hasReportedChecks = (ci?.totalChecks ?? 0) > 0 || (ciState !== null && ciState !== 'none' && ciState !== 'unknown');

  const matchesCurrentMergeCommit =
    testedMergeSha !== null && liveMergeCommitSha !== null && sameHead(testedMergeSha, liveMergeCommitSha);
  const matchesCurrentHeadAndBase =
    testedBaseSha !== null &&
    liveBase !== null &&
    sameHead(testedBaseSha, liveBase) &&
    (testedSha === null || liveHead === null || sameHead(testedSha, liveHead));

  if (kind === 'base_branch_advanced') {
    if (matchesCurrentMergeCommit || matchesCurrentHeadAndBase) {
      return {
        coverage: 'current_combination',
        label: 'CI tested current combination',
        detail: matchesCurrentMergeCommit
          ? `CI verified merge commit ${shortSha(testedMergeSha)} combining PR head ${shortSha(liveHead)} with updated ${targetBranch} (${shortSha(liveBase)}).`
          : `CI verified PR head ${shortSha(liveHead)} against updated ${targetBranch} (${shortSha(liveBase)}).`,
      };
    }
    if (
      (testedBaseSha !== null && liveBase !== null && !sameHead(testedBaseSha, liveBase)) ||
      (testedMergeSha !== null && liveMergeCommitSha !== null && !sameHead(testedMergeSha, liveMergeCommitSha)) ||
      hasReportedChecks
    ) {
      return {
        coverage: 'head_only_stale_base',
        label: 'CI ran on an older base — current combination untested',
        detail: testedBaseSha
          ? `Reported checks ran against ${targetBranch} ${shortSha(testedBaseSha)}, not current ${shortSha(liveBase)}. PR head ${shortSha(liveHead)} itself did not change.`
          : `Reported checks ran for PR head ${shortSha(liveHead)} before ${targetBranch} moved to ${shortSha(liveBase)}, so the current merged result has not been tested by CI.`,
      };
    }
    return {
      coverage: 'unknown',
      label: 'CI combination coverage unknown',
      detail: `Couldn’t verify whether CI ran against the updated ${targetBranch} (${shortSha(liveBase)}).`,
    };
  }

  if (kind === 'pr_head_pushed' || kind === 'both_advanced') {
    if (matchesCurrentMergeCommit || matchesCurrentHeadAndBase) {
      return {
        coverage: 'current_combination',
        label: 'CI tested current combination',
        detail: `CI ran on the latest PR head ${shortSha(liveHead)} with current ${targetBranch}.`,
      };
    }
    if (testedSha && reviewedHead && sameHead(testedSha, reviewedHead)) {
      return {
        coverage: 'stale_head',
        label: 'CI ran on an older PR head',
        detail: `Checks ran on ${shortSha(testedSha)}, before the PR head moved to ${shortSha(liveHead)}.`,
      };
    }
    if (kind === 'both_advanced' && hasReportedChecks) {
      return {
        coverage: 'head_only_stale_base',
        label: 'CI has not verified the current head + base combination',
        detail: `Both PR head and ${targetBranch} changed; reported checks do not prove the current combined merge commit was tested.`,
      };
    }
    return {
      coverage: 'unknown',
      label: 'CI revision coverage unknown',
      detail: 'Unable to confirm whether reported CI checks match the current PR head and target base.',
    };
  }

  if (matchesCurrentMergeCommit || matchesCurrentHeadAndBase) {
    return {
      coverage: 'current_combination',
      label: 'CI tested current combination',
      detail: `CI verified PR head ${shortSha(liveHead)} against current ${targetBranch}.`,
    };
  }
  if (hasReportedChecks && (!testedSha || !liveHead || sameHead(testedSha, liveHead))) {
    return {
      coverage: 'unknown',
      label: 'CI combination unavailable (head-only checks reported)',
      detail: `Reported checks ran for PR head ${shortSha(liveHead)}, but the provider did not report which ${targetBranch} or merge commit was tested.`,
    };
  }
  return {
    coverage: 'unknown',
    label: 'CI combination coverage unavailable',
    detail: `No CI checks have reported which (head + ${targetBranch}) combination was tested yet.`,
  };
}

/**
 * Assess whether the PR head moved, the target/base branch advanced, or both,
 * surface concrete integration deltas, and verify whether CI tested the current
 * (head + base) combination before the user confirms merge.
 */
export function assessMergeRevisionChange(input: RevisionChangeInput): RevisionChangeAssessment {
  const targetBranch = (input.targetBranch ?? '').trim() || 'base branch';
  const head = unseenHead(input.liveHead, input.reviewedHead, input.commits ?? null, input.comparison);
  const reviewedBase = cleanSha(input.reviewedBase);
  const liveBase = cleanSha(input.liveBase);
  const integration = buildIntegrationDelta(input, targetBranch);

  const baseShaMoved =
    reviewedBase !== null && liveBase !== null && !sameHead(reviewedBase, liveBase);
  const inferredBaseMoved =
    !head.moved &&
    (integration.mergeCommitChanged ||
      (integration.behindCountChanged &&
        integration.liveBehindBy !== null &&
        integration.reviewedBehindBy !== null &&
        integration.liveBehindBy > integration.reviewedBehindBy) ||
      (integration.reviewedFreshness === 'fresh' && integration.liveFreshness === 'behind'));
  const baseMoved = baseShaMoved || inferredBaseMoved;
  const liveFromLocalFallback = input.liveBaseSource === 'local_fallback';
  const reviewedFromLocalFallback = input.reviewedBaseSource === 'local_fallback';
  const localOnlyUnverifiable =
    !baseMoved && (liveFromLocalFallback || reviewedFromLocalFallback);

  const baseIdentityStatus: BaseIdentityStatus = baseShaMoved
    ? 'verified_moved'
    : inferredBaseMoved
      ? 'inferred_moved'
      : localOnlyUnverifiable
        ? 'unverifiable_local_only'
        : reviewedBase !== null && liveBase !== null
          ? 'verified_unchanged'
          : 'unavailable';

  const baseIdentityLabel =
    baseIdentityStatus === 'verified_moved'
      ? `${targetBranch} moved (${shortSha(reviewedBase)} → ${shortSha(liveBase)})`
      : baseIdentityStatus === 'inferred_moved'
        ? `${targetBranch} updated since review (exact base SHA unavailable)`
        : baseIdentityStatus === 'unverifiable_local_only'
          ? `${targetBranch} freshness unverifiable (local ref ${shortSha(liveBase ?? reviewedBase)} only — remote forge target SHA unavailable)`
          : baseIdentityStatus === 'verified_unchanged'
            ? `${targetBranch} unchanged at ${shortSha(liveBase)}`
            : liveBase
              ? `${targetBranch} at ${shortSha(liveBase)} (reviewed base SHA unavailable)`
              : `${targetBranch} revision unavailable`;

  let kind: MergeRevisionChangeKind;
  if (head.moved && baseMoved) kind = 'both_advanced';
  else if (head.moved) kind = 'pr_head_pushed';
  else if (baseMoved) kind = 'base_branch_advanced';
  else if (head.status === 'unread') kind = 'unread';
  else kind = 'unchanged';

  const { coverage: ciCoverage, label: ciCoverageLabel, detail: ciCoverageDetail } = evaluateCiCoverage(
    kind,
    head.liveHead,
    head.reviewedHead,
    liveBase,
    integration.liveMergeCommitSha,
    input.ci,
    targetBranch,
  );

  if (kind === 'base_branch_advanced') {
    const needsBaseAck =
      ciCoverage !== 'current_combination' || integration.liveMergeable === false || integration.mergeableChanged;
    const headline = `${targetBranch} advanced — PR head unchanged`;
    const detail = `The PR branch head (${shortSha(head.liveHead)}) did not change since your review, but ${targetBranch} moved${reviewedBase && liveBase ? ` from ${shortSha(reviewedBase)} to ${shortSha(liveBase)}` : ''}. Check the integration changes and CI combination status before merging.`;
    const ackLabel =
      ciCoverage !== 'current_combination'
        ? `Merge onto updated ${targetBranch} without fresh combined CI`
        : `Merge onto updated ${targetBranch}`;
    return {
      kind,
      head,
      baseMoved,
      baseIdentityStatus,
      baseIdentityLabel,
      reviewedBase,
      liveBase,
      targetBranch,
      integration,
      ciCoverage,
      ciCoverageLabel,
      ciCoverageDetail,
      requiresAck: needsBaseAck,
      ackLabel,
      headline,
      detail,
    };
  }

  if (kind === 'both_advanced') {
    const headline = `Both PR head and ${targetBranch} changed since your review`;
    const detail = `${unseenDetailText(head)} In addition, ${targetBranch} moved${reviewedBase && liveBase ? ` (${shortSha(reviewedBase)} → ${shortSha(liveBase)})` : ''}.`;
    return {
      kind,
      head,
      baseMoved,
      baseIdentityStatus,
      baseIdentityLabel,
      reviewedBase,
      liveBase,
      targetBranch,
      integration,
      ciCoverage,
      ciCoverageLabel,
      ciCoverageDetail,
      requiresAck: true,
      ackLabel: `Merge including unreviewed PR commits and updated ${targetBranch}`,
      headline,
      detail,
    };
  }

  if (kind === 'pr_head_pushed') {
    return {
      kind,
      head,
      baseMoved: false,
      baseIdentityStatus,
      baseIdentityLabel,
      reviewedBase,
      liveBase,
      targetBranch,
      integration,
      ciCoverage,
      ciCoverageLabel,
      ciCoverageDetail,
      requiresAck: true,
      ackLabel: 'Merge including changes I have not reviewed',
      headline: unseenText(head),
      detail: unseenDetailText(head),
    };
  }

  if (baseIdentityStatus === 'unverifiable_local_only' && kind === 'unchanged') {
    return {
      kind,
      head,
      baseMoved: false,
      baseIdentityStatus,
      baseIdentityLabel,
      reviewedBase,
      liveBase,
      targetBranch,
      integration,
      ciCoverage,
      ciCoverageLabel,
      ciCoverageDetail,
      requiresAck: true,
      ackLabel: `Merge without verified remote ${targetBranch} revision`,
      headline: `${targetBranch} remote revision could not be verified`,
      detail: `Only local checkout refs (${shortSha(liveBase ?? reviewedBase)}) were available; ${targetBranch} may have advanced on the forge since your review. Fetch or confirm before merging.`,
    };
  }

  return {
    kind,
    head,
    baseMoved: false,
    baseIdentityStatus,
    baseIdentityLabel,
    reviewedBase,
    liveBase,
    targetBranch,
    integration,
    ciCoverage,
    ciCoverageLabel,
    ciCoverageDetail,
    requiresAck: false,
    ackLabel: '',
    headline: unseenText(head),
    detail: unseenDetailText(head),
  };
}
