// Links into Factory from the pages that show a piece of a run (a worker's
// thread, the IDE's security reviews). A run belongs to a work item or, when it
// was started outside Factory, has a page of its own.
import { listFactoryItems, getFactoryItem } from './api/factory';
import type { FactoryItemSummary } from './api/types';
import { router } from './router.svelte';

export interface RunRef {
  id: string;
  workspace_id: string;
  /** The run's title: a work item's run carries the item's. */
  title: string;
}

/** The work item a run belongs to; null when it has none (or none is readable). */
export async function factoryItemOfRun(run: RunRef): Promise<string | null> {
  const { items } = await listFactoryItems(run.workspace_id, { state: 'all', limit: 500 });
  // A daemon that names the run on the row answers at once.
  const named = items.find((i) => (i as FactoryItemSummary & { flow_run_id?: string | null }).flow_run_id === run.id);
  if (named) return named.id;
  for (const item of items.filter((i) => i.title === run.title).slice(0, 5)) {
    if ((await getFactoryItem(item.id)).flow_run_id === run.id) return item.id;
  }
  return null;
}

/** Open a run in Factory: its work item, else the run's own page. */
export async function openRunInFactory(run: RunRef): Promise<void> {
  const from = window.location.hash;
  const item = await factoryItemOfRun(run).catch(() => null);
  // The person went somewhere else while it was looked up.
  if (window.location.hash !== from) return;
  router.go(item ? `factory/${encodeURIComponent(item)}` : `factory/run/${encodeURIComponent(run.id)}`);
}
