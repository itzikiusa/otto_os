<script lang="ts">
  import type { WorkflowRun, WorkflowCheckpoint } from '../../../lib/api/types';
  import { copyWithToast } from '../../../lib/clipboard';
  import { activatePathLink } from '../../../lib/pathLinks/open';
  import { isHttpUrl } from '../../../lib/browserDeepLink';
  import { evidenceRounds } from './goalEvidence';
  import type { CriterionRow } from './goalCheck';

  let { run, rows, checkpoints }: {run: WorkflowRun; rows: readonly CriterionRow[]; checkpoints?:readonly WorkflowCheckpoint[]} = $props();
  const rounds = $derived(evidenceRounds(rows, checkpoints ?? run.checkpoints));
  const key = $derived(`otto.goal.reference.${run.workspace_id}.${run.id}`);
  let pinned = $state(0);
  $effect(() => {
    try { pinned = Number(localStorage.getItem(key)) || 0; } catch { pinned = 0; }
  });
  function pin(index: number) {
    pinned = pinned === index ? 0 : index;
    try {
      if (pinned) localStorage.setItem(key, String(pinned));
      else localStorage.removeItem(key);
    } catch { /* Keep the comparison for this view. */ }
  }
  const reference = $derived(rounds.find((r) => r.iteration === pinned));
  const sources = $derived.by(() => {
    const raw = (run.input as { goal?: {sources?: unknown} } | null)?.goal?.sources;
    return Array.isArray(raw) ? raw.filter((s): s is string => typeof s === 'string') : [];
  });
  const bundle = $derived(JSON.stringify({
    run: run.id, workflow: run.workflow_id, version: run.workflow_version, revision: run.rev,
    sources, reference: reference?.iteration, criteria: rows, rounds,
  }, null, 2));
</script>

<details class="evidence">
  <summary>Review evidence{rounds.length ? ` · ${rounds.length} checks` : ''}</summary>
  {#if sources.length}
    <h4>Research sources</h4>
    {#each sources as source, i (i)}
      {#if isHttpUrl(source)}
        <a href={source} target="_blank" rel="noreferrer noopener">{source}</a>
      {:else}
        <button class="link" type="button" title="Open source file" onclick={() => void activatePathLink({path:source}, {workspaceId:run.workspace_id})}>{source}</button>
      {/if}
    {/each}
  {/if}
  {#if reference}
    <h4>Latest against iteration {reference.iteration}</h4>
    {#each reference.observations as before (before.key)}
      {@const after = rounds[0]?.observations.find((r) => r.key === before.key)}
      <p>{before.label} · {before.met ? 'Met' : 'Unmet'} {before.value ?? ''} → {after ? (after.met ? 'Met' : 'Unmet') : 'No result'} {after?.value ?? ''}</p>
    {/each}
  {/if}
  {#each rounds as round (round.iteration)}
    <div class="attempt">
      <strong>Iteration {round.iteration}</strong>
      <span>{round.blockers.length ? `Unmet · ${round.blockers.join(' · ')}` : 'Recorded required checks passed'}</span>
      <button class="btn small" type="button" aria-pressed={pinned === round.iteration} onclick={() => pin(round.iteration)}>
        {pinned === round.iteration ? 'Unpin' : 'Pin reference'}
      </button>
    </div>
    {#each round.observations as observation (observation.key)}
      {#if observation.failure}<pre>{observation.label} · {observation.failure}</pre>{/if}
    {/each}
  {/each}
  <details>
    <summary>Read-only evidence bundle</summary>
    <p>Includes recorded checks and output excerpts. Review for sensitive details before sharing.</p>
    <pre>{bundle}</pre>
    <button class="btn small" type="button" onclick={() => void copyWithToast(bundle, 'evidence')}>Copy JSON</button>
  </details>
</details>
<style>
  .evidence { font-size: var(--fs-s); overflow-wrap: anywhere; min-inline-size: 0; }
  summary { cursor: pointer; font-weight: 500; padding-block: var(--sp-2); }
  .attempt { display: flex; gap: var(--sp-2); align-items: baseline; flex-wrap: wrap; border-block-start: 1px solid var(--border); padding-block: var(--sp-2); }
  .attempt span { flex: 1 1 150px; }
  a, .link { display: block; max-inline-size: 100%; white-space: normal; }
  pre { white-space: pre-wrap; max-block-size: 32vh; overflow: auto; font-size: var(--fs-xs); }
</style>
