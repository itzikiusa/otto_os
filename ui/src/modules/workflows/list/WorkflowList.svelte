<script lang="ts">
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import InboxFold from '../../../lib/components/InboxFold.svelte';
  import InboxRow from '../../../lib/components/InboxRow.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { focusAppContent } from '../../../lib/announce.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { nowMinute } from '../../../lib/stores/now.svelte';
  import type { Workflow } from '../../../lib/api/types';
  import { splitGoals, workflowRow } from './workflowRows';

  interface Props {
    workflows: readonly Workflow[];
    loading: boolean;
    error: string | null;
    onretry: () => void;
    onopen: (wf: Workflow) => void;
    onrun?: (wf: Workflow) => void;
    menu: (wf: Workflow) => MenuItem[];
    onnew?: () => void;
  }
  let { workflows, loading, error, onretry, onopen, onrun, menu, onnew }: Props = $props();

  const NAME_COLLATOR = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
  let query = $state('');
  let searchEl = $state<HTMLInputElement>();
  let sortMode = $state<'last-run' | 'name'>('last-run');
  let goalsOpen = $state(false);
  const now = $derived(nowMinute());
  const shown = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const filtered = q ? workflows.filter((w) => w.name.toLowerCase().includes(q) || (w.description ?? '').toLowerCase().includes(q)) : [...workflows];
    if (sortMode === 'name') {
      return [...filtered].sort((a, b) => NAME_COLLATOR.compare(a.name, b.name));
    }
    return [...filtered].sort((a, b) => {
      const ta = a.last_run?.ended_at ?? a.updated_at ?? '';
      const tb = b.last_run?.ended_at ?? b.updated_at ?? '';
      return (ta < tb ? 1 : ta > tb ? -1 : 0) || NAME_COLLATOR.compare(a.name, b.name);
    });
  });
  const split = $derived(splitGoals(shown));
  // Auto-expand Goals when a search query matches goals.
  const goalsExpanded = $derived(goalsOpen || (Boolean(query.trim()) && split.goals.length > 0));

  function clearFilter(): void {
    query = '';
    if (workflows.length > 4) searchEl?.focus({ preventScroll: true });
    else void focusAppContent();
  }

  function openMenu(e: MouseEvent, wf: Workflow): void {
    e.preventDefault();
    ctxMenu.show(e, menu(wf));
  }
</script>

{#snippet row(wf: Workflow)}
  {@const w = workflowRow(wf, now)}
  <div data-testid="wf-workflow-row" data-workflow-id={wf.id}>
    <InboxRow twoLine onPage title={wf.name} word={w.word} tone={w.tone} time={w.time} strong={w.tone === 'warning'} onclick={() => onopen(wf)} oncontextmenu={(e) => openMenu(e, wf)}>
      {#snippet line3()}<span class="ellipsis" dir="auto">{w.line3}</span>{/snippet}
      {#snippet actions()}
        {#if onrun}
          <button type="button" class="icon-btn" aria-label="Run {wf.name}" title="Run workflow" data-testid="wf-workflow-run" onclick={(e) => { e.stopPropagation(); onrun(wf); }}><Icon name="play" size={13} /></button>
        {/if}
        <button type="button" class="icon-btn" aria-label="Workflow actions" title="Workflow actions" onclick={(e) => { e.stopPropagation(); openMenu(e, wf); }}><Icon name="more" size={14} /></button>
      {/snippet}
    </InboxRow>
  </div>
{/snippet}

<div class="read-col wf-list">
  <LoadState what="workflows" variant="page" loading={loading && workflows.length === 0} {error} empty={workflows.length === 0} {onretry}>
    {#snippet emptyView()}
      <EmptyState variant="page" icon="workbench" title="No workflows yet" body="A workflow chains agent steps, checks and messages into one run." actionLabel={onnew ? 'New workflow' : undefined} onaction={onnew} headingLevel={2} />
    {/snippet}
    {#if workflows.length > 4 || query}
      <div class="wf-bar">
        <span class="search">
          <Icon name="search" size={13} />
          <input
            bind:this={searchEl}
            type="search"
            dir="auto"
            bind:value={query}
            placeholder="Filter workflows…"
            aria-label="Filter workflows"
            onkeydown={(e) => { if (e.key === 'Escape' && query) { e.preventDefault(); query = ''; } }}
          />
        </span>
        {#if query && (split.workflows.length || !query.trim())}
          <button type="button" class="btn small ghost" onclick={clearFilter}>Clear</button>
        {/if}
        <div class="segmented" role="group" aria-label="Sort workflows">
          <button type="button" class:active={sortMode === 'last-run'} aria-pressed={sortMode === 'last-run'} onclick={() => (sortMode = 'last-run')}>Last run</button>
          <button type="button" class:active={sortMode === 'name'} aria-pressed={sortMode === 'name'} onclick={() => (sortMode = 'name')}>Name A–Z</button>
        </div>
      </div>
    {/if}
    <InboxFold label="Workflows" count={split.workflows.length}>
      {#each split.workflows as wf (wf.id)}{@render row(wf)}{/each}
      {#if !split.workflows.length}
        <EmptyState variant="panel" icon={query.trim() ? 'search' : 'workbench'}
          title={query.trim() ? `No workflows match “${query.trim()}”` : 'Only goals so far'}
          actionLabel={query.trim() ? 'Clear filter' : undefined} actionKind="secondary" onaction={clearFilter} />
      {/if}
    </InboxFold>
    {#if split.goals.length}
      <InboxFold label="Goals" count={split.goals.length} expanded={goalsExpanded} ontoggle={() => (goalsOpen = !goalsOpen)} testid="wf-goals-fold">
        {#if goalsExpanded}{#each split.goals as wf (wf.id)}{@render row(wf)}{/each}{/if}
      </InboxFold>
    {/if}
  </LoadState>
</div>

<style>
  .wf-list { display: flex; flex-direction: column; gap: var(--sp-6); padding-block: var(--sp-6); }
  .wf-bar { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; }
  .search {
    flex: 1; min-inline-size: 180px; display: flex; align-items: center; gap: var(--sp-3); block-size: 32px;
    padding-inline: var(--sp-4); border: 1px solid var(--border-strong); border-radius: var(--radius-m); background: var(--surface); color: var(--text-dim);
  }
  .search:focus-within { border-color: var(--accent-line); box-shadow: 0 0 0 2px var(--accent-soft); }
  .search input { flex: 1; min-inline-size: 0; border: 0; background: transparent; color: var(--text); font: inherit; font-size: var(--fs-m); outline: none; }
  @media (max-width: 640px) {
    .wf-list { padding-inline: var(--sp-4); }
    .search { block-size: 40px; }
  }
</style>
