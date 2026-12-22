// "How it will run" as plain rows, from the daemon's preview (a new or queued
// item) or from a started run's own settings: who runs on which model and
// where that came from, how many at once and why fewer, rounds, budgets.
import type { FactoryPreview, FactoryValueSource, FlowPresetConfig } from '../../../lib/api/types';
import { formatCount } from '../../../lib/metric-format.ts';
import { plural } from '../../../lib/plural.ts';
import { DEPTH_FILL, durationWords, ROLE_INFO } from '../flowFields.ts';

export interface PlanTeamRow { role: string; label: string; model: string; effort: string | null; /** Who decided it; '' = not recorded. */ source: FactoryValueSource | '' }
export interface PlanLimit { key: string; label: string; value: string; note?: string }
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

const rounds = (n: number): string => (n === 0 ? 'None' : plural(n, 'round'));
const time = (secs: number | null | undefined): string => (secs ? durationWords(secs) : 'No limit');
const tokens = (n: number | null | undefined): string => (n ? `${formatCount(n)} tokens` : 'No limit');

interface Numbers { agents: number; effective: number; reasons: string[]; worktrees: number; review: number; verify: number; secs: number | null; tokens: number | null; cap: number | null }
function limitRows(n: Numbers, readOnly: boolean): PlanLimit[] {
  const fewer = n.effective < n.agents;
  return [
    { key: 'max_parallel_agents', label: 'Agents at once', value: fewer ? `${n.effective} of ${n.agents}` : String(n.agents), note: fewer || n.reasons.length ? n.reasons.join(' ') || undefined : undefined },
    { key: 'max_worktrees', label: 'Writing code at once', value: readOnly ? 'None (read only)' : plural(Math.min(n.worktrees, Math.max(1, n.effective)), 'agent'), note: !readOnly && n.worktrees > n.effective ? `${n.worktrees} worktrees, but ${plural(n.effective, 'agent')} at once` : undefined },
    { key: 'review_fix_iterations', label: 'Review and fix', value: rounds(n.review) },
    { key: 'verify_fix_rounds', label: 'Verify and fix', value: rounds(n.verify) },
    { key: 'run_budget_secs', label: 'Time limit', value: time(n.secs) },
    { key: 'run_budget_tokens', label: 'Token limit', value: tokens(n.tokens), note: n.cap ? `Hard cap ${formatCount(n.cap)}, cached tokens included` : undefined },
  ];
}

export function planFromPreview(p: FactoryPreview): RunPlan {
  const l = p.limits;
  const fill = DEPTH_FILL[p.config.depth ?? 'standard'];
  return {
    steps: p.steps.map((s) => s.title),
    team: p.team.map((t) => ({
      role: t.role,
      label: t.label,
      model: [t.provider_name || t.provider, t.model_label ?? t.model].filter(Boolean).join(' · '),
      effort: t.effort,
      source: t.source,
    })),
    limits: limitRows({
      agents: l.parallel_agents, effective: l.effective_parallel_agents, reasons: l.reasons, worktrees: l.worktrees, review: l.review_fix_iterations, verify: l.verify_fix_rounds,
      secs: l.run_budget_secs ?? fill.run_budget_secs, tokens: l.run_budget_tokens ?? fill.run_budget_tokens, cap: l.max_total_tokens,
    }, p.config.read_only),
    warnings: p.warnings,
  };
}

/** A started run: its settings are fixed, so they are read from its config. */
export function planFromConfig(c: FlowPresetConfig, changes: readonly string[], modelWords: (a: FlowPresetConfig['roles']['planner'] | null | undefined) => string): RunPlan {
  const fill = DEPTH_FILL[c.depth ?? 'standard'];
  const mine = (path: string): boolean => changes.some((k) => k === path || k.startsWith(`${path}.`));
  // The daemon may name `roles` as one key: some role was picked, not which.
  const some = changes.includes('roles');
  return {
    steps: c.steps.filter((s) => s.enabled).map((s) => s.title),
    team: ROLE_INFO.map(({ role, label }) => {
      const a = role === 'verifier' && !c.roles[role]?.provider && !c.roles[role]?.model ? c.roles.skeptic : c.roles[role];
      const set = !!(a?.provider || a?.model || a?.effort);
      return { role, label, model: modelWords(a), effort: a?.effort ?? null, source: mine(`roles.${role}`) ? 'item' : some ? '' : set ? 'flow' : 'default' };
    }),
    limits: limitRows({
      agents: c.max_parallel_agents, effective: c.max_parallel_agents, reasons: [], worktrees: c.max_worktrees, review: c.review_fix_iterations, verify: c.verify_fix_rounds,
      secs: c.run_budget_secs ?? fill.run_budget_secs, tokens: c.run_budget_tokens ?? fill.run_budget_tokens, cap: c.max_total_tokens,
    }, c.read_only),
    warnings: [],
  };
}
