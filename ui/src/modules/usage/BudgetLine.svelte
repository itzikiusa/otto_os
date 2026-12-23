<script lang="ts">
  // One spend cap in "What’s left". Its bar fills with what is used, since the
  // cap is money spent, and the text beside it says so.
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import { formatUsd } from '../../lib/metric-format';
  import { usage } from '../../lib/api/usage.svelte';
  import type { UsageBudgetStatus } from '../../lib/api/usage.svelte';
  import { computeBudgetForecast } from './budgetForecast';
  import LeftRow from './LeftRow.svelte';
  import { localDay } from './monthOutlook';
  import { usageUi } from './usageUiState.svelte';
  import { budgetPace, usdShort } from './whatsLeft';

  let { row: r, name, windowDays, unavailable, stale }: {
    row: UsageBudgetStatus['rows'][number]; name: string; windowDays: number;
    /** Spend couldn't be read: the rows carry 0, not a reading. */
    unavailable: boolean;
    /** The last refresh failed: these are the last known numbers. */
    stale: boolean;
  } = $props();

  const pct = $derived(Math.max(0, Math.round(r.used_fraction * 100)));
  const over = $derived(!stale && !unavailable && r.exceeded);
  const warn = $derived(!stale && !unavailable && r.warning && !r.exceeded);
  const forecast = $derived(unavailable || stale || (r.scope === 'provider' && !usage.budgetHistory) ? null : computeBudgetForecast(r, {
    windowDays,
    dailyModels: usage.budgetHistory,
    asOf: localDay(new Date(usage.budgetsAt ?? Date.now())),
  }));
  const valueText = $derived(`${pct}% of budget (${formatUsd(r.spent_usd)} of ${formatUsd(r.limit_usd)}${r.exceeded || pct > 100 ? ', over budget' : ''})`);
</script>

{#snippet label()}
  {#if r.scope === 'provider'}<ProviderIcon provider={r.key} size={14} />{:else}<Icon name="folder" size={14} />{/if}
  <span class="budget-name" title="{r.scope === 'workspace' ? 'Workspace' : 'Provider'}: {name}"><bdi>{name}</bdi> budget</span>
{/snippet}

<div class="budget" class:over class:warn data-testid="usage-budget-{r.scope}:{r.key}">
  <LeftRow name={label} period="{windowDays} {windowDays === 1 ? 'day' : 'days'}"
    main={unavailable ? `Cap ${usdShort(r.limit_usd)}` : `${usdShort(r.spent_usd)} of ${usdShort(r.limit_usd)} used`}
    meter={unavailable ? undefined : { value: r.used_fraction * 100, tone: over ? 'danger' : warn ? 'warning' : 'ok', faded: stale,
      label: `${name} spend`, text: stale ? 'Last known: ' + valueText : valueText }}>
    {#snippet note()}
      {#if unavailable}<span class="unavailable" data-testid="budget-spend-unavailable">Spend unavailable</span>
      {:else if forecast}<span class="fc-{forecast.tone}" title={forecast.label} data-testid="budget-forecast">{budgetPace(forecast)}</span>
      {:else if stale}Last known spend{/if}
    {/snippet}
    {#snippet action()}<button class="edit" aria-label="Edit budgets" title="Edit budgets" onclick={() => (usageUi.budgetsOpen = true)}>Edit</button>{/snippet}
  </LeftRow>
</div>

<style>
  .budget { display: grid; grid-column: 1 / -1; grid-template-columns: subgrid; }
  @container (max-width: 720px) {
    .budget { display: block; }
  }
  .budget-name { font-weight: 600; overflow-wrap: anywhere; }
  .unavailable, .fc-warn { color: var(--warning); }
  .fc-bad { color: var(--danger); }
  .edit {
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .edit:hover { text-decoration: underline; }
  .edit:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  @media (pointer: coarse) {
    .edit { min-block-size: 44px; min-inline-size: 44px; text-align: end; }
  }
</style>
