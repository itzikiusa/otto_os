<script lang="ts">
  // The explorer's filter over the loaded files. On the workbench it is put away: its icon in
  // the pane's header, ⌘F, or typing in the tree opens it, and it stays while it filters.
  // The field updates at once; the (whole-tree) filtering runs ~80 ms after typing stops.
  import { onMount, untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ide } from '../ideStore.svelte';

  interface Props {
    /** What opened the field and takes the focus with it: text typed in the tree, '' for the
     *  icon or ⌘F; null: it was simply here. */
    seed: string | null;
    matches: number;
    /** ↓ / Enter: on to the first row. */
    ondown: () => boolean;
    /** Esc on an empty field, or leaving it empty; absent where the field always shows.
     *  `keyboard`: give the focus back to the tree. */
    onclose?: (keyboard: boolean) => void;
  }
  const { seed, matches, ondown, onclose }: Props = $props();

  let draft = $state(ide.treeFilter);
  let timer: ReturnType<typeof setTimeout> | null = null;
  let inputEl = $state<HTMLInputElement>();

  function stopTimer(): void {
    if (timer) clearTimeout(timer);
    timer = null;
  }
  function type(value: string): void {
    draft = value;
    stopTimer();
    if (!value) ide.treeFilter = '';
    else timer = setTimeout(() => { timer = null; ide.treeFilter = value; }, 80);
  }
  function onkeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      const filled = Boolean(draft || ide.treeFilter);
      if (!filled && !onclose) return;
      e.preventDefault();
      if (filled) type('');
      else onclose?.(true);
    } else if ((e.key === 'ArrowDown' || e.key === 'Enter') && ondown()) e.preventDefault();
  }
  // Cleared or set elsewhere (Clear filter, a revealed file).
  $effect(() => {
    const ext = ide.treeFilter;
    untrack(() => {
      if (timer || ext === draft) return;
      draft = ext;
      if (!ext && document.activeElement !== inputEl) onclose?.(false);
    });
  });
  onMount(() => {
    if (seed !== null) {
      inputEl?.focus();
      if (seed) type(draft + seed);
    }
    return stopTimer;
  });
</script>

<div class="side-search">
  <Icon name="search" size={13} />
  <input bind:this={inputEl} type="search" dir="ltr" aria-label="Filter loaded files" placeholder="Filter loaded files…" value={draft} oninput={(e) => type(e.currentTarget.value)} {onkeydown} onblur={() => { if (!draft && !ide.treeFilter && document.hasFocus()) onclose?.(false); }} data-testid="ide-tree-filter" />
  {#if ide.treeFilter.trim()}<span class="matches" title="Matching loaded files">{matches}</span>{/if}
</div>

<style>
  .matches { flex: none; padding-inline: var(--sp-2); font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }
</style>
