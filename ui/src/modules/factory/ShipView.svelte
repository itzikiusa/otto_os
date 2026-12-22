<script lang="ts">
  // Ship: before a pull request exists, a way into the Open pull request sheet
  // (preview → confirm, always — even hands-off never opens one by itself);
  // after, the PR's number, title and state linking out. Otto never merges.
  import { shortenHomePath } from '../../lib/homePath';
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import { openExternal } from '../../lib/external';
  import type { FactoryItemDetail } from '../../lib/api/types';
  import PrSheet from './PrSheet.svelte';

  let { item, canEdit }: { item: FactoryItemDetail; canEdit: boolean } = $props();
  let sheet = $state(false);
  const STATE = { open: 'Open', draft: 'Draft', merged: 'Merged', closed: 'Closed' } as const;
  /** The gate above this view opens the same sheet: one way in is enough. */
  const gated = $derived(item.gates.some((g) => g.status === 'open' && g.kind === 'open_pr'));
  const ready = $derived(item.stages.find((s) => s.stage === 'review')?.status === 'done' || gated);
</script>

<div class="ship" data-testid="view-ship">
  {#if item.folder}
    <p>There is no pull request: this folder is not in Git.</p>
    <p class="dim">Agents change the files in <code class="mono" dir="ltr">{shortenHomePath(item.folder)}</code> directly, so what they did is already there.</p>
  {:else if item.pr}
    <div class="pr-card">
      <StatusGlyph status={item.pr.state === 'merged' ? 'success' : item.pr.state === 'closed' ? 'idle' : 'running'} size={16} />
      <div class="pr-text">
        <button type="button" class="link" onclick={() => item.pr && void openExternal(item.pr.url)}>#{item.pr.number} {item.pr.title}</button>
        <span class="dim">{STATE[item.pr.state]}</span>
      </div>
    </div>
  {:else}
    {#if !gated || !canEdit}<p class="dim">{ready ? 'Review is done. Read what will be sent, then open the pull request.' : 'The pull request can be opened once review is done.'}</p>{/if}
    {#if canEdit && !gated}<div><button type="button" class="btn" data-testid="ship-open-sheet" onclick={() => (sheet = true)}>Review pull request…</button></div>{/if}
  {/if}
  {#if !item.folder}<p class="dim">Otto does not merge. Merge it in your Git host or the Git page.</p>{/if}
</div>
{#if sheet}<PrSheet {item} onclose={() => (sheet = false)} />{/if}

<style>
  .ship { display: flex; flex-direction: column; gap: var(--sp-5); font-size: var(--fs-m); max-inline-size: var(--read-col); }
  .ship p { margin: 0; }
  .dim { color: var(--text-dim); }
  .pr-card { display: flex; gap: var(--sp-4); align-items: flex-start; padding: var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); }
  .pr-text { display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; }
  .link { border: 0; background: none; padding: 0; color: var(--accent-text); font: inherit; font-weight: 500; text-align: start; cursor: pointer; }
  .link:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
</style>
