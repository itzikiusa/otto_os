<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';

  let { filter = $bindable(), hiddenIncluded }: { filter: string; hiddenIncluded: number } = $props();
  let input: HTMLInputElement;

  function clear() {
    filter = '';
    input.focus();
  }

  function onkey(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === 'Escape' && filter) {
      e.preventDefault();
      e.stopPropagation();
      clear();
    } else if (e.key === 'Enter' || e.key === 'ArrowDown') {
      e.preventDefault();
      e.stopPropagation();
      const rows = input.closest('.wip-panel')?.querySelector('.wp-scroll');
      (rows?.querySelector<HTMLElement>('.wp-name') ?? rows?.querySelector<HTMLElement>('.wp-fold-name'))?.focus();
    }
  }
</script>

<div class="side-search wp-filter-box">
  <Icon name="search" size={13} />
  <input class="wp-filter" type="search" dir="ltr" placeholder="Filter files"
    aria-label="Filter changed files by path or kind (untracked, deleted…)" aria-keyshortcuts="/"
    bind:this={input} bind:value={filter} onkeydown={onkey} />
</div>
<div class="wp-hidden" role="status">
  {#if hiddenIncluded}
    <span>{plural(hiddenIncluded, 'included file')} hidden by this filter</span>
    <button class="btn ghost small" onclick={clear}>Show all</button>
  {/if}
</div>

<style>
  .wp-filter-box { flex: 1 1 110px; min-inline-size: 90px; max-inline-size: 300px; block-size: 30px; }
  .wp-hidden {
    order: 1;
    flex: 1 0 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding-inline-start: 8px;
    background: var(--warning-soft);
    color: var(--text);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .wp-hidden:empty { display: none; }
  .wp-hidden button { flex: none; }
  @media (pointer: coarse) {
    .wp-filter-box, .wp-hidden button { min-block-size: 44px; }
  }
</style>
