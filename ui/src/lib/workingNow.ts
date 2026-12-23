// The one count behind every "N working": its parts, each piece of work in one
// of them. The status bar and the sidebar's Now block show `total` and list the
// parts; the menu-bar icon and Home's Sessions box stand above a list of
// sessions and threads, so they show `listed`.
import { workflowWaits } from './navBadge';
import { agentRunsWorking } from './stores/agentRunsWorking.svelte';
import { factoryNeeds } from './stores/factoryNeeds.svelte';
import { runtimeWorking } from './stores/runtimeWorking.svelte';
import { ws } from './stores/workspace.svelte';

export interface WorkingNow {
  agents: number;
  /** Runs without a working thread of their own. */
  personalAgents: number;
  /** Without the threads of the items in `factory`. */
  threads: number;
  /** Neither paused nor waiting on you. */
  workflows: number;
  /** Items of the open workspace; its number does not cover the other ones,
   *  whose Factory threads count under `threads`. */
  factory: number;
  total: number;
  /** Every working session and thread, Factory's too. */
  listed: number;
}

/** Reads reactive stores — call it from a template or `$derived`. */
export function workingNow(): WorkingNow {
  const running = runtimeWorking.list(ws.needsYou);
  const inFactory = running.filter((t) => t.run_id !== undefined && factoryNeeds.workingRuns.includes(t.run_id)).length;
  const agents = ws.workingCount;
  const personalAgents = agentRunsWorking.countBeside(running);
  const threads = ws.threadsWorkingCount - inFactory;
  const workflows = ws.activeWorkflowRuns.filter((r) => r.overview?.state !== 'paused' && !workflowWaits(r)).length;
  const factory = factoryNeeds.working;
  return {
    agents, personalAgents, threads, workflows, factory,
    total: agents + personalAgents + threads + workflows + factory,
    listed: agents + ws.threadsWorkingCount,
  };
}

/** The parts with work in them, in menu order: where a click on the count goes. */
export function workingPlaces(now: WorkingNow): { label: string; icon: string; count: number; route: string }[] {
  return [
    { label: 'Agents', icon: 'terminal', count: now.agents, route: 'agents' },
    { label: 'Personal Agents', icon: 'sparkle', count: now.personalAgents, route: 'personal-agents' },
    { label: 'Threads', icon: 'threads', count: now.threads, route: 'threads' },
    { label: 'Workflows', icon: 'split', count: now.workflows, route: 'workflows' },
    { label: 'Factory', icon: 'layers', count: now.factory, route: 'factory' },
  ].filter((p) => p.count > 0);
}
