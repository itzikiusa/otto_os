// Keeps the Factory badge (factoryNeeds.svelte.ts) current for the workspace on
// screen. Loaded after first paint (shell/installShell.svelte.ts). Reads on
// start, on a workspace switch and after a gap in the event socket; between
// those only events cause a read:
//  - `factory_item_updated` names the item, not its state, and comes with every
//    step of a running item, so those reads keep a few seconds apart;
//  - an earlier run's status is in `thread_flow_updated`: only one that starts
//    or stops waiting reads the list.
import { untrack } from 'svelte';
import { getFactoryItem, listEarlierRuns, listFactoryItems } from '../api/factory';
import { EVENT_COMPLETE_SAFETY_MS, liveQuery } from '../live';
import { mapLimit } from '../poll';
import { auth } from './auth.svelte';
import { factoryNeeds } from './factoryNeeds.svelte';
import { ws } from './workspace.svelte';

const CADENCE = { fallbackMs: 60_000, safetyMs: EVENT_COMPLETE_SAFETY_MS, lane: 'bg' } as const;

/** Follow one workspace; returns the stop. */
export function followFactoryNeeds(workspaceId: string): () => void {
  let waiting = new Set<string>();
  /** Working item → its flow run. The list does not name the run, so each item
   *  is read once when it starts, and again after it stopped. */
  let runOf = new Map<string, string>();
  const items = liveQuery({
    ...CADENCE,
    on: ['factory_item_updated'],
    match: (ev) => ev.workspace_id === workspaceId,
    minIntervalMs: 3_000,
    run: async (signal) => {
      const list = await listFactoryItems(workspaceId, { state: 'active', limit: 500 }, signal);
      if (signal?.aborted) return;
      // One a restart or a limit paused waits for its person like any other question.
      factoryNeeds.items = list.items.filter((i) => i.state === 'needs_you' || (i.state === 'paused' && (i.paused_by === 'restart' || i.paused_by === 'limit'))).length;
      const working = list.items.filter((i) => i.state === 'running' || i.state === 'failing').map((i) => i.id);
      const next = new Map<string, string>();
      await mapLimit(working, 2, async (id) => {
        // A failed read, or an item without its run yet: the next read asks again.
        const run = runOf.get(id) ?? (await getFactoryItem(id, signal).catch(() => null))?.flow_run_id;
        if (run) next.set(id, run);
      });
      if (signal?.aborted) return;
      runOf = next;
      factoryNeeds.working = working.length;
      factoryNeeds.workingRuns = [...next.values()];
    },
  });
  const runs = liveQuery({
    ...CADENCE,
    on: ['thread_flow_updated'],
    match: (ev) => {
      const status = (ev.payload as { status?: unknown } | null)?.status;
      return ev.workspace_id === workspaceId && ev.kind === 'run' && typeof status === 'string' &&
        (status === 'waiting_input') !== waiting.has(String(ev.run_id));
    },
    run: async (signal) => {
      const list = await listEarlierRuns(workspaceId, signal);
      if (signal?.aborted) return;
      waiting = new Set(list.runs.filter((r) => r.status === 'waiting_input').map((r) => r.run_id));
      factoryNeeds.runs = waiting.size;
    },
  });
  return () => {
    items.stop();
    runs.stop();
    factoryNeeds.items = factoryNeeds.runs = factoryNeeds.working = 0;
    factoryNeeds.workingRuns = [];
  };
}

export function installFactoryNeeds(): () => void {
  return $effect.root(() => {
    $effect(() => {
      const id = ws.currentId;
      if (id && auth.can('agents', 'view')) return untrack(() => followFactoryNeeds(id));
    });
  });
}
