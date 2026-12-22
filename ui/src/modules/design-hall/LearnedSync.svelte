<script lang="ts">
  // The background learning run writes rules and design memory; other windows
  // approve, reject and roll back. The page re-reads on their events and after
  // a dropped socket. Nothing on screen: LearnedPage mounts one.
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';

  let { reread }: { reread: () => Promise<void> } = $props();
  const isPageActive = usePageActive();
  $effect(() => {
    const live = pageLiveQuery({
      run: () => reread(),
      // A decision sends the `self_improvement` cue only.
      on: ['improvement_approval_pending', 'improvement_updated', 'improvement_run_finished', 'resource_changed'],
      match: (ev) => (ev.type !== 'resource_changed' || ev.kind === 'self_improvement') && (!ev.workspace_id || ev.workspace_id === ws.currentId),
      fallbackMs: 60_000,
      immediate: false,
    }, isPageActive);
    return () => live.stop();
  });
</script>
