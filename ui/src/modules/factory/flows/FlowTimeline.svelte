<script lang="ts">
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';
  import { turnSubject, turnTimeline } from './factoryModel';
  import { agentMeta, agentRole, durationLabel } from './flowModel';
  import FlowThreadLink from './FlowThreadLink.svelte';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  const size = 10;
  let filter = $state('all');
  let page = $state(0);
  const chart = $derived(turnTimeline(snap));
  const rows = $derived(chart.rows.filter(({ agent: a }) => {
    if (filter === 'live') return !a.finished_at && ['running', 'waiting_lock', 'waiting_input', 'queued', 'stalled'].includes(a.status);
    if (filter === 'shared') return a.lock_wait_secs > 0 || a.status === 'waiting_lock';
    if (filter === 'failed') return a.status === 'failed' || a.status === 'cancelled';
    return true;
  }));
  const pages = $derived(Math.max(1, Math.ceil(rows.length / size)));
  const start = $derived(Math.min(page, pages - 1) * size);
  const time = (ms: number) => ms > 0 && ms < 10000 ? (ms / 1000).toFixed(2) + 's' : durationLabel(ms / 1000);
  const percent = (ms: number) => (100 * ms / (chart.elapsed || 1)) + '%';
</script>

<div class="timeline" data-testid="factory-timeline">
  <div class="stats">
    <div><strong>{time(chart.elapsed)}</strong> elapsed</div>
    <div><strong>{chart.peak}</strong> peak overlap</div>
    <div><strong>{time(chart.gap)}</strong> without a turn</div>
  </div>
  <p>Spans include waits for shared work and approvals. Gaps can include setup, pauses and integration. Times run from launch through the latest update.</p>
  <div class="filters">
    <label>
      <select class="input" aria-label="Filter worker timeline" bind:value={filter} onchange={() => page = 0}>
        <option value="all">All turns</option>
        <option value="live">Open turns</option>
        <option value="shared">Shared waits</option>
        <option value="failed">Failed or canceled</option>
      </select>
    </label>
    <span>{plural(rows.length, 'turn')}</span>
    {#if pages > 1}
      <div class="paging">
        <button class="btn small" type="button" disabled={start === 0} onclick={() => page = start / size - 1}>Previous</button>
        <span>{start / size + 1} / {pages}</span>
        <button class="btn small" type="button" disabled={start + size >= rows.length} onclick={() => page = start / size + 1}>Next</button>
      </div>
    {/if}
  </div>
  {#if rows.length}
    <div class="axis" aria-hidden="true">
      <span>Turn</span><div><span>0s</span><span>{time(chart.elapsed / 2)}</span><span>{time(chart.elapsed)}</span></div><span>Span</span>
    </div>
    {#each rows.slice(start, start + size) as { agent: a, from, to } (a.id)}
      {@const title = turnSubject(a, snap.tasks)}
      <details data-testid="factory-span-{a.id}">
        <summary>
          <span class="name">
            <strong dir="auto" class="ellipsis" title={title}>{title}</strong>
            <span class="ellipsis">{agentRole(a)} · {agentMeta(a.status).label}</span>
          </span>
          <span class="track" aria-hidden="true">
            <i class:waiting={a.status === 'waiting_lock' || a.status === 'waiting_input' || a.status === 'stalled'}
              class:done={a.status === 'done'} class:failed={a.status === 'failed'} class:cancelled={a.status === 'cancelled'}
              style:inset-inline-start={percent(from)} style:inline-size={percent(to - from)}></i>
          </span>
          <span class="number">{time(to - from)}</span>
        </summary>
        <div class="readout">
          <strong dir="auto">{title}</strong>
          <span>{time(from)} → {time(to)} · {durationLabel(a.active_secs)} worker time · {durationLabel(a.lock_wait_secs)} shared wait</span>
          {#if a.activity}<span dir="auto">{a.activity}</span>{/if}
          {#if a.session_id}<FlowThreadLink sessionId={a.session_id} />{/if}
        </div>
      </details>
    {/each}
  {:else}
    <p>{filter === 'all' ? 'No turns recorded yet.' : 'No turns match this filter.'}</p>
  {/if}
</div>

<style>
  .timeline { color: var(--text-dim); font-size: var(--fs-s); margin-block: 14px; }
  .stats { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 8px; }
  strong { display: block; color: var(--text); font-weight: 500; }
  .stats strong { font-size: var(--fs-l); margin-block-end: 4px; font-weight: 600; }
  p { line-height: 1.5; margin-block: 12px; }
  .filters, .paging { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .filters { margin-block-end: 16px; }
  .paging { margin-inline-start: auto; }
  .axis, summary { display: grid; grid-template-columns: minmax(0, 1.05fr) minmax(0, 2fr) 8ch; align-items: center; gap: 12px; }
  .axis { font-size: var(--fs-xs); padding-block-end: 6px; border-block-end: 1px solid var(--separator); }
  .axis div { display: flex; justify-content: space-between; gap: 2px; }
  .axis > span:last-child, .number { text-align: end; }
  summary { cursor: pointer; list-style: none; min-block-size: 50px; }
  summary::-webkit-details-marker { display: none; }
  summary:hover, details[open] summary { background: var(--hover); }
  details { border-block-end: 1px solid var(--separator); }
  .name { min-inline-size: 0; display: grid; gap: 2px; }
  .name span { font-size: var(--fs-xs); }
  .track {
    position: relative; display: block; overflow: hidden; block-size: 100%;
    border-inline: 1px solid var(--separator);
    background: repeating-linear-gradient(to right, transparent 0 calc(25% - 1px), var(--separator) calc(25% - 1px) 25%);
  }
  .track i { position: absolute; min-inline-size: 2px; block-size: 12px; inset-block-start: calc(50% - 6px); background: var(--accent-solid); border-radius: var(--radius-s); }
  .track .done { background: var(--success); }
  .track .waiting { background: var(--warning); }
  .track .failed { background: var(--danger); }
  .track .cancelled { background: var(--text-dim); }
  .readout { display: grid; gap: 6px; justify-items: start; padding-block: 10px; }
  @container factory (max-width: 490px) {
    .axis, summary { grid-template-columns: minmax(0, 1fr) minmax(0, 1.2fr) 7ch; gap: 6px; }
    .axis div span:nth-child(2) { display: none; }
    .stats { font-size: var(--fs-xs); }
    .stats strong { font-size: var(--fs-m); }
  }
</style>
