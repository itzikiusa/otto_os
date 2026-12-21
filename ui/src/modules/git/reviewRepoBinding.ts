// Pure repository-ownership & deduplication helpers for PR and local reviews.
// Keeps findings and finding actions bound to the reviewed repository's own
// workspace as the user switches active workspaces or repositories, restores
// running reviews on return, and guarantees strict 1:1 draft ↔ finding links.

import type { CommentTriage, Finding, Repo, Review, ReviewComment, ReviewTriage } from '../../lib/api/types';

export interface RepoOwnership {
  /** Reviewed repository id. */
  repoId: string;
  /** Owning workspace id read from the reviewed repository (never `ws.currentId`). */
  workspaceId: string | null;
  /** True only when the reviewed repository and its owning workspace are verified. */
  verified: boolean;
  /** Human-readable explanation when finding actions must stay disabled. */
  reason: string | null;
}

type RepoOwnerRow = Pick<Repo, 'id' | 'workspace_id'>;

/**
 * Resolve the owning workspace for `repoId` from the known repositories.
 * Never falls back to the currently selected workspace (`ws.currentId`): if
 * the repo cannot be matched or a loaded review belongs to a different repo,
 * ownership is unverified and finding actions stay disabled.
 */
export function resolveRepoOwnership(
  repoId: string,
  allRepos: readonly RepoOwnerRow[],
  workspaceRepos: readonly RepoOwnerRow[] = [],
  reviewRepoId?: string | null,
): RepoOwnership {
  const rid = (repoId ?? '').trim();
  if (!rid) {
    return {
      repoId: rid,
      workspaceId: null,
      verified: false,
      reason: 'Repository ownership could not be verified — finding actions are disabled.',
    };
  }
  const revRid = (reviewRepoId ?? '').trim();
  if (revRid && revRid !== rid) {
    return {
      repoId: rid,
      workspaceId: null,
      verified: false,
      reason: 'This review belongs to a different repository — finding actions are disabled.',
    };
  }
  const repo = allRepos.find((r) => r.id === rid) ?? workspaceRepos.find((r) => r.id === rid) ?? null;
  const wsId = (repo?.workspace_id ?? '').trim() || null;
  if (!repo || !wsId) {
    return {
      repoId: rid,
      workspaceId: null,
      verified: false,
      reason: 'Repository workspace ownership could not be verified — finding actions are disabled.',
    };
  }
  return {
    repoId: rid,
    workspaceId: wsId,
    verified: true,
    reason: null,
  };
}

/**
 * Verify that `finding` belongs to the reviewed repository, workspace, and
 * review before enabling triage or agent actions on it.
 */
export function findingMatchesOwner(
  finding: Pick<Finding, 'repo_id' | 'workspace_id' | 'review_id'>,
  expected: { repoId?: string | null; workspaceId?: string | null; reviewId?: string | null },
): boolean {
  const expWs = (expected.workspaceId ?? '').trim();
  if (!expWs) return false;
  const fWs = (finding.workspace_id ?? '').trim();
  if (fWs && fWs !== expWs) return false;
  const expRepo = (expected.repoId ?? '').trim();
  const fRepo = (finding.repo_id ?? '').trim();
  if (expRepo && fRepo && fRepo !== expRepo) return false;
  if (expRepo && !fRepo) return false;
  const expRev = (expected.reviewId ?? '').trim();
  const fRev = (finding.review_id ?? '').trim();
  if (expRev && fRev && fRev !== expRev) return false;
  return true;
}

/** Deduplicate reviews by `id`, preserving order (first occurrence wins). */
export function dedupeReviews(runs: readonly Review[]): Review[] {
  const seen = new Set<string>();
  const out: Review[] = [];
  for (const r of runs) {
    if (!r?.id || seen.has(r.id)) continue;
    seen.add(r.id);
    out.push(r);
  }
  return out;
}

/**
 * Insert or replace `updated` at the front of `history` without duplicating
 * its `id` (prevents a restored running review from also appearing in history).
 */
export function upsertReviewInHistory(history: readonly Review[], updated: Review): Review[] {
  return [updated, ...history.filter((r) => r.id !== updated.id)];
}

/** Active local review on load: restore any still-running review; clean slate otherwise. */
export function selectActiveLocalReview(runs: readonly Review[]): Review | null {
  return runs.find((r) => r.status === 'running') ?? null;
}

/** Active PR review on load: restore a running review first, else the latest run. */
export function selectActivePrReview(runs: readonly Review[]): Review | null {
  return runs.find((r) => r.status === 'running') ?? runs[0] ?? null;
}

/** Deduplicate review draft comments by `id`, preserving order. */
export function dedupeComments<T extends Pick<ReviewComment, 'id'>>(comments: readonly T[]): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const c of comments) {
    if (!c?.id || seen.has(c.id)) continue;
    seen.add(c.id);
    out.push(c);
  }
  return out;
}

/** Deduplicate persisted findings by `id`, preserving order. */
export function dedupeFindings<T extends Pick<Finding, 'id'>>(findings: readonly T[]): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const f of findings) {
    if (!f?.id || seen.has(f.id)) continue;
    seen.add(f.id);
    out.push(f);
  }
  return out;
}

/**
 * Build a strict 1:1 `comment_id -> CommentTriage` index for `expectedReviewId`:
 * - ignores triage payloads belonging to another review,
 * - keeps at most one triage row per `comment_id`,
 * - allows each non-null `finding_id` to link to at most ONE draft comment
 *   (any duplicate link to the same finding has `finding_id` cleared).
 */
export function dedupeTriageLinks(
  t: ReviewTriage | null,
  expectedReviewId?: string | null,
): Map<string, CommentTriage> {
  const out = new Map<string, CommentTriage>();
  if (!t) return out;
  const exp = (expectedReviewId ?? '').trim();
  if (exp && t.review_id && t.review_id !== exp) return out;
  const claimedFindings = new Set<string>();
  for (const row of t.comments ?? []) {
    if (!row?.comment_id || out.has(row.comment_id)) continue;
    if (row.finding_id) {
      if (claimedFindings.has(row.finding_id)) {
        out.set(row.comment_id, { ...row, finding_id: null });
      } else {
        claimedFindings.add(row.finding_id);
        out.set(row.comment_id, row);
      }
    } else {
      out.set(row.comment_id, row);
    }
  }
  return out;
}
