<script lang="ts">
  // An Evaluator list follows `skill_eval_updated`: runs started, scored,
  // finished or deleted in another window, by an agent or by the daemon. It
  // catches up after a dropped socket. Nothing on screen.
  import { onDestroy } from 'svelte';
  import { onLive } from '../../lib/live';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';

  interface Props {
    /** Re-read the list without a loading state. */
    refetch: (wsId: string) => Promise<unknown>;
    /** This run no longer exists (told before the re-read). */
    ondeleted?: (runId: string) => void;
  }
  let { refetch, ondeleted }: Props = $props();
  const isPageActive = usePageActive();
  onDestroy(onLive(['skill_eval_updated'], (ev) => {
    if (ev.status === 'deleted' && ev.workspace_id === ws.currentId) ondeleted?.(String(ev.run_id));
  }));
  $effect(() => {
    const live = pageLiveQuery({
      run: () => (ws.currentId ? refetch(ws.currentId).then(() => {}) : undefined),
      on: ['skill_eval_updated'],
      match: (ev) => ev.workspace_id === ws.currentId,
      fallbackMs: 30_000,
      immediate: false,
    }, isPageActive);
    return () => live.stop();
  });
</script>
