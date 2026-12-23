<script lang="ts">
  // One group of the connection list: "Open now 2", "Pinned 2", "Platform 3".
  // The name folds the group. Its arrow and the section's ⋯ appear on hover, focus
  // and touch. A right-click or long press on the heading opens the same menu.
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  import Icon from '../../lib/components/Icon.svelte';
  import { rowMenu } from '../../lib/rowMenu';

  let { label, count, folded = false, onfold, onmenu, menuLabel, drag, drop = false, children }: {
    label: string;
    count: number;
    folded?: boolean;
    onfold: () => void;
    /** The section's actions; none for Open now, Pinned and Ungrouped. */
    onmenu?: (e: MouseEvent) => void;
    menuLabel?: string;
    /** Dragging the heading, and dropping on it (directoryDrag.svelte.ts). */
    drag?: HTMLAttributes<HTMLDivElement>;
    /** What is being dragged can be dropped here. */
    drop?: boolean;
    children: Snippet;
  } = $props();
</script>

<section class="group" aria-label={label}>
  <div class="head reveal-host" class:drop role="presentation" {...drag} oncontextmenu={onmenu} use:rowMenu>
    <h2>
      {#if count}
        <button type="button" class="fold" aria-expanded={!folded} title={folded ? 'Expand' : 'Collapse'} aria-label="{folded ? 'Expand' : 'Collapse'} {label} ({count})" onclick={onfold}>
          <span class="ellipsis" dir="auto">{label}</span>
          <span class="count">{count}</span>
          <!-- A folded group keeps its arrow in view: it is the only sign of the hidden rows. -->
          <span class="tool" class:reveal-on-hover={!folded}><Icon name={folded ? 'chevronRight' : 'chevronDown'} size={14} /></span>
        </button>
      {:else}
        <span class="ellipsis" dir="auto">{label}</span>
      {/if}
    </h2>
    {#if onmenu}
      <span class="tool reveal-on-hover">
        <button type="button" class="icon-btn" aria-label={menuLabel} title="Section actions" onclick={onmenu}><Icon name="more" size={14} /></button>
      </span>
    {/if}
  </div>
  {@render children()}
</section>

<style>
  .group { margin-block-start: 14px; }
  .group:first-child { margin-block-start: 0; }
  .head { display: flex; align-items: center; gap: var(--sp-2); min-block-size: 28px; min-inline-size: 0; }
  .drop { background: var(--accent-soft); border-radius: var(--radius-s); }
  h2 { display: flex; margin: 0; min-inline-size: 0; font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .fold {
    display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; min-block-size: 28px;
    border: 0; padding: 0; background: transparent; color: inherit; font: inherit; text-align: start; cursor: pointer;
  }
  .count { flex: none; color: var(--text-dim); font-size: var(--fs-m); font-weight: 400; font-variant-numeric: tabular-nums; }
  .tool { display: inline-flex; flex: none; }
  @media (max-width: 1024px), (pointer: coarse) {
    .head, .fold { min-block-size: 44px; }
    .head :global(.icon-btn) { min-inline-size: 44px; min-block-size: 44px; }
  }
</style>
