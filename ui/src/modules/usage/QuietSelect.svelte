<script lang="ts">
  // A choice that reads as text with a chevron. It is a real select, so the
  // keyboard, a screen reader and a phone's own picker work as anywhere else.
  import type { Snippet } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';

  let { label, title, value, disabled = false, onchange, children }: {
    label: string; title?: string; value: string; disabled?: boolean;
    onchange: (select: HTMLSelectElement) => void;
    /** The options. */
    children: Snippet;
  } = $props();
</script>

<span class="quiet-select" class:disabled>
  <select aria-label={label} {title} {value} {disabled} onchange={(e) => onchange(e.currentTarget)}>{@render children()}</select>
  <Icon name="chevronDown" size={12} />
</span>

<style>
  .quiet-select {
    position: relative;
    display: inline-flex;
    align-items: center;
    min-inline-size: 0;
    border-radius: var(--radius-s);
    color: var(--text-dim);
  }
  .quiet-select:hover:not(.disabled) { background: var(--hover); color: var(--text); }
  .quiet-select.disabled { opacity: var(--disabled-opacity); }
  select {
    appearance: none;
    field-sizing: content;
    min-inline-size: 0;
    max-inline-size: 220px;
    block-size: 26px;
    padding-block: 0;
    padding-inline: var(--sp-3) 22px;
    border: 0;
    border-radius: inherit;
    background: transparent;
    color: inherit;
    font: inherit;
    font-size: var(--fs-s);
    text-overflow: ellipsis;
    cursor: pointer;
  }
  select:disabled { cursor: default; }
  select:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  /* The popup is drawn by the system in the option's own colours. */
  .quiet-select :global(option) { background: var(--surface); color: var(--text); }
  .quiet-select :global(svg) { position: absolute; inset-inline-end: 6px; pointer-events: none; }
  @media (pointer: coarse) {
    select { block-size: 44px; }
  }
</style>
