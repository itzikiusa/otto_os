<script lang="ts">
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { jobLabel } from './jenkinsModel';
  import { resolveRenamedOpenTarget } from '../insights/opsAndWatch';
  import type { JobRename } from './jobRename.svelte';

  let { rename, selected, jobError, selectJob, onretry }: {
    rename: JobRename;
    selected: string;
    jobError: string;
    selectJob: (job: string, build?: number) => Promise<void>;
    onretry: () => void;
  } = $props();

  const renameResolution = $derived(rename.resolution);
  const savedBuildNumber = $derived(renameResolution?.saved_build_number ?? rename.savedBuildNumber);
</script>

{#if renameResolution && (renameResolution.best_match || renameResolution.candidates.length > 0)}
  {@const best = renameResolution.best_match ?? renameResolution.candidates[0]}
  {@const bestTarget = resolveRenamedOpenTarget(best, savedBuildNumber)}
  <div class="rename-banner" data-testid="jk-renamed-job">
    <div class="rename-head">
      <Icon name="info" size={14} />
      <strong>Job “{jobLabel(renameResolution.original_job)}” was not found — it may have been renamed to “{jobLabel(best.full_name)}”</strong>
    </div>
    {#if best.reasons.length > 0}
      <p class="rename-reasons">{best.reasons.join(' · ')} ({best.confidence} confidence)</p>
    {/if}
    <div class="rename-actions">
      <button
        type="button"
        class="btn small primary"
        onclick={() => void selectJob(best.full_name, bestTarget.primaryBuildNumber)}
        data-testid="jk-renamed-job-open"
      >
        Open {jobLabel(best.full_name)}{bestTarget.primaryLabel ? ` ${bestTarget.primaryLabel}` : ''}
      </button>
      {#if bestTarget.offerLatestSeparately && bestTarget.latestBuildNumber !== undefined}
        <button
          type="button"
          class="btn small"
          onclick={() => void selectJob(best.full_name, bestTarget.latestBuildNumber)}
          data-testid="jk-renamed-job-open-latest"
        >
          Open latest (#{bestTarget.latestBuildNumber})
        </button>
      {/if}
      {#each renameResolution.candidates.filter((c) => c.full_name !== best.full_name).slice(0, 3) as alt (alt.full_name)}
        {@const altTarget = resolveRenamedOpenTarget(alt, savedBuildNumber)}
        <button
          type="button"
          class="btn small ghost"
          onclick={() => void selectJob(alt.full_name, altTarget.primaryBuildNumber)}
        >
          Open {jobLabel(alt.full_name)}{altTarget.primaryLabel ? ` ${altTarget.primaryLabel}` : ''}
        </button>
      {/each}
    </div>
  </div>
{:else if rename.loading}
  <p class="queued">Checking whether “{jobLabel(selected)}” was renamed…</p>
{/if}
<LoadState variant="page" empty what={selected} error={jobError} {onretry} />

<style>
  .queued { display: flex; align-items: center; gap: 6px; margin: 0; padding: 8px 16px; font-size: var(--fs-s); color: var(--text-dim); border-bottom: 1px solid var(--separator); }
  .rename-banner {
    margin-block: 10px 0;
    margin-inline: 16px;
    padding-block: 10px;
    padding-inline: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--fs-s);
  }
  .rename-head {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--text);
  }
  .rename-reasons {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .rename-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
</style>
