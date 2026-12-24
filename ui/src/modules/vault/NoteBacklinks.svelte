<script lang="ts">
  // The end of a note in the reading view: who links here, with the sentence
  // that does. A few to start with, the rest on request.
  import LoadState from '../../lib/components/LoadState.svelte';
  import { pluralNoun } from '../../lib/plural';
  import { backlinksRemaining, matchBacklinks, orderBacklinks } from './backlinkPaging';
  import { VAULT_INT_FMT } from './graphTruncation';
  import { linkPreview } from './previewStore.svelte';
  import { vault } from './vault.svelte';

  const FEW = 3;
  let filter = $state('');
  let all = $state(false);
  $effect(() => {
    void vault.notePath;
    filter = '';
    all = false;
  });

  const ordered = $derived(orderBacklinks(vault.backlinks, vault.note?.outgoing ?? []));
  const matching = $derived(matchBacklinks(ordered, filter));
  const rows = $derived(all || filter.trim() ? matching : matching.slice(0, FEW));
  const unloaded = $derived(backlinksRemaining(vault.backlinks.length, vault.backlinksTotal));
  // While filtering, the rows left out are the ones that don't match.
  const more = $derived(filter.trim() ? unloaded : backlinksRemaining(rows.length, vault.backlinksTotal));

  function showMore(): void {
    if (filter.trim() || all || vault.backlinks.length <= FEW) void vault.loadMoreBacklinks();
    all = true;
  }
  function open(path: string, e: MouseEvent): void {
    linkPreview.hide();
    void vault.open(path, { newTab: Boolean(e.metaKey || e.ctrlKey) });
  }
</script>

{#if vault.backlinksError || vault.backlinks.length > 0}
  <section class="end-links" aria-label="Linked from" data-testid="vault-note-backlinks">
    <div class="head">
      <h3 class="from-count">Linked from {VAULT_INT_FMT.format(vault.backlinksTotal)} {pluralNoun(vault.backlinksTotal, 'note')}</h3>
      {#if vault.backlinksTotal > FEW}<input type="search" dir="auto" class="input link-filter" bind:value={filter} placeholder="Filter" aria-label="Filter the notes that link here" />{/if}
    </div>
    <LoadState what="backlinks" variant="compact" error={vault.backlinksError || null} empty={vault.backlinks.length === 0} onretry={() => void vault.reloadBacklinks()}>
      {#each rows as b (b.path + b.kind)}
        <div class="from">
          <button type="button" class="from-title" title={`${b.path} (⌘-click for new tab)`} onclick={(e) => open(b.path, e)}
            onmouseenter={(e) => linkPreview.show(e.currentTarget, b.path)} onmouseleave={() => linkPreview.hide()}
            onfocus={(e) => linkPreview.show(e.currentTarget, b.path)} onblur={() => linkPreview.hide()}><span dir="auto">{b.title}</span></button>
          {#if b.context}<div class="context" dir="auto">{b.context}</div>{/if}
        </div>
      {/each}
      {#if filter.trim() && rows.length === 0}
        <p class="none">{unloaded ? `No matches in the ${VAULT_INT_FMT.format(vault.backlinks.length)} notes loaded so far.` : 'No matching notes.'}</p>
      {/if}
      {#if more > 0}
        <button type="button" class="show-more" disabled={vault.loadingMoreBacklinks} onclick={showMore}>{vault.loadingMoreBacklinks ? 'Loading more…' : filter.trim() ? `Load ${VAULT_INT_FMT.format(more)} more` : `Show ${VAULT_INT_FMT.format(more)} more`}</button>
      {/if}
    </LoadState>
  </section>
{/if}

<style>
  .end-links { margin-block-start: 40px; padding-block-start: var(--sp-6); border-block-start: 1px solid var(--separator); font-size: var(--fs-m); line-height: 1.5; }
  .head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-5); min-block-size: 26px; }
  .head .from-count { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  .link-filter { inline-size: 160px; max-inline-size: 50%; block-size: 26px; padding-block: 0; font-size: var(--fs-s); }
  .from { padding-block: var(--sp-4); border-block-end: 1px solid var(--separator); }
  .from-title { padding: 0; border: 0; background: none; color: var(--accent-text); font: inherit; font-weight: 600; text-align: start; cursor: pointer; overflow-wrap: anywhere; }
  .from-title:hover { text-decoration: underline; }
  .context { font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; display: -webkit-box; -webkit-line-clamp: 3; line-clamp: 3; -webkit-box-orient: vertical; overflow: hidden; }
  .none { margin: var(--sp-4) 0; font-size: var(--fs-s); color: var(--text-dim); }
  .show-more { margin-block-start: 10px; padding: 0; border: 0; background: none; color: var(--accent-text); font: inherit; cursor: pointer; }
  .show-more:hover:not(:disabled) { text-decoration: underline; }
  @media (pointer: coarse), (max-width: 640px) {
    .link-filter { block-size: var(--hit-min); }
    .from-title, .show-more { min-block-size: var(--hit-min); }
  }
</style>
