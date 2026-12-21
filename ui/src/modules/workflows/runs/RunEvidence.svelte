<script lang="ts">
  import { api } from '../../../lib/api/client';
  import type { WorkflowGraph, WorkflowRun, WorkflowRunQueue } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { formatCount, formatSeconds, formatUsd } from '../../../lib/metric-format';
  import { plural } from '../../../lib/plural';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { dependencyPath, queueForecast, retryTimings, scriptSources, usageRows } from './runEvidence';
  import FailedComparison from './FailedComparison.svelte';

  let { run, graph, nodeName, onopenstep }: {
    run: WorkflowRun;
    graph: WorkflowGraph | null;
    nodeName: (id: string) => string;
    onopenstep: (id: string) => void;
  } = $props();

  const active = usePageActive();
  let queue = $state.raw<WorkflowRunQueue | null>(null);
  let queueError = $state<string | null>(null);
  let refresh = $state(0);
  $effect(() => {
    void refresh;
    if (run.status !== 'pending' || !active()) return;
    const controller = new AbortController();
    const path = `/workspaces/${encodeURIComponent(run.workspace_id)}/workflow-runs/queue`;
    let timer: ReturnType<typeof setTimeout>;
    async function read() {
      try {
        const result = await api.bg.get<WorkflowRunQueue>(path, controller.signal);
        if (!controller.signal.aborted) {
          queue = result;
          queueError = null;
        }
      } catch (e) {
        if (!controller.signal.aborted) queueError = loadErrorText(e);
      }
      if (!controller.signal.aborted) timer = setTimeout(read, 5000);
    }
    void read();
    return () => { controller.abort(); clearTimeout(timer); };
  });
  const forecast = $derived(queue && queueForecast(queue, run.id, run.overview?.typical_ms));

  // A live summary omits child usage and step bodies. Read once on opening
  // the details, never on every revision of a running workflow.
  let open = $state(false);
  let snapshot = $state.raw<WorkflowRun | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);
  const finished = $derived(run.status !== 'pending' && run.status !== 'running');
  $effect(() => {
    void retry;
    void finished;
    if (!open || !run.summary) return;
    const controller = new AbortController();
    error = null;
    snapshot = null;
    api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(run.id)}`, controller.signal)
      .then(value => { if (!controller.signal.aborted) snapshot = value; })
      .catch(e => { if (!controller.signal.aborted) error = loadErrorText(e); });
    return () => controller.abort();
  });
  const full = $derived(run.summary ? snapshot : run);
  const path = $derived(finished && full && graph ? dependencyPath(graph, full.nodes) : null);
  const scripts = $derived(full && graph ? scriptSources(graph, full) : []);
  const usage = $derived(full ? usageRows(full.nodes) : []);
  const priced = $derived(usage.flatMap(u => u.cost == null ? [] : [u.cost]));
  const retries = $derived(retryTimings(run.nodes));
  const total = $derived(run.overview?.usage);
</script>

{#if run.status === 'pending'}
  {#if queueError}
    <LoadState what="run queue" variant="compact" error={queueError} empty onretry={() => refresh++} />
  {:else if forecast}
    <div class="queue">
      <strong>{forecast.ahead} ahead · {forecast.long ? 'Long runs' : 'Standard runs'}</strong>
      {#if forecast.busy != null && forecast.cap != null}
        <p>{forecast.busy} of {forecast.cap} slots occupied across workspaces.</p>
      {/if}
      {#if forecast.wait != null}
        <p>{forecast.wait === 0 ? 'A slot is available.' : `Estimated wait about ${formatSeconds(forecast.wait / 1000)}, assuming steady turnover at this workflow’s typical duration.`}</p>
      {:else}
        <p>Too little timing or occupancy data to estimate the wait.</p>
      {/if}
    </div>
  {/if}
{:else}
  <details class="evidence" bind:open>
    <summary>Run details{#if total && (total.input_tokens || total.output_tokens || total.cost_usd != null)} · {formatCount(total.input_tokens + total.output_tokens)} tokens{#if total.cost_usd != null} · {formatUsd(total.cost_usd)} priced{/if}{/if}</summary>
    {#if open}
      {#each retries as timing}
        <p class:warning={timing.delay >= timing.remaining}>{nodeName(timing.id)} · Attempt {timing.attempt} of {timing.max} · {formatSeconds(timing.delay / 1000)} backoff with {formatSeconds(timing.remaining / 1000)} of active time left when scheduled.{timing.delay >= timing.remaining ? ' The delay reaches the deadline.' : ''}</p>
      {/each}
      {#if !full}
        <LoadState what="step details" variant="compact" {error} loading={!error} empty onretry={() => retry++} />
      {:else}
        {#if !finished && run.summary}
          <p>Snapshot of recorded usage <button type="button" class="btn small ghost" onclick={() => retry++}>Refresh</button></p>
        {/if}
        {#if usage.length}
          <h3>Measured usage</h3>
          {#each usage as u (u.id)}
            <p><button type="button" class="btn small ghost" onclick={() => onopenstep(u.id)}>{nodeName(u.id)}</button> · {u.status} · {plural(u.attempts, 'attempt')}</p>
            <p>{plural(u.turns, 'turn')}{u.children ? ` + ${plural(u.children, 'child thread')}` : ''} · {formatCount(u.tokens)} tokens{u.incomplete ? ' (partial)' : ''}{u.cost != null ? ` · ${formatUsd(u.cost)}` : ''}{u.unpriced ? ' · Unpriced usage' : ''}</p>
          {/each}
          {#if priced.length}
            <p>Reported cost {formatUsd(priced.reduce((a, b) => a + b, 0))}{usage.some(u => u.unpriced) ? ' · Excludes unpriced usage' : ''}</p>
          {/if}
        {:else}
          <p>No measured usage recorded.</p>
        {/if}
        {#if path?.ids.length}
          <h3>Slowest dependency path · {formatSeconds(path.ms / 1000)}</h3>
          <p>Sum of recorded step durations, including retries.</p>
          <ol>{#each path.ids as id (id)}<li><button type="button" class="btn small ghost" onclick={() => onopenstep(id)}>{nodeName(id)}</button></li>{/each}</ol>
        {/if}
        {#if !graph}
          <p>The pinned definition is unavailable. Script commands and dependency paths cannot be verified.</p>
        {/if}
        {#each scripts as script}
          <details>
            <summary>{nodeName(script.id)}{script.inner ? ` · Loop step ${script.inner}` : ''} · Script from version {run.workflow_version}</summary>
            <pre dir="ltr">{script.command}</pre>
          </details>
        {/each}
        {#if run.status === 'error' && graph}
          <FailedComparison run={full} {graph} {nodeName} {onopenstep} />
        {/if}
      {/if}
    {/if}
  </details>
{/if}

<style>
  .queue, .evidence {
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
    border-block-start: 1px solid var(--separator);
    padding-block-start: var(--sp-3);
    min-inline-size: 0;
  }
  summary { cursor: pointer; font-weight: 500; padding-block: var(--sp-2); }
  h3 { margin: var(--sp-4) 0 var(--sp-2); font-size: var(--fs-s); }
  p, ol { margin-block: var(--sp-2); color: var(--text-dim); }
  ol { padding-inline-start: var(--sp-6); }
  .warning { color: var(--warning); }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; }
  @media (max-width: 640px) { summary { min-block-size: 36px; } }
</style>
