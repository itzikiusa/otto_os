import type { TurnItem } from '../../../lib/api/types';
import type { AgentTask, AgentTasks } from './agentTasks';

/** An Antigravity swarm member as the daemon reads it from agy's files. */
export interface SwarmMemberLite {
  name: string;
  killed: boolean;
  phase?: string;
}

/** `swarm:<name>`: a swarm member row with no card of its own. */
export const SWARM_ROW = 'swarm:';

/** The agy swarm member a row shows (its board and steps come from agy's own
 *  files): a swarm row's name, or the member a `swarm` subagent card is for. */
export function swarmMemberOf(t: AgentTask, items: readonly TurnItem[]): string | null {
  if (t.id.startsWith(SWARM_ROW)) return t.label;
  const card = t.itemId ? items.find((i) => i.id === t.itemId) : undefined;
  return card?.type === 'subagent' && card.tool_name === 'swarm' && card.description ? card.description : null;
}

/** Swarm members not already shown as a card (a thread whose `swarm add`
 *  calls predate the mapping, or whose agent restarted) as rows. */
export function withSwarm(tasks: AgentTasks, members: readonly SwarmMemberLite[], items: readonly TurnItem[]): AgentTasks {
  if (!members.length) return tasks;
  const carded = new Set(items.flatMap((i) => (i.type === 'subagent' && i.tool_name === 'swarm' && i.description ? [i.description] : [])));
  const extra = members.filter((m) => !carded.has(m.name));
  if (!extra.length) return tasks;
  const row = (m: SwarmMemberLite): AgentTask => ({
    id: `${SWARM_ROW}${m.name}`,
    kind: 'agent',
    label: m.name,
    status: m.killed ? 'stopped' : 'running',
    background: true,
    startedAt: null,
    endedAt: null,
    itemId: null,
    childSessionId: null,
    taskId: null,
    stepSummary: null,
    sublabel: null,
    prompt: null,
    output: null,
    error: null,
    toolUses: 0,
    detailOmitted: false,
  });
  return {
    running: [...tasks.running, ...extra.filter((m) => !m.killed).map(row)],
    finished: [...tasks.finished, ...extra.filter((m) => m.killed).map(row)],
  };
}
