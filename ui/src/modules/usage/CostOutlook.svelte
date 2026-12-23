<script lang="ts">
  // The month's line under an estimated total: spent so far, and where it is
  // heading. Nothing when the window does not reach back to the 1st.
  import type { UsageSummary } from '../../lib/api/usage.svelte';
  import { formatUsd } from '../../lib/metric-format';
  import { monthOutlook } from './monthOutlook';

  let { summary }: { summary: UsageSummary } = $props();
  const outlook = $derived(monthOutlook(summary.daily, summary.days, new Date()));
</script>

{#if outlook}
  <p>This month ≈ {formatUsd(outlook.monthToDate)} · on track for {formatUsd(outlook.projected)}</p>
{/if}

<style>
  p { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
</style>
