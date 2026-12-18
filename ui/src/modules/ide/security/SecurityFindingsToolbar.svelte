<script lang="ts">
  import { metadataKeys, conditionLabel, type MetadataFilters } from './savedViewFilters';
  import Icon from '../../../lib/components/Icon.svelte';
  import ReportCounts from './ReportCounts.svelte';
  import type { reviewState } from './securityReportActions';
  import type { SecurityCheck, SecuritySeverity, SecurityFinding, SecurityScanDetail } from '../../../lib/api/types';
  import { isReachCategory, type SecurityGroupBy, type SecurityRelevanceFilter } from './projectSecurity.svelte';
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
    metadata?: MetadataFilters;
    search: string;
    groupBy: SecurityGroupBy;
    showFilters: boolean;
    severity: string;
    hiddenSeverities: readonly SecuritySeverity[];
    hiddenBySeverity: number;
    onToggleHidden: (level: SecuritySeverity) => void;
    checkFilter: string;
    engineFilter: string;
    repoFilter: string;
    repoLabels?: ReadonlyMap<string, string>;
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
    hiddenCount?: number;
    onSelectMatching?: () => void;
    acting?: boolean;
    activeSecondaryFilters: number;
    summary: FindingsSummary;
    groupCount: number;
    findings: readonly SecurityFinding[];
    detail: SecurityScanDetail | null;
    reviews: ReturnType<typeof reviewState>;
    onReset: () => void;
    onToggleExpandAll?: () => void;
    onSelectAllVisible?: () => void;
    onClearSelection?: () => void;
    onBulkSuppress?: () => void;
  }

  let {
    metadata = $bindable(),
    search = $bindable(),
    groupBy = $bindable(),
    showFilters = $bindable(),
    severity = $bindable(),
    hiddenSeverities,
    hiddenBySeverity,
    onToggleHidden,
    checkFilter = $bindable(),
    engineFilter = $bindable(),
    repoFilter = $bindable(), repoLabels,
    relevanceFilter = $bindable(),
    reachFilter = $bindable(),
    showSuppressed = $bindable(),
    fixAvailableOnly = $bindable(false),
    hasCveOnly = $bindable(false),
    comparisonFilter = $bindable<SecurityComparisonFilter>('all'),
    hasExistingHistory = false,
    hasMultiGroups = false,
    allExpanded = false,
    selectedCount = 0, hiddenCount = 0, onSelectMatching,
    acting = false,
    activeSecondaryFilters,
    summary,
    groupCount,
    findings, detail, reviews,
    onReset,
    onToggleExpandAll,
    onSelectAllVisible,
    onClearSelection,
    onBulkSuppress,
  }: Props = $props();

  let filterButton: HTMLButtonElement;
  let searchInput: HTMLInputElement;
  interface ActiveChip {
    id: string;
    label: string;
    clear: () => void;
  }

  const hiddenSet = $derived(new Set(hiddenSeverities));
  const activeFilterChips = $derived.by((): ActiveChip[] => {
    const chips: ActiveChip[] = [];
    if (severity !== 'all') {
      chips.push({ id: 'severity', label: `Severity: ${severityLabel(severity as (typeof SEVERITY_ORDER)[number])}`, clear: () => { severity = 'all'; } });
    }
    for (const level of hiddenSeverities) {
      chips.push({ id: 'hidden-' + level, label: `Hidden ${severityLabel(level)}`, clear: () => onToggleHidden(level) });
    }
    if (checkFilter !== 'all') {
      chips.push({ id: 'check', label: `Category: ${checkLabel(checkFilter as SecurityCheck)}`, clear: () => { checkFilter = 'all'; } });
    }
    if (engineFilter !== 'all') {
      chips.push({ id: 'engine', label: `Scanner: ${engineLabel(engineFilter)}`, clear: () => { engineFilter = 'all'; } });
    }
    if (repoFilter !== 'all') {
      chips.push({ id: 'repo', label: `Repo: ${repoDisplayName(repoFilter, repoLabels)}`, clear: () => { repoFilter = 'all'; } });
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
      chips.push({ id: 'suppressed', label: 'Including reviewed', clear: () => { showSuppressed = false; } });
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
    for (const key of metadataKeys) {
      const value = metadata?.[key];
      if (!value) continue;
      chips.push({
        id: 'metadata-' + key, label: conditionLabel(key, value),
        clear: () => {
          const next = { ...metadata };
          delete next[key];
          metadata = Object.keys(next).length ? next : undefined;
        },
      });
    }
    return chips;
  });
  const visibleChips = $derived(showFilters
    ? activeFilterChips.filter(chip => chip.id.startsWith('metadata-')) : activeFilterChips);

  // Whichever control the user picked last wins. Keep independent filters.
  function chooseCategory(check: string) {
    checkFilter = check;
    if (!isReachCategory(check)) reachFilter = 'all';
  }
  function chooseReach(filter: ReachFilter) {
    reachFilter = filter;
    if (filter !== 'all' && !isReachCategory(checkFilter)) checkFilter = 'all';
  }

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
      class="category-tab"
      aria-pressed={checkFilter === 'all'}
      onclick={() => chooseCategory('all')}
    >
      All ({summary.total})
    </button>
    {#each summary.byCheck as item (item.check)}
      <button
        type="button"
        class="category-tab"
        aria-pressed={checkFilter === item.check}
        onclick={() => chooseCategory(checkFilter === item.check ? 'all' : item.check)}
      >
        {#if item.check === 'sast'}Source<span class="full-label">{' analysis'}</span>{:else}{item.label}{/if} ({item.count})
      </button>
    {/each}
  </div>
{/if}

<div class="sec-toolbar" class:open={showFilters} data-testid="security-filter-bar">
  <div class="sec-search-wrap">
    <Icon name="search" size={13} />
    <input
      type="search" bind:this={searchInput}
      dir="auto"
      class="sec-search-input"
      aria-label="Search findings"
      placeholder="Search findings" title="Search CVE, CWE, package, repository, file or symbol. Use id:CWE-79 or id:CVE-2025-12345 for exact IDs."
      bind:value={search}
    />
    {#if search}
      <button type="button" class="icon-btn" aria-label="Clear search" title="Clear search" onclick={() => { searchInput.focus(); search = ''; }}>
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
    bind:this={filterButton}
    aria-expanded={showFilters}
    onclick={() => { showFilters = !showFilters; }}
  >
    <Icon name="filter" size={13} />
    Filters{activeSecondaryFilters ? ` (${activeSecondaryFilters})` : ''}
  </button>
  {#if activeSecondaryFilters > 0 || search.trim()}
    <button type="button" class="btn small ghost" onclick={() => { filterButton.focus(); onReset(); }}>Reset</button>
  {/if}
</div>

{#if visibleChips.length > 0}
  <div class="sec-active-chips" role="group" aria-label="Active filters">
    {#each visibleChips as chip (chip.id)}
      <button
        type="button"
        class="chip sec-active-chip"
        aria-label={`Remove filter ${chip.label}`}
        title={`Remove filter: ${chip.label}`}
        onclick={() => { filterButton.focus(); chip.clear(); }}
      >
        <span dir="auto">{chip.label}</span>
        <Icon name="x" size={12} />
      </button>
    {/each}
  </div>
{/if}

{#if showFilters}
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
      <select bind:value={() => checkFilter, chooseCategory}>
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
            <option value={repo.path}>{repoDisplayName(repo.path, repoLabels)} ({repo.count})</option>
          {/each}
        </select>
      </label>
    {/if}
    <label class="sec-field">
      <span>Reachability</span>
      <select aria-label="Reachability" bind:value={() => reachFilter, chooseReach}>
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
      <span>Include reviewed findings</span>
    </label>
    <div class="sec-hide-severities" role="group" aria-label="Hide severities" aria-describedby="sec-visibility-note">
      <strong>Hide severities</strong>
      {#each SEVERITY_ORDER as level (level)}
        <label class="sec-check-inline">
          <input type="checkbox" aria-label={`Hide ${severityLabel(level)}`}
            checked={hiddenSet.has(level)} onchange={() => onToggleHidden(level)} />
          <span>{severityLabel(level)}</span>
        </label>
      {/each}
      <span class="sec-muted" id="sec-visibility-note">Saved for this project on this device. Reports and exports keep every severity.</span>
    </div>
  </div>
{/if}

<div class="sec-count-row">
  <ReportCounts {groupCount} {findings} {detail} {reviews}
    hidden={hiddenSeverities.length ? hiddenBySeverity : null} />
  {#if summary.hiddenByRelevanceCount > 0}
    <span class="sec-relevance-hint">
      <span class="sec-muted">
        {summary.actionableCount} actionable · {summary.hiddenByRelevanceCount} hidden
      </span>
      <button type="button" class="chip info" onclick={() => { relevanceFilter = 'all'; }}>
        Show all
      </button>
    </span>
  {:else if relevanceFilter !== 'actionable' && (summary.mitigatedCount + summary.lowConfidenceCount + summary.unreachableCount) > 0}
    <button type="button" class="chip" onclick={() => { relevanceFilter = 'actionable'; }}>
      Hide {summary.mitigatedCount + summary.lowConfidenceCount + summary.unreachableCount} non-actionable
    </button>
  {/if}
</div>

{#if selectedCount > 0 && onBulkSuppress}
  <div class="sec-bulk-bar" role="region" aria-label="Bulk finding actions">
    <span class="sec-bulk-count">
      {selectedCount} {selectedCount === 1 ? 'finding' : 'findings'} selected{hiddenCount ? ` · ${hiddenCount} outside displayed groups` : ''}
    </span>
    <div class="sec-bulk-actions">
      {#if onSelectAllVisible}
        <button type="button" class="btn small ghost" onclick={onSelectAllVisible} disabled={acting}>Select displayed groups</button>
      {/if}
      {#if onSelectMatching}
        <button type="button" class="btn small ghost" onclick={onSelectMatching} disabled={acting}>Select all matching</button>
      {/if}
      {#if onClearSelection}
        <button type="button" class="btn small ghost" onclick={onClearSelection} disabled={acting}>Clear selection</button>
      {/if}
      <button type="button" class="btn small" onclick={onBulkSuppress} disabled={acting}>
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
  .sec-active-chip span { overflow: hidden; text-overflow: ellipsis; }
  .sec-active-chip {
    max-inline-size: 100%;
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
  /* The adjacent Clear search button is also keyboard accessible. */
  .sec-search-input::-webkit-search-cancel-button { display: none; }
  .sec-search-input::placeholder { color: var(--text-dim); opacity: 1; }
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
  .sec-hide-severities {
    grid-column: 1 / -1;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-2) var(--sp-5);
    font-size: var(--fs-s);
  }
  .sec-hide-severities strong { font-weight: 600; }
  .sec-hide-severities span[id] { flex-basis: 100%; }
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
  .sec-category-pills { gap: var(--sp-5); border-block-end: 1px solid var(--border); }
  .sec-category-pills button {
    padding: var(--sp-4) var(--sp-2);
    background: transparent;
    border: 0;
    border-block-end: 2px solid transparent;
    font: inherit;
    font-size: var(--fs-m);
    cursor: pointer;
    color: var(--text-dim);
  }
  .sec-category-pills button:hover { color: var(--text); }
  .sec-category-pills button[aria-pressed=true] { color: var(--accent-text); border-color: var(--accent-solid); font-weight: 600; }
  .sec-inline-select { max-inline-size: 100%; min-inline-size: 0; }
  .sec-relevance-hint { min-inline-size: 0; }
  @container security (max-width: 560px) {
    .sec-search-wrap { flex-basis: 150px; }
    .sec-search-input { font-size: max(1rem, var(--fs-m)); min-block-size: 38px; }
    .sec-toolbar .sec-inline-select { order: 2; }
    .sec-toolbar:not(.open) .sec-inline-select { display: none; }
    .full-label { display: none; }
    .sec-category-pills { gap: var(--sp-1) var(--sp-3); }
    .sec-category-pills button { font-size: var(--fs-s); min-block-size: 40px; }
    .sec-count-row { gap: var(--sp-2); }
    .sec-relevance-hint { justify-content: space-between; flex: auto; }
    .sec-toolbar button, .sec-filter-drawer select { min-block-size: 38px; }
    .sec-check-inline { min-block-size: var(--hit-min); }
  }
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
