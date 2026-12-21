<script lang="ts">
  // Top-of-page ingestion health for the Usage page: the transcript tailer
  // retrying / stopped (PC-2), the usage database down, the journal filling.
  // The totals below go stale while any of these holds; say so, with why.
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import type { UsageStatus } from '../../lib/api/usage.svelte';
  import { scanState } from './reconciliation';
  import { pollWhileVisible } from '../../lib/poll';
  import { formatSeconds } from '../../lib/metric-format';
  import { usageHealthLines, outageTime } from './usageHealth';

  let { status }: { status: UsageStatus | null | undefined } = $props();
  const lines = $derived(usageHealthLines(status));
  const scan = $derived(status?.scan);
  let now = $state(Date.now());
  $effect(() => {
    if (!scan || status?.tailer?.state !== 'running') return;
    const clock = pollWhileVisible(() => { now = Date.now(); }, { ms: 30_000 });
    return () => clock.stop();
  });
</script>

{#each lines as line (line.key)}
  <div class="health-banner" data-testid="usage-health-{line.key}" use:announceShown={{ text: line.text, assertive: true }}>
    <Icon name="warning" size={14} />
    <span>{line.text}</span>
  </div>
{/each}

{#if scan && status?.tailer?.state === 'running'}
  <p class="scan" class:delayed={scan.failed || scan.pending_seconds != null || (scan.last_full != null && now / 1000 - scan.last_full > 660)}>
    All accounts · {scanState(scan, now / 1000)}
    {#if scan.last_pass} · Last check {outageTime(new Date(scan.last_pass * 1000).toISOString())}{/if}
    {#if scan.last_full} · Full scan {outageTime(new Date(scan.last_full * 1000).toISOString())}{/if}
    {#if scan.held} · {scan.held} still streaming{/if}
    {#if scan.awaiting_owner} · {scan.awaiting_owner} awaiting attribution{/if}
    {#if scan.pending_seconds != null} · Journal waiting {formatSeconds(scan.pending_seconds)}{/if}
  </p>
{/if}

<style>
  .scan { margin-block: 0 8px; color: var(--text-dim); font-size: var(--fs-s); }
  .delayed { color: var(--warning); }
  .health-banner {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-block: 6px;
    padding-inline: 12px 8px;
    margin: 0 0 14px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    border: 1px solid color-mix(in srgb, var(--warning) 40%, transparent);
    color: var(--text);
    font-size: var(--fs-m);
  }
  .health-banner > :global(svg:first-child) {
    color: var(--warning);
    flex-shrink: 0;
  }
  .health-banner span {
    flex: 1;
    min-width: 0;
  }
</style>
