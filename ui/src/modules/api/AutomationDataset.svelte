<script lang="ts">
  import type {Batch, DatasetFormat} from './automationBatch';
  import {maxDataset} from './automationBatch';
  import {onDestroy, tick} from 'svelte';

  let {text = $bindable(), format = $bindable(), batch, disabled, fileState = $bindable()}: {
    text: string; format: DatasetFormat; batch: Batch; disabled: boolean; fileState: string;
  } = $props();

  let field: HTMLTextAreaElement;
  let picker: HTMLInputElement;
  let filename = $state('');
  let reading = $state(false);
  let disposed = false;
  onDestroy(() => {disposed = true;});

  async function readFile(input: HTMLInputElement): Promise<void> {
    const file = input.files?.[0];
    if (!file) return;
    input.value = '';
    reading = true;
    filename = '';
    fileState = 'Reading dataset…';
    try {
      if (file.size > maxDataset) {fileState = 'Choose a file up to 1 MiB.'; return;}
      const data = await file.text();
      if (disposed) return;
      format = /\.csv$/i.test(file.name) ? 'csv' : 'json';
      text = data;
      filename = file.name;
      fileState = data.trim() ? '' : 'Empty file. Choose a dataset or clear the preview.';
    } catch { if (!disposed) fileState = 'Couldn’t read the file. Choose it again or paste its contents.'; }
    finally { reading = false; }
  }
  async function singleRun() {
    text = '';
    filename = '';
    fileState = '';
    await tick();
    field.focus();
  }
</script>

<details>
  <summary>Run once per data row (advanced)</summary>
  <p>Leave blank for a single run. Rows override the selected environment and stay in memory. Up to 1 MiB and 1,000 requests.</p>
  <div class="choices">
    <label>Format
      <select class="input" aria-label="Format" bind:value={format} disabled={disabled || reading}>
        <option value="json">JSON</option><option value="csv">CSV</option>
      </select>
    </label>
    <button class="btn small" disabled={disabled || reading} onclick={() => picker.click()}>Choose file…</button>
    <input bind:this={picker} hidden type="file" accept=".csv,.json" aria-label="Preview a CSV or JSON dataset" disabled={disabled || reading} onchange={e => void readFile(e.currentTarget)} />
    {#if filename}<span class="filename" dir="auto">{filename}</span>{/if}
  </div>
  <textarea dir="ltr" class="input mono" aria-label="Dataset rows" rows="4" bind:this={field} bind:value={text} oninput={() => {fileState = ''; filename = '';}}
    placeholder={format === 'json' ? '[{"customer_id":"cus_1"},{"customer_id":"cus_2"}]' : 'customer_id,city\n007,"Paris, France"'}
    disabled={disabled || reading}></textarea>
  {#if batch.dataset?.length === 0 || (fileState && !reading)}
    <button class="btn small" disabled={disabled || reading} onclick={singleRun}>Switch to a single run</button>
  {:else if batch.dataset?.length}
    {@const preview = JSON.stringify(batch.dataset.slice(0,3),null,2)}
    <p>Preview · {Math.min(batch.dataset.length, 3)} of {batch.dataset.length} rows{preview.length > 4096 ? ' · shortened' : ''}. Quoted values are text.</p>
    <pre class="mono" dir="ltr">{preview.slice(0,4096)}</pre>
  {/if}
</details>

<style>
  details { min-inline-size: 0; color: var(--text-dim); font-size: var(--fs-s); }
  summary { cursor: pointer; }
  .choices, label { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
  .filename { overflow-wrap: anywhere; }
  textarea { width: 100%; margin-block: 8px; }
  pre { background: var(--surface-2); padding: 8px; border-radius: var(--radius-s); color: var(--text); max-height: 168px; overflow: auto; }
</style>
