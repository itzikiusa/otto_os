// What you can do to a whole agent: run, pause or resume, reset, delete. Loaded
// by agentMenu.ts when the first of them is picked, with the dialogs' wording.
import type { PersonalAgent, PersonalAgentSchedule } from '../../lib/api/types';
import { personalAgentsApi } from '../../lib/api/personalAgents';
import { confirmer } from '../../lib/confirm.svelte';
import { confirmRunAndDeliver } from '../../lib/confirmOutward';
import { loadErrorText } from '../../lib/loadError';
import { routineLabel } from '../../lib/personalAgentBadges';
import { router } from '../../lib/router.svelte';
import { personalAgents } from '../../lib/stores/personalAgents.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { toasts } from '../../lib/toast.svelte';
import { confirmDeleteAgent } from './confirmDelete';
import { confirmResume, confirmRoutineRun } from './routineDelivery';

/** Resets per agent this session: an open Memory view re-reads on a new one. */
export const agentResets: { count: Record<string, number> } = $state({ count: {} });

const toggling = new Set<string>();
/** Pause or resume the whole agent. Resuming says first where its routines post. */
export async function toggleAgent(agent: PersonalAgent): Promise<void> {
  if (toggling.has(agent.id)) return;
  const was = agent.enabled;
  toggling.add(agent.id);
  try {
    if (!was) {
      const routines = await personalAgentsApi.schedules(agent.id).catch(() => null);
      if (!routines) {
        toasts.error(`Couldn’t resume ${agent.name}`, 'Its routines couldn’t be read, so where they post is unknown. Try again.');
        return;
      }
      if (!(await confirmResume(agent.name, routines, agent.delivery))) return;
      const current = personalAgents.agent(agent.id);
      if (!current || current.workspace_id !== ws.currentId || JSON.stringify(current.delivery) !== JSON.stringify(agent.delivery)) {
        toasts.error('The agent changed', 'Check its current delivery settings and try again.');
        return;
      }
    }
    await personalAgents.setEnabled(agent.id, !was);
  } catch (e) {
    toasts.error(was ? `Couldn’t pause ${agent.name}` : `Couldn’t resume ${agent.name}`, loadErrorText(e));
  } finally {
    toggling.delete(agent.id);
  }
}

export async function runAgent(agent: PersonalAgent, routine?: PersonalAgentSchedule): Promise<void> {
  const name = routine ? routineLabel(routine.directive) : agent.name;
  const confirmed = routine
    ? await confirmRoutineRun(`${agent.name} · ${name}`, routine, agent.delivery)
    : await confirmRunAndDeliver(name, agent.delivery);
  if (!confirmed) return;
  try {
    await personalAgents.runNow(agent.id, routine?.id);
    toasts.success(`${name} is running`, 'Its result is posted into this chat when it finishes.');
  } catch (e) {
    toasts.error(`Couldn’t run ${name}`, loadErrorText(e));
  }
}

/** Reset: memories + conversations + schedules + run history (confirmed by
 *  typing the agent's name — the server checks it too). */
export async function resetAgent(agent: PersonalAgent): Promise<void> {
  const name = agent.name;
  const typed = await confirmer.promptText(
    `Reset “${name}”? It forgets everything it learned (memory), its chat is closed, and its routines and run history are deleted. Its persona, rules, goals and model stay. Type the agent’s name to confirm.`,
    { title: 'Reset agent', confirmLabel: 'Reset agent', placeholder: name, mustMatch: name.trim(), danger: true },
  );
  if (typed === null) return;
  try {
    await personalAgentsApi.reset(agent.id, typed);
    agentResets.count = { ...agentResets.count, [agent.id]: (agentResets.count[agent.id] ?? 0) + 1 };
    void personalAgents.loadSchedules(agent.id);
    void personalAgents.loadRuns(agent.id);
    toasts.success(`Reset ${name}`);
  } catch (e) {
    toasts.error(`Couldn’t reset ${name}`, loadErrorText(e));
  }
}

export async function removeAgent(agent: PersonalAgent): Promise<void> {
  if (!(await confirmDeleteAgent(agent, !!personalAgents.autonomyById[agent.id]?.primary))) return;
  try {
    await personalAgents.remove(agent.id);
    toasts.success(`Deleted ${agent.name}`);
    // Another agent's chat stays open; the deleted one's page is gone.
    if (router.module === 'personal-agents' && (!router.parts[1] || router.parts[1] === agent.id)) router.go('personal-agents/agents');
  } catch (e) {
    toasts.error(`Couldn’t delete ${agent.name}`, loadErrorText(e));
  }
}
