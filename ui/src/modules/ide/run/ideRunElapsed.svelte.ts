import type { IdeTestSession } from '../../../lib/api/types';
import { pollWhileVisible } from '../../../lib/poll';
import { usePageActive } from '../../../lib/pageActive.svelte';
import type { IdeRunState } from '../store/ideTypes';

export function useRunElapsed(
  current: () => IdeRunState | null,
  history: () => IdeTestSession | null,
  pageActive?: () => boolean,
) {
  let liveNow = $state(Date.now());
  const shownRun = $derived(current());
  const historySession = $derived(history());
  // Live elapsed timer ticker while a run is executing and page is active.
  const runStartById = new Map<string, number>();
  const isPageActive = pageActive ?? usePageActive();
  $effect(() => {
    const run = shownRun;
    if (!isPageActive() || !run || run.status !== 'running') return;
    if (!runStartById.has(run.id)) {
      const parsedStart = run.started_at ? Date.parse(run.started_at) : NaN;
      runStartById.set(run.id, Number.isFinite(parsedStart) ? parsedStart : Date.now());
    }
    liveNow = Date.now();
    const ticker = pollWhileVisible(async () => { liveNow = Date.now(); }, { ms: 1000 });
    return () => ticker.stop();
  });

  const liveElapsedMs = $derived.by(() => {
    const cur = historySession ?? shownRun;
    if (!cur) return null;
    if (cur.duration_ms != null) return cur.duration_ms;
    if (!historySession && shownRun?.status === 'running') {
      const started = runStartById.get(shownRun.id) ?? (shownRun.started_at ? Date.parse(shownRun.started_at) : liveNow);
      return Math.max(0, liveNow - (Number.isFinite(started) ? started : liveNow));
    }
    return null;
  });

  return () => liveElapsedMs;
}
