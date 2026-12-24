// "How it will run" as plain rows, from the daemon's preview (a new or queued
// item) or from a started run's own settings: who runs on which model and
// where that came from, how many at once and why fewer, rounds, budgets.
import type { FactoryPreview, FactoryValueSource, FlowPresetConfig } from '../../../lib/api/types';
import { flowStepWord } from '../../../lib/flowWords.ts';
import { formatCount } from '../../../lib/metric-format.ts';
import { plural } from '../../../lib/plural.ts';
import { DEPTH_EXPECTED_SECS, durationWords, fieldLabel, ROLE_INFO } from '../flowFields.ts';

export interface PlanTeamRow { role: string; label: string; model: string; effort: string | null; /** Who decided it; '' = not recorded. */ source: FactoryValueSource | '' }
export interface PlanLimit { key: string; label: string; value: string; note?: string; /** More worktrees would let more agents build: the number that matches. */ raiseWorktrees?: number }
export interface RunPlan {
  steps: string[];
  team: PlanTeamRow[];
  limits: PlanLimit[];
  warnings: string[];
}

export const SOURCE_WORD: Record<FactoryValueSource, string> = {
  item: 'This item',
  flow: 'The flow',
  workspace: 'Workspace settings',
  default: 'Default',
};

const rounds = (n: number): string => (n === 0 ? 'None' : String(n));
const time = (secs: number | null | undefined): string => (secs ? durationWords(secs) : 'No limit');
const tokens = (n: number | null | undefined): string => (n ? formatCount(n) : 'No limit');

interface Numbers { agents: number; effective: number; reasons: string[]; worktrees: number; review: number; verify: number; secs: number | null | undefined; expected: number; tokens: number | null | undefined; cap: number | null }
function limitRows(n: Numbers, readOnly: boolean): PlanLimit[] {
  const fewer = n.effective < n.agents;
  const row = (key: string, value: string, note?: string): PlanLimit => ({ key, label: fieldLabel(key), value, note });
  const raise = !readOnly && n.worktrees > 0 && n.worktrees < n.effective ? { raiseWorktrees: n.effective } : {};
  return [
    { ...row('max_parallel_agents', fewer ? `${n.effective} of ${n.agents}` : String(n.agents), n.reasons.join('. ') || undefined), ...raise },
    row('max_worktrees', readOnly ? 'None, it only reads' : n.worktrees ? String(n.worktrees) : 'None'),
    row('review_fix_iterations', rounds(n.review)),
    row('verify_fix_rounds', rounds(n.verify)),
    row('run_budget_secs', time(n.secs), n.secs ? undefined : `Expected: up to ${durationWords(n.expected)}`),
    row('run_budget_tokens', tokens(n.tokens), n.cap ? `Hard cap ${formatCount(n.cap)}, cached tokens included` : undefined),
  ];
}

export function planFromPreview(p: FactoryPreview): RunPlan {
  const l = p.limits;
  return {
    steps: p.steps.map((s) => flowStepWord(s.title)),
    team: p.team.map((t) => ({
      role: t.role,
      label: t.label,
      model: [t.provider_name || t.provider, t.model_label ?? t.model].filter(Boolean).join(' · '),
      effort: t.effort,
      source: t.source,
    })),
    limits: limitRows({
      agents: l.parallel_agents, effective: l.effective_parallel_agents, reasons: l.reasons, worktrees: l.worktrees, review: l.review_fix_iterations, verify: l.verify_fix_rounds,
      secs: l.run_budget_secs, expected: l.expected_secs ?? DEPTH_EXPECTED_SECS[p.config.depth ?? 'standard'], tokens: l.run_budget_tokens, cap: l.max_total_tokens,
    }, p.config.read_only),
    warnings: p.warnings,
  };
}

/** The roles at work in a step (otto-flows plan.rs `step_roles`). */
const STEP_ROLES: Record<string, readonly string[]> = {
  plan: ['planner'], scan: ['scanner'], task_list: ['planner'], plan_review: ['plan_reviewer'], implement: ['implementer', 'fixer'], verify_gate: ['verifier'], task_review: ['task_reviewer'],
  summary: ['summarizer'], final_summary: ['summarizer'], full_review: ['lens_reviewer', 'skeptic'], verify_findings: ['skeptic'], fix_loop: ['fixer', 'lens_reviewer', 'skeptic'],
};

/** A started run: its settings are fixed, so they are read from its config. */
export function planFromConfig(c: FlowPresetConfig, changes: readonly string[], modelWords: (a: FlowPresetConfig['roles']['planner'] | null | undefined) => string): RunPlan {
  const mine = (path: string): boolean => changes.some((k) => k === path || k.startsWith(`${path}.`));
  const working = new Set(['planner', ...c.steps.filter((x) => x.enabled).flatMap((x) => (x.key === 'collect_facts' ? ['collector'] : (STEP_ROLES[x.kind] ?? [])))]);
  return {
    steps: c.steps.filter((s) => s.enabled).map((s) => flowStepWord(s.title)),
    // A run's settings keep the models, not who chose them: only the item's own are known.
    team: ROLE_INFO.filter((r) => working.has(r.role)).map(({ role, label }) => {
      const other = role === 'verifier' ? c.roles.skeptic : role === 'scanner' || role === 'collector' ? c.roles.planner : undefined;
      const a = other && !c.roles[role]?.provider && !c.roles[role]?.model ? other : c.roles[role];
      return { role, label, model: modelWords(a), effort: a?.effort ?? null, source: mine(`roles.${role}`) ? 'item' : '' };
    }),
    limits: limitRows({
      agents: c.max_parallel_agents, effective: c.max_parallel_agents, reasons: [], worktrees: c.max_worktrees, review: c.review_fix_iterations, verify: c.verify_fix_rounds,
      secs: c.run_budget_secs, expected: DEPTH_EXPECTED_SECS[c.depth ?? 'standard'], tokens: c.run_budget_tokens, cap: c.max_total_tokens,
    }, c.read_only),
    warnings: [],
  };
}

/** What a depth comes to for THIS flow, beside its hint: "6 steps · 2 agents at
 *  once · up to 2 review rounds". Read from the plan, so it never promises a
 *  step or a round the flow does not have. '' until the plan is known. */
export function depthNote(p: RunPlan | null): string {
  if (!p) return '';
  const value = (key: string): number => Number.parseInt(p.limits.find((l) => l.key === key)?.value ?? '', 10) || 0;
  const [agents, review, verify] = [value('max_parallel_agents'), value('review_fix_iterations'), value('verify_fix_rounds')];
  return [
    plural(p.steps.length, 'step'),
    agents ? `${plural(agents, 'agent')} at once` : '',
    review ? `up to ${plural(review, 'review round')}` : 'no review rounds',
    verify ? `up to ${plural(verify, 'verify round')}` : '',
  ].filter(Boolean).join(' · ');
}
