<script lang="ts">
  // "Now": what waits on the person, most urgent kind first, each row answered
  // or opened from here; then the work updates and the folds (HomeRecent). An
  // empty group is not drawn: the headline above already says there is nothing.
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { isSlackPost } from '../../lib/slackMessage';
  import { rel } from '../../lib/stores/now.svelte';
  import { providerName } from '../../lib/uiCommands/frames';
  import { router } from '../../lib/router.svelte';
  import HomeRow from './HomeRow.svelte';
  import { needAction, needDetail, needTitle, needWhen } from './homeText';
  import { filterWork, today } from './today.svelte';

  let { checking }: { checking: boolean } = $props();

  // Most visits have no pending decisions. Load the decision sheet only
  // when an actionable approval is present. The row itself always opens.
  const decision = lazyComponent(() => import('./HomeDecision.svelte'));
  const recent = lazyComponent(() => import('./HomeRecent.svelte'));
  const ROWS = 5;
  let filterInput = $state<HTMLInputElement>();
  let filtering = $state(false);
  const total = $derived(today.needs.length + today.running.length);
  const showFilter = $derived(total > ROWS || today.workQuery.length > 0 || filtering);
  const hasQuery = $derived(today.workQuery.trim().length > 0);
  const needs = $derived(filterWork(today.needs, today.workQuery));
  const matching = $derived(needs.length + filterWork(today.running, today.workQuery).length);
  const expanded = $derived(!!today.expanded.needs);
  const empty = $derived(hasQuery ? today.needs.length > 0 : checking);

  function clearFilter() {
    filterInput?.focus();
    today.workQuery = '';
  }
</script>

<span class="sr-only" role="status">{hasQuery ? `${matching} of ${total} matching requests and work items` : ''}</span>
{#if showFilter}
  <div class="work-filter">
    <input type="search" class="input" dir="auto" aria-label="Filter Needs you and Working"
      placeholder="Filter by project, agent or task" bind:this={filterInput} bind:value={today.workQuery}
      onfocus={() => filtering = true} onblur={() => filtering = false} />
    {#if today.workQuery}
      <span dir="auto">{matching} of {total}</span>
      <button type="button" class="btn small" onclick={clearFilter}>Clear</button>
    {/if}
  </div>
{/if}
{#if needs.length || empty}
  <section data-card="needs" aria-label="Needs you">
    {#each needs.slice(0, expanded ? undefined : ROWS) as r (r.id)}
      {@const post = r.approval && isSlackPost(r.approval) ? r.approval : null}
      {@const thread = r.id.replace(/^thread:/, '')}
      {@const review = post ? () => router.go(`mcp/home/${encodeURIComponent(post.id)}`) : null}
      <HomeRow
        icon={r.icon}
        tone="warning"
        title={needTitle(r, today.tasks[thread])}
        detail={needDetail(r, providerName, today.asks[thread])}
        when={needWhen(r, rel)}
        testid="home-row-{r.id}"
        state="needs"
        onclick={review ?? r.open}
      >
        {#snippet actions()}
          {#if !r.approval}
            <button type="button" class="btn small" aria-label="{needAction(r)}: {r.title}" onclick={r.open}>{needAction(r)}</button>
          {:else if decision.component}
            <decision.component approval={r.approval} {review} />
          {:else if decision.error}
            <LoadState variant="compact" what="approval actions" error={decision.error} onretry={() => decision.retry()} />
          {:else}
            <button class="btn small" disabled>Loading actions…</button>
          {/if}
        {/snippet}
      </HomeRow>
    {:else}
      {#if hasQuery}<p class="none">No matching requests.</p>{:else}<LoadState what="what needs you" variant="compact" loading empty />{/if}
    {/each}
    {#if needs.length > ROWS}
      <button type="button" class="more" aria-expanded={expanded} onclick={() => (today.expanded.needs = !expanded)}>
        {expanded ? 'Show less' : `${needs.length - ROWS} more`}
      </button>
    {/if}
  </section>
{/if}
{#if recent.component}
  <recent.component />
{:else if recent.error}
  <LoadState what="recent work" variant="compact" error={recent.error} onretry={() => recent.retry()} />
{/if}

<style>
  .work-filter {
    display: flex;
    gap: var(--sp-3);
    align-items: center;
    flex-wrap: wrap;
    margin-block-end: var(--sp-3);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .work-filter input { flex: 1 1 180px; min-inline-size: 0; }
  .none { margin: 0; padding-block: var(--sp-5); font-size: var(--fs-m); color: var(--text-dim); }
  .more {
    padding: var(--sp-4) 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  @media (max-width: 640px), (pointer: coarse) {
    .work-filter input, .work-filter button, .more { min-block-size: 44px; }
  }
</style>
