// Runs, reports and the schedule change without the page: a scheduled run,
// another window, Settings. One quiet read behind the page follows them all: a
// published report comes with two of these events.
import { usePageLiveQuery } from '../../lib/pagePoll.svelte';
import { cueMatches } from '../../lib/resourceSync';

/** Call during the page's init; `follow` re-reads without a loading state and
 *  resolves false when it couldn't, so the poll backs off. */
export function useInsightsLive(follow: () => Promise<boolean> | undefined): void {
  usePageLiveQuery({
    on: ['insight_ready', 'resource_changed'],
    match: (ev) => ev.type === 'insight_ready' || cueMatches(ev, ['insight_report', 'insights_config']),
    run: () => follow(),
    fallbackMs: 300_000,
  });
}
