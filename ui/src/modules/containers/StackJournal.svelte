<script lang="ts">
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pollWhileVisible } from '../../lib/poll';
  import { containersApi } from '../../lib/api/containers';
  import type { ContainerSummary } from '../../lib/api/types/containers';
  import { mergeWindow } from './engine-review';

  let { members, target, onclose }: { members: ContainerSummary[]; target: string; onclose: () => void } = $props();
  const active = usePageActive();
  let rows = $state.raw<ReturnType<typeof mergeWindow>>([]);
  let loading = $state(true);
  let error = $state('');
  let paused = $state(false);
  let retry = $state(0);

  $effect(() => {
    void retry;
    if (!active() || paused) return;
    const list = members;
    const poll = pollWhileVisible(async (signal) => {
      const since = Math.floor(Date.now() / 1000) - 120;
      const batches = [];
      const failures = [];
      for (let i = 0; i < list.length; i += 3) {
        const chunk = list.slice(i, i + 3);
        const reads = await Promise.allSettled(chunk.map((c) =>
          containersApi.logs(c.id, { since, tail: 100, timestamps: true }, signal, target)));
        if (signal.aborted) return;
        for (const [j, res] of reads.entries()) {
          const c = chunk[j];
          if (res.status === 'fulfilled' && res.value.container_id === c.id) {
            batches.push({ name: c.name, lines: res.value.lines });
          } else failures.push(c.name);
        }
      }
      rows = mergeWindow(batches);
      error = failures.length ? `Missing logs for ${failures.join(', ')}` : '';
      loading = false;
      return failures.length === 0;
    }, { ms: 3000, hidden: 'pause' });
    return () => poll.stop();
  });
</script>

<Modal title={`${members[0]?.compose_project} · Stack logs`} width={860} {onclose}>
  <p>Last 2 minutes · up to 100 lines per container, 500 total · refreshes every 3 s</p>
  <LoadState what="stack logs" {loading} {error} empty={rows.length === 0 && (loading || !!error)} onretry={() => { paused = false; retry++; }}>
    <div class="journal" dir="ltr">
      {#each rows as row}
        <div><time>{row.stamp}</time> <strong>{row.name}</strong> {row.text}</div>
      {:else}
        No output in this window.
      {/each}
    </div>
  </LoadState>
  {#snippet footer()}
    <button type="button" class="btn" onclick={() => paused = !paused}>{paused ? 'Resume' : 'Pause'}</button>
    <button type="button" class="btn" onclick={onclose}>Close</button>
  {/snippet}
</Modal>

<style>
  .journal { overflow-wrap: anywhere; white-space: pre-wrap; font-family: var(--font-mono); font-size: var(--fs-s); }
  time { color: var(--text-dim); }
</style>
