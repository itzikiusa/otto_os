// The menu of a whole agent: its row, the panel beside its chat and the page's ⋯
// all offer the same one. What an item does (agentActions.svelte.ts: the
// confirmations and where a run delivers) loads when the first one is picked.
import type { PersonalAgent, PersonalAgentSchedule } from '../../lib/api/types';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import { routineLabel } from '../../lib/personalAgentBadges';
import { router } from '../../lib/router.svelte';
import { recoverFromChunkError } from '../../lib/staleChunk';
import { auth } from '../../lib/stores/auth.svelte';
import { personalAgents } from '../../lib/stores/personalAgents.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { toastError } from '../../lib/toastError';

export function canEditAgent(agent: PersonalAgent): boolean {
  const role = ws.workspaceById.get(agent.workspace_id)?.my_role ?? 'viewer';
  return auth.can('scheduled_tasks', 'edit') && (auth.isRoot || ['editor', 'admin'].includes(role));
}

type Actions = typeof import('./agentActions.svelte');
async function act(agent: PersonalAgent, run: (actions: Actions) => Promise<void>): Promise<void> {
  let actions: Actions;
  try {
    actions = await import('./agentActions.svelte');
  } catch (e) {
    toastError(`Couldn’t load what ${agent.name} can do`, e);
    recoverFromChunkError(e);
    return;
  }
  await run(actions);
}

export const toggleAgent = (agent: PersonalAgent): Promise<void> => act(agent, (a) => a.toggleAgent(agent));
const runAgent = (agent: PersonalAgent, routine?: PersonalAgentSchedule): Promise<void> => act(agent, (a) => a.runAgent(agent, routine));

const PAUSE_TIP = 'While paused, its routines don’t run and other agents can’t hand it work. Chat and Run now still work.';

export function agentMenuItems(agent: PersonalAgent): MenuItem[] {
  const items: MenuItem[] = [];
  const editable = canEditAgent(agent);
  if (editable) {
    const routines: MenuItem[] = (personalAgents.schedulesByAgent[agent.id] ?? []).map((routine) => ({
      label: `Run “${routineLabel(routine.directive)}” now`,
      icon: 'play',
      action: () => void runAgent(agent, routine),
    }));
    items.push(
      routines.length > 1 ? { label: 'Run a routine now…', icon: 'play', children: routines }
        : routines[0] ?? { label: 'Run now', icon: 'play', action: () => void runAgent(agent) },
      {
        label: agent.enabled ? 'Pause' : 'Resume', icon: agent.enabled ? 'pause' : 'refresh',
        title: agent.enabled ? PAUSE_TIP : 'Let its routines run and other agents hand it work again',
        action: () => void toggleAgent(agent),
      },
    );
  }
  if (agent.chat_session_id) {
    items.push({ label: 'Open chat in Threads', icon: 'threads', action: () => router.go(`threads/${agent.chat_session_id}`) });
  }
  if (editable) {
    items.push(
      { separator: true },
      { label: 'Reset agent…', icon: 'undo', action: () => void act(agent, (a) => a.resetAgent(agent)) },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void act(agent, (a) => a.removeAgent(agent)) },
    );
  }
  return items;
}
