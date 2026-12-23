<script lang="ts">
  // "All | Open 2" in the header of the connection list and of the workbench:
  // one click between the list and the work, the same control in both places.
  import { router } from '../router.svelte';
  import { workbenchOpenState } from '../stores/workbenchOpenState.svelte';

  let { active, count, drafts = 0, saved = 0 }: {
    active: 'all' | 'open';
    /** Open tabs: databases, terminals and Kafka clusters. */
    count: number;
    /** How many of them hold a query you have not run or saved. */
    drafts?: number;
    /** How many connections there are, for the tooltip. */
    saved?: number;
  } = $props();
  const withDrafts = $derived(drafts ? `, ${drafts} with drafts` : '');

  function showOpen(): void {
    if (active === 'open') return;
    const id = workbenchOpenState.focusedId();
    router.go(id ? `database/${id}` : 'database');
  }
</script>

<div class="segmented conn-switch" role="group" aria-label="Show connections">
  <button type="button" class:active={active === 'all'} aria-pressed={active === 'all'} aria-label="All connections" title={saved ? `All connections (${saved} saved)` : 'All connections'}
    onclick={() => { if (active !== 'all') router.go('connections'); }}>All</button>
  <button type="button" class:active={active === 'open'} aria-pressed={active === 'open'} data-testid="conn-open-tab" disabled={!count}
    aria-label={count ? `Open ${count}${withDrafts}` : 'Open'} title={count ? `${count} open${withDrafts}` : 'Nothing is open yet'} onclick={showOpen}>Open{#if count}{' '}<span class="count">{count}</span>{/if}</button>
</div>

<style>
  .conn-switch { flex: none; }
  .conn-switch button { white-space: nowrap; }
  .count { font-variant-numeric: tabular-nums; }
  @media (pointer: coarse), (max-width: 640px) { .conn-switch button { min-block-size: 44px; min-inline-size: 44px; } }
</style>
