<script lang="ts">
  // One comment of a local review as its agents wrote it: severity, place and
  // text. With `onpick` it can be picked for the hand-off (LocalReviewComments).
  import type { ReviewComment } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import { sentenceCase } from '../../lib/labels';
  import type { BadgeTone } from '../../lib/status';

  interface Props {
    comment: ReviewComment;
    picked?: boolean;
    onpick?: (on: boolean) => void;
  }
  let { comment: c, picked = false, onpick }: Props = $props();
  const TONE: Record<string, BadgeTone> = { bug: 'bad', warn: 'warn', info: 'info' };
</script>

{#snippet head()}
  <Badge tone={TONE[c.severity] ?? 'neutral'} label={sentenceCase(c.severity)} />
  {#if c.path !== null}
    <span class="mono lrp-loc">{c.path}{c.line !== null ? `:${c.line}` : ''}</span>
  {/if}
{/snippet}

<div class="lrp-comment card" class:lrp-history-comment={!onpick}>
  {#if onpick}
    <input
      id="lrp-chk-{c.id}"
      type="checkbox"
      class="lrp-chk"
      aria-label={`Select ${c.severity} finding: ${c.body}`}
      checked={picked}
      onchange={(e) => onpick?.(e.currentTarget.checked)}
    />
  {/if}
  <div class="lrp-comment-body">
    {#if onpick}
      <label class="lrp-comment-head lrp-comment-head-toggle" for="lrp-chk-{c.id}">{@render head()}</label>
    {:else}
      <div class="lrp-comment-head">{@render head()}</div>
    {/if}
    <p class="lrp-comment-text">{c.body}</p>
  </div>
</div>

<style>
  /* Text stays selectable; the toggle lives on the checkbox and header label
     rather than locking the whole card. */
  .lrp-comment {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 10px 14px;
  }
  .lrp-comment:hover {
    background: var(--hover);
  }
  .lrp-history-comment {
    opacity: 0.85;
    user-select: text;
  }
  .lrp-chk {
    margin-block-start: 2px;
    flex-shrink: 0;
    cursor: pointer;
  }
  .lrp-comment-body {
    flex: 1;
    min-width: 0;
  }
  .lrp-comment-head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-block-end: 4px;
    flex-wrap: wrap;
  }
  .lrp-comment-head-toggle {
    cursor: pointer;
  }
  .lrp-comment-text {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.55;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .lrp-loc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    /* Findings must retain their complete file identity on touch as well as
       desktop. Wrap the path instead of hiding its filename behind ellipsis. */
    overflow-wrap: anywhere;
    white-space: normal;
    max-width: 100%;
    direction: ltr;
  }
  .mono { font-family: var(--font-mono); }
  @media (max-width: 640px) {
    .lrp-chk { inline-size: 18px; block-size: 18px; }
  }
</style>
