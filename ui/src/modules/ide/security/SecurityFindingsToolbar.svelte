<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import type { SecurityCheck } from '../../../lib/api/types';
  import type { SecurityGroupBy, SecurityRelevanceFilter } from './projectSecurity.svelte';
  import {
    CHECK_LABELS,
    engineLabel,
    SEVERITY_ORDER,
    severityLabel,
    type FindingsSummary,
  } from './securityViewModel';

  interface Props {
    search: string;
    groupBy: SecurityGroupBy;
    showFilters: boolean;
    severity: string;
    checkFilter: string;
    engineFilter: string;
    repoFilter: string;
    relevanceFilter: SecurityRelevanceFilter;
    showSuppressed: boolean;
    activeSecondaryFilters: number;
    summary: FindingsSummary;
    groupCount: number;
    findingCount: number;
    onReset: () => void;
  }

  let {
    search = $bindable(),
    groupBy = $bindable(),
    showFilters = $bindable(),
    severity = $bindable(),
    checkFilter = $bindable(),
    engineFilter = $bindable(),
    repoFilter = $bindable(),
    relevanceFilter = $bindable(),
    showSuppressed = $bindable(),
    activeSecondaryFilters,
    summary,
    groupCount,
    findingCount,
    onReset,
  }: Props = $props();

  const checkFilterOptions: [SecurityCheck, string][] = [
    ['vulnerability', CHECK_LABELS.vulnerability],
    ['sast', CHECK_LABELS.sast],
    ['secret', CHECK_LABELS.secret],
    ['misconfiguration', CHECK_LABELS.misconfiguration],
    ['license', CHECK_LABELS.license],
    ['dast', CHECK_LABELS.dast],
    ['edge', CHECK_LABELS.edge],
  ];

  const groupByOptions: [SecurityGroupBy, string][] = [
    ['issue', 'Issue / Rule'],
    ['cve', 'CVE'],
    ['cwe', 'CWE'],
    ['package', 'Package'],
    ['repo', 'Repository'],
    ['flat', 'None (flat list)'],
  ];
</script>

{#if summary.byCheck.length > 0}
  <div class="sec-category-pills" role="group" aria-label="Filter by check category" data-testid="security-category-pills">
    <button
      type="button"
      class="chip"
      aria-pressed={checkFilter === 'all'}
      onclick={() => { checkFilter = 'all'; }}
    >
      All ({summary.total})
    </button>
    {#each summary.byCheck as item (item.check)}
      <button
        type="button"
        class="chip"
        aria-pressed={checkFilter === item.check}
        onclick={() => { checkFilter = checkFilter === item.check ? 'all' : item.check; }}
      >
        {item.label} ({item.count})
      </button>
    {/each}
  </div>
{/if}

<div class="sec-toolbar" data-testid="security-filter-bar">
  <div class="sec-search-wrap">
    <Icon name="search" size={13} />
    <input
      type="search"
      dir="auto"
      class="sec-search-input"
      aria-label="Search findings"
      placeholder="Search CVE, CWE, package, repo, file…"
      bind:value={search}
    />
    {#if search}
      <button type="button" class="icon-btn" aria-label="Clear search" title="Clear search" onclick={() => { search = ''; }}>
        <Icon name="x" size={12} />
      </button>
    {/if}
  </div>
  <label class="sec-inline-select">
    <span>Group by</span>
    <select aria-label="Group findings by" bind:value={groupBy}>
      {#each groupByOptions as [value, label] (value)}
        <option {value}>{label}</option>
      {/each}
    </select>
  </label>
  <button
    type="button"
    class="btn small ghost"
    aria-expanded={showFilters}
    onclick={() => { showFilters = !showFilters; }}
  >
    <Icon name="filter" size={13} />
    Filters{activeSecondaryFilters ? ` (${activeSecondaryFilters})` : ''}
  </button>
  {#if activeSecondaryFilters > 0 || search.trim()}
    <button type="button" class="btn small ghost" onclick={onReset}>Reset</button>
  {/if}
</div>

{#if showFilters}
  <div class="sec-filter-drawer" data-testid="security-filter-drawer">
    <label class="sec-field">
      <span>Severity</span>
      <select bind:value={severity}>
        <option value="all">All severities</option>
        {#each SEVERITY_ORDER as level (level)}
          <option value={level}>{severityLabel(level)}</option>
        {/each}
      </select>
    </label>
    <label class="sec-field">
      <span>Category</span>
      <select bind:value={checkFilter}>
        <option value="all">All checks</option>
        {#each checkFilterOptions as [check, label] (check)}
          <option value={check}>{label}</option>
        {/each}
      </select>
    </label>
    <label class="sec-field">
      <span>Scanner</span>
      <select bind:value={engineFilter}>
        <option value="all">All scanners</option>
        {#each summary.uniqueEngines as engine (engine)}
          <option value={engine}>{engineLabel(engine)}</option>
        {/each}
      </select>
    </label>
    {#if summary.uniqueRepos.length > 1}
      <label class="sec-field">
        <span>Repository</span>
        <select bind:value={repoFilter}>
          <option value="all">All repos ({summary.uniqueRepos.length})</option>
          {#each summary.uniqueRepos as repo (repo.path)}
            <option value={repo.path}>{repo.name} ({repo.count})</option>
          {/each}
        </select>
      </label>
    {/if}
    <label class="sec-field">
      <span>Relevance</span>
      <select bind:value={relevanceFilter}>
        <option value="actionable">Actionable ({summary.actionableCount})</option>
        <option value="all">All ({summary.actionableCount + summary.mitigatedCount + summary.lowConfidenceCount + summary.unreachableCount})</option>
        <option value="runtime_mitigated">Runtime mitigated ({summary.mitigatedCount})</option>
        <option value="low_confidence">Low confidence ({summary.lowConfidenceCount})</option>
        {#if summary.unreachableCount > 0}
          <option value="unreachable">Unreachable ({summary.unreachableCount})</option>
        {/if}
      </select>
    </label>
    <label class="sec-check-inline">
      <input type="checkbox" bind:checked={showSuppressed} />
      <span>Show suppressed</span>
    </label>
  </div>
{/if}

<div class="sec-count-row">
  <span class="sec-muted">
    Showing {groupCount} {groupCount === 1 ? 'group' : 'groups'} ({findingCount} {findingCount === 1 ? 'finding' : 'findings'})
  </span>
  {#if summary.hiddenByRelevanceCount > 0}
    <span class="sec-relevance-hint">
      <span class="sec-muted">
        Showing {summary.actionableCount} actionable ({summary.hiddenByRelevanceCount} mitigated / low-confidence hidden)
      </span>
      <button type="button" class="chip info" onclick={() => { relevanceFilter = 'all'; }}>
        Show all
      </button>
    </span>
  {:else if relevanceFilter !== 'actionable' && (summary.mitigatedCount + summary.lowConfidenceCount + summary.unreachableCount) > 0}
    <button type="button" class="chip" onclick={() => { relevanceFilter = 'actionable'; }}>
      Hide {summary.mitigatedCount + summary.lowConfidenceCount + summary.unreachableCount} mitigated / low-confidence
    </button>
  {/if}
</div>

<style>
  .sec-category-pills,
  .sec-toolbar,
  .sec-count-row,
  .sec-relevance-hint {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  .sec-count-row {
    justify-content: space-between;
  }
  .sec-search-wrap {
    flex: 1 1 240px;
    min-inline-size: 0;
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    padding-inline: var(--sp-4);
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text-dim);
  }
  .sec-search-wrap:focus-within {
    border-color: var(--accent-line-strong);
  }
  .sec-search-input {
    flex: 1;
    min-inline-size: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    padding-block: var(--sp-3);
    font-size: var(--fs-s);
    outline: none;
  }
  .sec-inline-select {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-inline-select select,
  .sec-field select {
    min-inline-size: 0;
    color: var(--text);
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    padding: var(--sp-3) var(--sp-4);
    font-size: var(--fs-s);
  }
  .sec-field select {
    inline-size: 100%;
  }
  .sec-filter-drawer {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
    gap: var(--sp-4);
    align-items: end;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    padding: var(--sp-5);
  }
  .sec-field {
    display: grid;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-inline-size: 0;
  }
  .sec-check-inline {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    font-size: var(--fs-s);
    color: var(--text);
    padding-block: var(--sp-2);
  }
  .sec-muted {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
