<script lang="ts">
  // The review's comments with their own hand-off, for a run whose findings are
  // not tracked (an older run, or the findings board couldn't be read). A
  // tracked run lists its findings once, on the board.
  import type { ReviewComment } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import LocalReviewComment from './LocalReviewComment.svelte';
  import { pickAll } from './reviewPanelHelpers';

  interface Props {
    comments: ReviewComment[];
    checked: Record<string, boolean>;
    /** The provider menu for the picked comments. */
    onsend: (e: MouseEvent) => void;
  }
  let { comments, checked = $bindable(), onsend }: Props = $props();
  const count = $derived(comments.filter((c) => checked[c.id]).length);
</script>

<div class="lrp-findings-header">
  <span class="lrp-findings-count">{plural(comments.length, 'finding')}</span>
  <div class="lrp-sel-btns">
    <button class="btn small ghost" onclick={() => (checked = pickAll(comments, true))} disabled={count === comments.length}>Select all</button>
    <button class="btn small ghost" onclick={() => (checked = pickAll(comments, false))} disabled={count === 0}>None</button>
  </div>
</div>

<div class="lrp-list">
  {#each comments as c (c.id)}
    <LocalReviewComment comment={c} picked={!!checked[c.id]} onpick={(on) => (checked = { ...checked, [c.id]: on })} />
  {/each}
</div>

<!-- Pinned to the bottom of the scrolling tab so the one "Send to agent"
     action stays in reach however long the list is. -->
<div class="lrp-handoff-bar">
  <span class="dim lrp-picked">{count} of {comments.length} selected</span>
  <button class="btn primary" disabled={count === 0} onclick={onsend}>
    Send to agent ({count}) <Icon name="chevronDown" size={14} />
  </button>
</div>

<style>
  .lrp-findings-header {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-block-end: 8px;
    flex-wrap: wrap;
  }
  .lrp-findings-count {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .lrp-sel-btns {
    display: flex;
    gap: 4px;
  }
  .lrp-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .lrp-handoff-bar {
    position: sticky;
    inset-block-end: 0;
    z-index: 2;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 0;
    margin-block-start: 8px;
    border-block-start: 1px solid var(--border);
    background: var(--bg);
  }
  .lrp-picked { font-size: var(--fs-s); }
  .dim { color: var(--text-dim); }
  @media (max-width: 1024px) {
    .lrp-handoff-bar { flex-wrap: wrap; }
    .lrp-sel-btns > button,
    .lrp-handoff-bar > button { min-block-size: var(--hit-min); }
  }
  @media (max-width: 640px) {
    .lrp-handoff-bar { gap: 8px; }
    .lrp-handoff-bar > button { flex: 1 1 auto; }
  }
</style>
