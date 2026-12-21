<script lang="ts">
  import { plural } from '../../../lib/plural';
  import type { ReviewCoverage } from './coverage.svelte';

  let { coverage, failed = false }: { coverage: ReviewCoverage; failed?: boolean } = $props();

  const coverageSnap = $derived(coverage.coverageSnap);
  const contentClassification = $derived(coverage.contentClassification);
  const unseenText = $derived(contentClassification.unseen_text ?? []);
  const unseenTextLines = $derived(contentClassification.unseen_text_lines ?? 0);
  const resumingGaps = $derived(coverage.resumingGaps);
</script>

<!-- OT-15.02 / OT-15.18 / OT-15.19: Coverage & Scope Hygiene bar -->
{#if failed}
  {#if coverageSnap && (coverageSnap.failed_reviewer_indices.length > 0 || coverageSnap.omitted_file_ranges.length > 0 || contentClassification.skipped_binary.length > 0 || unseenText.length > 0)}
    <div class="rp-hygiene card" data-testid="rp-scope-hygiene">
      <span class="rp-hygiene-stat">
        <strong>Text reviewed:</strong> {plural(contentClassification.reviewed_text.length, 'file')} ({contentClassification.reviewed_text_lines} lines)
      </span>
      {#if unseenText.length > 0}
        <span class="chip warn" title={unseenText.map((u) => `${u.path}: ${u.reason}`).join('\n')}>
          {plural(unseenText.length, 'text file')} unseen ({unseenTextLines} lines)
        </span>
      {/if}
      {#if contentClassification.skipped_binary.length > 0}
        <span class="chip" title={contentClassification.skipped_binary.map((b) => b.path).join(', ')}>
          {plural(contentClassification.skipped_binary.length, 'binary file')} skipped
        </span>
      {/if}
      {#if coverageSnap.omitted_file_ranges.length > 0}
        <span class="chip warn">{plural(coverageSnap.omitted_file_ranges.length, 'omitted file')}</span>
      {/if}
      {#if coverageSnap.failed_reviewer_indices.length > 0}
        <span class="chip bad">{plural(coverageSnap.failed_reviewer_indices.length, 'failed reviewer')}</span>
      {/if}
      <span class="grow"></span>
      <button class="btn small" disabled={resumingGaps} onclick={() => void coverage.resumeCoverageGaps()}>
        {resumingGaps ? 'Resuming…' : 'Resume coverage gaps'}
      </button>
    </div>
  {/if}
{:else}
  {#if contentClassification.reviewed_text.length > 0 || unseenText.length > 0 || contentClassification.skipped_binary.length > 0 || (coverageSnap && (coverageSnap.omitted_file_ranges.length > 0 || coverageSnap.failed_reviewer_indices.length > 0))}
    <div class="rp-hygiene card" data-testid="rp-scope-hygiene">
      <span class="rp-hygiene-stat">
        <strong>Text reviewed:</strong> {plural(contentClassification.reviewed_text.length, 'file')} ({contentClassification.reviewed_text_lines} lines)
      </span>
      {#if unseenText.length > 0}
        <span class="chip warn" title={unseenText.map((u) => `${u.path}: ${u.reason}`).join('\n')}>
          {plural(unseenText.length, 'text file')} unseen ({unseenTextLines} lines)
        </span>
      {/if}
      {#if contentClassification.skipped_binary.length > 0}
        <span class="chip" title={contentClassification.skipped_binary.map((b) => `${b.path}: ${b.skip_reason}`).join('\n')}>
          {plural(contentClassification.skipped_binary.length, 'binary file')} skipped (not text-reviewed)
        </span>
      {/if}
      {#if coverage.cappedGeneratedCount > 0}
        <span class="chip">{plural(coverage.cappedGeneratedCount, 'generated file')} capped</span>
      {/if}
      <label class="rp-hygiene-cap">
        <span>Gen-file cap:</span>
        <input
          type="number"
          min="0"
          max="20"
          class="input rp-cap-num"
          aria-label="Max reviews per generated file"
          value={coverage.genCapPolicy.max_reviews_per_generated_file}
          onchange={(e) => void coverage.saveGenCapLimit(Number((e.currentTarget as HTMLInputElement).value))}
        />
      </label>
      {#if coverageSnap && (coverageSnap.omitted_file_ranges.length > 0 || coverageSnap.failed_reviewer_indices.length > 0)}
        {#if coverageSnap.omitted_file_ranges.length > 0}
          <span class="chip warn">{plural(coverageSnap.omitted_file_ranges.length, 'omitted file')}</span>
        {/if}
        {#if coverageSnap.failed_reviewer_indices.length > 0}
          <span class="chip bad">{plural(coverageSnap.failed_reviewer_indices.length, 'failed reviewer')}</span>
        {/if}
        <button class="btn small" disabled={resumingGaps} onclick={() => void coverage.resumeCoverageGaps()}>
          {resumingGaps ? 'Resuming…' : 'Resume gaps'}
        </button>
      {/if}
    </div>
  {/if}
{/if}

<style>
  .rp-hygiene {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    padding-block: 6px;
    padding-inline: 10px;
    margin-block: 8px;
    font-size: var(--fs-xs);
  }
  .rp-hygiene-stat {
    color: var(--text);
  }
  .rp-hygiene-cap {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--text-dim);
  }
  .rp-cap-num {
    inline-size: 52px;
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: 4px;
  }
  .grow {
    flex: 1;
  }
</style>
