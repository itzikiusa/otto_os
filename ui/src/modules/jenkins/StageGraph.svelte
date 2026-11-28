<script lang="ts">
  // Horizontal stage graph (design §3): one column per stage, a stage's
  // parallel branches stacked in its column. Each stage is a button; the
  // selected one's log is shown below ("this stage"). Status is an icon and a
  // word in the accessible name, never colour alone.
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import type { JenkinsStage } from '../../lib/api/types';
  import { durationText, stageStatus } from './jenkinsModel';

  interface Props {
    stages: JenkinsStage[];
    selected: string | null;
    onselect: (s: JenkinsStage) => void;
  }
  let { stages, selected, onselect }: Props = $props();

  const ICON: Record<string, IconName> = { succeeded: 'check', failed: 'x', unstable: 'warning', waiting: 'pause', aborted: 'stop', queued: 'clock', skipped: 'minus' };
</script>

{#snippet box(s: JenkinsStage)}
  {@const st = stageStatus(s.status)}
  <button
    type="button"
    class="stage tone-{st.tone}"
    class:sel={s.id === selected}
    aria-pressed={s.id === selected}
    aria-label="{s.name}: {st.label}, {durationText(s.duration_ms)}"
    title="{s.name} · {st.label} · {durationText(s.duration_ms)}"
    data-testid="jk-stage"
    data-stage={s.name}
    data-status={st.key}
    onclick={() => onselect(s)}
  >
    {#if st.live}<span class="spinner" style:--spinner-size="12px" aria-hidden="true"></span>{:else}<span class="st-icon"><Icon name={ICON[st.key] ?? 'dot'} size={12} /></span>{/if}
    <span class="st-name">{s.name}</span>
    <span class="st-dur">{durationText(s.duration_ms)}</span>
  </button>
{/snippet}

<div class="graph" role="group" aria-label="Stages" data-testid="jk-stages">
  {#each stages as s, i (s.id)}
    {#if i > 0}<span class="link" aria-hidden="true"></span>{/if}
    <div class="col">
      {#if s.children.length > 0}
        {@render box(s)}
        <div class="branches">
          {#each s.children as b (b.id)}{@render box(b)}{/each}
        </div>
      {:else}
        {@render box(s)}
      {/if}
    </div>
  {/each}
</div>

<style>
  .graph {
    display: flex;
    align-items: flex-start;
    gap: 0;
    overflow-x: auto;
    padding: 8px 16px 10px;
    scrollbar-width: thin;
  }
  .col {
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex: none;
  }
  .branches {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-inline-start: 12px;
    border-inline-start: 1px solid var(--separator);
  }
  .link {
    flex: none;
    width: 16px;
    height: 1px;
    margin-top: 14px;
    background: var(--separator);
  }
  .stage {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 120px;
    max-width: 220px;
    min-height: 30px;
    padding: 4px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-s);
    cursor: pointer;
    text-align: start;
  }
  .stage:hover {
    background: var(--hover);
  }
  .stage.sel {
    border-color: var(--accent-solid);
    background: var(--accent-soft);
  }
  .st-name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .st-dur {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .st-icon {
    display: inline-flex;
    flex: none;
  }
  .tone-success .st-icon {
    color: var(--success);
  }
  .tone-danger .st-icon {
    color: var(--danger);
  }
  .tone-danger {
    border-color: color-mix(in srgb, var(--danger) 45%, var(--border));
  }
  .tone-warning .st-icon {
    color: var(--warning);
  }
  .tone-info .st-icon {
    color: var(--info);
  }
  .tone-neutral .st-icon {
    color: var(--text-dim);
  }
</style>
