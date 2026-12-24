<script lang="ts">
  // The steps of a reading. The daemon says which one is running, and how many
  // of the files are read; the other steps have nothing to count.
  import Icon from '../../../lib/components/Icon.svelte';
  import { announceEdge } from '../../../lib/announce.svelte';
  import type { RepoJob } from '../../../lib/api/types';
  import { readLine, STAGES, stepState } from './repoModel';

  let { job }: { job: RepoJob } = $props();
  const line = $derived(readLine(job));
  const say = announceEdge();
  $effect(() => say(STAGES.find((s) => s.id === job.stage)?.label));
</script>

<p class="where mono ellipsis" dir="ltr" title={job.root_path}>{job.root_path}</p>
<ol class="steps">
  {#each STAGES as step (step.id)}
    {@const at = stepState(step.id, job.stage)}
    <li class={at} aria-current={at === 'now' ? 'step' : undefined}>
      {#if at === 'now'}<span class="spinner" aria-hidden="true"></span>{:else if at === 'done'}<Icon name="check" size={14} />{:else}<Icon name="dot" size={14} />{/if}
      {step.label}
    </li>
    {#if at === 'now' && line}
      <li class="read">
        <div class="track" role="progressbar" aria-label={step.label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={job.percent ?? 0} aria-valuetext={line}>
          <div class="fill" style:inline-size="{job.percent ?? 0}%"></div>
        </div>
        <span>{line}</span>
      </li>
    {/if}
  {/each}
</ol>
<p class="note">You can close this. Otto keeps reading and tells you when it is done. Nothing is saved until you review it.</p>

<style>
  .where { margin: 0 0 8px; font-size: var(--fs-s); color: var(--text-dim); }
  .steps { list-style: none; margin: 0; padding: 0; font-size: var(--fs-m); }
  .steps li { display: flex; align-items: center; gap: 8px; min-block-size: 32px; }
  .steps li.read { padding-inline-start: 22px; font-size: var(--fs-s); color: var(--text-dim); }
  .track { flex: 1; block-size: 4px; border-radius: 2px; background: var(--separator); overflow: hidden; }
  .fill { block-size: 100%; background: var(--accent); }
  .steps li.later { color: var(--text-dim); }
  .steps li.now { font-weight: 500; }
  .steps li.done :global(svg) { color: var(--success); }
  .note { margin: 10px 0 0; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5; }
</style>
