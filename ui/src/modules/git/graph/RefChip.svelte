<script lang="ts">
  // Ref pills share one treatment across the graph and commit detail. Icons
  // identify ref kinds and tracking shows the local branch's sync counts.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { RefChip } from '../ref-menus';

  interface Props {
    chip: RefChip;
    label: string;
    title: string;
    tracking?: { ahead: number; behind: number } | null;
  }
  let { chip, label, title, tracking = null }: Props = $props();
</script>

<span
  class="ref-chip kind-{chip.kind}"
  class:current-chip={chip.current}
  {title}
>
  {#if chip.current}<Icon name="check" size={12} />{/if}
  {#if chip.worktree && !chip.current}<Icon name="worktree" size={12} />{/if}
  {#if chip.kind === 'remote' || chip.onRemote}<Icon name="globe" size={12} />{/if}
  {#if chip.kind === 'tag'}<Icon name="tag" size={12} />{/if}
  {#if chip.kind === 'stash'}<Icon name="stash" size={12} />{/if}
  <span class="chip-label"><bdi dir="ltr">{label}</bdi></span>
  {#if tracking && (tracking.ahead > 0 || tracking.behind > 0)}
    <span class="chip-ab" title="{tracking.ahead} ahead · {tracking.behind} behind upstream">
      {#if tracking.ahead > 0}<span class="ab-ahead">↑{tracking.ahead}</span>{/if}
      {#if tracking.behind > 0}<span class="ab-behind">↓{tracking.behind}</span>{/if}
    </span>
  {/if}
</span>

<style>
  .ref-chip {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 2px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
    white-space: nowrap;
    max-width: 160px;
  }
  /* Detached HEAD — muted warning. */
  .ref-chip.kind-detached {
    background: color-mix(in srgb, var(--danger) 18%, transparent);
    color: var(--danger);
  }
  .ref-chip.kind-head,
  .ref-chip.current-chip {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  /* Stash decoration — dashed + muted so it reads as plumbing, not a branch. */
  .ref-chip.kind-stash {
    background: transparent;
    color: var(--text-dim);
    border: 1px dashed var(--text-dim);
  }
  .ref-chip > :global(svg) {
    flex-shrink: 0;
  }
  /* Only the LABEL ellipsizes, and never below a few letters: the whole chip
     used to ellipsize, so the icons ate a narrow column and HEAD read "d…". */
  .chip-label {
    direction: rtl; /* Keep the distinguishing suffix of long refs. */
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 3ch;
  }
  .chip-ab {
    display: inline-flex;
    flex-shrink: 0;
    gap: 2px;
    margin-inline-start: 2px;
    padding-inline-start: 2px;
    border-inline-start: 1px solid var(--separator);
    font-variant-numeric: tabular-nums;
  }
  .ab-ahead {
    color: var(--success);
  }
  .ab-behind {
    color: var(--danger);
  }
</style>
