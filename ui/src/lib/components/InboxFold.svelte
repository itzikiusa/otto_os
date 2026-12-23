<script lang="ts">
  // One inbox section (patterns.md "Inbox rows, status words"): a calm
  // heading ("Pinned"), or a fold line — "Working 3 ›" / "History 12 ›" —
  // with the count and chevron at its end when `ontoggle` is given. The rows
  // (InboxRow) are the children; a page decides what a folded section still
  // shows (Threads keeps the focused row visible). `folder`: a parent level
  // (Agents' workspaces) — a twisty at the START that turns when open, in the
  // side trees' 16 px column, the name at the section-head weight, the count
  // quiet at the end, and the rows one tree level (16 px) in under a guide
  // line; ← / → fold and unfold it like a tree node.
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import { treeStep } from './side/listNav';

  interface Props {
    label: string;
    /** Section landmark name (defaults to `label`). */
    ariaLabel?: string;
    count?: number;
    expanded?: boolean;
    ontoggle?: () => void;
    /** On the fold button. */
    testid?: string;
    /** Keep the header in view while its rows scroll. */
    sticky?: boolean;
    /** Badge before the section label. */
    leading?: Snippet;
    /** Controls at the end of a calm heading (a section's ⋯). */
    actions?: Snippet;
    /** A parent level: start twisty, rows indented under a guide line. */
    folder?: boolean;
    /** A folder head that reads as a plain heading: quiet, its rows not indented. */
    flat?: boolean;
    children: Snippet;
  }

  let { label, ariaLabel, count, expanded = false, ontoggle, testid, sticky = false, leading, actions, folder = false, flat = false, children }: Props = $props();

  // A folder head is a tree node: → unfolds, ← folds (swapped in RTL).
  function treeKey(e: KeyboardEvent): void {
    if (!folder || !ontoggle || e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
    const step = treeStep(e.key, expanded, 1, getComputedStyle(e.currentTarget as HTMLElement).direction === 'rtl');
    if (step === 'expand' || step === 'collapse') {
      e.preventDefault();
      ontoggle();
    }
  }
</script>

<section class="if-group" class:sticky aria-label={ariaLabel ?? label}>
  {#if ontoggle}
    <button type="button" class="if-fold" class:folder class:flat aria-expanded={expanded} data-testid={testid} onclick={ontoggle} onkeydown={treeKey}>
      {#if folder}<span class="if-twisty" class:open={expanded}><Icon name="chevronRight" size={12} /></span>{/if}
      {@render leading?.()}
      <span class="if-name ellipsis" dir="auto">{label}</span>
      {#if count}<span class="if-count">{count}</span>{/if}
      {#if !folder}<Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />{/if}
    </button>
  {:else if actions || leading || (sticky && count)}
    <div class="if-head">
      <h2 class="if-label" class:with-leading={!!leading}>
        {@render leading?.()}
        <span class="ellipsis" dir="auto">{label}</span>
      </h2>
      {#if count}<span class="if-count">{count}</span>{/if}
      {@render actions?.()}
    </div>
  {:else}
    <h2 class="if-label">{label}</h2>
  {/if}
  {#if folder}
    <div class="if-children" class:flat class:open={expanded}>{@render children()}</div>
  {:else}
    {@render children()}
  {/if}
</section>

<style>
  /* Never shrinks below its rows: in a page's scrolling column a shrinkable
     group collapsed under the list after it (Pinned threads went 0 px tall).
     A host whose folds scroll inside sets min-height: 0 on them itself. */
  .if-group {
    display: flex;
    flex-direction: column;
  }
  /* On the pane's own plane (app.css --side-bg), so a head is no slab. */
  .sticky > :is(.if-fold, .if-head, .if-label) {
    position: sticky;
    inset-block-start: 0;
    z-index: var(--z-sticky);
    background: var(--side-bg, var(--bg-sidebar));
  }
  .sticky > .if-fold:hover {
    background: color-mix(in srgb, var(--side-bg, var(--bg-sidebar)), var(--text) 6%);
  }
  .if-name {
    min-inline-size: 0;
  }
  .if-label {
    margin: 0;
    padding: var(--sp-2) var(--sp-5);
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .if-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding-inline-end: var(--sp-3);
  }
  .if-head .if-label {
    flex: 1;
    min-width: 0;
  }
  .if-label.with-leading {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
  }
  .if-fold {
    display: flex;
    flex-shrink: 0;
    align-items: center;
    gap: var(--sp-3);
    block-size: 32px;
    padding-inline: var(--sp-5);
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .if-fold:hover {
    background: var(--hover);
    color: var(--text);
  }
  .if-fold :global(svg) {
    flex-shrink: 0;
  }
  .if-count {
    flex: none;
    margin-inline-start: auto;
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  /* Folder: the twisty sits in the side trees' column (4 px in, 16 px wide). */
  .if-fold.folder {
    gap: var(--sp-3);
    padding-inline: var(--sp-2) var(--sp-5);
    color: var(--text);
  }
  .if-fold.folder .if-name {
    font-weight: 600;
  }
  .if-fold.folder.flat { color: var(--text-dim); font-size: var(--fs-s); }
  .if-fold.folder.flat .if-name { font-weight: 500; }
  .if-twisty {
    display: grid;
    flex: none;
    place-items: center;
    inline-size: 16px;
    color: var(--text-dim);
  }
  .if-twisty:dir(rtl) {
    scale: -1 1;
  }
  .if-twisty.open {
    rotate: 90deg;
  }
  @media (prefers-reduced-motion: no-preference) {
    .if-twisty {
      transition: rotate var(--dur-fast) var(--ease-out);
    }
  }
  /* One tree level in (16 px), the guide line down the twisty's centre. */
  .if-children {
    position: relative;
    display: flex;
    flex-direction: column;
    padding-inline-start: 16px;
  }
  .if-children.flat { padding-inline-start: 0; }
  .if-children.open:not(.flat)::before {
    content: '';
    position: absolute;
    inset-block: 0;
    inset-inline-start: 11.5px;
    inline-size: 1px;
    background: var(--separator);
  }
  @media (max-width: 640px) {
    .sticky > .if-fold {
      min-block-size: 44px;
    }
  }
  @media (hover: none), (pointer: coarse) {
    .if-fold {
      block-size: 44px;
    }
  }
</style>
