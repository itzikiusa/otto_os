// Revert PR acceptance-evidence resolution & linking helpers (OT-14.22).
// Re-exported from `prMergeIntel.ts`.

import type { PrCommit } from '../../lib/api/types';
import { sameHead } from './pr-merge-gate.ts';
import { createRevisionPin, shortRevision, type RevisionPin } from './prRevisionGuard.ts';

export interface OriginalPrAcceptanceEvidence {
  prNumber: number;
  title: string;
  url?: string | null;
  mergeCommitSha: string;
  mergedAt?: string | null;
  approvedBy: string[];
  ciVerdict: string;
  linkedTaskKey?: string | null;
  proofPackSummary?: string | null;
  reviewRunId?: string | null;
  /** True only when `mergeCommitSha` was verified against the original merge commit (never substituted from `head_sha`, OT-14.22). */
  mergeCommitVerified?: boolean;
}

export interface RevertedPrEvidenceLink {
  revisionPin: RevisionPin;
  isRevertPr: boolean;
  revertedCommitSha: string | null;
  revertedPrNumber: number | null;
  originalEvidence: OriginalPrAcceptanceEvidence | null;
  evidenceStatus: 'verified' | 'unavailable' | 'not_revert';
  unavailableReason: string | null;
  headline: string;
  detail: string;
}

const REVERT_COMMIT_RE = /This reverts commit\s+([0-9a-f]{7,40})/i;
const REVERT_PR_RE = /(?:This reverts pull request|Revert\s+["“].*?\(#)(\d+)/i;
const REVERT_TITLE_RE = /^Revert\s+["“](.+?)["”]/i;
const COMMIT_PR_NUMBER_RE = /(?:Merge pull request #(\d+)|\(#(\d+)\))/i;

export interface ResolveRevertPrDetailLike {
  number: number;
  title: string;
  url?: string | null;
  source_branch?: string;
  head_sha?: string | null;
  merge_commit_sha?: string | null;
  updated_at?: string;
  approved_by?: readonly string[];
  reviewers?: readonly { name: string; approved: boolean }[];
  ci_status?: string | null;
}

export interface ResolveRevertChecksLike {
  ci?: { state?: string } | null;
  head_sha?: string | null;
  tested_sha?: string | null;
  merge_commit_sha?: string | null;
}

export interface ResolveRevertLogCommitLike {
  sha: string;
  subject: string;
}

export interface ResolveRevertOutcome {
  evidence: OriginalPrAcceptanceEvidence | null;
  unavailableReason: string | null;
}

/**
 * Resolve and VERIFY original acceptance evidence for BOTH revert message forms
 * (OT-14.22):
 *   1. Standard SHA-only `This reverts commit <sha>.` (resolves `<sha>` via
 *      local log PR reference and/or merged PR `merge_commit_sha` lookup).
 *   2. PR-number revert `Revert "..." (#N)` / `This reverts pull request #N`.
 *
 * NEVER substitutes `origPr.head_sha` as `mergeCommitSha`: verifies the actual
 * merge commit SHA first, and only attributes CI verdicts that tested the
 * verified merge commit (reporting unavailable when squash-merge or missing
 * merge metadata prevents verification).
 */
export async function resolveRevertedPrEvidence(
  probe: Pick<RevertedPrEvidenceLink, 'isRevertPr' | 'revertedPrNumber' | 'revertedCommitSha'>,
  deps: {
    getPr: (prNumber: number) => Promise<ResolveRevertPrDetailLike | null>;
    getChecks: (prNumber: number) => Promise<ResolveRevertChecksLike | null>;
    listMergedPrs: () => Promise<readonly ResolveRevertPrDetailLike[]>;
    getLocalLog?: () => Promise<readonly ResolveRevertLogCommitLike[]>;
  },
): Promise<ResolveRevertOutcome> {
  if (!probe.isRevertPr) return { evidence: null, unavailableReason: null };

  let candidatePrNumber: number | null = probe.revertedPrNumber;
  const revertedSha = probe.revertedCommitSha?.trim() || null;

  if (candidatePrNumber === null && revertedSha) {
    if (deps.getLocalLog) {
      const logCommits = await deps.getLocalLog().catch(() => [] as ResolveRevertLogCommitLike[]);
      const hit = logCommits.find((c) => sameHead(c.sha, revertedSha));
      if (hit) {
        const m = COMMIT_PR_NUMBER_RE.exec(hit.subject);
        const rawNum = m?.[1] ?? m?.[2];
        if (rawNum) candidatePrNumber = Number.parseInt(rawNum, 10);
      }
    }
    if (candidatePrNumber === null) {
      const mergedPrs = await deps.listMergedPrs().catch(() => [] as ResolveRevertPrDetailLike[]);
      for (const mp of mergedPrs) {
        if (mp.merge_commit_sha && sameHead(mp.merge_commit_sha, revertedSha)) {
          candidatePrNumber = mp.number;
          break;
        }
        const chk = await deps.getChecks(mp.number).catch(() => null);
        if (chk?.merge_commit_sha && sameHead(chk.merge_commit_sha, revertedSha)) {
          candidatePrNumber = mp.number;
          break;
        }
      }
    }
  }

  if (candidatePrNumber === null) {
    return {
      evidence: null,
      unavailableReason: revertedSha
        ? `Couldn’t map reverted commit ${shortRevision(revertedSha)} to an original merged PR.`
        : 'Original PR number and merge commit SHA could not be determined from this revert.',
    };
  }

  const [origPr, origChecks] = await Promise.all([
    deps.getPr(candidatePrNumber).catch(() => null),
    deps.getChecks(candidatePrNumber).catch(() => null),
  ]);
  if (!origPr) {
    return {
      evidence: null,
      unavailableReason: `Original PR #${candidatePrNumber} could not be loaded from the forge.`,
    };
  }

  const reportedMergeSha =
    (origChecks?.merge_commit_sha ?? origPr.merge_commit_sha ?? '').trim() || null;

  if (!reportedMergeSha) {
    return {
      evidence: null,
      unavailableReason: `Original PR #${origPr.number} did not report a verified merge commit SHA (refusing to substitute pre-merge head ${shortRevision(origPr.head_sha)}).`,
    };
  }

  if (revertedSha && !sameHead(reportedMergeSha, revertedSha)) {
    return {
      evidence: null,
      unavailableReason: `Reverted commit ${shortRevision(revertedSha)} does not match PR #${origPr.number}’s merge commit ${shortRevision(reportedMergeSha)}; merge-time evidence is unavailable.`,
    };
  }

  const testedSha = (origChecks?.tested_sha ?? '').trim() || null;
  const checksVerifiedForMerge =
    testedSha !== null && sameHead(testedSha, reportedMergeSha);
  const ciVerdict = checksVerifiedForMerge
    ? (origChecks?.ci?.state ?? 'unavailable')
    : 'unavailable (checks not verified for merge commit)';

  const approvers = origPr.approved_by?.length
    ? [...origPr.approved_by]
    : (origPr.reviewers ?? []).filter((r) => r.approved).map((r) => r.name);
  const taskMatch = /\b([A-Z][A-Z0-9]{1,9}-\d+)\b/.exec(
    `${origPr.title} ${origPr.source_branch ?? ''}`,
  );

  return {
    evidence: {
      prNumber: origPr.number,
      title: origPr.title,
      url: origPr.url ?? null,
      mergeCommitSha: reportedMergeSha,
      mergedAt: origPr.updated_at ?? null,
      approvedBy: approvers,
      ciVerdict,
      linkedTaskKey: taskMatch?.[1] ?? null,
      mergeCommitVerified: true,
    },
    unavailableReason: null,
  };
}

export function linkRevertedPrEvidence(input: {
  headSha: string;
  title: string;
  description: string;
  commits?: readonly Pick<PrCommit, 'sha' | 'subject'>[];
  knownEvidence: readonly OriginalPrAcceptanceEvidence[];
  unavailableReason?: string | null;
}): RevertedPrEvidenceLink {
  const pin = createRevisionPin(input.headSha);
  const corpus = [
    input.title,
    input.description,
    ...(input.commits ?? []).map((c) => c.subject),
  ].join('\n');

  const commitMatch = REVERT_COMMIT_RE.exec(corpus);
  const prMatch = REVERT_PR_RE.exec(corpus);
  const titleMatch = REVERT_TITLE_RE.exec(input.title.trim());

  const revertedCommitSha = commitMatch?.[1] ?? null;
  const revertedPrNumber = prMatch ? Number.parseInt(prMatch[1], 10) : null;
  const isRevertPr = Boolean(revertedCommitSha || revertedPrNumber || titleMatch);

  if (!isRevertPr) {
    return {
      revisionPin: pin,
      isRevertPr: false,
      revertedCommitSha: null,
      revertedPrNumber: null,
      originalEvidence: null,
      evidenceStatus: 'not_revert',
      unavailableReason: null,
      headline: 'Not a revert pull request',
      detail: 'No revert markers detected in title, description, or commit messages.',
    };
  }

  let matched: OriginalPrAcceptanceEvidence | null = null;
  if (revertedPrNumber !== null) {
    matched = input.knownEvidence.find((e) => e.prNumber === revertedPrNumber) ?? null;
  }
  if (!matched && revertedCommitSha) {
    matched =
      input.knownEvidence.find((e) => sameHead(e.mergeCommitSha, revertedCommitSha)) ?? null;
  }
  if (!matched && titleMatch) {
    const origTitle = titleMatch[1].trim().toLowerCase();
    matched =
      input.knownEvidence.find((e) => origTitle.includes(e.title.trim().toLowerCase())) ?? null;
  }

  if (matched) {
    const approvers =
      matched.approvedBy.length > 0 ? matched.approvedBy.join(', ') : 'no recorded approvers';
    return {
      revisionPin: pin,
      isRevertPr: true,
      revertedCommitSha: revertedCommitSha ?? matched.mergeCommitSha,
      revertedPrNumber: matched.prNumber,
      originalEvidence: matched,
      evidenceStatus: 'verified',
      unavailableReason: null,
      headline: `Reverts PR #${matched.prNumber} (“${matched.title}”)`,
      detail: `Original acceptance evidence: approved by ${approvers} · CI ${matched.ciVerdict} at merge ${shortRevision(matched.mergeCommitSha)}${matched.linkedTaskKey ? ` · task ${matched.linkedTaskKey}` : ''}.`,
    };
  }

  const unavailableReason =
    input.unavailableReason ??
    'Original merge-time acceptance evidence is unavailable.';
  return {
    revisionPin: pin,
    isRevertPr: true,
    revertedCommitSha,
    revertedPrNumber,
    originalEvidence: null,
    evidenceStatus: 'unavailable',
    unavailableReason,
    headline: revertedPrNumber
      ? `Reverts PR #${revertedPrNumber} (original acceptance evidence unavailable)`
      : `Reverts commit ${shortRevision(revertedCommitSha)} (evidence unavailable)`,
    detail: unavailableReason,
  };
}
