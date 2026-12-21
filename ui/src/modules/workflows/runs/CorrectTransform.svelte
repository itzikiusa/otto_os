<script lang="ts">
  import { untrack } from 'svelte';
  import type { TransformCorrection } from '../../../lib/api/types';
  import { retryRunNode } from '../../../lib/api/workflows';
  import Modal from '../../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';

  interface Props {
    runId: string;
    nodeId: string;
    label: string;
    rev: number;
    original: TransformCorrection['fields'];
    preview: string;
    onclose: () => void;
  }
  let { runId, nodeId, label, rev, original, preview, onclose }: Props = $props();
  let draft = $state(untrack(() => ({ ...original })));
  const fields = $derived(Object.fromEntries(Object.entries(draft).filter(([key,value]) => original[key] !== value)));
  const count = $derived(Object.keys(fields).length);
  const invalid = $derived(Object.values(fields).some(v => v == null || (typeof v === 'number' && !Number.isFinite(v)))
    ? 'Enter a number in every numeric field.'
    : count > 32 || new TextEncoder().encode(JSON.stringify(fields)).length > 4096 ? 'Change up to 32 fields within 4 KiB.' : '');
  let busy = $state(false);
  let error = $state('');
  async function submit(): Promise<void> {
    if (busy || !count || invalid) return;
    busy = true;
    error = '';
    try {
      await retryRunNode(runId, nodeId, true, { expected_rev: rev, fields });
      toasts.success('Retrying with corrected values');
      onclose();
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title={`Correct “${label}”`} {onclose} dirty={count > 0} dismissable={!busy} width={520}>
  <div class="correction">
    <p>Changes apply to this run and its retries. Otto records who changed each field. Leave secrets out.</p>
    {#each Object.entries(original) as [key, value] (key)}
      <label>
        <span dir="auto">{key}</span>
        {#if typeof value === 'boolean'}
          <input type="checkbox" checked={!!draft[key]} onchange={e => draft[key] = e.currentTarget.checked} disabled={busy} />
        {:else if typeof value === 'number'}
          <input type="number" step="any" value={Number(draft[key])} oninput={e => draft[key] = e.currentTarget.valueAsNumber} disabled={busy} />
        {:else}
          <textarea rows="2" dir="auto" value={String(draft[key])} oninput={e => draft[key] = e.currentTarget.value} disabled={busy}></textarea>
        {/if}
      </label>
    {/each}
    <p class="impact">{preview}</p>
    <p>Posts and writes may repeat. Otto checks existing PR operations first.</p>
    <p class="error" role="alert" hidden={!invalid && !error}>{invalid || error}</p>
  </div>
  {#snippet footer()}
    <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={busy || !count || !!invalid} onclick={submit}>{busy ? 'Retrying…' : 'Correct and retry'}</button>
  {/snippet}
</Modal>

<style>
  .correction, label { display: grid; gap: 10px; min-inline-size: 0; overflow-wrap: anywhere; }
  label { gap: 4px; }
  input, textarea { min-inline-size: 0; max-inline-size: 100%; }
  input[type="checkbox"] { justify-self: start; }
  textarea { resize: vertical; }
  p { margin: 0; }
  .impact { white-space: pre-wrap; }
  .error { color: var(--danger); }
</style>
