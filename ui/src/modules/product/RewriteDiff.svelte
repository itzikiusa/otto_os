<script lang="ts">
  import { renderMarkdown } from '../../lib/md';
  import DiffView from '../../lib/components/DiffView.svelte';
  import type { ProductStoryVersion } from './types';

  let { sourceVersion, suggestedVersion, activeRewriteMd, diffView = $bindable() }: {
    sourceVersion: ProductStoryVersion | null;
    suggestedVersion: ProductStoryVersion;
    activeRewriteMd: string;
    diffView: 'split' | 'source' | 'suggested';
  } = $props();

  // Rendered markdown for the two panes.
  const renderedSource = $derived(
    sourceVersion?.body_md ? renderMarkdown(sourceVersion.body_md) : ''
  );
  const renderedSuggested = $derived(
    activeRewriteMd ? renderMarkdown(activeRewriteMd) : ''
  );
</script>

<!-- Diff view toggle -->
<div class="view-toggle-row">
  <span class="field-label">View</span>
  <div class="segmented" role="group" aria-label="Diff view">
    <button class:active={diffView === 'split'} aria-pressed={diffView === 'split'} onclick={() => (diffView = 'split')}>Word diff</button>
    <button class:active={diffView === 'source'} aria-pressed={diffView === 'source'} onclick={() => (diffView = 'source')}>Source only</button>
    <button class:active={diffView === 'suggested'} aria-pressed={diffView === 'suggested'} onclick={() => (diffView = 'suggested')}>Suggested only</button>
  </div>
</div>

<!-- Word-level diff using the shared DiffView component (T3) -->
{#if diffView === 'split'}
  <div class="diff-wrap rw-card">
    <div class="pane-header diff-pane-header">
      <span class="pane-label source-label">Source{sourceVersion ? ` v${sourceVersion.version_no}` : ''}</span>
      <span class="pane-label suggested-label">Suggested v{suggestedVersion.version_no}</span>
    </div>
    <DiffView
      before={sourceVersion?.body_md ?? ''}
      after={activeRewriteMd}
      mode="split"
      contextLines={4}
    />
  </div>
{:else if diffView === 'source'}
  <div class="single-pane rw-card">
    <div class="pane-header">
      <span class="pane-label source-label">Source</span>
      {#if sourceVersion}
        <span class="pane-meta">v{sourceVersion.version_no}</span>
      {/if}
    </div>
    <div class="md-body">
      {#if renderedSource}
        {@html renderedSource}
      {:else}
        <span class="muted">No source content.</span>
      {/if}
    </div>
  </div>
{:else}
  <div class="single-pane rw-card">
    <div class="pane-header">
      <span class="pane-label suggested-label">Suggested</span>
      <span class="pane-meta">v{suggestedVersion.version_no}</span>
    </div>
    <div class="md-body">
      {#if renderedSuggested}
        {@html renderedSuggested}
      {:else}
        <span class="muted">No suggested content.</span>
      {/if}
    </div>
  </div>
{/if}

<style>
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }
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
  /* ── View toggle row ─────────────────────────────────────────── */
  .view-toggle-row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  /* ── DiffView wrapper (split word-diff view, T3) ────────────── */
  .diff-wrap {
    padding: 0;
    overflow: hidden;
    min-height: 300px;
  }
  .diff-pane-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 8px 14px 6px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .pane-header {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px 6px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
  }
  .pane-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 2px 8px;
    border-radius: 999px;
  }
  .source-label {
    background: color-mix(in srgb, var(--text-dim) 15%, transparent);
    color: var(--text-dim);
  }
  /* Suggested is agent-written, not "selected": neutral, marked by its label. */
  .suggested-label {
    background: var(--surface-2);
    color: var(--text);
    border: 1px solid var(--border);
  }
  .pane-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  /* ── Single pane ─────────────────────────────────────────────── */
  .single-pane {
    display: flex;
    flex-direction: column;
    gap: 0;
    padding: 0;
    overflow: hidden;
  }
  .single-pane .pane-header {
    border-bottom: 1px solid var(--border);
    padding: 8px 14px 6px;
  }
  .single-pane .md-body {
    padding: 14px 16px;
  }
</style>
