// Revision- and generation-aware checkpoint state shared between the run step
// list (loop rounds) and GoalCard (ARCH-1). Keeps loop checkpoints live as
// iterations advance or after an in-place retry, consumes compact summary fields
// when provided on checkpoint pages, and requests full checkpoint detail ONLY for
// `check` and `review_run` rows whose display fields are still missing.
// Pure; unit-tested in ui/unit/workflowLoopRounds.test.ts.
import type { WorkflowCheckpoint, WorkflowCheckpointPage, WorkflowRun } from '../../lib/api/types';
import { isCheckOutput } from './goal/goalCheck.ts';

export interface CheckpointStamp {
  runId: string;
  rev: number;
  generation: number;
}

export type EnrichedCheckpoint = WorkflowCheckpoint & {
  summary?: Record<string, unknown> | null;
  check_summary?: Record<string, unknown> | null;
  review_summary?: Record<string, unknown> | null;
};

export type EnrichedCheckpointPage = WorkflowCheckpointPage & {
  incremental?: boolean;
  changed_since_cursor?: string | null;
  since_cursor?: string | null;
  delta_cursor?: string | null;
};

export function checkpointStamp(run: Pick<WorkflowRun, 'id' | 'checkpoint_rev' | 'checkpoint_generation'>): CheckpointStamp {
  return {
    runId: run.id,
    rev: run.checkpoint_rev ?? 0,
    generation: run.checkpoint_generation ?? 0,
  };
}

/** Whether the shared checkpoint list needs a `/checkpoints` page refresh for `run`. */
export function needsCheckpointRefresh(
  run: Pick<WorkflowRun, 'id' | 'summary' | 'checkpoint_rev' | 'checkpoint_generation' | 'checkpoints'> & {
    overview?: { goal?: unknown } | null;
  },
  loaded: CheckpointStamp | null,
): boolean {
  const rev = run.checkpoint_rev ?? 0;
  const gen = run.checkpoint_generation ?? 0;
  const hasCps = (run.checkpoints?.length ?? 0) > 0;
  if (!loaded || loaded.runId !== run.id) {
    // Full run read already includes checkpoints unless rev says pages exist and none came down.
    if (!run.summary && (hasCps || rev === 0)) return false;
    return rev > 0 || gen > 0 || !!run.overview?.goal;
  }
  if (loaded.generation !== gen) return true;
  if (loaded.rev !== rev) return true;
  return false;
}

function asObj(v: unknown): Record<string, unknown> | null {
  return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

/** Promote additive compact check/review summary fields into `cp.output` when
 *  `cp.output` is absent so GoalCard and loopRounds consume them without extra GETs. */
export function normalizeCheckpointSummary(cp: WorkflowCheckpoint): WorkflowCheckpoint {
  if (cp.output != null) return cp;
  const extra = cp as EnrichedCheckpoint;
  if (cp.kind === 'check') {
    const sum = asObj(extra.check_summary) ?? asObj(extra.summary);
    if (!sum) return cp;
    const criteria = Array.isArray(sum.criteria) ? sum.criteria : [];
    const met = typeof sum.met === 'number' ? sum.met : criteria.filter((c) => Boolean((c as { met?: unknown })?.met)).length;
    const total = typeof sum.total === 'number' ? sum.total : criteria.length;
    const allMet = typeof sum.all_met === 'boolean' ? sum.all_met : (total > 0 && met >= total);
    const verdict = typeof sum.verdict === 'string' ? sum.verdict : allMet ? 'achieved' : 'continue';
    return {
      ...cp,
      output: {
        criteria,
        all_met: allMet,
        met,
        total,
        progress_pct: typeof sum.progress_pct === 'number' ? sum.progress_pct : (total > 0 ? Math.round((met / total) * 100) : 0),
        verdict,
        feedback: typeof sum.feedback === 'string' ? sum.feedback : '',
        feedback_md: typeof sum.feedback_md === 'string' ? sum.feedback_md : '',
        repeat_signature: typeof sum.repeat_signature === 'string' ? sum.repeat_signature : '',
        repeated_failures: typeof sum.repeated_failures === 'number' ? sum.repeated_failures : 0,
      },
    };
  }
  if (cp.kind === 'review_run') {
    const sum = asObj(extra.review_summary) ?? asObj(extra.summary);
    if (!sum) return cp;
    return { ...cp, output: sum };
  }
  return cp;
}

function hasCompactCheckTotals(output: unknown): boolean {
  const o = asObj(output);
  if (!o) return false;
  return typeof o.met === 'number' && typeof o.total === 'number';
}

/** Whether a checkpoint row needs its full detail body loaded for StepList or GoalCard.
 *  Only `check` (settled, missing CheckOutput / compact totals) and `review_run`
 *  (missing review_id/score/open) outputs are used by those views; agent/script/delay/condition
 *  bodies and rows explicitly marked `has_output === false` are skipped. */
export function needsCheckpointDetail(cp: WorkflowCheckpoint): boolean {
  if (cp.has_output === false) return false;
  const normalized = normalizeCheckpointSummary(cp);
  if (normalized.kind === 'check') {
    return normalized.status === 'success' && !isCheckOutput(normalized.output) && !hasCompactCheckTotals(normalized.output);
  }
  if (normalized.kind === 'review_run') return normalized.output == null;
  return false;
}

/** Extract an incremental changed-since cursor from a checkpoint page if the server supplies one. */
export function pageSinceCursor(page: WorkflowCheckpointPage): string | null {
  const p = page as EnrichedCheckpointPage;
  return p.changed_since_cursor ?? p.delta_cursor ?? p.since_cursor ?? null;
}

/** Merge newly paged summary checkpoints with previously loaded full bodies for
 *  the same generation, returning the merged array and ONLY the rows that still
 *  need `workflowCheckpointDetail`. */
export function mergeCheckpointDetails(
  items: readonly WorkflowCheckpoint[],
  cached: ReadonlyMap<string, WorkflowCheckpoint>,
): { merged: WorkflowCheckpoint[]; toFetch: WorkflowCheckpoint[] } {
  const merged: WorkflowCheckpoint[] = [];
  const toFetch: WorkflowCheckpoint[] = [];
  for (const rawItem of items) {
    const item = normalizeCheckpointSummary(rawItem);
    const hit = cached.get(item.node_id);
    if (
      hit &&
      hit.output != null &&
      hit.updated_at === item.updated_at &&
      hit.status === item.status &&
      hit.attempts === item.attempts
    ) {
      merged.push(hit);
      continue;
    }
    merged.push(item);
    if (needsCheckpointDetail(item)) {
      toFetch.push(item);
    }
  }
  return { merged, toFetch };
}

/** Merge an incremental checkpoint delta page onto existing generation rows by `node_id`. */
export function mergeIncrementalCheckpointList(
  existing: readonly WorkflowCheckpoint[],
  incoming: readonly WorkflowCheckpoint[],
  cached: ReadonlyMap<string, WorkflowCheckpoint>,
): { merged: WorkflowCheckpoint[]; toFetch: WorkflowCheckpoint[] } {
  const { merged: incomingMerged, toFetch } = mergeCheckpointDetails(incoming, cached);
  const byNode = new Map<string, WorkflowCheckpoint>();
  for (const cp of existing) byNode.set(cp.node_id, cp);
  for (const cp of incomingMerged) byNode.set(cp.node_id, cp);
  return { merged: [...byNode.values()], toFetch };
}
