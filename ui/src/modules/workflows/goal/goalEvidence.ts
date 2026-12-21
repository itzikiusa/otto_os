import type { CriterionPoint, GoalProgress, WorkflowCheckpoint } from '../../../lib/api/types';
import { checkpointStepId, criterionKey, isCheckOutput, type CriterionRow } from './goalCheck.ts';

export function regressionRounds(history: readonly CriterionPoint[]): number[] {
  return history.filter((point, i) => !point.met && i > 0 && history[i - 1].met).map((p) => p.iteration);
}

export function evidenceRounds(rows: readonly CriterionRow[], checkpoints: readonly WorkflowCheckpoint[] = []) {
  // Match the loop step as well as the criterion. Two checks can both use
  // c1 and the same iteration number while testing unrelated results.
  const failures = new Map<string, string>();
  for (const cp of checkpoints) {
    if (cp.kind !== 'check' || cp.status !== 'success' || !isCheckOutput(cp.output)) continue;
    for (const result of cp.output.criteria) {
      if (!result.met && !result.advisory && result.evidence) {
        const key = criterionKey(checkpointStepId(cp), result.id);
        failures.set(`${cp.iteration}/${key}`, result.evidence.slice(-512));
      }
    }
  }
  const rounds = new Map<number, { key: string; label: string; met: boolean; value?: number; advisory: boolean; failure?: string }[]>();
  for (const row of rows) {
    for (const point of row.history) {
      const group = rounds.get(point.iteration) ?? [];
      group.push({ key: row.key, label: row.text, met: point.met, value: point.value, advisory: !!row.advisory, failure: failures.get(`${point.iteration}/${row.key}`) });
      rounds.set(point.iteration, group);
    }
  }
  return [...rounds.entries()].sort(([a], [b]) => b - a).map(([iteration, observations]) => ({
    iteration, observations,
    blockers: observations.filter((r) => !r.met && !r.advisory).map((r) => r.label),
  }));
}

export function extensionChange(goal: GoalProgress, iterations: number, minutes: number): string {
  const delta = (n: number) => n > 0 ? `+${n}` : String(n);
  const time = goal.max_active_ms ? `${delta(minutes - goal.max_active_ms / 60_000)} active min` : `${minutes} active min total`;
  return `${delta(iterations - goal.max_iterations)} iterations · ${time}`;
}

/** One historical workflow-session estimate per worker and independent
 * checker. Commands and human checks have no provider charge. */
export function chargedSteps(graph: Pick<import('../../../lib/api/types').WorkflowGraph, 'nodes'>, fallback: string): string[] {
  const loop = graph.nodes.find((n) => n.id === 'goal' && n.kind === 'loop');
  const steps = (loop?.params as {steps?: {kind: string; params?: {provider?: string; evaluator?: {provider?: string}; criteria?: {verify:string}[]; final_review?:boolean}}[]})?.steps;
  if (!Array.isArray(steps)) return [];
  const providers: string[] = [];
  for (const {kind,params} of steps) {
    if (kind === 'agent_prompt') providers.push(params?.provider || fallback);
    if (kind === 'check' && params?.criteria?.some((c) => c.verify === 'agent')) {
      providers.push(params.evaluator?.provider || fallback);
    }
  }
  return providers;
}

export function projectedIncrease(providers: readonly string[], estimates: Record<string, number>, extra: number): number | null {
  if (!providers.length || extra <= 0 || providers.some((p) => !Number.isFinite(estimates[p]) || estimates[p] <= 0)) return null;
  return extra * providers.reduce((sum,p) => sum + estimates[p], 0);
}
