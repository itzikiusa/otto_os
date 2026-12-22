<script lang="ts">
  // Scale sheet: replicas stepper (current value from `extra.desired`). Scaling
  // to 0 goes through the typed-name confirm in `runAction`.
  import { untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { K8sRow } from '../../lib/api/types';

  interface Props {
    row: K8sRow;
    kindLabel: string;
    busy?: boolean;
    onsubmit: (replicas: number) => void | Promise<void>;
    onclose: () => void;
  }
  let { row, kindLabel, busy = false, onsubmit, onclose }: Props = $props();

  const PRESETS = [0, 1, 2, 3, 5];
  const current = $derived(Number.parseInt(row.extra?.desired ?? '', 10));
  // Seeded once from the row the sheet opened with (the sheet is remounted per row).
  const seed = untrack(() => Number.parseInt(row.extra?.desired ?? '', 10));
  let replicas = $state(Number.isFinite(seed) ? seed : 1);
  const valid = $derived(Number.isInteger(replicas) && replicas >= 0 && replicas <= 1000);
  const unchanged = $derived(Number.isFinite(current) && replicas === current);

  function submit(): void {
    if (!valid || unchanged || busy) return;
    void onsubmit(replicas);
  }
</script>

<Modal title="Scale {kindLabel}" width={420} onclose={() => { if (!busy) onclose(); }}>
  <div class="scale">
    <div class="target mono">{row.namespace ? `${row.namespace}/` : ''}{row.name}</div>
    <div class="field">
      <label for="k8s-scale-n">Replicas {#if Number.isFinite(current)}<span class="dim">(currently {current})</span>{/if}</label>
      <div class="stepper">
        <button class="btn" disabled={busy || replicas <= 0} onclick={() => (replicas = Math.max(0, replicas - 1))} aria-label="Fewer replicas" title="Fewer replicas"><Icon name="minus" size={13} /></button>
        <input id="k8s-scale-n" class="input mono" type="number" min="0" max="1000" disabled={busy} bind:value={replicas} onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) submit(); }} />
        <button class="btn" disabled={busy || replicas >= 1000} onclick={() => (replicas = Math.min(1000, replicas + 1))} aria-label="More replicas" title="More replicas"><Icon name="plus" size={13} /></button>
      </div>
      <div class="presets" role="group" aria-label="Quick replica presets">
        {#each PRESETS as p (p)}
          <button
            type="button"
            class="pill-toggle mono"
            class:on={replicas === p}
            aria-pressed={replicas === p}
            disabled={busy}
            onclick={() => (replicas = p)}
          >{p}</button>
        {/each}
      </div>
      {#if replicas === 0}<span class="hint danger">Scaling to 0 stops every pod. You’ll be asked to type the name to confirm.</span>{/if}
    </div>
  </div>
  {#snippet footer()}
    <button class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button class="btn primary" disabled={!valid || unchanged || busy} title={!valid ? 'Enter a whole number from 0 to 1000' : unchanged ? 'Already at this number of replicas' : undefined} onclick={submit}>{busy ? 'Scaling…' : 'Scale'}</button>
  {/snippet}
</Modal>

<style>
  .scale {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .target {
    font-size: var(--fs-m);
    color: var(--text-dim);
  }
  .stepper {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .stepper .input {
    width: 90px;
    text-align: center;
  }
  .presets {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
    margin-top: 6px;
  }
  .hint.danger {
    color: var(--danger);
  }
  .dim {
    color: var(--text-dim);
    font-weight: 400;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
