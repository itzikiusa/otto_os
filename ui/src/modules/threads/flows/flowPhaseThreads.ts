import type { FlowRunSnapshot } from '../../../lib/api/types';

/** The snapshot has no agent-to-step ID. The engine starts each agent within
 * its step's time window and prefixes its label with the configured title. */
export function phaseAgentThreads({ run, steps, agents }: FlowRunSnapshot): Map<string, string> {
  const windows = steps.flatMap((step) => step.started_at ? [{
    id: step.id,
    title: step.title,
    start: Date.parse(step.started_at),
    end: step.finished_at ? Date.parse(step.finished_at) : Infinity,
  }] : []);
  const sessions = new Map<string, Set<string>>();
  const ambiguous = new Set<string>();
  for (const agent of agents) {
    if (!agent.session_id || agent.session_id === run.root_session_id) continue;
    const start = Date.parse(agent.started_at);
    const candidates = windows.filter((window) => window.start <= start && start <= window.end);
    const matches = candidates.length > 1
      ? candidates.filter((window) => agent.label.startsWith(`${window.title} · `))
      : candidates;
    if (matches.length !== 1) {
      for (const window of candidates) ambiguous.add(window.id);
      continue;
    }
    const id = matches[0].id;
    const ids = sessions.get(id) ?? new Set<string>();
    ids.add(agent.session_id);
    sessions.set(id, ids);
  }
  const byStep = new Map<string, string>();
  for (const [id, ids] of sessions) {
    if (ids.size === 1 && !ambiguous.has(id)) byStep.set(id, [...ids][0]);
  }
  return byStep;
}
