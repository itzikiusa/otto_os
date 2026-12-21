<script lang="ts">
  // The Usage details card (patterns.md "Details card"): budgets, system load
  // and storage — the facts around the numbers, one tap from editing. System
  // load fetches its samples only while it is open; budgets and storage come
  // from what the page already loaded (no request of their own).
  import DetailsCard from '../../lib/components/DetailsCard.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { formatBytes, formatCount, formatUsd } from '../../lib/metric-format';
  import { pluralNoun } from '../../lib/plural';
  import { usage } from '../../lib/api/usage.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { budgetMeter, budgetMode, localDay } from './usageOutlook';
  import { outageTime } from './usageHealth';
  import { computeBudgetForecast } from './budgetForecast';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { usageUi } from './usageUiState.svelte';

  let { admin, floating = false }: { admin: boolean; floating?: boolean } = $props();

  // Opened rarely: each loads on first use.
  const UnattendedEditor = lazyComponent(() => import('./UnattendedEditor.svelte'));
  let unattendedOpen = $state(false);
  const BudgetsEditor = lazyComponent(() => import('./BudgetsEditor.svelte'));
  const StorageSettings = lazyComponent(() => import('./StorageSettings.svelte'));
  const SystemLoad = lazyComponent(() => import('./SystemLoad.svelte'));

  const wsName = (id: string): string => ws.workspaceById.get(id)?.name ?? (id === SCRATCH_WORKSPACE_ID ? (ws.scratch?.name ?? 'Scratch') : id);
  const budgets = $derived(usage.budgets);
  // Spend couldn't be read: rows carry 0, not a reading.
  const spendUnavailable = $derived(budgets?.spend_unavailable === true);
  const stale = $derived(!!usage.budgetsError);
  const status = $derived(usage.status);
</script>

<DetailsCard label="Usage details" {floating} testid="usage-details">
  {#if admin}
  <div class="dc-group" aria-label="Budgets">
    <span class="dc-cap">Budgets{#if budgets?.rows.length} · {budgets.config.window_days} days{/if}</span>
    {#if usage.budgetsError}
      <LoadState what="budgets" variant="compact" error={usage.budgetsError} empty={!budgets?.rows.length} onretry={() => void usage.loadBudgets()} />
      {#if budgets?.rows.length && usage.budgetsAt && Number.isFinite(usage.budgetsAt) && Math.abs(usage.budgetsAt) <= 8.64e15}<p class="dc-note dc-warn" data-testid="budget-stale">Last updated {outageTime(new Date(usage.budgetsAt).toISOString())}</p>{/if}
    {/if}
    {#if budgets && budgets.rows.length > 0}
      {#if spendUnavailable}<p class="dc-note dc-warn">Spend unavailable: the usage engine couldn’t report spend for this window.</p>{/if}
      {#each budgets.rows as r (r.scope + ':' + r.key)}
        {@const name = r.label ?? (r.scope === 'workspace' ? wsName(r.key) : r.key)}
        {@const fc = spendUnavailable || stale || (r.scope === 'provider' && !usage.budgetHistory) ? null : computeBudgetForecast(r, {
          windowDays: budgets.window_days ?? budgets.config.window_days,
          dailyModels: usage.budgetHistory,
          summaryWorkspaceId: r.scope === 'workspace' ? r.key : null,
          daily: r.daily?.filter(day => day.workspace_id === r.key),
          asOf: budgets.as_of || localDay(new Date(usage.budgetsAt ?? Date.now())),
        })}
        {@const meter = budgetMeter(r)}
        {@const valueText = `${meter.used}% of budget (${formatUsd(r.spent_usd)} of ${formatUsd(r.limit_usd)}${r.exceeded ? ', ' + meter.over : ''}) · ${budgetMode(budgets.config)}`}
        <div class="dc-row dc-static budget" class:warn={!stale && !spendUnavailable && r.warning && !r.exceeded} class:over={!stale && !spendUnavailable && r.exceeded}>
          <span class="dc-label" title="{r.scope === 'workspace' ? 'Workspace' : 'Provider'}: {name}">{name}</span>
          <span class="dc-end">{spendUnavailable ? 'Unavailable' : formatUsd(r.spent_usd)} of {formatUsd(r.limit_usd)}{#if !stale && !spendUnavailable && (r.exceeded || r.warning)} · {meter.over}{/if}</span>
        </div>
        {#if spendUnavailable}
          <p class="dc-note meter-unavailable" data-testid="budget-spend-unavailable">Spend unavailable — cap {formatUsd(r.limit_usd)}</p>
        {:else}
          <div
            class="meter"
            role="meter"
            aria-label="{name} spend"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={meter.value}
            aria-valuetext={stale ? 'Last known: ' + valueText : valueText}
          >
            <span class:warn={!stale && r.warning && !r.exceeded} class:over={!stale && r.exceeded} style="inline-size: {meter.value}%"></span>
          </div>
        {/if}
        {#if !spendUnavailable && !stale && r.historical_crossing}
          <p class="dc-note" data-testid="budget-historical">Earlier activity arrived late and brought this window to its cap.{r.today_usd != null ? ' Today so far ' + formatUsd(r.today_usd) + '.' : ' No reading today.'}</p>
        {/if}
        {#if fc}<p class="dc-note fc-{fc.tone}" data-testid="budget-forecast">{fc.label}</p>{/if}
      {/each}
      {#if !stale}
        <p class="dc-note" data-testid="budget-mode">{budgetMode(budgets.config)}</p>
      {/if}
      {#if admin}<button class="dc-row" onclick={() => (usageUi.budgetsOpen = true)}><Icon name="edit" size={13} /><span class="dc-label">Edit budgets</span></button>{/if}
    {:else if usage.budgetsError}
      <!-- Error and Retry are shown above, even when rows were retained. -->
    {:else if !budgets}
      <LoadState what="budgets" variant="compact" loading empty rows={1} />
    {:else}
      <p class="dc-note">No spend caps yet.</p>
      {#if admin}<button class="dc-row" onclick={() => (usageUi.budgetsOpen = true)}><Icon name="plus" size={13} /><span class="dc-label">Edit budgets</span></button>{/if}
    {/if}
    <button class="dc-row" onclick={() => (unattendedOpen = true)}><Icon name="clock" size={13} /><span class="dc-label">Unattended work</span></button>
  </div>
  {/if}

  {#if admin && status}
    <div class="dc-group" aria-label="System load">
      <button class="dc-row" aria-expanded={usageUi.systemOpen} data-testid="usage-system-toggle" onclick={() => (usageUi.systemOpen = !usageUi.systemOpen)}>
        <Icon name={usageUi.systemOpen ? 'chevronDown' : 'chevronRight'} size={13} /><span class="dc-label">System load</span>
      </button>
      {#if usageUi.systemOpen}<LazyMount lazy={SystemLoad} what="system load" variant="compact" props={{ intervalSecs: status.metrics_interval_secs }} />{/if}
    </div>
    <div class="dc-group" aria-label="Storage">
      <button class="dc-row" onclick={() => (usageUi.configOpen = true)} title="Storage and retention settings">
        <Icon name="gear" size={13} /><span class="dc-label">Storage</span>
        <span class="dc-end">{formatBytes(status.disk_bytes)} · {formatCount(status.retention_days)} {pluralNoun(status.retention_days, 'day', 'days')}</span>
      </button>
      {#if usageUi.chartMetric === 'cost' && status.priced_as_of}<p class="dc-note">Estimates use reported charges or rates from {status.priced_as_of}. Some models use fallback pricing or report tokens only.</p>{/if}
    </div>
  {:else if usageUi.chartMetric === 'cost' && status?.priced_as_of}
    <div class="dc-group"><p class="dc-note">Costs are estimates at published rates as of {status.priced_as_of}.</p></div>
  {/if}
</DetailsCard>

{#if unattendedOpen && admin}<LazyMount lazy={UnattendedEditor} what="unattended work" quiet onerror={() => (unattendedOpen = false)} props={{ onclose: () => (unattendedOpen = false) }} />{/if}
{#if usageUi.budgetsOpen && admin}<LazyMount lazy={BudgetsEditor} what="the budgets editor" quiet onerror={() => (usageUi.budgetsOpen = false)} props={{ onclose: () => (usageUi.budgetsOpen = false) }} />{/if}
{#if usageUi.configOpen && admin && status}<LazyMount lazy={StorageSettings} what="storage settings" quiet onerror={() => (usageUi.configOpen = false)} props={{ status, onclose: () => (usageUi.configOpen = false) }} />{/if}

<style>
  .budget { flex-wrap: wrap; }
  .budget .dc-end {
    max-inline-size: 100%;
    overflow-wrap: anywhere;
    color: var(--text);
  }
  .budget.warn .dc-end {
    color: var(--warning);
  }
  .budget.over .dc-end {
    color: var(--danger);
  }
  .meter {
    block-size: 4px;
    margin-inline: var(--sp-6);
    margin-block-end: var(--sp-2);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    overflow: hidden;
  }
  .meter > span {
    display: block;
    block-size: 100%;
    background: var(--accent-solid);
  }
  .meter > span.warn {
    background: var(--warning);
  }
  .meter > span.over {
    background: var(--danger);
  }
  .meter-unavailable {
    margin-block-end: var(--sp-2);
    color: var(--warning);
  }
  .fc-warn {
    color: var(--warning);
  }
  .fc-bad {
    color: var(--danger);
  }
</style>
