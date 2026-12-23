<script lang="ts">
  // One folded line below the list in Now (Recent, Snoozed, Action receipts):
  // its name and count, open in place. `end` stays on the line, folded or not.
  import type { Snippet } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';

  interface Props {
    title: string;
    open?: boolean;
    ontoggle?: (open: boolean) => void;
    /** `data-card` for specs. */
    card?: string;
    /** Extra class on the fold itself. */
    class?: string;
    end?: Snippet;
    children: Snippet;
  }
  let { title, open = false, ontoggle, card, class: klass = '', end, children }: Props = $props();
</script>

<div class="home-fold" class:with-end={!!end} data-card={card}>
  <details class={klass} {open} ontoggle={(e) => ontoggle?.(e.currentTarget.open)}>
    <summary><span class="hf-mark"><Icon name="chevronRight" size={12} /></span><span>{title}</span></summary>
    <div class="hf-body">{@render children()}</div>
  </details>
  {#if end}<div class="hf-end">{@render end()}</div>{/if}
</div>

<style>
  .home-fold { position: relative; border-block-end: 1px solid var(--border); }
  summary {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    min-block-size: 40px;
    list-style: none;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    cursor: pointer;
  }
  summary::-webkit-details-marker { display: none; }
  .with-end summary { margin-inline-end: 60%; }
  .hf-mark { display: flex; color: var(--text-dim); transition: transform var(--dur-fast) var(--ease-out); }
  details[open] > summary .hf-mark { transform: rotate(90deg); }
  /* The chevron itself is mirrored in RTL (Icon.svelte). */
  :global([dir='rtl']) details[open] > summary .hf-mark { transform: rotate(-90deg); }
  .hf-end {
    position: absolute;
    inset-block-start: 0;
    inset-inline-end: 0;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: var(--sp-3);
    max-inline-size: 60%;
    min-block-size: 40px;
  }
  .hf-body { padding-block-end: var(--sp-5); }
  .hf-body > :global(.home-row:last-child) { border-block-end: 0; }
  @media (max-width: 640px), (pointer: coarse) {
    summary, .hf-end { min-block-size: 44px; }
  }
  @media (prefers-reduced-motion: reduce) {
    .hf-mark { transition: none; }
  }
</style>
