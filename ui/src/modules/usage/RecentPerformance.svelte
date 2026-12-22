<script lang="ts">
  import { formatTime } from '../../lib/intlCache';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { formatBytes, formatMetric } from '../../lib/metric-format';
  import { recentPerformance as history, MAX_EVENTS } from './performanceHistory.svelte';

  let expanded = $state(false);
  let stalls = $state(false);
  let toggle = $state<HTMLButtonElement>();
  $effect(() => { if (!history.expires) stalls = false; });
  const rows = $derived(stalls ? history.samples.filter(row => row.kind === 'Frame stall') : history.samples);
  const time = (at: number) => formatTime(at);
</script>

<details data-performance-panel bind:open={expanded}>
  <summary>Recent performance{history.recording ? ' · Recording' : history.expires ? ' · Paused' : ''}</summary>
  {#if expanded}
    <div class="preview">
      <p>Start recording, repeat the slow action in this window, then return here. Otto keeps up to {MAX_EVENTS} events in memory for 15 minutes. Recording skips typed content and never uploads this history.</p>
      <div class="controls">
        <button type="button" class="btn small" bind:this={toggle} onclick={() => history.recording ? history.stop() : history.start()}>
          {history.recording ? 'Pause recording' : history.expires ? 'Resume recording' : 'Start recording'}
        </button>
        {#if history.expires}
          <button type="button" class="btn small" onclick={() => { history.clear(); toggle?.focus(); }}>Clear history</button>
          <span>Clears at {time(history.expires)}</span>
        {/if}
      </div>
      <LoadState what="daemon metrics" variant="compact" empty error={history.resourceError ? 'Interaction timing still works.' : null} onretry={() => history.retry()} />
      {#if history.expires}
        <div class="controls">
          <label><input type="checkbox" bind:checked={stalls} /> Frame stalls only</label>
          <span>{rows.length} of {history.samples.length} events</span>
        </div>
        {#if rows.length}
          <ol aria-label="Recent performance events">
            {#each rows as row (row)}
              <li>
                <time>{time(row.at)}</time>
                <span>{row.component} · <strong class:slow={row.kind === 'Frame stall'}>{row.kind}</strong></span>
                {#if row.kind === 'Daemon'}
                  <span>{formatMetric(row.cpu, 'percent')} CPU · {formatBytes(row.rss * 1048576)} RAM</span>
                {:else}
                  <span>{row.ms} ms{#if row.queue != null}{' · '}{row.queue} ms queued{/if}</span>
                {/if}
              </li>
            {/each}
          </ol>
        {:else}
          <p>{stalls ? 'No frame stalls recorded.' : 'No events yet.'}</p>
        {/if}
        <p>Interaction time runs from input handling to the next frame. Queued time is the wait before handling. A frame stall shows the longest frame delay over 50 ms. CPU and RAM are sampled separately.</p>
      {/if}
    </div>
  {/if}
</details>

<style>
  summary { cursor: pointer; font-weight: 600; padding-block: 10px; }
  .preview { display: grid; gap: 12px; min-inline-size: 0; font-size: var(--fs-s); }
  .controls, label { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
  .controls span, p, time { color: var(--text-dim); line-height: 1.5; margin: 0; }
  ol { margin: 0; padding: 0; list-style: none; max-block-size: min(34dvh, 320px); overflow-y: auto; }
  li { display: grid; grid-template-columns: auto 1fr auto; gap: 8px; padding-block: 8px; border-block-end: 1px solid var(--border); font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .slow { color: var(--warning); }
  @media (max-width: 640px) {
    li { grid-template-columns: auto 1fr; }
    li span:last-child { grid-column: 2; }
  }
</style>
