<script lang="ts">
  // Structured JSON / text inspector with Tree | Raw toggle and 1-click Copy.
  import Icon from '../../../lib/components/Icon.svelte';
  import JsonTree from '../../../lib/components/JsonTree.svelte';
  import { copyWithToast } from '../../../lib/clipboard';

  interface Props {
    value: unknown;
    label?: string;
  }
  let { value, label = 'Output' }: Props = $props();

  let mode = $state<'tree' | 'raw'>('tree');
  const isString = $derived(typeof value === 'string');
  const rawText = $derived(typeof value === 'string' ? value : JSON.stringify(value ?? null, null, 2));
</script>

<div class="data-wrap">
  <div class="data-bar">
    {#if !isString}
      <div class="seg" role="group" aria-label="{label} format">
        <button type="button" class="seg-btn" class:on={mode === 'tree'} aria-pressed={mode === 'tree'} onclick={() => (mode = 'tree')}>Tree</button>
        <button type="button" class="seg-btn" class:on={mode === 'raw'} aria-pressed={mode === 'raw'} onclick={() => (mode = 'raw')}>Raw</button>
      </div>
    {/if}
    <button type="button" class="btn small copy" onclick={() => void copyWithToast(rawText, label)}>
      <Icon name="copy" size={12} />Copy
    </button>
  </div>
  {#if isString || mode === 'raw'}
    <pre class="raw" dir="auto">{rawText}</pre>
  {:else}
    <div class="tree"><JsonTree {value} /></div>
  {/if}
</div>

<style>
  .data-wrap {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .data-bar {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
  }
  .seg {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .seg-btn {
    padding: 2px 8px;
    border: 0;
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .seg-btn:hover {
    background: var(--hover);
    color: var(--text);
  }
  .seg-btn.on {
    background: var(--accent-soft);
    color: var(--accent-text);
    font-weight: 600;
  }
  .copy {
    margin-inline-start: auto;
  }
  .raw {
    margin: 0;
    padding: var(--sp-5);
    max-block-size: 520px;
    overflow: auto;
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .tree {
    overflow: auto;
    font-size: var(--fs-s);
  }
</style>
