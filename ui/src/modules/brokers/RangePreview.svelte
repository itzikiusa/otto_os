<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { onDestroy } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { BrokerCluster, BrokerReplayResp, ConsumeResp } from '../../lib/api/types';
  import { confirmProd } from '../../lib/confirmProd';
  import { loadErrorText } from '../../lib/loadError';
  import { type ReplayLine, type Range, rehearse, publishRange } from './rangeReplay';

  let { cluster, source, target, range, transform }: {
    cluster: BrokerCluster; source: string; target: string; range: Range;
    transform: { set_key?: string; add_header?: string[] };
  } = $props();

  let rows = $state<ReplayLine[]>([]);
  let error = $state('');
  let busy = $state(false);
  let paused = $state(false);
  let started = $state(false);
  const remaining = $derived(rows.filter(r => r.result === 'pending').length);
  const controller = new AbortController();
  onDestroy(() => controller.abort());

  async function preview() {
    busy = true; error = '';
    try {
      const response = await api.post<ConsumeResp>(`/brokers/clusters/${encodeURIComponent(cluster.id)}/topics/${encodeURIComponent(source)}/consume`,
        { partition: range.partition, start: { type: 'offset', offset: range.from }, limit: range.to - range.from + 1, headers_only: true, mask: true }, controller.signal);
      if (!controller.signal.aborted) rows = rehearse(range, response);
    } catch (e) {
      if (!controller.signal.aborted) error = loadErrorText(e);
    } finally { busy = false; }
  }
  async function run() {
    if (busy || !remaining || cluster.read_only) return;
    busy = true;
    const id = cluster.id;
    const current = () => !controller.signal.aborted && id === cluster.id && !cluster.read_only && !paused;
    paused = false;
    try {
      const approved = await confirmProd({
        env: cluster.environment, verb: 'Replay', danger: true,
        title: started ? 'Resume pending offsets?' : 'Replay pending offsets?',
        where: `${cluster.name} · ${source} → ${target}`,
        what: `Send ${remaining} pending records in P${range.partition} offsets ${range.from}–${range.to}. ${transform.set_key ? 'Replace keys. ' : ''}${transform.add_header ? 'Set header ' + transform.add_header[0] + '. ' : ''}Uncertain and acknowledged offsets stay excluded.`,
      });
      if (!approved || !current()) return;
      started = true;
      await publishRange(rows, range.partition, current, selector => api.post<BrokerReplayResp>(
        `/brokers/clusters/${encodeURIComponent(id)}/replay`, {
          source_topic: source, target_topic: target, selector, transform, confirm: cluster.environment === 'prod',
        }));
    } finally { busy = false; }
  }
</script>

{#if !rows.length || (!started && rows.some(r => r.result === 'unread'))}
  <button type="button" class="btn small" disabled={busy} onclick={preview}>{busy ? 'Reading…' : error ? 'Preview again' : 'Preview offsets'}</button>
  {#if error}<p class="err" use:announceShown={error}>{error}</p>{/if}
{/if}
{#if rows.length}
  <p use:announceShown={remaining + ' pending'}>{remaining} pending · {rows.filter(r => r.result === 'acknowledged').length} acknowledged · {rows.filter(r => r.result === 'uncertain').length} uncertain · {rows.filter(r => r.result === 'skipped').length} skipped</p>
  <div class="records">
    <table>
      <thead><tr><th>Offset</th><th>State</th><th>Evidence</th></tr></thead>
      <tbody>{#each rows as r}
        <tr class:warning={r.result === 'uncertain'}><td>{r.offset}</td><td>{r.result}</td><td>{r.note}</td></tr>
      {/each}</tbody>
    </table>
  </div>
  <p>Keep this preview open to resume. Editing the plan or leaving stops after the current send and clears local progress. Verify uncertain offsets separately.</p>
  {#if busy && started}
    <button type="button" class="btn" disabled={paused} onclick={() => (paused = true)}>{paused ? 'Pausing…' : 'Pause after current send'}</button>
  {:else if remaining}
    <button type="button" class="btn primary" disabled={busy || rows.some(r => r.result === 'unread')} onclick={run}>{started ? 'Resume pending' : 'Replay pending'}</button>
  {/if}
{/if}
<style>
  .records { overflow: auto; max-block-size: 26vh; }
  table { font-size: var(--fs-s); text-align: start; border-collapse: collapse; inline-size: 100%; }
  th, td { text-align: start; padding: 4px; border-block-end: 1px solid var(--border); overflow-wrap: anywhere; }
  .warning { color: var(--warning); }
  p { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  p.err { color: var(--danger); }
</style>
