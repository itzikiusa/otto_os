<script lang="ts">
  // Instructions tab inside the workflow editor's inspector pane.
  import { plural } from '../../../lib/plural';

  interface Props {
    instructions: string;
    savedInstructions: string;
    saving: boolean;
    onsave: () => void;
  }
  let { instructions = $bindable(), savedInstructions, saving, onsave }: Props = $props();

  let instrMode = $state<'edit' | 'preview'>('edit');
  let instrHtml = $state('');
  const instrWords = $derived(instructions.trim() ? instructions.trim().split(/\s+/).length : 0);

  $effect(() => {
    if (instrMode !== 'preview') return;
    const text = instructions;
    let alive = true;
    void import('../../../lib/md').then(({ renderMarkdownGfm }) => {
      if (alive) instrHtml = renderMarkdownGfm(text, { breaks: true });
    });
    return () => { alive = false; };
  });
</script>

<div class="ed-instr-head">
  <p class="node-hint">Every run and every step follows these · {plural(instrWords, 'word')}</p>
  <div class="ed-seg" role="group" aria-label="Instructions view">
    <button type="button" class="ed-seg-b" class:on={instrMode === 'edit'} aria-pressed={instrMode === 'edit'} onclick={() => (instrMode = 'edit')}>Edit</button>
    <button type="button" class="ed-seg-b" class:on={instrMode === 'preview'} aria-pressed={instrMode === 'preview'} onclick={() => (instrMode = 'preview')}>Preview</button>
  </div>
</div>
{#if instrMode === 'edit'}
  <textarea dir="auto" class="ed-instr" rows="14" aria-label="Instructions" bind:value={instructions}></textarea>
{:else}
  <div class="ed-md-prev" dir="auto">
    {#if instructions.trim()}{@html instrHtml}{:else}<span class="node-hint">No instructions yet.</span>{/if}
  </div>
{/if}
<button type="button" class="btn small" disabled={saving || instructions === savedInstructions} onclick={onsave}>
  {saving ? 'Saving…' : 'Save instructions'}
</button>

<style>
  .ed-instr-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); flex-wrap: wrap; }
  .ed-seg { display: inline-flex; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  .ed-seg-b { padding: 2px 8px; border: 0; background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-xs); cursor: pointer; }
  .ed-seg-b:hover { background: var(--hover); color: var(--text); }
  .ed-seg-b.on { background: var(--accent-soft); color: var(--accent-text); font-weight: 600; }
  .ed-instr { inline-size: 100%; font: inherit; font-size: var(--fs-m); padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); resize: vertical; }
  .ed-md-prev { min-block-size: 200px; max-block-size: 360px; overflow: auto; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); font-size: var(--fs-s); line-height: 1.5; }
  .ed-md-prev :global(p) { margin: 0 0 var(--sp-2); }
  .ed-md-prev :global(p:last-child) { margin-block-end: 0; }
  .node-hint { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
</style>
