<script lang="ts">
  import type { GroupSummary } from '../../lib/api/types';
  import { lagBadge } from './brokerFigures';

  interface Props {
    group: GroupSummary;
  }
  let { group }: Props = $props();

  // Unknown lag reads "—" (pending "…"), never a 0 that looks caught up.
  const badge = $derived(lagBadge(group.total_lag, group.lag_pending, group.protocol_type));
  const lag = $derived(group.total_lag ?? 0);
  const lagTier = $derived(lag >= 1000 ? 'high' : lag > 0 ? 'warn' : 'ok');
</script>

<span
  class="lag"
  class:lag-warn={lagTier === 'warn'}
  class:lag-high={lagTier === 'high'}
  title={badge.title}
>{badge.text}</span>

<style>
  .lag {
    color: var(--text-dim);
    white-space: nowrap;
  }
  .lag.lag-warn {
    color: var(--warning);
    font-weight: 600;
  }
  .lag.lag-high {
    color: var(--danger);
    font-weight: 600;
  }
</style>
