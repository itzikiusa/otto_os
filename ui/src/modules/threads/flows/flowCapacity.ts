import type { FlowRunSnapshot } from '../../../lib/api/types';
import { plural } from '../../../lib/plural';
import { agentRole } from './flowModel';

// Only active workers count. A later synthesis, an approval or a build lock
// should never make the flow look as though more agents are doing work.
export function flowActivity(snap: Pick<FlowRunSnapshot, 'run' | 'agents'>): string {
  if (snap.run.status !== 'running' && snap.run.status !== 'waiting_input') return '';
  const active = snap.agents.filter((a) => !a.finished_at);
  const running = active.filter((a) => a.status === 'running');
  const synthesis = running.filter((a) => agentRole(a) === 'Synthesis').length;
  const working = running.length - synthesis;
  const locks = active.filter((a) => a.status === 'waiting_lock').length;
  const input = active.filter((a) => a.status === 'waiting_input').length;
  return [
    working && `${plural(working, 'worker')} running`,
    synthesis && 'Synthesizing results',
    locks && `${locks} waiting for a lock`,
    input && `${input} waiting for input`,
  ].filter(Boolean).join(' · ');
}

/** Task counts for the board. A task in the review queue or waiting
 *  for input isn't running. The engine also caps writers by worktrees. */
export function taskProgress(snap: Pick<FlowRunSnapshot, 'run' | 'tasks'>) {
  const total = snap.tasks.length;
  if (!total) return null;
  const done = snap.tasks.filter((t) => t.status === 'done' || t.status === 'skipped').length;
  const queued = snap.tasks.filter((t) => t.status === 'pending').length;
  const { config, status } = snap.run;
  const active = status === 'running' || status === 'waiting_input';
  const running = active ? snap.tasks.filter((t) => t.status === 'in_progress' || t.status === 'in_review').length : 0;
  const waiting = total - done - queued - running;
  const max = config.max_total_tokens != null ? 1 : Math.min(config.max_parallel_agents, config.max_worktrees);
  const cap = active && queued > 0 && running + queued > max ? max : null;
  const reason = config.max_total_tokens != null ? ' (token budget)' : max < config.max_parallel_agents ? ' (worktree limit)' : '';
  const at = cap ? ` · up to ${cap} at a time${reason}` : '';
  return {
    total, running, done, queued, cap,
    tab: `${done}/${total}`,
    summary: `${running} running · ${done} done${waiting ? ` · ${waiting} waiting` : ''} · ${queued} queued of ${total}${at}`,
    step: `${running} of ${total} running, ${done} done${at}`,
  };
}
