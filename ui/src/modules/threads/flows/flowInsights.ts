// Pure Thread Flows Pass 5 graph, capacity, findings, and planning governance
// helpers, plus re-exports of types and performance/report utilities
// (OT-06.04 .. OT-06.32).

import type {
  FlowCheckKind,
  FlowCheckPriority,
  FlowRunSnapshot,
  HeavyLockStatus,
  ThreadFlowCheck,
  ThreadFlowFinding,
  UpdateFlowCheckReq,
} from '../../../lib/api/types';
import type {
  CapacityConstraint,
  CapacityUtilizationReport,
  CauseCluster,
  ClassifiedFinding,
  CriticalPathNode,
  CriticalPathReport,
  DirectionChangePreview,
  DiskProvisionEstimate,
  FindingEvidencePartition,
  InvalidatedTaskPreview,
  PassMarginalYield,
  TaskWithDeps,
} from './flowInsightsTypes.ts';

export type * from './flowInsightsTypes.ts';
export {
  analyzeStartupVariance,
  buildSanitizedCompactReport,
  compareSpeedupAndResources,
  computeTimeBreakdown,
  computeVerificationRetryCosts,
  hasUnredactedHomePath,
  measureChangedBranchCoverage,
  planStaggeredRetries,
  quantifyReplayExclusions,
  scrubLocalUsernames,
  suggestTaskSplits,
} from './flowInsightsPerf.ts';

const SATISFIED = new Set(['done', 'ready_for_review', 'skipped']);
const BYTES_PER_GB = 1024 * 1024 * 1024;
const WORKTREE_OVERHEAD_BYTES = 32 * 1024 * 1024;

function depsOf(task: TaskWithDeps): string[] {
  return Array.isArray(task.depends_on) ? task.depends_on : [];
}

/** OT-06.04: Compute the longest dependency chain beside the worker graph. */
export function computeCriticalPath(tasks: TaskWithDeps[], checkpointRevision: string | null = null): CriticalPathReport {
  if (!tasks.length) {
    return {
      chain: [],
      chain_length: 0,
      total_tasks: 0,
      eligible_task_ids: [],
      blocked_task_ids: [],
      bottleneck_task_id: null,
      checkpoint_revision: checkpointRevision,
    };
  }
  const idxById = new Map(tasks.map((t, i) => [t.id, i]));
  const n = tasks.length;
  const dependents: number[][] = Array.from({ length: n }, () => []);
  const inDeg = new Array<number>(n).fill(0);

  for (let i = 0; i < n; i++) {
    const seen = new Set<number>();
    for (const dep of depsOf(tasks[i])) {
      const d = idxById.get(dep);
      if (d !== undefined && d !== i && !seen.has(d)) {
        seen.add(d);
        dependents[d].push(i);
        inDeg[i]++;
      }
    }
  }

  const ready: number[] = [];
  for (let i = 0; i < n; i++) if (inDeg[i] === 0) ready.push(i);
  const topo: number[] = [];
  while (ready.length) {
    ready.sort((a, b) => a - b);
    const u = ready.shift()!;
    topo.push(u);
    for (const v of dependents[u]) {
      inDeg[v]--;
      if (inDeg[v] === 0) ready.push(v);
    }
  }
  if (topo.length < n) {
    const seen = new Set(topo);
    for (let i = 0; i < n; i++) if (!seen.has(i)) topo.push(i);
  }

  const depth = new Array<number>(n).fill(1);
  const parent = new Array<number | null>(n).fill(null);
  for (const u of topo) {
    for (const v of dependents[u]) {
      const cand = depth[u] + 1;
      if (cand > depth[v] || (cand === depth[v] && (parent[v] === null || tasks[u].seq < tasks[parent[v]!].seq))) {
        depth[v] = cand;
        parent[v] = u;
      }
    }
  }

  const remDown = new Array<number>(n).fill(0);
  for (let k = topo.length - 1; k >= 0; k--) {
    const u = topo[k];
    let best = 0;
    for (const v of dependents[u]) best = Math.max(best, 1 + remDown[v]);
    remDown[u] = best;
  }

  let endIdx = 0;
  for (let i = 1; i < n; i++) {
    if (depth[i] > depth[endIdx] || (depth[i] === depth[endIdx] && tasks[i].seq < tasks[endIdx].seq)) {
      endIdx = i;
    }
  }

  const raw: number[] = [];
  let cur: number | null = endIdx;
  let guard = 0;
  while (cur !== null && guard <= n) {
    raw.push(cur);
    cur = parent[cur];
    guard++;
  }
  raw.reverse();

  const satisfied = new Set(tasks.filter((t) => SATISFIED.has(t.status)).map((t) => t.id));
  const eligible_task_ids: string[] = [];
  const blocked_task_ids: string[] = [];
  for (const t of tasks) {
    if (SATISFIED.has(t.status)) continue;
    const unmet = depsOf(t).filter((d) => !satisfied.has(d));
    if (unmet.length === 0) eligible_task_ids.push(t.id);
    else blocked_task_ids.push(t.id);
  }

  const chain: CriticalPathNode[] = raw.map((i) => {
    const t = tasks[i];
    const blocked_by = depsOf(t).filter((d) => !satisfied.has(d));
    return {
      task_id: t.id,
      seq: t.seq,
      title: t.title,
      status: t.status,
      depth: depth[i],
      remaining_downstream: remDown[i],
      eligible_to_resume: !SATISFIED.has(t.status) && blocked_by.length === 0,
      blocked_by,
    };
  });
  const bottleneck_task_id = chain.find((c) => !SATISFIED.has(c.status))?.task_id ?? null;

  return {
    chain,
    chain_length: chain.length,
    total_tasks: tasks.length,
    eligible_task_ids,
    blocked_task_ids,
    bottleneck_task_id,
    checkpoint_revision: checkpointRevision,
  };
}

/** OT-06.05: Estimate peak disk usage before provisioning worktrees. */
export function estimateDiskProvision(
  repoWorkingBytes: number,
  plannedWorktrees: number,
  freeDiskGb: number,
  minFreeDiskGb: number,
): DiskProvisionEstimate {
  const safeRepo = Math.max(0, Math.floor(repoWorkingBytes));
  const perWt = safeRepo + Math.floor(safeRepo / 4) + WORKTREE_OVERHEAD_BYTES;
  const planned = Math.max(1, Math.floor(plannedWorktrees));
  const peak = perWt * planned;
  const freeBytes = Number.isFinite(freeDiskGb) && freeDiskGb > 0 ? Math.floor(freeDiskGb * BYTES_PER_GB) : 0;
  const minBytes = Number.isFinite(minFreeDiskGb) && minFreeDiskGb > 0 ? Math.floor(minFreeDiskGb * BYTES_PER_GB) : 0;
  const headroom = Math.max(0, freeBytes - minBytes);
  const within_budget = peak <= headroom;
  const recommended = perWt === 0 ? planned : Math.max(1, Math.min(planned, Math.floor(headroom / perWt)));
  const warning = within_budget
    ? null
    : `Peak disk estimate for ${planned} worktrees (${(peak / BYTES_PER_GB).toFixed(2)} GB) exceeds safe headroom (${(headroom / BYTES_PER_GB).toFixed(2)} GB); cap concurrency at ${recommended}.`;
  return {
    repo_working_bytes: safeRepo,
    estimated_per_worktree_bytes: perWt,
    planned_worktrees: planned,
    peak_bytes: peak,
    free_disk_bytes: freeBytes,
    min_free_disk_bytes: minBytes,
    within_budget,
    recommended_max_worktrees: recommended,
    warning,
  };
}

/** OT-06.06: Explain unused capacity when ready tasks remain queued. */
export function explainUnusedCapacity(
  snap: FlowRunSnapshot,
  heavyLock: HeavyLockStatus | null = null,
  diskEstimate: DiskProvisionEstimate | null = null,
  staggeredWaiting = 0,
  hasGitWorktreeSupport = true,
): CapacityUtilizationReport {
  const tasks = snap.tasks as TaskWithDeps[];
  const configured_parallel_agents = Math.max(1, snap.run.config.max_parallel_agents ?? 1);
  const configured_worktrees = Math.max(1, snap.run.config.max_worktrees ?? 1);
  const effective_worktrees = hasGitWorktreeSupport ? configured_worktrees : 1;
  const effective_concurrency = Math.max(1, Math.min(configured_parallel_agents, effective_worktrees));
  const active_workers = snap.agents.filter((a) => a.status === 'running' || a.status === 'waiting_lock').length;
  const satisfied = new Set(tasks.filter((t) => SATISFIED.has(t.status)).map((t) => t.id));
  let ready_queued_tasks = 0;
  let blocked_by_dependencies = 0;
  for (const t of tasks) {
    if (t.status === 'pending' || t.status === 'needs_fixes') {
      if (depsOf(t).every((d) => satisfied.has(d))) ready_queued_tasks++;
      else blocked_by_dependencies++;
    }
  }
  const idle_slots = Math.max(0, configured_parallel_agents - active_workers);
  const reasons: CapacityConstraint[] = [];
  if (!hasGitWorktreeSupport && configured_parallel_agents > 1) {
    reasons.push({
      code: 'no_git_worktrees',
      label: 'No Git worktree isolation',
      detail: `Working directory is not a Git repository; scheduler serialized tasks to effective concurrency 1 instead of ${configured_parallel_agents}.`,
      affected_tasks: Math.max(ready_queued_tasks, configured_parallel_agents - 1),
    });
  }
  if (snap.run.status === 'paused') {
    reasons.push({ code: 'run_paused', label: 'Flow paused', detail: 'Ready tasks stay queued until resumed.', affected_tasks: ready_queued_tasks });
  } else if (snap.run.status === 'waiting_input') {
    reasons.push({ code: 'waiting_input', label: 'Waiting for input', detail: 'An open question or check decision pauses scheduling.', affected_tasks: ready_queued_tasks });
  }
  if (configured_worktrees < configured_parallel_agents && ready_queued_tasks > 0) {
    reasons.push({
      code: 'worktree_cap',
      label: 'Worktree limit caps parallelism',
      detail: `max_worktrees (${configured_worktrees}) is below max_parallel_agents (${configured_parallel_agents}).`,
      affected_tasks: Math.min(ready_queued_tasks, configured_parallel_agents - configured_worktrees),
    });
  }
  if (heavyLock && heavyLock.queue_depth > 0) {
    reasons.push({
      code: 'heavy_lock_contention',
      label: 'Heavy lock contention',
      detail: `${heavyLock.queue_depth} queued behind an active build/test lock.`,
      affected_tasks: heavyLock.queue_depth,
    });
  }
  if (diskEstimate && !diskEstimate.within_budget) {
    reasons.push({
      code: 'disk_headroom_guard',
      label: 'Disk headroom guard',
      detail: diskEstimate.warning ?? 'Disk headroom limits additional worktrees.',
      affected_tasks: ready_queued_tasks,
    });
  }
  if (staggeredWaiting > 0) {
    reasons.push({
      code: 'retry_stagger_backoff',
      label: 'Staggered retry backoff',
      detail: `${staggeredWaiting} eligible retries staggered after provider outage.`,
      affected_tasks: staggeredWaiting,
    });
  }
  if (blocked_by_dependencies > 0 && idle_slots > 0) {
    reasons.push({
      code: 'dependency_barrier',
      label: 'Dependency barrier',
      detail: `${blocked_by_dependencies} task waiting on prerequisite integration.`,
      affected_tasks: blocked_by_dependencies,
    });
  }
  return {
    configured_parallel_agents,
    configured_worktrees,
    effective_concurrency,
    active_workers,
    idle_slots,
    ready_queued_tasks,
    blocked_by_dependencies,
    reasons,
  };
}

// Mirror otto-flows/src/insights.rs for snapshots without findings_partition.
const UNREPRODUCED_PHRASES = [
  "could not reproduce",
  "couldn’t reproduce",
  "unable to reproduce",
  "not reproduced",
  "cannot reproduce",
  "can’t reproduce",
  "did not reproduce",
  "didn’t reproduce",
  "unreproduced",
  "code inspection only",
  "static inspection only",
  "by inspection only",
  "not yet run",
  "not executed",
  "unexecuted",
  "proposed repro",
  "suggested repro",
];

const PASSING_OR_UNEXECUTED = [
  "exited with status 0",
  "exited with code 0",
  "exited with 0",
  "exit status 0",
  "exit code 0",
  "exit_code=0",
  "exit_code: 0",
  "exit 0",
  "returned status 0",
  "returned 0",
  "all tests passed",
  "0 failed",
  "try running",
  "could reproduce",
  "should reproduce",
  "might reproduce",
  "can be reproduced",
  "to reproduce:",
  "to reproduce,",
  "would fail",
];

const OBSERVED_FAILURE_MARKERS = [
  "assertion failed",
  "assertion `",
  "panicked at",
  "traceback (most recent call last)",
  "segfault",
  "sigsegv",
  "stack overflow",
  "fatal error",
  "test result: failed",
  "failing test",
  "failed with ",
  "http 400",
  "http 401",
  "http 403",
  "http 404",
  "http 409",
  "http 422",
  "http 429",
  "http 500",
  "http 502",
  "http 503",
  "status 500",
  "status 400",
  "status 401",
  "status 403",
  "status 404",
  "status 422",
  "returned 500",
  "returned 400",
  "returned 401",
  "returned 403",
  "returned 404",
  "returned 422",
  "returned 502",
  "returned 503",
  "error[e",
  "independently reproduced",
  "reproduced failure",
  "reproduced crash",
  "reproduced panic",
  "reproduced error",
  "reproduced bug",
];

function indicatesUnreproduced(text: string | null | undefined): boolean {
  if (!text) return false;
  const lower = text.toLowerCase().replaceAll("'", "’");
  return UNREPRODUCED_PHRASES.some((p) => lower.includes(p));
}

function hasObservedFailureProof(text: string | null | undefined): boolean {
  if (!text?.trim() || indicatesUnreproduced(text)) return false;
  const lower = text.trim().toLowerCase();
  if (PASSING_OR_UNEXECUTED.some((p) => lower.includes(p))) return false;
  const exits = /(?:exited with (?:status |code )?|exit (?:status |code )?|exit_code[=:])[ :=]*([0-9-]+)/g;
  for (const [, raw] of lower.matchAll(exits)) {
    if (!raw || !/^-?\d+$/.test(raw) || raw.length > 20) continue;
    const code = BigInt(raw);
    if (code !== 0n && BigInt.asIntN(64, code) === code) return true;
  }
  return OBSERVED_FAILURE_MARKERS.some((m) => lower.includes(m));
}

/** OT-06.07: Separate speculative/inspected findings from independently reproduced failures. */
export function partitionFindingsByEvidence(findings: ThreadFlowFinding[]): FindingEvidencePartition {
  const reproduced: ClassifiedFinding[] = [];
  const speculative: ClassifiedFinding[] = [];
  for (const f of findings) {
    const verifiedState = f.status === 'verified' || f.status === 'assigned' || f.status === 'fixed' || f.status === 'reverified';
    const meta = (f.meta ?? {}) as Record<string, unknown>;
    const explicitFalse = meta.reproduced === false;
    const explicitTrue = meta.reproduced === true;
    const hasReqIds = Array.isArray(meta.request_ids) && meta.request_ids.length > 0;
    // A command alone is a proposed reproduction. Only its observed result counts.
    const hasReproExit = Number.isSafeInteger(meta.repro_exit_code) && meta.repro_exit_code !== 0;
    const negativeText = indicatesUnreproduced(f.verifier_note) || indicatesUnreproduced(f.evidence);
    const hasProof =
      !explicitFalse &&
      !negativeText &&
      (explicitTrue ||
        hasReqIds ||
        hasReproExit ||
        hasObservedFailureProof(f.verifier_note) ||
        hasObservedFailureProof(f.evidence));
    if (verifiedState && hasProof) {
      reproduced.push({
        finding_id: f.id,
        title: f.title,
        severity: f.severity,
        status: f.status,
        tier: 'independently_reproduced',
        reason: f.verifier_note?.trim() || 'Independently reproduced with structured proof.',
      });
    } else {
      speculative.push({
        finding_id: f.id,
        title: f.title,
        severity: f.severity,
        status: f.status,
        tier: 'speculative',
        reason:
          f.status === 'refuted'
            ? 'Refuted during verification.'
            : f.status === 'deduped'
              ? 'Duplicate discovery lead.'
              : verifiedState
                ? 'Verified by inspection only; lacks structured proof of an independent reproduction.'
                : 'Awaiting independent reproduction.',
      });
    }
  }
  return { reproduced, speculative, reproduced_count: reproduced.length, speculative_count: speculative.length };
}

/** OT-06.08: Pure checklist editor request builder preserving optional `question_id` provenance link. */
export interface CheckFormDraft {
  title: string;
  detail: string;
  kind: FlowCheckKind;
  priority: FlowCheckPriority;
  command: string;
  how: string;
  expect: string;
  metricName: string;
  target: string;
  unit: string;
  direction: 'lower' | 'higher';
  questionId?: string;
}

export type CheckFormRequestPayload = UpdateFlowCheckReq & { question_id?: string };

export function buildCheckFormRequest(c: ThreadFlowCheck | null, d: CheckFormDraft): CheckFormRequestPayload {
  const usesCommand = d.kind === 'command' || d.kind === 'api' || d.kind === 'metric';
  const metric =
    d.kind === 'metric'
      ? {
          name: d.metricName.trim(),
          target: Number(d.target),
          unit: d.unit.trim(),
          direction: d.direction,
          baseline: c?.metric?.baseline ?? null,
          best: c?.metric?.best ?? null,
        }
      : null;
  const qid = d.questionId?.trim() || undefined;
  const full: CheckFormRequestPayload = {
    title: d.title.trim(),
    detail: d.detail.trim(),
    kind: d.kind,
    priority: d.priority,
    command: usesCommand ? d.command.trim() || null : null,
    how: d.how.trim(),
    expect: d.expect.trim(),
    metric,
    ...(qid ? { question_id: qid } : {}),
  };
  if (!c) return full;
  const before: Record<string, unknown> = {
    title: c.title,
    detail: c.detail,
    kind: c.kind,
    priority: c.priority,
    command: c.command,
    how: c.how,
    expect: c.expect,
    metric: c.metric,
  };
  const diff = Object.fromEntries(
    Object.entries(full).filter(([k, v]) => k !== 'question_id' && JSON.stringify(v) !== JSON.stringify(before[k] ?? null)),
  ) as CheckFormRequestPayload;
  if (qid && Object.keys(diff).length > 0) {
    diff.question_id = qid;
  }
  return diff;
}

/** OT-06.09 (client helper): Compute transitive dependents affected by withdrawing a task. */
export function planScopedReplanClient(tasks: TaskWithDeps[], withdrawnTaskId: string): { affected: string[]; preserved: string[] } {
  const children = new Map<string, string[]>();
  for (const t of tasks) {
    for (const d of depsOf(t)) {
      const list = children.get(d);
      if (list) list.push(t.id);
      else children.set(d, [t.id]);
    }
  }
  const affectedSet = new Set<string>();
  const q = [withdrawnTaskId];
  while (q.length) {
    const cur = q.shift()!;
    for (const next of children.get(cur) ?? []) {
      if (!affectedSet.has(next)) {
        affectedSet.add(next);
        q.push(next);
      }
    }
  }
  const affected = tasks.filter((t) => affectedSet.has(t.id)).map((t) => t.id);
  const preserved = tasks.filter((t) => t.id !== withdrawnTaskId && !affectedSet.has(t.id)).map((t) => t.id);
  return { affected, preserved };
}

/** OT-06.10 (client dry-run helper): Preview completed tasks invalidated by a direction change. */
export function previewDirectionChangeClient(
  snap: FlowRunSnapshot,
  changedFiles: string[],
  changedTaskIds: string[],
  checkpointRevision: string | null = null,
): DirectionChangePreview {
  const tasks = snap.tasks as TaskWithDeps[];
  const explicit = new Set(changedTaskIds);
  const impacted = new Map<string, { direct: boolean; reason: string }>();

  for (const t of tasks) {
    if (explicit.has(t.id)) {
      impacted.set(t.id, { direct: true, reason: 'Directly targeted by the direction change.' });
      continue;
    }
    const overlap = t.owned_files.filter((owned) =>
      changedFiles.some((cf) => cf === owned || cf.startsWith(`${owned}/`) || owned.startsWith(`${cf}/`)),
    );
    if (overlap.length) {
      impacted.set(t.id, { direct: true, reason: `Owned file overlap: ${overlap.join(', ')}` });
    }
  }
  for (const tid of [...impacted.keys()]) {
    const { affected } = planScopedReplanClient(tasks, tid);
    for (const dep of affected) {
      if (!impacted.has(dep)) {
        impacted.set(dep, { direct: false, reason: `Depends transitively on invalidated task '${tid}'.` });
      }
    }
  }
  const invalidated_completed_tasks: InvalidatedTaskPreview[] = [];
  const invalidated_pending_tasks: InvalidatedTaskPreview[] = [];
  const preserved_completed_tasks: string[] = [];
  let estimated_rework_tokens = 0;
  for (const t of tasks) {
    const completed = t.status === 'done' || t.status === 'ready_for_review';
    const hit = impacted.get(t.id);
    if (hit) {
      const row: InvalidatedTaskPreview = { task_id: t.id, seq: t.seq, title: t.title, status: t.status, reason: hit.reason, direct: hit.direct };
      if (completed) {
        estimated_rework_tokens += t.tokens_used ?? 0;
        invalidated_completed_tasks.push(row);
      } else {
        invalidated_pending_tasks.push(row);
      }
    } else if (completed) {
      preserved_completed_tasks.push(t.id);
    }
  }
  const invalidated_check_ids = (snap.checks ?? []).filter((c) => c.task_ids.some((id) => impacted.has(id))).map((c) => c.id);
  const preserved_check_ids = (snap.checks ?? []).filter((c) => !c.task_ids.some((id) => impacted.has(id))).map((c) => c.id);
  return {
    summary: '',
    invalidated_completed_tasks,
    invalidated_pending_tasks,
    preserved_completed_tasks,
    invalidated_check_ids,
    preserved_check_ids,
    estimated_rework_tokens,
    checkpoint_revision: checkpointRevision,
  };
}

/** OT-06.11: Group duplicate discovery leads by underlying cause. */
export function groupDuplicateLeadsByCause(findings: ThreadFlowFinding[]): CauseCluster[] {
  const byId = new Map(findings.map((f) => [f.id, f]));
  const groups = new Map<string, ThreadFlowFinding[]>();
  for (const f of findings) {
    let root = f;
    for (let i = 0; i < 8 && root.duplicate_of; i++) {
      const next = byId.get(root.duplicate_of);
      if (!next) break;
      root = next;
    }
    const key = root.fingerprint?.trim()
      ? `fp:${root.fingerprint.trim()}`
      : root.symbol?.trim()
        ? `sym:${root.file_path}:${root.symbol.trim()}`
        : `loc:${root.file_path}:${root.title.trim().toLowerCase()}`;
    const bucket = groups.get(key);
    if (bucket) bucket.push(f);
    else groups.set(key, [f]);
  }
  return [...groups.entries()]
    .map(([cause_key, members]) => {
      const canonical = members.find((m) => !m.duplicate_of && m.status !== 'deduped') ?? members[0];
      return {
        cause_key,
        canonical_finding_id: canonical.id,
        canonical_title: canonical.title,
        file_path: canonical.file_path,
        symbol: canonical.symbol ?? null,
        duplicate_finding_ids: members.filter((m) => m.id !== canonical.id).map((m) => m.id),
        lenses: [...new Set(members.map((m) => m.lens))].sort(),
        total_leads: members.length,
      };
    })
    .sort((a, b) => b.total_leads - a.total_leads || a.canonical_title.localeCompare(b.canonical_title));
}

/** OT-06.13: Display per-pass marginal yield of newly confirmed findings, retaining zero-finding passes. */
export function computePassMarginalYield(findings: ThreadFlowFinding[], completedRounds = 0): PassMarginalYield[] {
  const byRound = new Map<number, ThreadFlowFinding[]>();
  for (let r = 1; r <= completedRounds; r++) byRound.set(r, []);
  for (const f of findings) {
    const r = Math.max(1, f.round ?? 1);
    const list = byRound.get(r);
    if (list) list.push(f);
    else byRound.set(r, [f]);
  }
  const rounds = [...byRound.keys()].sort((a, b) => a - b);
  const seen = new Set<string>();
  let cumulative = 0;
  let prevYield: number | null = null;
  return rounds.map((round) => {
    const list = byRound.get(round) ?? [];
    let newly_confirmed = 0;
    let deduped = 0;
    let refuted = 0;
    for (const f of list) {
      if (f.status === 'deduped') deduped++;
      else if (f.status === 'refuted') refuted++;
      else if (f.status === 'verified' || f.status === 'assigned' || f.status === 'fixed' || f.status === 'reverified') {
        const key = f.fingerprint?.trim() || f.id;
        if (!seen.has(key)) {
          seen.add(key);
          newly_confirmed++;
        }
      }
    }
    cumulative += newly_confirmed;
    const marginal_yield_pct = list.length ? Math.round((newly_confirmed * 1000) / list.length) / 10 : 0;
    const diminishing_returns = round > 1 && (newly_confirmed === 0 || (prevYield !== null && marginal_yield_pct <= prevYield * 0.5));
    prevYield = marginal_yield_pct;
    return { round, raw_findings: list.length, newly_confirmed, deduped, refuted, cumulative_confirmed: cumulative, marginal_yield_pct, diminishing_returns };
  });
}

/** OT-06.20: Validate non-empty deferral reason. */
export function validateDeferReason(reason: string): string | null {
  return reason.trim().length > 0 ? null : 'Enter an explicit reason before deferring this criterion.';
}

/** OT-06.12: Validate non-empty counterexample for verdict contestation. */
export function validateContestCounterexample(counterexample: string): string | null {
  return counterexample.trim().length > 0 ? null : 'Provide a concrete counterexample to contest this verdict.';
}
