<script lang="ts">
  // The first row of the Agents and Threads lists, which have no header of
  // their own: the field (Clear, the page's own tools), then the filter button
  // and whatever the page puts after it (Threads: New thread).
  import type { Snippet } from 'svelte';
  import Icon from '../Icon.svelte';

  interface Props {
    value: string;
    oninput: (value: string) => void;
    onclear: () => void;
    onkeydown?: (e: KeyboardEvent) => void;
    placeholder: string;
    label: string;
    testid: string;
    input?: HTMLInputElement | null;
    /** Tools inside the field, at its end. */
    tools?: Snippet;
    /** After the filter button. */
    after?: Snippet;
    filter: {
      label: string;
      title: string;
      testid: string;
      /** The list is not in its default arrangement. */
      on: boolean;
      expanded?: boolean;
      onhover?: () => void;
      onclick: (e: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
    };
  }
  let { value, oninput, onclear, onkeydown, placeholder, label, testid, input = $bindable(null), tools, after, filter }: Props = $props();
</script>

<div class="ss">
  <div class="side-search">
    <Icon name="search" size={14} />
    <input
      bind:this={input}
      type="search"
      dir="auto"
      {value}
      oninput={(e) => oninput(e.currentTarget.value)}
      {onkeydown}
      {placeholder}
      aria-label={label}
      data-testid={testid}
    />
    {#if value}
      <button type="button" class="icon-btn" aria-label="Clear search" title="Clear search" onclick={onclear}><Icon name="x" size={12} /></button>
    {/if}
    {@render tools?.()}
  </div>
  <button type="button" class="icon-btn" class:on={filter.on} aria-haspopup="menu" aria-expanded={filter.expanded} aria-label={filter.label} title={filter.title} data-testid={filter.testid} onpointerenter={filter.onhover} onclick={filter.onclick}>
    <Icon name="filter" size={16} />
  </button>
  {@render after?.()}
</div>

<style>
  .ss { display: flex; align-items: center; gap: var(--sp-1); }
  /* Under the selection bar, which takes the pane's top edge. */
  :global(.side-pane-head + .side-pane-search) .ss { margin-block-start: var(--sp-3); }
  .ss > .side-search { flex: 1; min-inline-size: 0; }
  .ss :global(.icon-btn) { flex: none; }
  .ss :global(.icon-btn.on) { background: var(--sel-fill); color: var(--text); }
  @media (pointer: coarse) {
    .ss :global(.icon-btn) { inline-size: 44px; block-size: 44px; }
  }
</style>
