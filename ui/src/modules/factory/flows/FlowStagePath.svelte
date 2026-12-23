<script lang="ts">
  import { untrack } from 'svelte';
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { durationLabel, stepMeta } from './flowModel';

  let { snap, initial }: { snap: FlowRunSnapshot; initial?: string } = $props();
  const uid = $props.id();
  let selected = $state(untrack(() => initial));
  const chosen = $derived(snap.steps.find((s) => s.id === selected));
  const spec = $derived(snap.run.config.steps.find((p) => p.key === chosen?.step_key));
</script>

<div class="path">
  <ol aria-label="Stage order" style:--step-count={Math.max(1, snap.steps.length)}>
    {#each snap.steps as s, i (s.id)}
      {@const now = s.status === 'running' || s.status === 'waiting_input'}
      {@const done = s.status === 'completed'}
      <li class:done class:now class:skipped={s.status === 'skipped'} class:blocked={s.status === 'failed' || s.status === 'waiting_input'}>
        <button type="button" title={s.title} aria-current={now ? 'step' : undefined} data-testid="factory-stage-{s.id}"
          aria-expanded={s.id === selected} aria-controls={uid} onclick={() => selected = selected === s.id ? undefined : s.id}>
          <span class="marker">
            {#if done}<Icon name="check" size={13} />
            {:else if s.status === 'failed'}!
            {:else if s.status === 'skipped'}–
            {:else}{i + 1}{/if}
          </span>
          <strong dir="auto">{s.title}</strong>
          <span>{stepMeta(s.status).label}</span>
        </button>
      </li>
    {/each}
  </ol>
  <div id={uid} data-graph-focus={initial && chosen ? true : undefined}>
    {#if chosen}
      <div class="explain">
        <div class="heading">
          <h3>{chosen.title}</h3>
          <button type="button" class="icon-btn" title="Close stage details" aria-label="Close stage details" onclick={() => selected = undefined}><Icon name="x" size={13} /></button>
        </div>
        <span>{stepMeta(chosen.status).label} · {durationLabel(chosen.active_secs)} worker time · {durationLabel(chosen.lock_wait_secs)} waiting</span>
        <p dir="auto">{chosen.output_summary || spec?.description || 'No summary yet.'}</p>
      </div>
    {/if}
  </div>
</div>

<style>
  .path { container: stages / inline-size; }
  ol { display: grid; list-style: none; margin: 12px 0 16px; padding: 0; grid-template-columns: repeat(min(8, var(--step-count)), minmax(0, 1fr)); row-gap: 10px; }
  li { position: relative; min-inline-size: 0; }
  li:not(:last-child)::before { content: ''; position: absolute; inset-block-start: 16px; inset-inline-start: 50%; inline-size: 100%; border-block-start: 2px solid var(--border); pointer-events: none; }
  li.done::before { border-color: var(--success); }
  li.skipped::before { border-block-start-style: dashed; }
  li button { display: grid; inline-size: 100%; gap: 2px; padding: 4px; background: transparent; border: none; border-radius: var(--radius-s); color: var(--text-dim); font: inherit; font-size: var(--fs-xs); cursor: pointer; justify-items: center; grid-template-columns: minmax(0, 1fr); }
  li button:hover { background: var(--hover); }
  li button[aria-expanded=true] { background: var(--accent-soft); }
  .marker { position: relative; display: grid; place-items: center; margin-block-end: 4px; inline-size: 26px; block-size: 26px; border-radius: 50%; background: var(--surface); border: 2px solid var(--border); font-weight: 600; }
  .now .marker { color: var(--accent-text); border-color: var(--accent-solid); box-shadow: 0 0 0 3px var(--accent-soft); }
  .done .marker { color: var(--success); border-color: var(--success); }
  .blocked .marker { color: var(--warning); border-color: var(--warning); }
  strong { max-inline-size: 100%; font-size: var(--fs-s); font-weight: 500; color: var(--text); overflow-wrap: anywhere; display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; text-wrap: balance; }
  .now strong { color: var(--accent-text); font-weight: 600; }
  h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  .heading { display: flex; justify-content: space-between; align-items: center; gap: 6px; }
  .explain { overflow-wrap: anywhere; margin-block-end: 10px; padding: 10px 14px; border-inline-start: 2px solid var(--accent-solid); background: var(--surface-2); }
  .explain span { color: var(--text-dim); }
  p { white-space: pre-wrap; margin: 6px 0 0; }
  @container stages (width >= 710px) { li:nth-child(8n)::before { display: none; } }
  @container stages (340px <= width < 710px) {
    ol { grid-template-columns: repeat(min(4, var(--step-count)), minmax(0, 1fr)); }
    li:nth-child(4n)::before { display: none; }
  }
  @container stages (width < 340px) {
    ol { grid-template-columns: repeat(min(3, var(--step-count)), minmax(0, 1fr)); }
    li:nth-child(3n)::before { display: none; }
  }
</style>
