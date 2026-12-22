<script lang="ts">
  // One question as it reads in the list (its edit and answer forms are the
  // tab's own).
  import { rel } from '../../lib/stores/now.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { questionCatLabel as catLabel, questionStatusLabel as statusLabel, questionStatusTone as statusTone } from './questionsHelpers';
  import type { ProductQuestion } from './types';

  let { q }: { q: ProductQuestion } = $props();

  function fmtDate(s: string): string {
    try { return rel(s); } catch { return s; }
  }
</script>

<div class="q-body">
  <div class="q-top">
    <span class="q-text">{q.text}</span>
    <div class="q-chips">
      <span class="chip">{catLabel(q.category)}</span>
      <StatusBadge tone={statusTone(q.status)} label={statusLabel(q.status)} />
    </div>
  </div>
  {#if q.rationale}
    <div class="q-rationale">{q.rationale}</div>
  {/if}
  {#if q.answer}
    <div class="q-answer">
      <span class="answer-label">Answer:</span>
      {q.answer}
    </div>
  {/if}
  {#if q.posted_ref}
    <div class="q-ref">Posted: <span class="mono">{q.posted_ref}</span></div>
  {/if}
  <div class="q-meta">{fmtDate(q.created_at)}</div>
</div>

<style>
  .q-body {
    /* Basis 240px: keep the text at a readable width and let `.q-actions` wrap
       below once the row can't hold text + all four buttons. */
    flex: 1 1 240px;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .q-top {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    flex-wrap: wrap;
  }
  .q-text {
    /* Basis 220px so the category/status chips drop BELOW the text on a narrow
       column (e.g. iPhone SE) instead of squeezing it to ~2 words per line. */
    flex: 1 1 220px;
    font-size: var(--fs-m);
    font-weight: 500;
    color: var(--text);
    line-height: 1.4;
    min-width: 0;
  }
  .q-chips {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }
  .q-rationale {
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
    font-style: italic;
  }
  .q-answer {
    font-size: var(--fs-s);
    color: var(--text);
    line-height: 1.45;
    padding: 6px 10px;
    background: var(--accent-faint);
    border-inline-start: 3px solid var(--accent);
    border-radius: 0 var(--radius-s) var(--radius-s) 0;
  }
  .answer-label {
    font-weight: 600;
    color: var(--accent-text);
    margin-inline-end: 4px;
  }
  .q-ref {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .q-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  @media (max-width: 640px) {
    .q-text {
      font-size: var(--fs-l);
    }
    .q-rationale,
    .q-answer {
      font-size: var(--fs-m);
    }
  }
</style>
