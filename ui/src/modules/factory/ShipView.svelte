<script lang="ts">
  // Ship: before a pull request exists, a way into the Open pull request sheet
  // (preview → confirm, always — even hands-off never opens one by itself);
  // after, the PR's number, title and state linking out. Otto never merges.
  //
  // Merged or closed on the Git host: nobody tells Otto, so while this view is
  // showing it asks the host on open and every two minutes, until the pull
  // request is merged or closed. A failed read keeps the last known state.
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import { openExternal } from '../../lib/external';
  import { untrack } from 'svelte';
  import { gitApi } from '../../lib/api/git';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import type { FactoryItemDetail, FactoryPrRef } from '../../lib/api/types';
  import { prStateOnHost } from './factoryModel';
  import PrSheet from './PrSheet.svelte';

  let { item }: { item: FactoryItemDetail } = $props();
  let sheet = $state(false);
  const isPageActive = usePageActive();
  let onHost = $state.raw<{ url: string; state: FactoryPrRef['state'] } | null>(null);
  const prState = $derived(item.pr && onHost?.url === item.pr.url ? onHost.state : item.pr?.state);
  const following = $derived(item.pr && prState !== 'merged' && prState !== 'closed' ? item.pr.url : null);
  $effect(() => {
    if (!following) return;
    const poll = untrack(() => pagePollWhileVisible(() => readHost(), { ms: 120_000 }, isPageActive));
    return () => poll.stop();
  });
  async function readHost(): Promise<boolean> {
    const { pr, repo_id } = item;
    if (!pr) return true;
    const host = repo_id ? await gitApi.prs.get(repo_id, pr.number).catch(() => null) : null;
    if (!host) return false;
    onHost = { url: pr.url, state: prStateOnHost(pr, host) };
    return true;
  }
  const STATE = { open: 'Open', draft: 'Draft', merged: 'Merged', closed: 'Closed' } as const;
  const ready = $derived(item.stages.find((s) => s.stage === 'review')?.status === 'done' || item.gates.some((g) => g.status === 'open' && g.kind === 'open_pr'));
</script>

<div class="ship" data-testid="view-ship">
  {#if item.pr}
    <div class="pr-card">
      <StatusGlyph status={prState === 'merged' ? 'success' : prState === 'closed' ? 'idle' : 'running'} size={16} />
      <div class="pr-text">
        <button type="button" class="link" onclick={() => item.pr && void openExternal(item.pr.url)}>#{item.pr.number} {item.pr.title}</button>
        <span class="dim">{STATE[prState ?? item.pr.state]}</span>
      </div>
    </div>
  {:else}
    <p class="dim">{ready ? 'Review is done. Read what will be sent, then open the pull request.' : 'The pull request can be opened once review is done.'}</p>
    <div><button type="button" class="btn" data-testid="ship-open-sheet" onclick={() => (sheet = true)}>Review pull request…</button></div>
  {/if}
  <p class="dim">Otto does not merge. Merge it in your Git host or the Git page.</p>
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
