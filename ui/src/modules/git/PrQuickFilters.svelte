<script lang="ts">
  import type { PrState } from '../../lib/api/types';
  import { CLEARED_FILTERS, type PrListPrefs } from './pr-list-prefs';

  let { prefs, state, setPrefs }: {
    prefs: PrListPrefs;
    state: PrState | null;
    setPrefs: (p: Partial<PrListPrefs>) => void;
  } = $props();

  // State typed in search wins over a stored queue. Preserve the choice so
  // clearing the search returns to the original list.
  const reviewLocked = $derived(!!state && state !== 'open');
  const scope = $derived(!reviewLocked && prefs.review ? 'open' : (state ?? prefs.state));
  const otherFilters = $derived([
    prefs.mine && 'Mine', prefs.author, prefs.draft === 'hide' && 'Hide drafts',
    prefs.ci === 'passing' && 'CI passing', prefs.ci === 'pending' && 'CI running',
  ].filter(Boolean).join(' · '));
</script>

<div class="pr-quick" role="group" aria-label="Pull request filters">
  <button class="btn small ghost" aria-pressed={prefs.review && !reviewLocked} disabled={reviewLocked}
    title={reviewLocked ? 'Change the state in your search to see open requests' : 'Open pull requests waiting for your review'}
    onclick={() => setPrefs({ review: !prefs.review })}>To review</button>
  <button class="btn small ghost" aria-pressed={prefs.ci === 'failing'} title="Pull requests with failing checks"
    onclick={() => setPrefs({ ci: prefs.ci === 'failing' ? null : 'failing' })}>Failing</button>
  <button class="btn small ghost" aria-pressed={prefs.draft === 'only'}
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
  .pr-quick button { flex: auto; color: var(--text-dim); }
  .pr-quick button[aria-pressed="true"] { background: var(--accent-soft); color: var(--accent-text); }
  .scope { color: var(--text-dim); font-size: var(--fs-s); margin-block-start: 4px; padding-inline-start: 8px; }
  .scope span { flex: 1; min-width: 0; white-space: nowrap; text-overflow: ellipsis; overflow: hidden; }
  .scope span::first-letter { text-transform: uppercase; }
  @media (pointer: coarse) {
    .pr-quick button, .scope button { min-block-size: 44px; }
  }
</style>
