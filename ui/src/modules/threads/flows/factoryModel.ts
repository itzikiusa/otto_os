// Small projections shared by the root workspace and its local HTML report.
// Deliberately independent of runtime thread projections and transcripts.
import type { FlowRunSnapshot, ThreadFlowAgent, ThreadFlowCheck, ThreadFlowTask, ThreadFlowQuestion } from '../../../lib/api/types';

export type GraphTarget = { kind: 'step' | 'task'; id: string } | { kind: 'timeline' };

/** Use daemon timestamps throughout. A browser clock can be skewed, and
 * summed active time can exceed wall time for concurrent workers. */
function runWindow(s: FlowRunSnapshot) {
  const start = Date.parse(s.run.created_at);
  const finish = Date.parse(s.run.finished_at ?? '');
  let end = Date.parse(s.run.updated_at);
  if (!Number.isFinite(end)) end = start;
  if (Number.isFinite(finish)) end = finish;
  else for (const a of s.agents) {
    const seen = Date.parse(a.finished_at ?? a.last_heartbeat_at);
    if (seen > end) end = seen;
  }
  return { start, end, ms: Math.max(0, end - start) || 0 };
}

/** Turn spans include waits and human approvals. The daemon records totals
 * for time in the shared queue, not the boundaries of every wait interval.
 * Keep waits separate so we never invent an exact position for them. */
export function turnTimeline(s: FlowRunSnapshot) {
  const window = runWindow(s);
  const rows = s.agents.flatMap((agent) => {
    const from = Math.max(0, Date.parse(agent.started_at) - window.start);
    const to = Math.min(window.ms, (agent.finished_at ? Date.parse(agent.finished_at) : window.end) - window.start);
    if (!Number.isFinite(from) || !Number.isFinite(to) || from > to) return [];
    return [{ agent, from, to }];
  }).sort((a, b) => a.from - b.from);
  // Half-open intervals. An end at the same instant as another start
  // releases its slot first. Zero-length turns do not count toward overlap.
  const points = rows.flatMap(({ from, to }) => from === to ? [] : [{ at: from, delta: 1 }, { at: to, delta: -1 }])
    .sort((a, b) => a.at - b.at || a.delta - b.delta);
  let peak = 0, current = 0, occupied = 0, last = 0;
  for (const { at, delta } of points) {
    if (current) occupied += at - last;
    current += delta;
    peak = Math.max(peak, current);
    last = at;
  }
  return { rows, peak, elapsed: window.ms, gap: window.ms - occupied };
}

export function delegated(s: FlowRunSnapshot, q: ThreadFlowQuestion): boolean {
  return q.status === 'open' && !q.blocking && (s.run.config.delegate_questions_to_ai
    || s.run.config.steps.some((p) => p.key === q.step_key && p.delegate_to_ai));
}

export function liveTurns(s: Pick<FlowRunSnapshot, 'run' | 'agents'>): ThreadFlowAgent[] {
  if (!['running', 'waiting_input', 'queued'].includes(s.run.status)) return [];
  return s.agents.filter((a) => !a.finished_at && ['running', 'waiting_lock', 'waiting_input', 'queued', 'stalled'].includes(a.status));
}

/** An agent keeps its row until it settles. Fill holes before appending. */
export function assignSlots(previous: readonly (string | null)[], live: readonly ThreadFlowAgent[]): (string | null)[] {
  const available = new Set(live.map((a) => a.id));
  const slots = previous.map((id) => id && available.delete(id) ? id : null);
  for (const id of available) {
    const i = slots.indexOf(null);
    if (i < 0) slots.push(id);
    else slots[i] = id;
  }
  while (slots.length && slots.at(-1) === null) slots.pop();
  return slots;
}

export function turnTask(a: ThreadFlowAgent, tasks: readonly ThreadFlowTask[]): ThreadFlowTask | undefined {
  if (a.task_id) return tasks.find((t) => t.id === a.task_id);
  // Isolated verifiers deliberately receive no write ownership. Their job
  // key still identifies the task they are inspecting.
  if (a.role === 'skeptic' && a.label.includes('verifier-task-')) {
    return tasks.find((t) => a.label.includes('verifier-task-' + t.id + '-'));
  }
}

export function turnSubject(a: ThreadFlowAgent, tasks: readonly ThreadFlowTask[]): string {
  const task = turnTask(a, tasks);
  if (task) return task.title;
  if (a.lens) return a.lens;
  const [stage, job] = a.label.split(' · ');
  if (!job) return stage;
  const batch = /^discovery-review-(\d+)-(\d+)-/.exec(job);
  if (batch) return 'Check findings · Pass ' + batch[1] + ' · Batch ' + (Number(batch[2]) + 1);
  const review = /^(?:pre-fix|post-fix)-(\d+)-(\d+)-/.exec(job);
  if (review) return 'Review changes · Round ' + review[1] + ' · Batch ' + (Number(review[2]) + 1);
  if (job.startsWith('rethink-')) return 'Revising the approach';
  if (job.startsWith('verifier-')) return stage + ' · Check evidence';
  if (job === 'clarification' || job.startsWith('question-')) return 'Answering a question';
  return stage;
}

export function inventory(s: FlowRunSnapshot, linked: number | null = null) {
  const checks = s.checks ?? [];
  const candidates = s.findings.filter((f) => f.lens === 'performance-discovery' && !f.duplicate_of);
  const confirmed = s.findings.filter((f) => !f.duplicate_of && ['verified', 'assigned', 'fixed', 'reverified'].includes(f.status));
  const reverified = confirmed.filter((f) => f.status === 'reverified');
  const awaitingFixProof = confirmed.filter((f) => f.status !== 'reverified');
  const supported = confirmed.filter((f) => f.lens === 'performance-discovery');
  const refuted = candidates.filter((f) => f.status === 'refuted');
  const active = liveTurns(s);
  const configured = s.run.config.max_parallel_agents || 1;
  const capacity = s.run.config.max_total_tokens != null ? 1 : Math.min(configured, linked ?? Infinity);
  const writers = Math.min(capacity, s.run.config.max_worktrees || capacity);
  const current = s.steps.find((p) => p.id === s.run.current_step_id)
    ?? s.steps.find((p) => p.status === 'running' || p.status === 'waiting_input' || p.status === 'failed');
  const count = s.run.config.finding_target ?? 0;
  return {
    current, active, configured, capacity, writers, candidates, confirmed, reverified, awaitingFixProof, supported, refuted, count,
    elapsed: runWindow(s).ms / 1000,
    running: active.filter((a) => a.status === 'running').length,
    waiting: active.filter((a) => a.status === 'waiting_lock').length,
    queued: s.tasks.filter((t) => t.status === 'pending'),
    done: s.tasks.filter((t) => t.status === 'done'),
    skipped: s.tasks.filter((t) => t.status === 'skipped'),
    completed: s.steps.filter((t) => t.status === 'completed'),
    remaining: s.steps.filter((t) => t.status === 'pending'),
    passed: checks.filter((c) => c.status === 'passed'),
    failed: checks.filter((c) => c.status === 'failed' || c.status === 'needs_decision'),
    metrics: checks.filter((c) => c.metric),
    questions: s.questions.filter((q) => q.status === 'open' && q.blocking),
    ai: s.questions.filter((q) => q.status === 'answered_ai'),
    deciding: s.questions.filter((q) => delegated(s, q)),
    waited: s.agents.reduce((n, a) => n + (a.lock_wait_secs || 0), 0),
  };
}

/** Only the latest observed integrated replay can substantiate a speedup.
 * Best-ever values and isolated pre-integration checks can be stale. */
export function speedGoal(s: FlowRunSnapshot): { target: number; actual: number | null; met: boolean; label: string } | null {
  const replay = s.checks?.find((c) => c.source === 'record' && c.metric?.name === 'speedup');
  const target = s.run.config.speedup_target ?? replay?.metric?.target;
  if (!target) return null;
  const last = integratedEvidence(replay);
  const actual = last?.value ?? null;
  const met = actual !== null && actual >= target && !!last?.passed && replay?.status === 'passed';
  const label = actual === null ? 'No measured replay' : met ? 'Goal met' : actual < target ? 'Below goal' : 'Needs verification';
  return { target, actual, met, label };
}

export function integratedEvidence(check?: ThreadFlowCheck) {
  return check?.evidence?.findLast((e) => e.round > 0);
}

export function linkedChecks(s: FlowRunSnapshot) {
  const links = new Map<string, ThreadFlowCheck[]>();
  for (const check of s.checks ?? []) {
    for (const taskId of check.task_ids) {
      const previous = links.get(taskId);
      if (previous) previous.push(check);
      else links.set(taskId, [check]);
    }
  }
  return links;
}
