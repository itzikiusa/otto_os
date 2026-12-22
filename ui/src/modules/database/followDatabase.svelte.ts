// The Database page kept current by itself: queries and schema changes made in
// another window, by another person or by an agent.
import { untrack } from 'svelte';
import { useResourceSync } from '../../lib/resourceSync.svelte';
import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
import type { PageActiveGetter } from '../../lib/pageActive.svelte';
import { database } from '../../lib/stores/database.svelte';

/** Nobody announces a table made outside Otto, so the tree (and the structure
 *  on screen) is read again at this pace. The daemon keeps its catalog answers
 *  90 s: more often would tell nothing. */
const SCHEMA_POLL_MS = 120_000;

/** The `db_history` cue names no connection: the list on screen follows, every
 *  other one is read when next shown. */
export function historyChanged(): Promise<void> | void {
  database.conn.markHistoryDirty();
  const id = database.selectedConnId;
  if (id && database.sideTab === 'history') return database.loadHistory(id, true);
}

/** One slow look at the schema on screen. */
export async function lookAgain(): Promise<boolean> {
  if (database.activePane) return true;
  const ok = await database.tree.refreshQuietly();
  if (ok && database.mainTab === 'structure') await database.objects.refreshObjectQuietly();
  return ok;
}

/** Call during the page's init. */
export function followDatabase(isPageActive: PageActiveGetter): void {
  useResourceSync({ kinds: ['db_history'], refetch: historyChanged, debounceMs: 500 });
  useResourceSync({ kinds: ['db_schema'], refetch: () => database.tree.schemaChanged(), debounceMs: 500 });
  $effect(() => {
    if (database.selectedConnId && database.sideTab === 'history') database.conn.ensureHistoryLoaded(database.selectedConnId);
  });
  $effect(() => {
    if (database.selectedConnId && database.activeConnStatus?.phase === 'ready') untrack(() => database.tree.catchUpSelected());
  });
  $effect(() => {
    const p = pagePollWhileVisible(lookAgain, { ms: SCHEMA_POLL_MS, immediate: false }, isPageActive);
    return () => p.stop();
  });
}
