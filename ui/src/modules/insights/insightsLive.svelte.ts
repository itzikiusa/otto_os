// Runs, reports and the schedule change without the page: a scheduled run,
// another window, Settings. Each cue is one quiet read behind it.
import { liveQuery } from '../../lib/live';
import { usePageActive } from '../../lib/pageActive.svelte';
import { useResourceSync } from '../../lib/resourceSync.svelte';

/** Call during the page's init; `follow` re-reads without a loading state and
 *  resolves false when it couldn't, so the poll backs off. */
export function useInsightsLive(follow: () => Promise<boolean> | undefined): void {
  const pageActive = usePageActive();
  useResourceSync({ kinds: ['insight_report', 'insights_config'], refetch: follow });
  $effect(() => {
    if (!pageActive()) return;
    const poller = liveQuery({ on: ['insight_ready'], run: () => follow(), fallbackMs: 300_000, immediate: false });
    return () => poller.stop();
  });
}
