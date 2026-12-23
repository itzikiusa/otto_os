// A check's lifecycle as people read it, derived from the snapshot alone (no
// server state): Created → Implementing (its task's agent works) → Implemented
// (task handed over) → Verifying → Verified / Failed → Back to implementation
// (attempt n, why) → In review → Reviewed. Pure, so unit tests load it bare.
import type { FlowRunSnapshot, FlowStepStatus, FlowTaskStatus, ThreadFlowCheck } from '../../../lib/api/types';

export type CheckStage = 'needs_you' | 'reopened' | 'failed' | 'verifying' | 'implementing' | 'implemented' | 'created' | 'in_review' | 'verified' | 'reviewed' | 'closed';

/** Each stage's label; `live` ones pulse while agents work on them. */
export const STAGES: Record<CheckStage, { label: string; live?: boolean }> = {
  needs_you: { label: 'Needs you' },
  reopened: { label: 'Back to implementation' },
  failed: { label: 'Failed' },
  verifying: { label: 'Verifying', live: true },
  implementing: { label: 'Implementing', live: true },
  implemented: { label: 'Implemented' },
  created: { label: 'Created' },
  in_review: { label: 'In review', live: true },
  verified: { label: 'Verified' },
  reviewed: { label: 'Reviewed' },
  closed: { label: 'Closed' },
};

export interface CheckLifecycle {
  stage: CheckStage;
  label: string;
  /** Back to implementation: the attempt it goes back for (the row's line carries why). */
  attempt?: number;
}

/** What the lifecycle reads off the snapshot: task statuses and the Verify / Review steps. */
export interface LifecycleCtx {
  open: boolean;
  tasks: ReadonlyMap<string, FlowTaskStatus>;
  verify: FlowStepStatus | null;
  review: FlowStepStatus | null;
}
export function lifecycleCtx(snap: Pick<FlowRunSnapshot, 'run' | 'tasks' | 'steps'>): LifecycleCtx {
  const step = (...keys: string[]) => snap.steps.find((s) => keys.includes(s.step_key))?.status ?? null;
  return {
    open: snap.run.status !== 'completed' && snap.run.status !== 'cancelled',
    tasks: new Map(snap.tasks.map((t) => [t.id, t.status])),
    verify: step('verify'),
    review: step('review', 'full_review'),
  };
}

const WORKING: ReadonlySet<FlowTaskStatus> = new Set(['in_progress', 'needs_input', 'needs_fixes']);
const HANDED: ReadonlySet<FlowTaskStatus> = new Set(['ready_for_review', 'in_review', 'done']);

export function checkLifecycle(c: ThreadFlowCheck, ctx: LifecycleCtx): CheckLifecycle {
  const at = (stage: CheckStage, label = STAGES[stage].label): CheckLifecycle => ({ stage, label });
  const tasks = c.task_ids.map((id) => ctx.tasks.get(id)).filter((s): s is FlowTaskStatus => !!s);
  const last = c.evidence.at(-1);
  switch (c.status) {
    case 'skipped':
      return at('closed', 'Skipped');
    case 'not_relevant':
      return at('closed', 'Not relevant');
    case 'needs_decision':
      return at('needs_you', 'Needs your call');
    case 'failed': {
      // Agents still have rounds (or the task is fixing its own checks): it went back.
      const fixing = ctx.open && (c.kind === 'human' || c.attempts < c.rounds_allowed || last?.round === 0 || tasks.some((s) => WORKING.has(s)));
      if (!fixing) return at('failed');
      const attempt = Math.max(c.attempts, 1) + 1;
      return { stage: 'reopened', label: `Back to implementation · attempt ${attempt}`, attempt };
    }
    case 'passed':
      if (ctx.review === 'completed') return at('reviewed');
      if (ctx.review === 'running' || ctx.review === 'waiting_input') return at('in_review');
      return at('verified');
  }
  // Pending.
  if (c.kind === 'human' && !c.decision) return at('needs_you', 'Your call');
  if (!ctx.open) return at('created');
  if (ctx.verify === 'running') return at('verifying');
  if (tasks.some((s) => WORKING.has(s))) return at('implementing', last?.round === 0 ? 'Implementing · self-checked' : undefined);
  if (tasks.length && tasks.every((s) => HANDED.has(s))) return at('implemented');
  return at('created');
}

/** A group's head: "3 verified · 2 failed · 16 implementing of 21". */
export function lifecycleMix(checks: readonly ThreadFlowCheck[], ctx: LifecycleCtx): string {
  const n = new Map<CheckStage, number>();
  for (const c of checks) {
    const s = checkLifecycle(c, ctx).stage;
    n.set(s, (n.get(s) ?? 0) + 1);
  }
  const ORDER: CheckStage[] = ['reviewed', 'verified', 'in_review', 'failed', 'reopened', 'needs_you', 'verifying', 'implemented', 'implementing', 'created', 'closed'];
  const WORD: Partial<Record<CheckStage, string>> = { reopened: 'back to implementation', needs_you: 'waiting on you', closed: 'closed' };
  const parts = ORDER.filter((s) => n.get(s)).map((s) => `${n.get(s)} ${WORD[s] ?? STAGES[s].label.toLowerCase()}`);
  return `${parts.join(' · ')} of ${checks.length}`;
}
