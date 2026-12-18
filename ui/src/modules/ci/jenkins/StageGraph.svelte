<script lang="ts">
  // Horizontal stage graph (design §3): one column per stage, a stage's
  // parallel branches stacked in its column, their own stages (a matrix
  // cell's) nested below them, any depth. With Graph View each stage is a
  // button and the selected one's log is shown below ("this stage"), scrolled
  // into view; without it (onselect absent) the boxes are plain. Status is an
  // icon and a word in the accessible name, never colour alone. A graph wider
  // than its pane fades at the edge it scrolls to (as the shared Tabs strip).
  import { createRafCoalescer } from '../../../lib/rafCoalesce';
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import type { JenkinsStage } from '../../../lib/api/types';
  import { durationText, stageAccessibleLabel, stageStatus, stageTooltip } from './jenkinsModel';
  import { now } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';

  interface Props {
    stages: JenkinsStage[];
    selected: string | null;
    /** Absent: the controller has no stage logs (Stage View only). */
    onselect?: (s: JenkinsStage) => void;
  }
  let { stages, selected, onselect }: Props = $props();

  let graph = $state<HTMLElement | null>(null);
  let fadeStart = $state(false);
  let fadeEnd = $state(false);
  function edges(): void {
    if (!graph) return;
    const x = Math.abs(graph.scrollLeft);
    fadeStart = x > 1;
    fadeEnd = x + graph.clientWidth < graph.scrollWidth - 1;
  }
  $effect(() => {
    void stages;
    if (!graph) return;
    edges();
    const scheduleEdges = createRafCoalescer(edges);
    const ro = new ResizeObserver(scheduleEdges);
    ro.observe(graph);
    return () => { scheduleEdges.cancel(); ro.disconnect(); };
  });
  $effect(() => {
    if (selected) graph?.querySelector('.stage.sel')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });

  // Graph View gives a running stage no duration: count from its start.
  const took = (s: JenkinsStage, live?: boolean) => durationText(live && !s.duration_ms && s.start_ms ? Math.max(0, now() - s.start_ms) : s.duration_ms);

  const ICON: Record<string, IconName> = { succeeded: 'check', failed: 'x', unstable: 'warning', waiting: 'pause', aborted: 'stop', queued: 'clock', skipped: 'minus' };
</script>

{#snippet face(s: JenkinsStage, st: ReturnType<typeof stageStatus>)}
  {#if st.live}<span class="spinner" style:--spinner-size="12px" aria-hidden="true"></span>{:else}<span class="st-icon"><Icon name={ICON[st.key] ?? 'dot'} size={12} /></span>{/if}
  <span class="st-name">{s.name}</span>
  <span class="st-dur">{took(s, st.live)}</span>
{/snippet}

{#snippet box(s: JenkinsStage, ancestors: readonly string[])}
  {@const st = stageStatus(s.status)}
  {@const dur = took(s, st.live)}
  {@const label = stageAccessibleLabel(ancestors, s.name, st.label, dur)}
  {@const tip = stageTooltip(ancestors, s.name, st.label, dur)}
  {#if onselect}
    <button
      type="button"
      class="stage tone-{st.tone}"
      class:sel={s.id === selected}
      aria-pressed={s.id === selected}
      aria-label={label}
      title={tip}
      data-testid="jk-stage"
      data-stage={s.name}
      data-status={st.key}
      onclick={() => onselect(s)}
    >{@render face(s, st)}</button>
  {:else}
    <span class="stage plain tone-{st.tone}" role="img" aria-label={label} title={tip} data-testid="jk-stage" data-stage={s.name} data-status={st.key}>{@render face(s, st)}</span>
  {/if}
{/snippet}

<!-- A stage and, nested below it, its branches' own stages (any depth). -->
{#snippet nested(list: JenkinsStage[], ancestors: readonly string[])}
  <div class="branches">
    {#each list as b (b.id)}
      {@render box(b, ancestors)}
      {#if b.children.length > 0}{@render nested(b.children, [...ancestors, b.name])}{/if}
    {/each}
  </div>
{/snippet}

<div class="graph" class:phone={viewport.isPhone} class:fade-start={fadeStart} class:fade-end={fadeEnd} role="group" aria-label="Stages" data-testid="jk-stages" bind:this={graph} onscroll={edges}>
  {#each stages as s, i (s.id)}
    {#if i > 0}<span class="link" aria-hidden="true"></span>{/if}
    <div class="col">
      {@render box(s, [])}
      {#if s.children.length > 0}{@render nested(s.children, [s.name])}{/if}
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
  /* On a desktop the stages wrap onto more rows: nothing hides sideways. A
     phone keeps one row that scrolls (design §3), with the edge fades. */
  .graph:not(.phone) {
    flex-wrap: wrap;
    gap: 8px;
  }
  /* Wrapped, a connector would dangle at a row's end. */
  .graph:not(.phone) .link {
    display: none;
  }
  .graph.phone .stage {
    min-height: 44px;
  }
  /* Edge fades (the shared Tabs strip's): a stage hides past this edge. */
  .graph.fade-end {
    -webkit-mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
  }
  .graph.fade-start {
    -webkit-mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
  }
  .graph:dir(rtl).fade-end {
    -webkit-mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
  }
  .graph:dir(rtl).fade-start {
    -webkit-mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
  }
  .graph.fade-start.fade-end {
    -webkit-mask-image: linear-gradient(to right, transparent, var(--text) 28px, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to right, transparent, var(--text) 28px, var(--text) calc(100% - 28px), transparent);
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
  button.stage:hover {
    background: var(--hover);
  }
  .stage.plain {
    cursor: default;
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
