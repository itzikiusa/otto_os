<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { usage } from '../../lib/api/usage.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { formatUsd } from '../../lib/metric-format';
  import { budgetMode } from './usageOutlook';

  let { budgetAlert, dismissBudgetAlert }: {
    budgetAlert: { name: string; direction: string; spendUsd: number; capUsd: number };
    dismissBudgetAlert: () => void;
  } = $props();
</script>

<div class="budget-banner" class:recovered={budgetAlert.direction === 'recovered'} use:announceShown={budgetAlert.direction === 'recovered' ? `Back under budget · ${budgetAlert.name}` : { text: `Cap reached · ${budgetAlert.name} spent ${formatUsd(budgetAlert.spendUsd)} of its ${formatUsd(budgetAlert.capUsd)} cap.`, assertive: true }}>
  <Icon name={budgetAlert.direction === 'recovered' ? 'check' : 'warning'} size={14} />
  <span>
    {#if budgetAlert.direction === 'recovered'}
      Back under budget · <strong>{budgetAlert.name}</strong> spend ({formatUsd(budgetAlert.spendUsd)}) is below its {formatUsd(budgetAlert.capUsd)} cap.
    {:else}
      Cap reached · <strong>{budgetAlert.name}</strong> spent {formatUsd(budgetAlert.spendUsd)} of its {formatUsd(budgetAlert.capUsd)} cap.
      {#if usage.budgets && !usage.budgetsError}{budgetMode(usage.budgets.config)}{/if}
    {/if}
  </span>
  <button class="icon-btn" onclick={dismissBudgetAlert} title="Dismiss" aria-label="Dismiss budget alert"><Icon name="x" size={14} /></button>
</div>

<style>
  /* Live WS budget banner — top of the page body. */
  .budget-banner {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-5) var(--sp-4);
    margin: 0 auto var(--sp-6);
    max-inline-size: var(--read-col);
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    border: 1px solid color-mix(in srgb, var(--danger) 40%, transparent);
    color: var(--text);
    font-size: var(--fs-m);
  }
  .budget-banner > :global(svg:first-child) {
    color: var(--danger);
    flex-shrink: 0;
  }
  .budget-banner.recovered {
    background: var(--success-soft);
    border-color: color-mix(in srgb, var(--success) 40%, transparent);
  }
  .budget-banner.recovered > :global(svg:first-child) {
    color: var(--success);
  }
  .budget-banner span {
    overflow-wrap: anywhere;
    flex: 1;
    min-width: 0;
  }
</style>
