// Pending PR checks polling policy, stale-head guard, and check classification
// distinguishing failing, missing required, pending, passing, and neutral checks (OT-14.18).
// Pure TypeScript (no Svelte/DOM imports) so `node --test` tests every transition directly.
import type { PrCheck, PrChecksResp, PrDetail, PrMergeCheck } from '../../lib/api/types';
import { isCiCheck } from './pr-merge-checks.ts';

/** Adaptive poll interval while CI checks are pending for the visible PR head. */
export const PENDING_CHECKS_POLL_MS = 15_000;

export interface MissingRequiredCheck {
  key: string;
  label: string;
  detail: string | null;
}

export interface ClassifiedPrChecks {
  failing: PrCheck[];
  missingRequired: MissingRequiredCheck[];
  pending: PrCheck[];
  passing: PrCheck[];
  other: PrCheck[];
  counts: {
    failing: number;
    missingRequired: number;
    pending: number;
    passing: number;
    other: number;
    totalReported: number;
  };
}

/** True when any check in the checks payload is still pending / running. */
export function isChecksPending(checks: PrChecksResp | null | undefined): boolean {
  if (!checks) return false;
  if (checks.ci.state === 'pending') return true;
  return checks.checks.some((c) => c.state === 'pending');
}

/**
 * Whether adaptive checks polling should stay active for the visible PR revision.
 * Stops immediately once the PR is closed/merged or checks reach a terminal state.
 */
export function shouldPollChecks(
  pr: Pick<PrDetail, 'state' | 'ci_status' | 'head_sha'> | null | undefined,
  checks: PrChecksResp | null | undefined,
): boolean {
  if (!pr || pr.state !== 'open') return false;
  if (checks) return isChecksPending(checks);
  return pr.ci_status === 'pending';
}

/** True if a checks response belongs to an older PR or older head SHA and must be discarded. */
export function isStaleChecksResponse(
  req: { repoId: string; number: number; headSha: string },
  cur: { repoId: string; number: number; headSha: string | null | undefined },
): boolean {
  if (req.repoId !== cur.repoId || req.number !== cur.number) return true;
  const a = req.headSha.trim().toLowerCase();
  const b = (cur.headSha ?? '').trim().toLowerCase();
  return a !== b;
}

/** Merge-rule keys that represent review, task, conflict, or mixed branch-protection blockers (never pure missing CI checks). */
const NON_CI_OR_MIXED_KEY_RE =
  /^(approvals?|minimum[_ -]?approvals?|default[_ -]?reviewer[_ -]?approvals?|review(?:s|[_ -]?decision)?|no[_ -]?changes[_ -]?requested|changes[_ -]?requested|discussions?|threads?|tasks?|conflicts?|draft|rebase|up[_ -]?to[_ -]?date|dependencies|jira|mergeable|branch[_ -]?protection|codeowners|signed[_ -]?commits?|linear[_ -]?history)$/i;

/** Mixed branch-protection copy combining reviews and checks (e.g. GitHub's `mergeable_state == "blocked"`). */
const MIXED_PROTECTION_RE = /\b(reviews?\s+or\s+(?:required\s+)?checks?|branch\s+protection)\b/i;

/** Details describing running/pending or non-required checks rather than a missing required check. */
const PENDING_OR_NON_REQUIRED_DETAIL_RE = /\b(still\s+running|in\s+progress|non[- ]required)\b/i;

/** Explicit CI-only evidence in key, label, or detail (bare "required" or "missing" is NEVER enough). */
const EXPLICIT_CI_KEY_RE =
  /\b(pipeline|pipelines|workflow|required\s+check|status\s+check|check\s+run)\b/i;
const EXPLICIT_CI_TEXT_RE =
  /\b(status\s+check|check\s+run|ci\s+check|pipeline|required\s+check|required\s+build|successful\s+build|external\s+status\s+checks?)\b/i;

const GENERIC_AGGREGATE_KEY_RE =
  /^(all[_ -]?builds?([_ -]?passed)?|minimum[_ -]?successful[_ -]?builds?|ci|builds?|pipeline|pipelines|status[_ -]?checks?|statuses?|checks?|required[_ -]?status[_ -]?checks?)$/i;

function isCheckRequirement(mc: PrMergeCheck): boolean {
  const key = mc.key.trim();
  const normKey = key.replace(/[_-]+/g, ' ');
  const combinedText = `${mc.label} ${mc.detail ?? ''}`;
  // Never misclassify review/approval/task/conflict or mixed branch-protection rules as missing CI checks.
  if (NON_CI_OR_MIXED_KEY_RE.test(key) || MIXED_PROTECTION_RE.test(combinedText)) return false;
  // Never misclassify "still running", "in progress", or "non-required" summaries as missing required checks.
  if (PENDING_OR_NON_REQUIRED_DETAIL_RE.test(mc.detail ?? '')) return false;
  // Require explicit CI evidence on key or label/detail.
  return isCiCheck(mc) || EXPLICIT_CI_KEY_RE.test(normKey) || EXPLICIT_CI_TEXT_RE.test(combinedText);
}

function normCheckName(s: string): string {
  return s
    .toLowerCase()
    .replace(/^(required\s+(status\s+)?check|status\s+check|check\s+run|ci|status)[:\s/-]+/i, '')
    .replace(/["'“”`]/g, '')
    .replace(/\s+(has\s+not\s+reported|is\s+missing|is\s+required|expected|failed|pending).*$/i, '')
    .replace(/\s+/g, ' ')
    .trim();
}

function matchesReportedCheck(mc: PrMergeCheck, list: readonly PrCheck[]): boolean {
  const candidates = [normCheckName(mc.label), normCheckName(mc.key)].filter((x) => x.length >= 2);
  if (candidates.length === 0) return false;
  for (const ck of list) {
    const name = ck.name.toLowerCase().trim();
    const norm = normCheckName(ck.name);
    for (const cand of candidates) {
      if (name === cand || norm === cand) return true;
    }
  }
  return false;
}

function isExplicitMissingDetail(detail: string | null | undefined): boolean {
  if (!detail) return false;
  return /\b(expected|missing|not\s+reported|never\s+ran|waiting\s+for\s+status|no\s+status)\b/i.test(detail);
}

/** Extended checks response carrying authoritative head/base/merge-ref metadata (OT-14.18 / OT-14.19). */
export interface PrChecksRespWithMeta extends PrChecksResp {
  head_sha?: string | null;
  base_sha?: string | null;
  tested_sha?: string | null;
  ci_ref?: string | null;
  merge_commit_sha?: string | null;
  merge_checks?: PrMergeCheck[];
}

function sameCheckSha(a: string, b: string): boolean {
  const x = a.trim().toLowerCase();
  const y = b.trim().toLowerCase();
  if (!x || !y) return false;
  return x.length <= y.length ? y.startsWith(x) : x.startsWith(y);
}

/**
 * Validate that a checks response actually belongs to `expectedHeadSha` (OT-14.18).
 * Returns `false` when the provider resolved a newer remote head (e.g. B) while
 * local PR detail still shows A, preventing B's checks from being cached under A.
 */
export function isChecksPayloadForHead(
  checks: PrChecksResp | null | undefined,
  expectedHeadSha: string | null | undefined,
): boolean {
  const want = (expectedHeadSha ?? '').trim();
  const actual = ((checks as PrChecksRespWithMeta | null | undefined)?.head_sha ?? '').trim();
  if (!want || !actual) return true;
  return sameCheckSha(actual, want);
}

/** Parse required passing build count N from aggregate merge rules like "At least 1 successful build" or "0 of 2 successful". */
function parseRequiredBuildCount(mc: PrMergeCheck): number | null {
  const detailMatch = (mc.detail ?? '').match(/\b\d+\s+of\s+(\d+)\b/i);
  if (detailMatch) {
    const n = Number.parseInt(detailMatch[1], 10);
    if (Number.isInteger(n) && n > 0) return n;
  }
  const labelMatch = mc.label.match(/\bat\s+least\s+(\d+)\b/i);
  if (labelMatch) {
    const n = Number.parseInt(labelMatch[1], 10);
    if (Number.isInteger(n) && n > 0) return n;
  }
  return null;
}

/**
 * Partition reported CI checks and unmet required-check merge preconditions into
 * distinct failing, missingRequired, pending, passing, and neutral/skipped buckets.
 */
export function classifyPrChecks(
  pr: Pick<PrDetail, 'merge_checks' | 'head_sha'> | null | undefined,
  checks: PrChecksResp | null | undefined,
): ClassifiedPrChecks {
  const failing: PrCheck[] = [];
  const pending: PrCheck[] = [];
  const passing: PrCheck[] = [];
  const other: PrCheck[] = [];

  for (const c of checks?.checks ?? []) {
    if (c.state === 'failure') failing.push(c);
    else if (c.state === 'pending') pending.push(c);
    else if (c.state === 'success') passing.push(c);
    else other.push(c);
  }

  const reportedActive = [...failing, ...pending];
  const reportedAll = checks?.checks ?? [];
  const missingRequired: MissingRequiredCheck[] = [];

  // Prefer fresh merge_checks returned alongside the same-head checks snapshot (OT-14.18).
  const freshMergeChecks = (checks as PrChecksRespWithMeta | null | undefined)?.merge_checks;
  const effectiveMergeChecks =
    Array.isArray(freshMergeChecks) && freshMergeChecks.length > 0
      ? freshMergeChecks
      : (pr?.merge_checks ?? []);

  for (const mc of effectiveMergeChecks) {
    if (mc.passed || !isCheckRequirement(mc)) continue;
    // If a specific reported check is already failing or running, keep it in that bucket.
    if (matchesReportedCheck(mc, reportedActive)) continue;
    // Generic aggregate build rules ("All builds passed", Bitbucket `builds` "At least N successful builds"):
    const isGeneric = GENERIC_AGGREGATE_KEY_RE.test(mc.key.trim());
    if (isGeneric && !isExplicitMissingDetail(mc.detail) && (failing.length > 0 || pending.length > 0)) continue;
    // Reconcile generic aggregate build rules against live passing counts on the same head
    // (e.g. Bitbucket "0 of 1 successful" after 1 build passes without full PR reload — OT-14.18).
    if (isGeneric && !isExplicitMissingDetail(mc.detail) && passing.length > 0 && failing.length === 0 && pending.length === 0) {
      const reqCount = parseRequiredBuildCount(mc) ?? 1;
      if (passing.length >= reqCount) continue;
      missingRequired.push({
        key: mc.key,
        label: mc.label,
        detail: `${passing.length} of ${reqCount} successful`,
      });
      continue;
    }
    // If a specifically named check already passed on this head, don't flag it missing.
    if (!isGeneric && !isExplicitMissingDetail(mc.detail) && matchesReportedCheck(mc, passing)) continue;
    // Don't double-report when a specifically named check is already in reportedAll as neutral/skipped unless explicitly marked missing.
    if (!isGeneric && !isExplicitMissingDetail(mc.detail) && matchesReportedCheck(mc, reportedAll)) continue;
    missingRequired.push({
      key: mc.key,
      label: mc.label,
      detail: mc.detail ?? null,
    });
  }

  return {
    failing,
    missingRequired,
    pending,
    passing,
    other,
    counts: {
      failing: failing.length,
      missingRequired: missingRequired.length,
      pending: pending.length,
      passing: passing.length,
      other: other.length,
      totalReported: reportedAll.length,
    },
  };
}
