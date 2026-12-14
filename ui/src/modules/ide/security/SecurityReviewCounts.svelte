<script lang="ts">
  import type { ReviewFilter } from './securityReportActions';

  let { counts, flagged, showSuppressed, reviewFilter = $bindable(), onToggle }: {
    counts: { pending: number; dismissed: number };
    flagged: number;
    showSuppressed: boolean;
    reviewFilter: ReviewFilter;
    onToggle: () => void;
  } = $props();
</script>

<div class="sec-reviewed">
  <span dir="auto">Loaded report · {counts.pending} in progress · {counts.dismissed} not relevant{#if flagged}
    {' '}({flagged} {flagged === 1 ? 'false positive' : 'false positives'}){/if}</span>
  <button type="button" class="btn small ghost" aria-pressed={showSuppressed} onclick={onToggle}>
    {showSuppressed ? 'Back to open findings' : 'Include reviewed findings'}
  </button>
  {#if showSuppressed}
    <label>Review status
      <select bind:value={reviewFilter}>
        <option value="all">All findings</option>
        <option value="in_progress">In progress</option>
        <option value="not_relevant">Not relevant</option>
        <option value="false_positive">False positives</option>
      </select>
    </label>
  {/if}
</div>

<style>
  .sec-reviewed, label { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); font-size: var(--fs-s); color: var(--text-dim); }
  label { gap: var(--sp-2); }
  select { max-inline-size: 100%; }
</style>
