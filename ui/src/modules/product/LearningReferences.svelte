<script lang="ts">
  import { checkLearningRefs, type LearningRef } from './learningRefs';
  let { value = $bindable() }: { value: string } = $props();
  const checked = $derived(checkLearningRefs(value));
  let advanced = $state(false);
  $effect(() => { if (checked.error && !checked.rows.length) advanced = true; });
  function update(index: number, patch: Partial<LearningRef>): void {
    const rows = checked.rows.slice();
    rows[index] = { ...rows[index], ...patch };
    value = JSON.stringify(rows);
  }
</script>

<div class="refs-editor">
  {#each checked.rows as row, index}
    <div class="ref">
      <label>Type<input dir="ltr" class="input ref-field" value={row.type} oninput={e => update(index, {type:e.currentTarget.value})} /></label>
      <label>Reference<input class="input ref-field" dir="auto" value={row.ref} oninput={e => update(index, {ref:e.currentTarget.value})} /></label>
      <label>Label<input class="input ref-field" dir="auto" value={row.label ?? ''} oninput={e => update(index, {label:e.currentTarget.value})} /></label>
      <button type="button" class="btn small ghost" aria-label={`Remove reference ${index + 1}`} onclick={() => value = JSON.stringify(checked.rows.filter((_, i) => i !== index))}>Remove</button>
    </div>
  {/each}
  <button type="button" class="btn small" disabled={!!checked.error} onclick={() => update(checked.rows.length, {type:'url',ref:''})}>Add reference</button>
  <details bind:open={advanced}>
    <summary>Advanced references</summary>
    <textarea class="grow input ref-field" dir="ltr" style:--min-rows={5} aria-label="References JSON" bind:value placeholder="JSON array of references"></textarea>
  </details>
  <span class="validation" aria-live="polite">{checked.error}</span>
</div>

<style>
  .refs-editor { display: grid; gap: var(--sp-2); font-size: var(--fs-s); }
  .refs-editor > button { justify-self: start; }
  .ref { display: flex; align-items: end; flex-wrap: wrap; gap: var(--sp-2); }
  .ref label { flex: 1 1 130px; min-inline-size: 0; }
  .ref label:nth-child(2) { flex-grow: 3; }
  .ref-field { display: block; inline-size: 100%; margin-block-start: var(--sp-1); }
  summary { cursor: pointer; color: var(--text-dim); }
  .validation:empty { display: none; }
  .validation { color: var(--danger); }
</style>
