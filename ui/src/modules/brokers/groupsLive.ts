// The open Consumer groups tab follows the cluster by itself: groups come and
// go and lag moves without Otto. Quiet reads only; the tab's own loaders do
// the work (GroupsTab.svelte).
import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
import type { PollRun } from '../../lib/poll';
import type { GroupSummary } from '../../lib/api/types';
import { keepRows } from '../../lib/quietRead';

/** As long as the daemon keeps a lag figure (LAG_TTL). */
const LIST_MS = 30_000;
const DETAIL_MS = 30_000;
/** The open group with "5s auto" on. */
const FAST_MS = 5_000;

/** `ready`: nothing in the way (a load, a reset). `read`: false when it failed. */
interface GroupRead { ready: () => boolean; read: () => Promise<boolean> | void }
const runOf = (r: GroupRead): PollRun => async () => (r.ready() ? r.read() : true);

/** A failed background read of the open group: said at once with "5s auto" on
 *  (someone is watching the number), else from the second failure in a row. */
export function showDetailError(failures: number, fast: boolean): boolean {
  return fast || failures >= 2;
}

export function followGroups(o: { active: () => boolean; fast: boolean; list: GroupRead; detail: GroupRead }): () => void {
  const list = pagePollWhileVisible(runOf(o.list), { ms: LIST_MS, immediate: false }, o.active);
  const detail = pagePollWhileVisible(runOf(o.detail), { ms: o.fast ? FAST_MS : DETAIL_MS, immediate: false }, o.active);
  return () => {
    list.stop();
    detail.stop();
  };
}

/** A background catalog read over the list shown: a lag still being measured
 *  keeps the last figure instead of blinking to "…". */
export function mergeCatalog(shown: readonly GroupSummary[], next: readonly GroupSummary[]): GroupSummary[] {
  const old = new Map(shown.map((g) => [g.group_id, g.total_lag]));
  return keepRows(
    shown,
    next.map((g) => (g.lag_pending && g.total_lag === null ? { ...g, total_lag: old.get(g.group_id) ?? null } : g)),
    (g) => g.group_id,
  );
}
