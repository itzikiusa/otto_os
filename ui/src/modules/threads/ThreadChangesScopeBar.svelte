<script lang="ts">
  // Calm inline scope strip for ThreadChangesTab.svelte:
  // 1) OT-03.30: paused file-search banner with one-click Back restore.
  // 2) OT-13.26: staged vs mixed vs unstaged vs agent-owned counts + PR scope preview.
  import { announceShown } from '../../lib/announce.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import type { SuspendedFileFilter } from './changesFilterState';
  import type { OwnershipAnalysis } from './changesOwnership';

  interface IntegrationOverviewBadge {
    independentFileCount: number;
    highlightSummary?: string | null;
  }

  interface Props {
    suspendedFilter: SuspendedFileFilter | null;
    analysis: OwnershipAnalysis | null;
    working: boolean;
    integrationOverview?: IntegrationOverviewBadge | null;
    onrestorefilter: () => void;
    ondismissfilter: () => void;
    onopenprscope: () => void;
  }
  let {
    suspendedFilter,
    analysis,
    working,
    integrationOverview = null,
    onrestorefilter,
    ondismissfilter,
    onopenprscope,
  }: Props = $props();

  const pausedNotice = $derived(
    suspendedFilter
      ? `Search ${suspendedFilter.query} paused to show ${suspendedFilter.revealedPath}. Choose Back to restore your previous search.`
      : '',
  );

  const counts = $derived(analysis?.counts ?? null);
  const showOwnershipBar = $derived(
    working && counts !== null && counts.total > 0 && (
      counts.stagedAny > 0 ||
      counts.thisAgent > 0 ||
      counts.otherAgent > 0 ||
      counts.multiAgent > 0 ||
      counts.ambiguous > 0
    ),
  );
  const primaryWarn = $derived(analysis?.alerts.find((a) => a.tone === 'warn') ?? null);
</script>

{#if suspendedFilter}
  <div
    class="tcs-paused"
    data-testid="changes-filter-paused"
    use:announceShown={pausedNotice}
  >
    <span class="tcs-paused-icon" aria-hidden="true"><Icon name="info" size={12} /></span>
    <span class="tcs-paused-text">
      Showing <code class="mono" dir="ltr">{suspendedFilter.revealedPath}</code>
      outside <span class="tcs-query" dir="auto">“{suspendedFilter.query}”</span>
    </span>
    <button
      type="button"
      class="btn small"
      data-testid="changes-filter-restore"
      title="Restore previous search, selected file, and scroll position"
      onclick={onrestorefilter}
    >
      <Icon name="chevronLeft" size={12} /> Back
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label="Keep full file list and dismiss paused search"
      title="Dismiss paused search"
      data-testid="changes-filter-dismiss"
      onclick={ondismissfilter}
    >
      <Icon name="x" size={12} />
    </button>
  </div>
{/if}

{#if showOwnershipBar && counts}
  <div class="tcs-scope" data-testid="changes-ownership-summary">
    <div class="tcs-badges">
      {#if counts.stagedOnly > 0}
        <Badge tone="ok" label={`Staged ${counts.stagedOnly}`} title="Fully staged in the git index — enters the next commit" />
      {/if}
      {#if counts.mixed > 0}
        <Badge tone="warn" label={`Mixed ${counts.mixed}`} title="Partially staged — has both staged hunks and unstaged working-tree edits" />
      {/if}
      {#if counts.unstagedOnly > 0}
        <Badge tone="neutral" label={`Unstaged ${counts.unstagedOnly}`} title="Only in the working tree — excluded from commits and PRs until staged" />
      {/if}
      {#if counts.thisAgent > 0}
        <Badge tone="info" label={`This thread ${counts.thisAgent}`} title="Edited by this thread’s agent" />
      {/if}
      {#if counts.otherAgent > 0}
        <Badge tone="neutral" label={`Other agent ${counts.otherAgent}`} title="Edited by another agent session in this checkout" />
      {/if}
      {#if counts.ambiguous > 0}
        <Badge tone="warn" label={`Ambiguous ${counts.ambiguous}`} title="Mixed staged/unstaged or multi-agent edits — inspect before committing or opening a PR" />
      {/if}
      {#if integrationOverview && integrationOverview.independentFileCount > 0}
        <Badge
          tone="info"
          label={`Waiting integration ${integrationOverview.independentFileCount}`}
          title={integrationOverview.highlightSummary ?? 'Independent child changes waiting for parent integration'}
        />
      {/if}
    </div>
    <button
      type="button"
      class="btn small ghost tcs-pr-btn"
      data-testid="changes-pr-scope-btn"
      title="Preview exactly which staged, unstaged, and agent-owned bytes enter a PR"
      onclick={onopenprscope}
    >
      <Icon name="pr" size={12} /> PR scope
    </button>
  </div>
  {#if primaryWarn}
    <div class="tcs-alert" data-testid="changes-ownership-warning">
      <span class="tcs-alert-icon" aria-hidden="true"><Icon name="warning" size={12} /></span>
      <span class="tcs-alert-text">
        <strong>{primaryWarn.title}.</strong>
        {primaryWarn.paths.length > 0 ? ` (${plural(primaryWarn.paths.length, 'file')})` : ''}
      </span>
    </div>
  {/if}
{/if}

<style>
  .tcs-paused {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--border);
    background: var(--info-soft);
    font-size: var(--fs-xs);
    color: var(--text);
    flex-shrink: 0;
  }
  .tcs-paused-icon {
    display: inline-flex;
    color: var(--info);
    flex-shrink: 0;
  }
  .tcs-paused-text {
    flex: 1;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .tcs-query {
    font-weight: 500;
  }
  .tcs-scope {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
  }
  .tcs-badges {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .tcs-pr-btn {
    flex-shrink: 0;
  }
  .tcs-alert {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--border);
    background: var(--warning-soft);
    font-size: var(--fs-xs);
    color: var(--text);
    flex-shrink: 0;
  }
  .tcs-alert-icon {
    display: inline-flex;
    color: var(--warning);
    flex-shrink: 0;
  }
  .tcs-alert-text {
    flex: 1;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .tcs-alert-text strong {
    font-weight: 600;
  }
</style>
