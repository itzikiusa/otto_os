<script lang="ts">
  // Progress events omit output bodies. Fetch one snapshot on demand.
  import Modal from '../../../lib/components/Modal.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { api } from '../../../lib/api/client';
  import type { WorkflowGraph, WorkflowRun } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';
  import { loadErrorText } from '../../../lib/loadError';
  import { runEvidence } from './edgeEvidence';

  interface Props {
    runId: string;
    graph: WorkflowGraph;
    onclose: () => void;
    onopen: (id: string | null) => void;
  }
  let { runId, graph, onclose, onopen }: Props = $props();
  let retry = $state(0);
  let error = $state<string | null>(null);
  let report = $state.raw<ReturnType<typeof runEvidence> | null>(null);
  let query = $state('');
  let limit = $state(60);
  const labels = $derived(new Map(graph.nodes.map(n => [n.id, n.name || n.kind])));
  const name = (id: string | null) => id === null ? 'Run input' : labels.get(id) ?? id;
  const visible = $derived(report?.nulls.filter(n => `${n.path} ${name(n.id)}`.toLowerCase().includes(query.trim().toLowerCase())) ?? []);
  const before = { missing: 'Field added as null', present: 'Changed to null', input: 'Already null at start', unknown: 'Earlier value unknown' };
  $effect(() => {
    void retry;
    const id = runId;
    const pinned = graph;
    report = null;
    error = null;
    const ac = new AbortController();
    api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(id)}`, ac.signal)
      .then(run => {
        if (!ac.signal.aborted && run.id === id) report = runEvidence(run, pinned);
      })
      .catch(e => { if (!ac.signal.aborted) error = loadErrorText(e); });
    return () => ac.abort();
  });
</script>

<Modal title="Branches and null values" width={680} {onclose}>
  <span class="sr-only" role="status">{query ? plural(visible.length, 'matching path') : ''}</span>
  <LoadState what="run details" loading={!report && !error} {error} empty={!report} onretry={() => retry++}>
    {#if report}
      <div class="evidence" data-testid="wf-run-evidence">
        <p>{plural(report.retries, 'retry', 'retries')} · {plural(report.effects.length, 'external step')} attempted</p>
        {#if report.effects.length}
          <details>
            <summary>External steps</summary>
            <p>Attempts include retries. Each step may make multiple calls.</p>
            {#each report.effects as effect (effect.id)}
              <div class="evidence-row">
                <button type="button" class="btn ghost small" onclick={() => onopen(effect.id)}>{name(effect.id)}</button>
                <span>{effect.badge} · {plural(effect.attempts, 'attempt')}</span>
              </div>
            {/each}
          </details>
        {/if}
        <section>
          <h3>Branch decisions</h3>
          {#each report.branches as edge (edge.id)}
            <div class="evidence-row">
              <span class="state" class:held={edge.state === 'Held'} class:matched={edge.state === 'Matched'}>{edge.state}</span>
              <div>
                <button type="button" class="btn ghost small" onclick={() => onopen(edge.source)}>{name(edge.source)}</button>
                to {name(edge.target)}
                <code dir="ltr">{edge.condition}</code>
                <p>{edge.reason}</p>
              </div>
            </div>
          {:else}
            <p>No conditional connections in this version.</p>
          {/each}
        </section>
        <section>
          <h3>Where nulls first appear</h3>
          {#if report.nulls.length}
            <p>Follows the same field path through connected steps. Renamed fields start a new path.</p>
            <input type="search" dir="auto" aria-label="Filter nulls by path or step" placeholder="Filter by path or step" bind:value={query} oninput={() => limit = 60} />
            {#each visible.slice(0, limit) as entry (entry)}
              <div class="evidence-row">
                <div>
                  <code dir="ltr">{entry.path}</code>
                  <p>{before[entry.before]}{entry.count > 1 ? ` · seen ${entry.count} times` : ''}</p>
                </div>
                <button type="button" class="btn ghost small" onclick={() => onopen(entry.id)}>{name(entry.id)}</button>
              </div>
            {:else}
              <p>No paths match this filter.</p>
            {/each}
            {#if visible.length > limit}<button type="button" class="btn small" onclick={() => limit += 60}>Show more paths</button>{/if}
          {:else}
            <p>No explicit null values found in the scanned data.</p>
          {/if}
          {#if report.limited}<p class="held">Some data exceeded the scan limit. Open the step output to inspect it directly.</p>{/if}
        </section>
      </div>
    {/if}
  </LoadState>
  {#snippet footer()}
    <button type="button" class="btn" onclick={() => retry++} disabled={!report}>Refresh</button>
    <button type="button" class="btn" onclick={onclose}>Close</button>
  {/snippet}
</Modal>

<style>
  .evidence { display: grid; gap: var(--sp-4); font-size: var(--fs-s); overflow-wrap: anywhere; }
  h3, p { margin: 0; }
  h3 { font-size: var(--fs-m); margin-block-end: var(--sp-2); }
  p { color: var(--text-dim); }
  summary { cursor: pointer; }
  .evidence-row {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    border-block-start: 1px solid var(--border);
  }
  .evidence-row > div { flex: 1 1 16em; min-inline-size: 0; }
  .evidence-row button { color: var(--accent-text); white-space: normal; block-size: auto; overflow-wrap: anywhere; }
  code { display: block; font-family: var(--font-mono); margin-block: var(--sp-1); }
  .state { flex: 0 0 6em; font-weight: 500; }
  .matched { color: var(--success); }
  .held { color: var(--warning); }
  input {
    inline-size: 100%;
    margin-block: var(--sp-4);
    padding: var(--sp-3) var(--sp-4);
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    font: inherit;
  }
  @media (max-width: 640px) {
    .evidence-row button, summary, input { min-block-size: 36px; }
  }
</style>
