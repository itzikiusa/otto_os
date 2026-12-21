<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { api } from '../../../lib/api/client';
  import type { Workflow, WorkflowRun, RunListItem } from '../../../lib/api/types';
  import { formatDateTime } from '../../../lib/intlCache';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { safeJsonParseObject } from '../../../lib/safeJson';
  import { describeBound } from '../sideEffects';
  import { observedSteps, rehearse, sampleFrom, type Scenario } from './rehearsal';

  let { workflow, input, onclose }: { workflow: Workflow; input: unknown; onclose: () => void } = $props();
  let from = $state('');
  let source = $state('');
  type Recent = Pick<RunListItem, 'id' | 'status' | 'started_at'>;
  let runs = $state.raw<Recent[]>([]);
  let retry = $state(0);
  let loading = $state(true);
  let failed = $state(false);
  let fetching = $state(false);
  let sampleError = $state(false);
  let sampleLabel = $state('');
  let observed = $state.raw<Map<string, string>>();
  let latest: AbortController | undefined;
  onDestroy(() => latest?.abort());
  const original = untrack(() => JSON.stringify({
    ...sampleFrom(workflow.graph, { input: {}, nodes: [] }), input,
  }, null, 2));
  let text = $state(original);
  const scenario = $derived(safeJsonParseObject<Scenario | null>(text, null));
  const valid = $derived(scenario && Object.hasOwn(scenario, 'input') && scenario.outputs
    && typeof scenario.outputs === 'object' && !Array.isArray(scenario.outputs));
  const rows = $derived(valid && scenario ? rehearse(workflow.graph, from, scenario) : []);
  const effects = $derived(rows.flatMap(r => r.effects));
  const total = $derived(effects.reduce((n, effect) => n + (effect.bound?.beforeRetries ?? 0), 0));
  const held = $derived(rows.some(r => r.outcome === 'unresolved' || r.edges.some(e => e.outcome === 'unresolved')));
  $effect(() => {
    void retry;
    const ac = new AbortController();
    loading = true;
    failed = false;
    api.get<Recent[]>(`/workflows/${encodeURIComponent(workflow.id)}/runs?summary=true`, ac.signal)
      .then(data => {
        if (ac.signal.aborted) return;
        runs = data.filter(r => r.status !== 'pending' && r.status !== 'running').slice(0, 30);
        source = runs[0]?.id ?? '';
      })
      .catch(() => { if (!ac.signal.aborted) failed = true; })
      .finally(() => { if (!ac.signal.aborted) loading = false; });
    return () => ac.abort();
  });

  async function loadSample() {
    latest?.abort();
    const ac = latest = new AbortController();
    fetching = true;
    sampleError = false;
    try {
      const run = await api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(source)}`, ac.signal);
      if (ac.signal.aborted) return;
      if (run.workflow_id !== workflow.id || run.workspace_id !== workflow.workspace_id) throw new Error('Wrong scope');
      observed = observedSteps(workflow.graph, run);
      text = JSON.stringify(sampleFrom(workflow.graph, run), null, 2);
      sampleLabel = 'Redacted sample from ' + formatDateTime(run.started_at)
        + (run.workflow_version ? ' · v' + run.workflow_version : '');
    } catch {
      if (!ac.signal.aborted) sampleError = true;
    } finally {
      if (!ac.signal.aborted) fetching = false;
    }
  }
</script>

<Modal title="Rehearse {workflow.name}" width={720} {onclose}>
  <div class="rehearsal" data-testid="wf-rehearsal">
    <p>Local simulation only. No agents run and nothing is sent. Edits stay here until you close.</p>
    <label>Start from
      <select bind:value={from}>
        <option value="">Entire workflow</option>
        {#each workflow.graph.nodes as n (n.id)}
          <option value={n.id}>{n.name || n.kind} · {n.id}</option>
        {/each}
      </select>
    </label>
    <LoadState what="recent runs" variant="compact" {loading} empty={!runs.length}
      error={failed ? 'Enter sample data manually or try again.' : null} onretry={() => retry++}>
      {#snippet emptyView()}No finished runs yet. Enter sample data below.{/snippet}
      <div class="samples">
        <label>Recent run
          <select bind:value={source} disabled={fetching}>
            {#each runs as run (run.id)}
              <option value={run.id}>{formatDateTime(run.started_at)} · {run.status}</option>
            {/each}
          </select>
        </label>
        <button class="btn small" disabled={!source || fetching} onclick={loadSample}>{fetching ? 'Loading sample…' : 'Use redacted sample'}</button>
      </div>
    </LoadState>
    {#if sampleError}
      <LoadState what="the run sample" variant="compact" empty error="Choose another run or try again." onretry={loadSample} />
    {/if}
    <label>{sampleLabel || 'Input and simulated outputs'}
      <textarea dir="ltr" aria-label="Rehearsal data as JSON" rows="9" bind:value={text} disabled={fetching}
        spellcheck="false" aria-invalid={!valid}></textarea>
    </label>
    <p class="hint">Edit <code>input</code> for the starting step and <code>outputs</code> for replies by step ID. Missing fields count as <code>null</code>. A branch that needs a <code>[replace]</code> value waits for you to fill it in.</p>
    <div role="status">
      {#if !valid}
        <span class="problem">Enter a JSON object with input and an outputs object.</span>
      {:else}
        <strong>{effects.length} external {effects.length === 1 ? 'step' : 'steps'} on selected paths · up to {total} {total === 1 ? 'operation' : 'operations'} before retries</strong>
        {#if held}<p class="hold">Some paths remain unresolved. Their operations are excluded.</p>{/if}
      {/if}
    </div>
    <ol>
      {#each rows as row (row.id)}
        <li>
          <strong>{row.name}</strong> · <span class:hold={row.outcome === 'unresolved'}>{row.outcome}</span>
          {#if observed?.has(row.id)}<p class="hint">{observed.get(row.id)}</p>{/if}
          {#if row.reason}<p class="hint">{row.reason}</p>{/if}
          {#each row.effects as effect}
            <p>{#if effect.nodeName !== row.name}{effect.nodeName} · {/if}{effect.summary}</p>
            {#if effect.bound}<p class="hint">{describeBound(effect.bound, effect.kind)}</p>{/if}
          {/each}
          {#each row.edges as edge}
            <p class="edge" class:taken={edge.outcome === 'selected'}>
              {edge.outcome} → {edge.target} {#if edge.condition}<code dir="ltr">{edge.condition}</code>{/if}
            </p>
          {/each}
        </li>
      {/each}
    </ol>
    <p class="hint">Samples omit sensitive fields and shorten lists. Simple comparisons and preset branches use the current graph. Custom expressions and approvals can hold paths. Loops show upper bounds. Counts exclude multiple recipients and calls made by scripts or agents.</p>
  </div>
  {#snippet footer()}
    <button class="btn" disabled={fetching} onclick={() => { text = original; observed = undefined; sampleLabel = ''; sampleError = false; }}>Reset inputs</button>
    <button class="btn primary" onclick={onclose}>Close rehearsal</button>
  {/snippet}
</Modal>

<style>
  .rehearsal { display: grid; gap: var(--sp-3); grid-template-columns: minmax(0, 1fr); overflow-wrap: anywhere; font-size: var(--fs-s); }
  .samples, label { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); min-inline-size: 0; }
  .samples label, select { flex: 1 1 12em; min-inline-size: 0; }
  textarea, select { color: var(--text); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); padding: 6px 8px; font: inherit; }
  textarea { box-sizing: border-box; inline-size: 100%; resize: vertical; font-family: var(--font-mono); }
  p, ol { margin: 0; }
  ol { padding-inline-start: var(--sp-5); }
  li { padding-block: var(--sp-2); border-block-start: 1px solid var(--border); }
  li p { margin-block-start: var(--sp-1); }
  .hint, .edge { color: var(--text-dim); }
  .taken { color: var(--accent-text); }
  .hold { color: var(--warning); }
  .problem { color: var(--danger); }
</style>
