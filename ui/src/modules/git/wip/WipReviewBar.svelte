<script lang="ts">
  let { count, onnext, onready, oninclude }: {
    count: number;
    onnext: () => void;
    onready: () => void;
    oninclude?: () => void;
  } = $props();
</script>

<div class="review-bar" role="group" aria-label="Review changes">
  <span role="status" title="Files with changes still outside the commit">{count} remaining</span>
  {#if oninclude}<button class="btn small" onclick={oninclude}>Include file</button>{/if}
  {#if count > 0}<button class="btn small ghost" onclick={onnext} aria-label="Next unstaged file">Next</button>{/if}
  <button class="btn small ghost" onclick={onready} title="Open the commit message" aria-label="Finish review and edit commit message">Done</button>
</div>

<style>
  .review-bar {
    display: flex;
    align-items: center;
    flex: none;
    flex-wrap: wrap;
    gap: 4px;
    padding: 4px 8px;
    background: var(--surface-2);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
  }
  span { margin-inline-end: auto; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  button { padding-inline: 8px; }
  @media (pointer: coarse) {
    button { min-block-size: 44px; min-inline-size: 44px; }
  }
</style>
