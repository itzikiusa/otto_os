import { untrack } from 'svelte';
import { lazyModule } from '../../lib/lazyModule';
import { ws } from '../../lib/stores/workspace.svelte';
import { asThreadSession, runtimeThreads } from './runtime/runtimeThreads.svelte';
import { runtimeViews } from './runtime/runtimeView.svelte';
import { indexDelegatedSessions } from './threadDelegation';
import { threadsChrome } from './threadsChrome.svelte';
import { threads } from './threadsStore.svelte';

const sidebarTasksModule = lazyModule(() => import('./runtime/sidebarTasks'));

class DelegatedSessions {
  byParent = $derived(indexDelegatedSessions([
    ...ws.archivedSessions, ...ws.otherWsSessions, ...ws.sessions,
    ...Object.values(runtimeThreads.byId).map(asThreadSession),
  ]));
}

export const delegatedSessions = new DelegatedSessions();

/** Shared native-task projection for the sidebar and conversation. */
export function threadNativeTasks(sessionId: () => string, inPane: () => boolean) {
  const projection = $derived(runtimeViews.projections[sessionId()]);
  const runtime = $derived(runtimeThreads.get(sessionId()));
  const background = $derived(projection?.session?.background_tasks ?? runtime?.background_tasks ?? []);
  const agentWork = $derived(background.filter((t) => t.kind === 'agent' || t.kind === 'swarm'));
  let taskModule = $state.raw(sidebarTasksModule.peek());
  $effect(() => {
    if ((inPane() && runtime?.provider === 'agy') || agentWork.length || projection?.items.length) {
      sidebarTasksModule.use((m) => { taskModule = m; });
    }
  });
  $effect(() => {
    if (!inPane() || runtime?.provider !== 'agy') return;
    const module = taskModule;
    const turnId = projection?.turns.at(-1)?.id;
    untrack(() => void module?.loadSwarmRoster(runtime, turnId));
  });
  const tasks = $derived(taskModule?.sidebarTasks(
    projection?.items ?? [], agentWork, sessionId(), runtime?.provider === 'agy' ? runtime.id : undefined,
  ) ?? []);
  return {
    get tasks() { return tasks; },
    get hasAgentWork() { return agentWork.length > 0; },
  };
}

export function openThreadNativeTask(sessionId: string, itemId: string, title: string): void {
  threads.selectThread(sessionId);
  threadsChrome.selectSubagentTask(sessionId, itemId, title);
  threads.setInspectorTab('subagent');
}
