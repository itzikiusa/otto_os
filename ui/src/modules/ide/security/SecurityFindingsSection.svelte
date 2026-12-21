<script lang="ts">
  import type { SvelteSet } from 'svelte/reactivity';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import type {
    SecurityFinding, SecurityScanDetail, SecurityScanSummary, SecuritySeverity,
  } from '../../../lib/api/types';
  import type { OpenReportFile } from './reportEditor';
  import type { SecurityGroupBy, SecurityRelevanceFilter } from './projectSecurity.svelte';
  import type {
    FindingsSummary, ReachFilter, ScannedScopeSummary, SecurityComparisonFilter,
    SecurityFilterState, SecurityFindingGroupModel,
  } from './securityViewModel';
  import type { ReviewFilter, reviewState } from './securityReportActions';
  import type { ReportReturn } from './reportReturn';
  import SecurityFindingGroup from './SecurityFindingGroup.svelte';
  import SecurityFindingsToolbar from './SecurityFindingsToolbar.svelte';
  import SecurityResults from './SecurityResults.svelte';
  import SecurityReviewCounts from './SecurityReviewCounts.svelte';
  import SecurityReviewRules from './SecurityReviewRules.svelte';

  interface Props {
    projectId: string;
    base: string;
    detail: SecurityScanDetail | null;
    completed: SecurityScanSummary[];
    allReviews: ReturnType<typeof reviewState>;
    filterState: SecurityFilterState;
    repoLabels: ReadonlyMap<string, string> | undefined;
    scannedScope: ScannedScopeSummary | null;
    visibleSummary: FindingsSummary;
    hiddenBySeverity: number;
    hiddenSeverities: SecuritySeverity[];
    hasHistory: boolean;
    hasMultiGroups: boolean;
    isTruncated: boolean;
    acting: boolean;
    activeSecondaryFilters: number;
    groups: SecurityFindingGroupModel[];
    visibleGroups: SecurityFindingGroupModel[];
    filteredFindings: SecurityFinding[];
    limit: number;
    displayedIds: Set<string>;
    matchingIds: Set<string>;
    selectedFingerprints: SvelteSet<string>;
    hiddenCount: number;
    forceExpanded: boolean | null;
    forceExpandedSeq: number;
    existing: Set<string>;
    baseline: Set<string>;
    traceRoots: (string | null)[];
    reportReturn: ReportReturn;
    search: string;
    metadata: SecurityFilterState['metadata'];
    groupBy: SecurityGroupBy;
    showFilters: boolean;
    severity: string;
    checkFilter: string;
    engineFilter: string;
    repoFilter: string;
    reachFilter: ReachFilter;
    relevanceFilter: SecurityRelevanceFilter;
    showSuppressed: boolean;
    reviewFilter: ReviewFilter;
    fixAvailableOnly: boolean;
    hasCveOnly: boolean;
    comparisonFilter: SecurityComparisonFilter;
    onToggleHidden: (level: SecuritySeverity) => void;
    onApplyRule: (rule?: SecurityFilterState) => void;
    onResetAll: () => void;
    onToggleExpandAll: () => void;
    onBulkSuppress?: () => void;
    onMoreGroups: () => void;
    onRefresh: () => Promise<void>;
    onFollowUp?: (finding: SecurityFinding) => void;
    onOpen: OpenReportFile;
    onDraft: (finding: SecurityFinding) => void;
    onSuppress: (finding: SecurityFinding) => void;
    results?: ReturnType<typeof SecurityResults>;
  }

  let {
    projectId, base, detail, completed, allReviews, filterState, repoLabels, scannedScope,
    visibleSummary, hiddenBySeverity, hiddenSeverities, hasHistory, hasMultiGroups, isTruncated,
    acting, activeSecondaryFilters, groups, visibleGroups, filteredFindings, limit, displayedIds, matchingIds,
    selectedFingerprints, hiddenCount, forceExpanded, forceExpandedSeq, existing, baseline,
    traceRoots, reportReturn,
    search = $bindable(),
    metadata = $bindable(),
    groupBy = $bindable(),
    showFilters = $bindable(),
    severity = $bindable(),
    checkFilter = $bindable(),
    engineFilter = $bindable(),
    repoFilter = $bindable(),
    reachFilter = $bindable(),
    relevanceFilter = $bindable(),
    showSuppressed = $bindable(),
    reviewFilter = $bindable(),
    fixAvailableOnly = $bindable(),
    hasCveOnly = $bindable(),
    comparisonFilter = $bindable(),
    onToggleHidden, onApplyRule, onResetAll, onToggleExpandAll,
    onBulkSuppress, onMoreGroups, onRefresh, onFollowUp, onOpen, onDraft, onSuppress,
    results = $bindable(),
  }: Props = $props();

  const { inProgress, suppressions, falsePositives, counts } = $derived(allReviews);
  function toggleSelect(fingerprints: string[], checked: boolean) {
    for (let i = 0; i < fingerprints.length; i += 1) {
      if (checked) selectedFingerprints.add(fingerprints[i]); else selectedFingerprints.delete(fingerprints[i]);
    }
  }
  function selectAllVisible() {
    for (const id of displayedIds) selectedFingerprints.add(id);
  }
</script>

{#if counts.pending || counts.dismissed || reviewFilter !== 'all'}
  <SecurityReviewCounts {counts} flagged={allReviews.flaggedCount} {showSuppressed} bind:reviewFilter
    onToggle={() => { const show = !showSuppressed; onApplyRule(); showSuppressed = show; if (show) relevanceFilter = 'all'; }} />
{/if}
{#if detail?.scan.status === 'completed'}
  <SecurityReviewRules {projectId} scanId={detail.scan.id} reports={completed} findings={detail.findings} reviews={allReviews}
    hidden={hiddenSeverities} filters={filterState} onApply={onApplyRule} />
{/if}
<SecurityFindingsToolbar
  {repoLabels} bind:search bind:metadata bind:groupBy bind:showFilters bind:severity bind:checkFilter bind:engineFilter
  bind:repoFilter bind:reachFilter bind:relevanceFilter bind:showSuppressed bind:fixAvailableOnly bind:hasCveOnly bind:comparisonFilter
  {hiddenSeverities} {onToggleHidden}
  hasExistingHistory={hasHistory} {hasMultiGroups} allExpanded={Boolean(forceExpanded)}
  selectedCount={selectedFingerprints.size} {hiddenCount}
  onSelectMatching={groups.length > limit ? () => {
    for (const id of matchingIds) selectedFingerprints.add(id);
  } : undefined} {acting} {activeSecondaryFilters} summary={visibleSummary} {hiddenBySeverity}
  groupCount={groups.length} findings={filteredFindings} {detail} reviews={allReviews}
  onReset={onResetAll} onToggleExpandAll={onToggleExpandAll}
  onSelectAllVisible={selectAllVisible} onClearSelection={() => selectedFingerprints.clear()}
  {onBulkSuppress}
/>
{#if groups.length === 0}
  {@const filtered = !!detail?.findings.length && (activeSecondaryFilters > 0 || !!search.trim())}
  {@const reviewed = !filtered && !!detail?.findings.length && counts.pending + counts.dismissed === detail.findings.length}
  <EmptyState icon="shield"
    title={reviewed ? 'No open findings among loaded results' : detail?.findings.length ? 'No matching findings' : scannedScope?.unavailable.size || isTruncated || detail?.scan.skipped?.length
      ? 'No visible findings · Coverage incomplete' : 'No findings in this scan'}
    body={reviewed ? 'Choose “Include reviewed findings” to see items in progress or marked not relevant.' : filtered ? 'Try clearing a filter or showing runtime-mitigated findings.' : undefined}
    actionLabel={filtered ? 'Reset filters' : undefined} onaction={filtered ? onResetAll : undefined}
  />
{:else}
  <SecurityResults bind:this={results} reportId={detail?.scan.id} {visibleGroups} total={groups.length} onMore={onMoreGroups}>
    {#snippet children(group, registerDraft)}
      <SecurityFindingGroup
        {group} {repoLabels} {reportReturn} onlyGroup={groups.length === 1} {registerDraft} {suppressions} {falsePositives} {existing} {baseline} {acting} {forceExpanded} {forceExpandedSeq}
        selectedSet={selectedFingerprints} onToggleSelect={toggleSelect}
        review={detail?.scan.status === 'completed' ? { base, projectId, scanId: detail.scan.id, outcomes: detail.annotations.outcomes, onchanged: onRefresh } : undefined}
        skipped={detail?.scan.skipped ?? []}
        scannedRoots={detail?.scan.scanned_roots ?? []}
        {inProgress} {onFollowUp}
        {onOpen} {onDraft} {traceRoots} {onSuppress}
      />
    {/snippet}
  </SecurityResults>
{/if}
