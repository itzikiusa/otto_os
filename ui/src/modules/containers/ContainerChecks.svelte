<script lang="ts">
  import { containersApi } from '../../lib/api/containers';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import type { ContainerDetail, ContainerSummary, ContainerInsights } from '../../lib/api/types/containers';
  import { composeDrift, networkNotes, sanitizedRun } from './engine-review';

  let { detail, target, members }: { detail: ContainerDetail; target: string; members: ContainerSummary[] } = $props();
  let loading = $state(false);
  let error = $state('');
  let intel = $state.raw<ContainerInsights | null>(null);
  let notes = $state.raw<string[]>([]);
  let hashes = $state('');
  let retry = $state(0);
  const command = $derived(sanitizedRun(detail));
  const changes = $derived(hashes.trim() ? composeDrift(members, hashes) : []);

  $effect(() => {
    void retry;
    const ac = new AbortController();
    const id = detail.id;
    const list = members.filter((c) => c.id !== id);
    loading = true;
    error = '';
    intel = null;
    const reads = async () => {
      const data = await containersApi.insights(id, target, ac.signal);
      if (ac.signal.aborted) return;
      if (data.id !== id) throw new Error('The selected container changed. Refresh before inspecting.');
      const peers = [detail];
      for (let i = 0; i < list.length; i += 3) {
        const chunk = await Promise.all(list.slice(i, i + 3).map((c) => containersApi.inspect(c.id, ac.signal, target)));
        if (ac.signal.aborted) return;
        peers.push(...chunk);
      }
      notes = networkNotes(peers);
      intel = data;
    };
    void reads().catch((e) => { if (!ac.signal.aborted) error = loadErrorText(e); })
      .finally(() => { if (!ac.signal.aborted) loading = false; });
    return () => ac.abort();
  });
</script>

<div class="report">
    <LoadState what="container checks" empty={!intel} {loading} {error} onretry={() => retry++}>
      {#if intel}
        <div class="findings">
        <section>
        <h4>Local image</h4>
        <p>{intel.current_image ? (intel.current_image === detail.image_id ? 'Matches the current tag.' : 'The local tag points to a different image.') : 'Tag unavailable locally.'}</p>
        <div class="digests" dir="ltr">
          <span>Container</span><code>{detail.image_id}</code>
          <span>Tag</span><code>{intel.current_image || '—'}</code>
        </div>
        </section>
        <section>
        {#if detail.ports.some((p) => p.public_port)}
          <h4>Host listeners</h4>
          {#if intel.listeners}
            {#each intel.listeners as item}
              <div dir="ltr">{item.binding}/{item.protocol} · {item.process} · PID {item.pid}</div>
            {:else}No visible listener. The engine may forward ports inside its VM.{/each}
          {:else}Host process lookup unavailable.{/if}
        {/if}
        <h4>Environment changes from image</h4>
        {#if intel.overrides}
          {#each intel.overrides as key}<div dir="ltr">{key}=••••</div>{:else}No additions or overrides.{/each}
        {:else}Image defaults unavailable.{/if}
        </section>
        </div>
        {#if detail.compose_project}
          <section class="project">
          <h4>Stack network</h4>
          {#each notes as note}<p>{note}</p>{:else}No separate networks or conflicting aliases found.{/each}
          <label for="ct-config-hash">Compare with the output of <code dir="ltr">docker compose config --hash "*"</code></label>
          <textarea id="ct-config-hash" class="input" dir="ltr" rows={2} placeholder="Service and hash per line" bind:value={hashes}></textarea>
          {#if hashes.trim()}
            {#each changes as change}<p>{change}</p>{:else}All active service hashes match.{/each}
          {/if}
          </section>
        {/if}
      {/if}
    </LoadState>
    {#if command}
      <section class="export">
      <h4>Sanitized reproduction</h4>
      <p>Uses the local image and loopback ports. Environment values are placeholders. Host mounts and command arguments are omitted.</p>
      <code class="command" dir="ltr">{command}</code>
      <button type="button" class="btn small" onclick={() => void copyWithToast(command, 'sanitized command')}>Copy command</button>
      </section>
    {/if}
</div>

<style>
  .report {
    margin-block-start: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    overflow: hidden;
  }
  .findings { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 320px), 1fr)); }
  section { min-inline-size: 0; padding: 12px 14px; }
  .project, .export { border-block-start: 1px solid var(--border); }
  .digests { display: grid; grid-template-columns: auto 1fr; gap: 6px 10px; margin-block-start: 8px; }
  .digests span { color: var(--text-dim); }
  .command { display: block; padding: 8px; margin-block-start: 8px; border-radius: var(--radius-s); background: var(--surface-2); }
  h4 { font-size: var(--fs-s); margin: 0 0 4px; }
  h4:not(:first-child) { margin-block-start: 12px; }
  p { margin: 4px 0; }
  label, button { display: block; margin-block-start: 10px; }
  textarea { inline-size: 100%; margin-block-start: 4px; }
</style>
