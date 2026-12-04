import type {NodeRunState, RunOverview, WorkflowRun} from '../../lib/api/types';

/** Apply an authoritative node summary onto an existing node object, clearing
 *  `thread` and `children` when the summary omits them (e.g. after a retry). */
function applyNodeSummary(old: NodeRunState, node: NodeRunState): void {
  Object.assign(old, node);
  if (node.thread === undefined) delete old.thread;
  if (node.children === undefined) delete old.children;
}

/** Summary freshness is independent of lazily loaded checkpoint pages/bodies. */
export function mergeRunProgress(current: WorkflowRun, next: WorkflowRun): boolean {
  if (current.id !== next.id || (next.rev ?? 0) < (current.rev ?? 0)) return false;
  const checkpoints = current.checkpoints ?? [];
  const generation = current.checkpoint_generation;
  const nodes = new Map(current.nodes.map(node => [node.node_id, node]));
  const context = next.context_dir ?? current.context_dir;
  // `/progress` serves `input: null` and no attachments: keep the run read's.
  const {input, attachments} = current;
  Object.assign(current, next);
  current.context_dir = context;
  if (next.summary) {
    current.input = next.input ?? input;
    current.attachments = next.attachments ?? attachments;
  }
  current.nodes = next.nodes.map(node => {
    const old = nodes.get(node.node_id);
    if (!old) return node;
    // `detail_version` hashes the node's whole server state: equal version +
    // status ⇒ nothing changed, so skip the Object.assign that rewrote its
    // fresh logs/sessions/activity objects (and re-rendered the step) on every
    // merge (backlog B6 / W4).
    if (node.detail_version && old.detail_version === node.detail_version && old.status === node.status) return old;
    applyNodeSummary(old, node);
    return old;
  });
  if (next.summary) current.checkpoints = generation === next.checkpoint_generation ? checkpoints : [];
  return true;
}

/** A live `workflow_run_updated` event as the run view sees it. */
export interface LiveRunEvent {
  rev: number;
  status: string;
  node: NodeRunState | null;
  waitingApproval: boolean;
  /** The run's overview after this change; an event without one refetches. */
  overview: RunOverview | null;
  /** Optional checkpoint generation/revision carried by deltas on checkpointed runs. */
  checkpointRev?: number;
  checkpointGeneration?: number;
}

/** Apply a live event's node SUMMARY in place (perf W5) — the event carries
 *  exactly the node shape `/progress` serves, so a contiguous event needs no
 *  refetch. Returns false (→ refetch) unless it is safe: a summary view of a
 *  running run, the very next `rev`, a node the view already lists, the
 *  run's overview (headline, state, attention — else it would freeze at the
 *  first snapshot), and either a non-checkpointed run or a delta that carries
 *  authoritative checkpoint generation/revision metadata. */
export function applyLiveNode(run: WorkflowRun, ev: LiveRunEvent): boolean {
  const node = ev.node;
  if (!run.summary || !node || !ev.overview || ev.rev <= 0 || ev.rev !== (run.rev ?? 0) + 1) return false;
  if (run.status !== 'running' || ev.status !== 'running') return false;
  const hasCheckpointMeta = ev.checkpointRev !== undefined || ev.checkpointGeneration !== undefined;
  if (run.checkpoint_rev && !hasCheckpointMeta) return false;
  // Before the first checkpoint lands (`checkpoint_rev === 0`) or when deltas omit
  // checkpoint metadata, a goal update signals a loop iteration or check completed:
  // refetch `/progress` so the new `checkpoint_rev` triggers checkpoint refresh immediately.
  if (
    !hasCheckpointMeta &&
    ev.overview.goal &&
    (ev.overview.goal.iteration !== run.overview?.goal?.iteration ||
      ev.overview.goal.criteria_met !== run.overview?.goal?.criteria_met ||
      ev.overview.goal.criteria_total !== run.overview?.goal?.criteria_total)
  ) {
    return false;
  }
  const old = run.nodes.find((n) => n.node_id === node.node_id);
  if (!old) return false;
  // Same `detail_version` + status ⇒ nothing to rewrite (see mergeRunProgress).
  if (!(node.detail_version && old.detail_version === node.detail_version && old.status === node.status)) {
    applyNodeSummary(old, node);
  }
  run.rev = ev.rev;
  run.waiting_approval = ev.waitingApproval;
  run.overview = ev.overview;
  if (ev.checkpointRev !== undefined) run.checkpoint_rev = ev.checkpointRev;
  if (ev.checkpointGeneration !== undefined) run.checkpoint_generation = ev.checkpointGeneration;
  return true;
}

/** A step/run duration a person can read at a glance: "840ms", "12.4s",
 *  "3m 05s", "1h 12m". Seconds alone ("4325.0s") hid how long a long agent
 *  step really ran. Empty for a missing value. */
export function fmtStepMs(ms?: number | null): string {
  if (ms == null || !Number.isFinite(ms)) return '';
  if (ms < 1000) return `${Math.max(0, Math.round(ms))}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`;
  const totalS = Math.floor(ms / 1000);
  const h = Math.floor(totalS / 3600);
  const m = Math.floor((totalS % 3600) / 60);
  const s = totalS % 60;
  return h > 0 ? `${h}h ${String(m).padStart(2, '0')}m` : `${m}m ${String(s).padStart(2, '0')}s`;
}
