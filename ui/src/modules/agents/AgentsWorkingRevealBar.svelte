<script lang="ts">
  // Calm filter-override bar displayed in AgentsInbox while temporarily
  // revealing the exact sessions counted by the green Agents badge.
  import { announceShown } from '../../lib/announce.svelte';
  import { hasPausedFilter, type WorkingRevealState } from '../../lib/stores/sessionBuckets';
  import { pausedFilterDescription } from './workingRevealMenu';

  let {
    reveal,
    count,
    onrestore,
  }: {
    reveal: WorkingRevealState;
    count: number;
    onrestore: (opts?: { navigateBack?: boolean }) => void;
  } = $props();

  const hint = $derived(pausedFilterDescription(reveal));
  const summary = $derived(`Showing ${count} working${hint ? ' · Filter paused' : ''}`);
</script>

<div class="ai-working-reveal" data-testid="agents-working-reveal-bar">
  <span class="ai-working-label" title={hint ? `Paused filter: ${hint}` : 'Showing working sessions counted by the Agents badge'}>
    <span class="ai-working-dot" aria-hidden="true"></span>
    <span class="ellipsis" use:announceShown={summary} data-testid="agents-match-count">{summary}</span>
  </span>
  <span class="ai-working-actions">
    {#if reveal.returnRoute}
      <button type="button" class="btn small ghost" data-testid="agents-working-return" onclick={() => onrestore({ navigateBack: true })}>Return</button>
    {/if}
    <button type="button" class="btn small ghost" data-testid="agents-working-restore" onclick={() => onrestore()}>
      {hasPausedFilter(reveal) ? 'Restore filter' : 'Show all'}
    </button>
  </span>
</div>

<style>
  .ai-working-reveal {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
    padding: var(--sp-2) var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--accent-soft);
    border: 1px solid var(--border);
    color: var(--text);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .ai-working-label {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .ai-working-dot {
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--status-working);
    flex: none;
  }
  .ai-working-actions {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    flex: none;
  }
</style>
