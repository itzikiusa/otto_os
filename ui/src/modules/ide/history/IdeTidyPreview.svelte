<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from '../../../lib/api/client';
  import type { IdeDepsActionResp, IdeTargetSpec } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../../lib/loadError';

  let { path, target, onclose }: {
    path: string; target: IdeTargetSpec; onclose: () => void;
  } = $props();
  let loading = $state(true);
  let failed = $state(false);
  let output = $state('');
  const changes = $derived(['go.mod', 'go.sum'].filter(name =>
    output.includes(`diff current/${name} tidy/${name}`)));
  const unsupported = $derived(/flag provided but not defined: -diff|unknown flag: -diff/i.test(output));

  // This command works on saved files. Never feed its result to an editor
  // or trigger the write path's tab reload, even if the server returns text.
  async function preview() {
    loading = true;
    failed = false;
    try {
      const res = await api.post<IdeDepsActionResp>('/ide/deps/action', {
        path, target, action: 'tidy_preview',
      });
      failed = !res.ok;
      output = res.output || (failed ? 'Go returned no details.' : 'No changes to go.mod or go.sum.');
    } catch (error) {
      failed = true;
      output = loadErrorText(error);
    } finally {
      loading = false;
    }
  }
  onMount(() => { void preview(); });
</script>

<Modal title="Go Mod Tidy preview" width={720} {onclose}>
  <div class="preview">
    <bdi dir="ltr" class="mono">{path}</bdi>
    <span>Go checks saved files and may download dependencies. This preview leaves go.mod and go.sum unchanged.</span>
    <div role="status">{loading ? 'Checking module files…' : !failed && changes.length
      ? `Tidy would change ${changes.join(' and ')}.` : ''}</div>
    {#if !loading}
      {#if failed}
        <EmptyState tone="error" icon="warning" title="Couldn’t preview changes"
          body={unsupported ? 'Use a Go version that supports go mod tidy -diff.' : undefined}
          actionLabel="Retry" onaction={preview} />
      {/if}
      <pre class="mono" dir="ltr">{output}</pre>
    {/if}
  </div>
</Modal>

<style>
  .preview { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-3); overflow-wrap: anywhere; }
  span, bdi { color: var(--text-dim); font-size: var(--fs-s); }
  pre { margin: 0; padding: var(--sp-3); background: var(--bg); border-radius: var(--radius-m); max-block-size: 52vh; overflow: auto; white-space: pre-wrap; }
  [role="status"]:empty { display: none; }
</style>
