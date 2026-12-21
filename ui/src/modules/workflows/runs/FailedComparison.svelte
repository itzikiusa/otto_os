<script lang="ts">
  import { api } from '../../../lib/api/client';
  import type { WorkflowGraph, WorkflowRun, RunListPage } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { plural } from '../../../lib/plural';
  import { formatDate } from '../../../lib/intlCache';
  import { loadErrorText } from '../../../lib/loadError';
  import { runRoutePath } from '../runRoute';
  import { divergentStep } from './runEvidence';

  let { run, graph, nodeName, onopenstep }: {
    run: WorkflowRun;
    graph: WorkflowGraph;
    nodeName: (id: string) => string;
    onopenstep: (id: string) => void;
  } = $props();

  let open = $state(false);
  let candidates = $state.raw<RunListPage['items'] | null>(null);
  let selected = $state('');
  let other = $state.raw<WorkflowRun | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);
  $effect(() => {
    void retry;
    if (!open) return;
    const ac = new AbortController();
    error = null;
    other = null;
    const query = new URLSearchParams({ workflow_id: run.workflow_id, status: 'error', limit: '50' });
    const request = selected
      ? api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(selected)}`, ac.signal).then(value => {
          if (ac.signal.aborted) return;
          if (value.status !== 'error' || value.workflow_id !== run.workflow_id || value.workspace_id !== run.workspace_id) {
            error = 'That run is no longer a failed run of this workflow.';
          } else other = value;
        })
      : api.get<RunListPage>(`/workspaces/${encodeURIComponent(run.workspace_id)}/workflow-runs?${query}`, ac.signal).then(page => {
          if (ac.signal.aborted) return;
          candidates = page.items.filter(i => i.id !== run.id && i.status === 'error' && i.workflow_id === run.workflow_id);
          selected = candidates[0]?.id ?? '';
        });
    request.catch(e => { if (!ac.signal.aborted) error = loadErrorText(e); });
    return () => ac.abort();
  });
  const diff = $derived(other && divergentStep(graph, run, other));
</script>

<details bind:open>
  <summary>Compare failed runs</summary>
  {#if candidates?.length}
    <label>Compare with
      <select bind:value={selected}>
        {#each candidates as c (c.id)}
          <option value={c.id}>{formatDate(c.started_at, { dateStyle: 'medium', timeStyle: 'short' })} · #{c.id.slice(-8)}</option>
        {/each}
      </select>
    </label>
  {/if}
  {#if error || !candidates || (selected && !other)}
    <LoadState variant="compact" what="failed runs" loading={!error} {error} empty onretry={() => retry++} />
  {:else if !candidates.length}
    <p>No other failed runs found.</p>
  {:else if other}
    {#if run.workflow_version !== other.workflow_version}
      <p>Different workflow versions. Comparing matching step IDs in this version’s dependency order.</p>
    {/if}
    {#if diff}
      <p>First difference · <strong>{nodeName(diff.id)}</strong> · {diff.reason}</p>
      <p>{#if diff.left}<button type="button" class="btn small" onclick={() => diff && onopenstep(diff.id)}>This run · {diff.left.status} · {plural(diff.left.attempts ?? 1, 'attempt')}</button>{:else}Missing here{/if}
        {#if diff.right}<a href="#/{runRoutePath(run.workflow_id, other.id, diff.id)}">Other run · {diff.right.status} · {plural(diff.right.attempts ?? 1, 'attempt')}</a>{:else}Missing there{/if}</p>
    {:else}
      <p>Recorded step outcomes, attempts, errors and outputs match.</p>
    {/if}
  {/if}
</details>

<style>
  summary { cursor: pointer; font-weight: 500; padding-block: var(--sp-2); }
  select { display: block; max-inline-size: 100%; margin-block: var(--sp-2); }
  p { margin-block: var(--sp-2); }
  a { color: var(--accent-text); }
  @media (max-width: 640px) { summary { min-block-size: 36px; } }
</style>
