<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import type { SecurityCheck, SecuritySeverity } from '../../../lib/api/types';
  import type { SecurityGroupBy, SecurityRelevanceFilter } from './projectSecurity.svelte';
  import {
    CHECK_LABELS,
    checkLabel,
    engineLabel,
    repoDisplayName,
    SEVERITY_ORDER,
    severityLabel,
    reachLabels, type ReachFilter,
    type FindingsSummary,
    type SecurityComparisonFilter,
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
    reachFilter: ReachFilter;
    showSuppressed: boolean;
    fixAvailableOnly?: boolean;
    hasCveOnly?: boolean;
    comparisonFilter?: SecurityComparisonFilter;
    hasExistingHistory?: boolean;
    hasMultiGroups?: boolean;
    allExpanded?: boolean;
    selectedCount?: number;
    acting?: boolean;
    activeSecondaryFilters: number;
    summary: FindingsSummary;
    groupCount: number;
    findingCount: number;
    onReset: () => void;
    onToggleExpandAll?: () => void;
    onToggleSeverity?: (level: SecuritySeverity) => void;
    onSelectAllVisible?: () => void;
    onClearSelection?: () => void;
    onBulkSuppress?: () => void;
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
    reachFilter = $bindable(),
    showSuppressed = $bindable(),
    fixAvailableOnly = $bindable(false),
    hasCveOnly = $bindable(false),
    comparisonFilter = $bindable<SecurityComparisonFilter>('all'),
    hasExistingHistory = false,
    hasMultiGroups = false,
    allExpanded = false,
    selectedCount = 0,
    acting = false,
    activeSecondaryFilters,
    summary,
    groupCount,
    findingCount,
    onReset,
    onToggleExpandAll,
    onToggleSeverity,
    onSelectAllVisible,
    onClearSelection,
    onBulkSuppress,
  }: Props = $props();

  const severitySegments = $derived.by(() => {
    const total = summary.total;
    if (total <= 0) return [] as Array<{ level: SecuritySeverity; count: number; pct: number }>;
    return SEVERITY_ORDER
      .map((level) => ({ level, count: summary.bySeverity[level] ?? 0 }))
      .filter((item) => item.count > 0)
      .map((item) => ({ ...item, pct: (item.count / total) * 100 }));
  });

  interface ActiveChip {
    id: string;
    label: string;
    clear: () => void;
  }

  const activeFilterChips = $derived.by((): ActiveChip[] => {
    const chips: ActiveChip[] = [];
    if (severity !== 'all') {
      chips.push({ id: 'severity', label: `Severity: ${severityLabel(severity as (typeof SEVERITY_ORDER)[number])}`, clear: () => { severity = 'all'; } });
    }
    if (checkFilter !== 'all') {
      chips.push({ id: 'check', label: `Category: ${checkLabel(checkFilter as SecurityCheck)}`, clear: () => { checkFilter = 'all'; } });
    }
    if (engineFilter !== 'all') {
      chips.push({ id: 'engine', label: `Scanner: ${engineLabel(engineFilter)}`, clear: () => { engineFilter = 'all'; } });
    }
    if (repoFilter !== 'all') {
      chips.push({ id: 'repo', label: `Repo: ${repoDisplayName(repoFilter)}`, clear: () => { repoFilter = 'all'; } });
    }
    if (reachFilter !== 'all') {
      chips.push({ id: 'reach', label: reachLabels[reachFilter], clear: () => { reachFilter = 'all'; } });
    }
    if (relevanceFilter !== 'actionable') {
      const relLabel = relevanceFilter === 'all'
        ? 'All'
        : relevanceFilter === 'runtime_mitigated'
          ? 'Mitigated'
          : relevanceFilter === 'low_confidence'
            ? 'Low confidence'
            : 'Unreachable';
      chips.push({ id: 'relevance', label: `Relevance: ${relLabel}`, clear: () => { relevanceFilter = 'actionable'; } });
    }
    if (showSuppressed) {
      chips.push({ id: 'suppressed', label: 'Including suppressed', clear: () => { showSuppressed = false; } });
    }
    if (fixAvailableOnly) {
      chips.push({ id: 'fix', label: 'Fix available', clear: () => { fixAvailableOnly = false; } });
    }
    if (hasCveOnly) {
      chips.push({ id: 'cve', label: 'Has CVE', clear: () => { hasCveOnly = false; } });
    }
    if (comparisonFilter !== 'all') {
      chips.push({
        id: 'cmp',
        label: comparisonFilter === 'new' ? 'New only' : 'Persisted only',
        clear: () => { comparisonFilter = 'all'; },
      });
    }
    return chips;
  });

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

{#if severitySegments.length > 0 && onToggleSeverity}
  <div class="sec-sev-dist" aria-label="Severity distribution">
    {#each severitySegments as seg (seg.level)}
      <button
        type="button"
        class="sec-sev-seg sec-sev-{seg.level}"
        class:is-active={severity === seg.level}
        style:flex-grow={seg.count}
        aria-pressed={severity === seg.level}
        aria-label={`Filter by ${severityLabel(seg.level)}: ${seg.count} (${Math.round(seg.pct)}%)`}
        title={`${severityLabel(seg.level)}: ${seg.count} (${Math.round(seg.pct)}%)`}
        onclick={() => onToggleSeverity(seg.level)}
      ></button>
    {/each}
  </div>
{/if}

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

<div class="sec-quick-pills" role="group" aria-label="Quick filters">
  <button
    type="button"
    class="chip"
    aria-pressed={fixAvailableOnly}
    onclick={() => { fixAvailableOnly = !fixAvailableOnly; }}
  >
    Fix available
  </button>
  <button
    type="button"
    class="chip"
    aria-pressed={hasCveOnly}
    onclick={() => { hasCveOnly = !hasCveOnly; }}
  >
    Has CVE
  </button>
  {#if hasExistingHistory}
    <button
      type="button"
      class="chip"
      aria-pressed={comparisonFilter === 'new'}
      onclick={() => { comparisonFilter = comparisonFilter === 'new' ? 'all' : 'new'; }}
    >
      New
    </button>
    <button
      type="button"
      class="chip"
      aria-pressed={comparisonFilter === 'persisted'}
      onclick={() => { comparisonFilter = comparisonFilter === 'persisted' ? 'all' : 'persisted'; }}
    >
      Persisted
    </button>
  {/if}
  {#if hasMultiGroups && onToggleExpandAll}
    <button
      type="button"
      class="btn small ghost sec-expand-all"
      onclick={onToggleExpandAll}
    >
      <Icon name={allExpanded ? 'chevronUp' : 'chevronDown'} size={12} />
      {allExpanded ? 'Collapse all' : 'Expand all'}
    </button>
  {/if}
</div>

{#if !showFilters && activeFilterChips.length > 0}
  <div class="sec-active-chips" role="list" aria-label="Active filters">
    {#each activeFilterChips as chip (chip.id)}
      <button
        type="button"
        class="chip sec-active-chip"
        aria-label={`Remove filter ${chip.label}`}
        title={`Remove filter: ${chip.label}`}
        onclick={chip.clear}
      >
        <span>{chip.label}</span>
        <Icon name="x" size={12} />
      </button>
    {/each}
  </div>
{/if}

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
      <span>Reachability</span>
      <select aria-label="Reachability" bind:value={reachFilter}>
        {#each Object.entries(reachLabels) as [state, title] (state)}
          <option value={state}>{title}</option>
        {/each}
      </select>
    </label>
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

{#if selectedCount > 0 && onBulkSuppress}
  <div class="sec-bulk-bar" role="region" aria-label="Bulk finding actions">
    <span class="sec-bulk-count">
      {selectedCount} {selectedCount === 1 ? 'finding' : 'findings'} selected
    </span>
    <div class="sec-bulk-actions">
      {#if onSelectAllVisible}
        <button type="button" class="btn small ghost" onclick={onSelectAllVisible} disabled={acting}>Select all visible</button>
      {/if}
      {#if onClearSelection}
        <button type="button" class="btn small ghost" onclick={onClearSelection} disabled={acting}>Clear selection</button>
      {/if}
      <button type="button" class="btn small primary" onclick={onBulkSuppress} disabled={acting}>
        Suppress selected ({selectedCount})
      </button>
    </div>
  </div>
{/if}

<style>
  .sec-category-pills,
  .sec-quick-pills,
  .sec-active-chips,
  .sec-toolbar,
  .sec-count-row,
  .sec-relevance-hint {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  .sec-expand-all {
    margin-inline-start: auto;
  }
  .sec-active-chip {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent-text);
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
  .sec-sev-dist {
    display: flex;
    gap: 2px;
    block-size: 8px;
    border-radius: 999px;
    overflow: hidden;
    background: var(--surface-2);
  }
  .sec-sev-seg {
    border: 0;
    padding: 0;
    min-inline-size: 6px;
    cursor: pointer;
    opacity: 0.85;
    transition: opacity var(--dur-fast) ease-out;
  }
  .sec-sev-seg:hover,
  .sec-sev-seg.is-active {
    opacity: 1;
  }
  .sec-sev-critical { background: var(--danger); }
  .sec-sev-high { background: var(--warning); }
  .sec-sev-medium { background: var(--info); }
  .sec-sev-low { background: var(--accent-solid); }
  .sec-sev-unknown { background: var(--text-dim); }
  .sec-bulk-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
    padding: var(--sp-3) var(--sp-5);
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-m);
    background: var(--accent-soft);
  }
  .sec-bulk-count {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--accent-text);
  }
  .sec-bulk-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }
</style>
