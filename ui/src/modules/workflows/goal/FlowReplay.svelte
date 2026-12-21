<script lang="ts">
  import { getFlowRun, listFlowRuns } from '../../../lib/api/thread-flows';
  import type { Criterion, ThreadFlowRun, ThreadFlowCheck } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { addReplay, recordingVersion } from './flowReplay';

  let { workspaceId, criteria = $bindable() }: { workspaceId: string; criteria: Criterion[] } = $props();
  let open = $state(false);
  let runs = $state.raw<ThreadFlowRun[] | null>(null);
  let checks = $state.raw<ThreadFlowCheck[]>([]);
  let id = $state('');
  let loading = $state(false);
  let error = $state('');
  let attempt = $state(0);

  $effect(() => {
    if (!open) return;
    void attempt;
    const controller = new AbortController();
    const signal = controller.signal;
    const selected = id;
    loading = true;
    error = '';
    checks = [];
    const read = selected
      ? getFlowRun(selected, signal).then((result) => {
          if (!signal.aborted && result.run.workspace_id === workspaceId)
            checks = result.checks.filter((c) => c.run_id === selected && recordingVersion(c));
        })
      : listFlowRuns(workspaceId, { limit: 100 }, signal).then((result) => {
          if (!signal.aborted) runs = result.runs;
        });
    read.catch((e) => { if (!signal.aborted) error = loadErrorText(e); })
      .finally(() => { if (!signal.aborted) loading = false; });
    return () => controller.abort();
  });
</script>

<details bind:open>
  <summary>Reuse a recorded flow check</summary>
  {#if runs?.length}
    <label>Recent flow
      <select class="input" bind:value={id}>
        <option value="">Choose a flow</option>
        {#each runs as run (run.id)}
          <option value={run.id}>{run.title} · {run.created_at.slice(0, 10)} · {run.id.slice(0, 8)}</option>
        {/each}
      </select>
    </label>
  {/if}
  {#if loading || error}
    <LoadState what="recorded checks" variant="compact" {loading} {error} empty onretry={() => attempt++} />
  {:else if runs && !runs.length}
    <p>This workspace has no flows.</p>
  {:else if id && !checks.length}
    <p>This flow has no versioned case replay.</p>
  {/if}
  {#each checks as check (check.id)}
    <p>{check.detail} Expected result is “{check.expect}”.</p>
    <pre dir="ltr">{check.command}</pre>
    <p>Review the command and choose the matching repository. Each goal check runs it in the goal’s working directory. Keep the original flow recording available.</p>
    {@const duplicate = criteria.some((c) => c.command === check.command)}
    <button class="btn small" type="button" disabled={duplicate} onclick={() => (criteria = addReplay(criteria, check))}>
      {duplicate ? 'Already included' : 'Add replay as a required check'}
    </button>
  {/each}
</details>
<style>
  summary { cursor: pointer; }
  details { font-size: var(--fs-s); min-inline-size: 0; overflow-wrap: anywhere; }
  select { margin-block-start: var(--sp-1); inline-size: 100%; }
  pre { max-block-size: 25vh; overflow: auto; white-space: pre-wrap; }
</style>
