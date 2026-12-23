<script lang="ts">
  import type { PrState } from '../../lib/api/types';
  import { CLEARED_FILTERS, activeFilters, type PrListPrefs } from './pr-list-prefs';

  let { prefs, state, setPrefs, mine, counts, segmented = false }: {
    prefs: PrListPrefs;
    state: PrState | null;
    setPrefs: (p: Partial<PrListPrefs>) => void;
    /** Whose pull requests are yours is known. */
    mine: boolean;
    counts: { review: number; failing: number };
    /** One joined control (the table's toolbar row), not loose buttons. */
    segmented?: boolean;
  } = $props();

  // State typed in search wins over a stored queue. Preserve the choice so
  // clearing the search returns to the original list.
  const reviewLocked = $derived(!!state && state !== 'open');
  const scope = $derived(!reviewLocked && prefs.review ? 'open' : (state ?? prefs.state));
  const look = $derived(segmented ? undefined : 'btn small ghost');
  const otherFilters = $derived([
    prefs.author, prefs.draft === 'hide' && 'Hide drafts',
    prefs.ci === 'passing' && 'CI passing', prefs.ci === 'pending' && 'CI running',
  ].filter(Boolean).join(' · '));
</script>

<div class="pr-quick" class:segmented role="group" aria-label="Pull request filters">
  <button class={look} aria-pressed={!reviewLocked && activeFilters(prefs) === 0} disabled={reviewLocked}
    title={reviewLocked ? 'Change the state in your search to see open requests' : 'Every open pull request'}
    onclick={() => setPrefs(CLEARED_FILTERS)}>Open</button>
  <button class={look} aria-pressed={prefs.review && !reviewLocked} disabled={reviewLocked}
    title={reviewLocked ? 'Change the state in your search to see open requests' : 'Open pull requests waiting for your review'}
    onclick={() => setPrefs({ review: !prefs.review })}>To review{#if counts.review > 0 && !reviewLocked}<span class="num">{counts.review}</span>{/if}</button>
  {#if mine}
    <button class={look} aria-pressed={prefs.mine} title="Pull requests you opened"
      onclick={() => setPrefs({ mine: !prefs.mine })}>Mine</button>
  {/if}
  <button class={look} aria-pressed={prefs.ci === 'failing'} title="Pull requests with failing checks"
    onclick={() => setPrefs({ ci: prefs.ci === 'failing' ? null : 'failing' })}>Failing{#if counts.failing > 0}<span class="num">{counts.failing}</span>{/if}</button>
  <button class={look} aria-pressed={prefs.draft === 'only'}
    onclick={() => setPrefs({ draft: prefs.draft === 'only' ? 'any' : 'only' })}>Drafts</button>
</div>
{#if otherFilters || scope !== 'open'}
  <div class="scope">
    <span title={otherFilters}>{scope === 'all' ? 'All states' : scope}{otherFilters ? ` · ${otherFilters}` : ''}</span>
    {#if otherFilters || !state}
      <button class="btn small ghost" onclick={() => setPrefs(CLEARED_FILTERS)}>Reset filters</button>
    {/if}
  </div>
{/if}

<style>
  .pr-quick, .scope { display: flex; align-items: center; gap: 4px; min-width: 0; }
  .pr-quick { flex-wrap: wrap; }
  .pr-quick:not(.segmented) button { flex: auto; gap: 4px; color: var(--text-dim); }
  .num { font-variant-numeric: tabular-nums; }
  .segmented .num { margin-inline-start: 4px; }
  .segmented + .scope { margin-block-start: 0; }
  .pr-quick:not(.segmented) button[aria-pressed="true"] { background: var(--sel-fill); box-shadow: var(--sel-edge); color: var(--text); font-weight: 600; }
  .scope { color: var(--text-dim); font-size: var(--fs-s); margin-block-start: 4px; padding-inline-start: 8px; }
  .scope span { flex: 1; min-width: 0; white-space: nowrap; text-overflow: ellipsis; overflow: hidden; }
  .scope span::first-letter { text-transform: uppercase; }
  @media (pointer: coarse) {
    .pr-quick button, .scope button { min-block-size: 44px; }
  }
</style>
