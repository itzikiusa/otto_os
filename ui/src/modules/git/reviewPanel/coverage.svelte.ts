import { api } from '../../../lib/api/client';
import type { Review, ReviewComment, PrDetail, FileDiff } from '../../../lib/api/types';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import {
  classifyDiffRespBinaryVsText,
  classifyResumeGapsOutcome,
  evaluateGeneratedFileCap,
  type ContentClassificationReport,
  type GeneratedCapDecision,
  type GeneratedFileCapPolicy,
} from '../reviewScopeHygiene';

interface CoverageSource {
  readonly repoId: string;
  readonly prNumber: number;
  readonly review: Review | null;
  readonly disposed: boolean;
  readonly snippetFiles: ReadonlyMap<string, FileDiff>;
  readonly uniqueComments: readonly ReviewComment[];
  adoptReview(review: Review): boolean;
}

// Keep the requests alive across changes to the visible review controls.
export function createReviewCoverage(source: CoverageSource) {
  // --- Coverage, Scope Hygiene (OT-15.02/18/19) ---
  interface ServerCoverageSnapshot {
    review_id: string;
    content_classification: ContentClassificationReport;
    generated_cap_decisions: GeneratedCapDecision[];
    failed_reviewer_indices: number[];
    omitted_file_ranges: { path: string; omitted_lines: number; reasons: string[] }[];
    head_file_line_counts?: Record<string, number>;
    base_file_line_counts?: Record<string, number>;
  }
  let coverageSnap = $state.raw<ServerCoverageSnapshot | null>(null);
  let prSourceBranch = $state<string | null>(null);
  let genCapPolicy = $state<GeneratedFileCapPolicy>({
    max_reviews_per_generated_file: 1,
    always_review_globs: [],
    manual_force: false,
  });
  let genPriorCounts = $state.raw<Record<string, number>>({});
  let resumingGaps = $state(false);

  // Load coverage + binary-vs-text report whenever the active review changes.
  $effect(() => {
    const rid = source.review?.id;
    const status = source.review?.status;
    if (!rid || (status !== 'done' && status !== 'error')) {
      coverageSnap = null;
      return;
    }
    let alive = true;
    void api
      .get<ServerCoverageSnapshot>(`/reviews/${encodeURIComponent(rid)}/coverage`)
      .then((snap) => { if (alive && !source.disposed) coverageSnap = snap; })
      .catch(() => { if (alive && !source.disposed) coverageSnap = null; });
    return () => { alive = false; };
  });

  // Load PR source branch for orphaned-branch tracking (OT-15.11).
  $effect(() => {
    const rid = source.repoId;
    const pr = source.prNumber;
    prSourceBranch = null;
    if (!rid || !pr) return;
    let alive = true;
    void api
      .get<PrDetail>(`/repos/${encodeURIComponent(rid)}/prs/${pr}`)
      .then((d) => {
        if (alive && !source.disposed) {
          prSourceBranch = d.source_branch ?? null;
        }
      })
      .catch(() => {});
    return () => { alive = false; };
  });

  // Load per-repo generated-file cap policy & counts (OT-15.18).
  $effect(() => {
    const rid = source.repoId;
    if (!rid) return;
    let alive = true;
    void api
      .get<{ policy: GeneratedFileCapPolicy; prior_counts: Record<string, number> }>(
        `/repos/${encodeURIComponent(rid)}/review-scope-hygiene`,
      )
      .then((res) => {
        if (alive && !source.disposed) {
          genCapPolicy = res.policy;
          genPriorCounts = res.prior_counts ?? {};
        }
      })
      .catch(() => {});
    return () => { alive = false; };
  });

  async function saveGenCapLimit(nextMax: number): Promise<void> {
    const updated: GeneratedFileCapPolicy = {
      ...genCapPolicy,
      max_reviews_per_generated_file: Math.max(0, Math.floor(nextMax)),
    };
    genCapPolicy = updated;
    try {
      const res = await api.put<{ policy: GeneratedFileCapPolicy; prior_counts: Record<string, number> }>(
        `/repos/${encodeURIComponent(source.repoId)}/review-scope-hygiene`,
        updated,
      );
      genCapPolicy = res.policy;
      genPriorCounts = res.prior_counts ?? {};
      toasts.success('Generated-file cap updated', `Limit: ${res.policy.max_reviews_per_generated_file} review(s)`);
    } catch (e) {
      toastError('Couldn’t save generated-file review cap', e);
    }
  }

  async function resumeCoverageGaps(): Promise<void> {
    const review = source.review;
    if (!review || resumingGaps) return;
    resumingGaps = true;
    try {
      const res = await api.post<{
        review: Review;
        retried_agent_indices: number[];
        targeted_omitted_paths: string[];
        preserved_completed_reviewers: string[];
      }>(`/reviews/${encodeURIComponent(review.id)}/resume-gaps`);
      if (!source.disposed) {
        source.adoptReview(res.review);
        const outcome = classifyResumeGapsOutcome(res);
        if (!outcome.resumed) {
          toasts.warn(outcome.title, outcome.detail);
        } else {
          toasts.success(outcome.title, outcome.detail);
        }
      }
    } catch (e) {
      toastError('Couldn’t resume review gaps', e);
    } finally {
      resumingGaps = false;
    }
  }

  const contentClassification = $derived.by((): ContentClassificationReport => {
    if (coverageSnap?.content_classification) return coverageSnap.content_classification;
    const files = [...source.snippetFiles.values()];
    const agents = source.review?.agents ?? [];
    const reviewers = agents.length > 1 ? agents.slice(0, -1) : agents;
    const allReviewersFailed =
      reviewers.length > 0 &&
      !reviewers.some((a) => a.status === 'done' && !a.note.startsWith('partial'));
    return classifyDiffRespBinaryVsText(files, { allReviewersFailed });
  });

  const liveGeneratedCapDecisions = $derived.by((): GeneratedCapDecision[] => {
    if (coverageSnap?.generated_cap_decisions && coverageSnap.generated_cap_decisions.length > 0) {
      return coverageSnap.generated_cap_decisions;
    }
    const paths = [...new Set([
      ...contentClassification.reviewed_text.map((t) => t.path),
      ...(contentClassification.unseen_text ?? []).map((t) => t.path),
      ...source.uniqueComments.map((c) => c.path).filter((p): p is string => Boolean(p)),
    ])];
    return evaluateGeneratedFileCap(
      paths.map((p) => ({ path: p, prior_review_count: genPriorCounts[p] ?? 0 })),
      genCapPolicy,
    );
  });

  const cappedGeneratedCount = $derived(
    liveGeneratedCapDecisions.filter((d) => d.capped).length,
  );
  const reviewDiffPaths = $derived([
    ...new Set([
      ...contentClassification.reviewed_text.map((t) => t.path),
      ...(contentClassification.unseen_text ?? []).map((t) => t.path),
      ...source.snippetFiles.keys(),
    ]),
  ]);
  const reviewOmittedPaths = $derived(
    (coverageSnap?.omitted_file_ranges ?? []).map((g) => g.path),
  );
  // OT-15.20: Use actual per-revision file line counts measured on the server;
  // when a file's line count was not measured, record `null` (unknown) — NEVER
  // substitute the largest diff hunk line as the file length!
  const reviewFileLineBounds = $derived.by((): Record<string, number | null> => {
    const out: Record<string, number | null> = {};
    for (const [path, count] of Object.entries(coverageSnap?.head_file_line_counts ?? {})) {
      if (typeof count === 'number' && Number.isFinite(count) && count > 0) {
        out[path] = count;
      }
    }
    for (const path of source.snippetFiles.keys()) {
      if (!(path in out)) out[path] = null;
    }
    return out;
  });
  const reviewBaseFileLineBounds = $derived.by((): Record<string, number | null> => {
    const out: Record<string, number | null> = {};
    for (const [path, count] of Object.entries(coverageSnap?.base_file_line_counts ?? {})) {
      if (typeof count === 'number' && Number.isFinite(count) && count > 0) {
        out[path] = count;
      }
    }
    for (const path of source.snippetFiles.keys()) {
      if (!(path in out)) out[path] = null;
    }
    return out;
  });

  return {
    get coverageSnap() { return coverageSnap; },
    get prSourceBranch() { return prSourceBranch; },
    get genCapPolicy() { return genCapPolicy; },
    get resumingGaps() { return resumingGaps; },
    get contentClassification() { return contentClassification; },
    get cappedGeneratedCount() { return cappedGeneratedCount; },
    get reviewDiffPaths() { return reviewDiffPaths; },
    get reviewOmittedPaths() { return reviewOmittedPaths; },
    get reviewFileLineBounds() { return reviewFileLineBounds; },
    get reviewBaseFileLineBounds() { return reviewBaseFileLineBounds; },
    saveGenCapLimit,
    resumeCoverageGaps,
  };
}

export type ReviewCoverage = ReturnType<typeof createReviewCoverage>;
