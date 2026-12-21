<script lang="ts">
  import { safeJsonParseResult } from '../../lib/safeJson.ts';
  import type { ConsumeReq, ConsumeResp, KafkaMessage } from '../../lib/api/types';
  import { onDestroy } from 'svelte';
  import { plural } from '../../lib/plural';
  import { loadErrorText } from '../../lib/loadError';
  import { toasts } from '../../lib/toast.svelte';
  import { inspectionView, matchHeaders, retainWindow, summarizeSample } from './inspection';
  import LoadState from '../../lib/components/LoadState.svelte';

  let { scope, messages, mask, read }: {
    scope: string; messages: KafkaMessage[]; mask: boolean;
    read: (req: ConsumeReq, signal: AbortSignal) => Promise<ConsumeResp>;
  } = $props();
  const storage = $derived('otto.kafka.inspection.' + scope);
  let opened = $state(false);
  const summary = $derived(opened ? summarizeSample(messages, Date.now()) : null);
  let from = $state(''), to = $state(''), query = $state('');
  let headers = $state(false);
  let sample = $state.raw<KafkaMessage[] | null>(null);
  let truncated = $state(false);
  let problem = $state('');
  let busy = $state(false);
  let ctl: AbortController | undefined;
  const matching = $derived(sample && headers ? matchHeaders(sample, query) : []);
  const start = $derived(Date.parse(from + 'Z')), end = $derived(Date.parse(to + 'Z'));
  const valid = $derived(start >= 0 && end > start);
  const local = (time: number) => new Date(time).toISOString().slice(0,16);
  function clear() {
    ctl?.abort(); sample = null; busy = false; problem = ''; truncated = false;
  }
  $effect(() => { void scope; void mask; clear(); });
  onDestroy(() => ctl?.abort());

  async function inspect(offsets?: { partition: number; offset: number }[]) {
    clear();
    if (!valid) return;
    ctl = new AbortController();
    const { signal } = ctl;
    const owner = scope;
    busy = true;
    try {
      const req: ConsumeReq = { start: { type: 'timestamp', timestamp_ms: start }, limit: 250, mask, preview: true,
        ...(headers ? { headers_only: true } : offsets?.length ? { exact_offsets: offsets } : {}) };
      const response = await read(req, signal);
      if (signal.aborted || scope !== owner) return;
      if (headers && response.messages.some(m => m.value || m.key)) throw new Error('Header-only reads require a newer daemon.');
      sample = retainWindow(response.messages, start, end);
      truncated = response.truncated || !!offsets && sample.length !== offsets.length;
    } catch (e) {
      if (!signal.aborted && scope === owner) problem = loadErrorText(e);
    } finally { if (!signal.aborted && scope === owner) busy = false; }
  }
  function save() {
    if (!sample) return;
    try {
      localStorage.setItem(storage, inspectionView(start, end, headers, sample));
      toasts.success('Saved time window and offsets on this device');
    } catch { toasts.error('Couldn’t save the view'); }
  }
  function restore() {
    clear();
    try {
      const raw = localStorage.getItem(storage);
      if (!raw) return void toasts.info('No saved window for this topic');
      const parsed = safeJsonParseResult<{start:number;end:number;headers:boolean;offsets:{partition:number;offset:number}[]}>(raw);
      if (!parsed.ok) throw parsed.error;
      const view = parsed.value;
      if (!Number.isFinite(view.start) || !Number.isFinite(view.end) || view.end < view.start) throw new Error();
      if (!Array.isArray(view.offsets) || view.offsets.length > 250 || !view.offsets.every((p: {partition:number;offset:number}) =>
        Number.isSafeInteger(p.partition) && Number.isSafeInteger(p.offset) && p.partition >= 0 && p.offset >= 0)) throw new Error();
      from = local(view.start); to = local(view.end); headers = view.headers === true;
      query = '';
      void inspect(headers ? undefined : view.offsets);
    } catch { toasts.error('Couldn’t load this saved view'); }
  }
</script>

<details bind:open={opened}>
  <summary>Sample and time window</summary>
  {#if summary}
    <p>Across partitions, each read merges the next records by timestamp. Missing times sort first. Equal times use partition then offset. Within a partition offsets always win, even if clocks move backwards.</p>
    {#if messages.length}
      <table>
        <thead><tr><th>Partition</th><th>Rows</th><th>Distinct keys</th><th>No key</th><th>&lt;1 min</th><th>1–60 min</th><th>1–24 h</th><th>≥1 d</th><th>Future or unknown</th></tr></thead>
        <tbody>{#each summary.parts as [id, p]}
          <tr><td>{id}</td><td>{p.count}</td><td>{p.keys.size}</td><td>{p.missing}</td>{#each p.ages as n}<td>{n}</td>{/each}</tr>
        {/each}</tbody>
      </table>
      <p>Up to 5,000 displayed records. Distinct keys use available bytes or displayed text after masking.</p>
      {#each summary.errors as [id, n]}<p class="warning">Schema #{id} · {plural(n, 'decode failure')}</p>{/each}
    {/if}
    <div class="controls">
      <label>From UTC <input type="datetime-local" bind:value={from} oninput={clear} /></label>
      <label>Until UTC <input type="datetime-local" bind:value={to} oninput={clear} /></label>
      <label><input type="checkbox" bind:checked={headers} onchange={clear} /> Headers only</label>
      <button type="button" class="btn small" disabled={busy || !valid} onclick={() => void inspect()}>Read window</button>
      <button type="button" class="btn small" disabled={!sample} onclick={save}>Save view</button>
      <button type="button" class="btn small" disabled={busy} onclick={restore}>Reopen saved view</button>
    </div>
    <p>All partitions · up to 250 records from the start, excluding the end. Saved views store times and offsets only. Header searches rerun the window.</p>
    {#if from && to && !valid}<p>Choose an end time after the start.</p>{/if}
    <LoadState variant="compact" what="time window" loading={busy} error={problem} empty={!sample} onretry={() => void inspect()} />
    {#if sample}
      <p>{sample.length} in range{truncated ? ' · Partial read or offsets unavailable' : ''}</p>
      {#if headers}
        <input dir="auto" type="search" bind:value={query} aria-label="Filter headers by key or value" placeholder="Filter header name or value" />
        <p>{plural(matching.length, 'matching header')} · showing up to 250</p>
        {#each matching.slice(0,250) as h}<div>P{h.partition} @ {h.offset} · {h.key} · {h.value}</div>{/each}
      {:else}
        {#each sample as m}<div>P{m.partition} @ {m.offset} · {m.timestamp_ms} · {m.value?.text.slice(0, 160) ?? '∅'}</div>{/each}
      {/if}
    {/if}
  {/if}
</details>
<style>
  details { padding: 6px 12px; font-size: var(--fs-xs); max-block-size: 40vh; overflow: auto; border-block-end: 1px solid var(--border); overflow-wrap: anywhere; }
  summary { cursor: pointer; }
  p { color: var(--text-dim); }
  .warning { color: var(--warning); }
  table { border-collapse: collapse; inline-size: 100%; }
  th, td { font-weight: 500; padding: 4px; text-align: start; border-block-end: 1px solid var(--border); }
  .controls { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
  input { max-inline-size: 100%; }
</style>
