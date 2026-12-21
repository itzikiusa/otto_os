<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import { applyConflictChoices, type ConflictChoice, type StoryMergeResult } from './publishConflict';

  let {
    mergePreview,
    conflictChoices = $bindable(),
    targetShort,
    publishing,
    publish,
    refresh,
  }: {
    mergePreview: StoryMergeResult;
    conflictChoices: Record<string, ConflictChoice>;
    targetShort: string;
    publishing: boolean;
    publish: (resolvedMarkdown: string) => Promise<void>;
    refresh: () => void;
  } = $props();

  const conflictResolution = $derived(applyConflictChoices(mergePreview, conflictChoices));
</script>

<section class="rw-card merge-card" aria-label="3-way merge conflict review">
  <div class="merge-head">
    <span class="vm-label">3-way merge preview</span>
    <Badge
      tone={mergePreview.has_conflicts ? 'bad' : 'info'}
      label={mergePreview.has_conflicts ? `${mergePreview.body_merge.conflicts.length} conflict(s) require review` : 'Disjoint remote edits merged'}
    />
  </div>
  <p class="rw-publish-text">{mergePreview.summary}</p>
  {#if mergePreview.body_merge.conflicts.length > 0}
    {#each mergePreview.body_merge.conflicts as hunk (hunk.id)}
      <div class="conflict-hunk">
        <div class="conflict-hunk-head">
          <span class="field-label">{hunk.section ?? `Paragraph ${hunk.start_block + 1}`}</span>
          <div class="conflict-choices" role="group" aria-label={`Resolve conflict ${hunk.id}`}>
            <button
              type="button"
              class="btn small"
              class:primary={conflictChoices[hunk.id] === 'local'}
              onclick={() => (conflictChoices = { ...conflictChoices, [hunk.id]: 'local' })}
            >Keep local</button>
            <button
              type="button"
              class="btn small"
              class:primary={conflictChoices[hunk.id] === 'remote'}
              onclick={() => (conflictChoices = { ...conflictChoices, [hunk.id]: 'remote' })}
            >Take remote</button>
            <button
              type="button"
              class="btn small"
              class:primary={conflictChoices[hunk.id] === 'both'}
              onclick={() => (conflictChoices = { ...conflictChoices, [hunk.id]: 'both' })}
            >Keep both</button>
          </div>
        </div>
        <div class="conflict-sides">
          <div class="conflict-side">
            <span class="field-label">Your local draft</span>
            <pre class="conflict-pre">{hunk.local}</pre>
          </div>
          <div class="conflict-side">
            <span class="field-label">Remote ({targetShort})</span>
            <pre class="conflict-pre">{hunk.remote}</pre>
          </div>
        </div>
      </div>
    {/each}
  {/if}
  {#if conflictResolution}
    <div class="resolved-preview">
      <span class="field-label">Resolved text preview</span>
      <pre class="conflict-pre">{conflictResolution.resolvedMd}</pre>
    </div>
    <div class="merge-actions">
      <button
        type="button"
        class="btn danger"
        disabled={!conflictResolution.allResolved || publishing}
        onclick={() => void publish(conflictResolution.resolvedMd)}
      >
        {conflictResolution.allResolved ? `Review & publish resolved text to ${targetShort}…` : `Resolve ${conflictResolution.unresolvedIds.length} remaining conflict(s)`}
      </button>
      <button
        type="button"
        class="btn"
        onclick={refresh}
      >
        Refresh from {targetShort}
      </button>
    </div>
  {/if}
</section>

<style>
  /* ── Card ────────────────────────────────────────────────────── */
  .rw-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 12px 14px;
    background: var(--surface);
  }

  .field-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .vm-label {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .rw-publish-text {
    flex: 1;
    min-width: 220px;
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  /* ── 3-way merge conflict review ─────────────────────────────── */
  .merge-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    border-color: var(--warning);
  }
  .merge-head,
  .conflict-hunk-head,
  .conflict-choices,
  .merge-actions {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .conflict-hunk {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .conflict-sides {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: var(--sp-3);
  }
  .conflict-side,
  .resolved-preview {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  .conflict-pre {
    margin: 0;
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    max-block-size: 180px;
    overflow: auto;
  }
</style>
