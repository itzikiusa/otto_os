<script lang="ts">
  // Find in a native page. A row above the page, not over it: the page is a
  // native view and would cover anything laid on top.
  import { onMount } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';

  let { search, onclose }: { search: (text: string, backwards: boolean) => Promise<boolean>; onclose: () => void } = $props();
  let input: HTMLInputElement;
  let text = $state('');
  let missed = $state(false);
  let wait: ReturnType<typeof setTimeout> | null = null;
  let asked = 0;

  export function focus(): void { input.focus(); input.select(); }
  export function step(backwards: boolean): void { void run(backwards); }
  onMount(() => { focus(); return () => { if (wait) clearTimeout(wait); }; });

  async function run(backwards = false): Promise<void> {
    if (wait) clearTimeout(wait);
    wait = null;
    const mine = ++asked, words = text;
    const found = await search(words, backwards);
    if (mine === asked) missed = !!words && !found;
  }
  function typed(): void {
    if (wait) clearTimeout(wait);
    wait = setTimeout(() => void run(), 150);
  }
  function key(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') { e.preventDefault(); void run(e.shiftKey); }
    else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onclose(); }
    else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'g') { e.preventDefault(); void run(e.shiftKey); }
  }
</script>

<div class="find" role="search" aria-label="Find in page">
  <input class="input" type="text" dir="auto" placeholder="Find in page" aria-label="Find in page" spellcheck="false" autocapitalize="off"
    bind:this={input} bind:value={text} oninput={typed} onkeydown={key} aria-invalid={missed} />
  <span class="count" role="status">{missed ? 'Not found' : ''}</span>
  <button type="button" class="icon-btn" disabled={!text} aria-label="Previous match" title="Previous match (⇧⌘G)" onclick={() => void run(true)}><Icon name="chevronUp" size={14} /></button>
  <button type="button" class="icon-btn" disabled={!text} aria-label="Next match" title="Next match (⌘G)" onclick={() => void run()}><Icon name="chevronDown" size={14} /></button>
  <button type="button" class="icon-btn" aria-label="Close find" title="Close find (Esc)" onclick={onclose}><Icon name="x" size={14} /></button>
</div>

<style>
  .find { flex: none; display: flex; align-items: center; justify-content: flex-end; gap: var(--sp-2); padding: var(--sp-2) var(--sp-5); border-block-end: 1px solid var(--separator); background: var(--surface); }
  .find > :global(.input) { flex: 0 1 280px; min-inline-size: 0; }
  .count { min-inline-size: 8ch; font-size: var(--fs-s); color: var(--text-dim); }
</style>
