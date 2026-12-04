<script lang="ts">
  // Gantt / Timeline bar view for a run's steps: shows proportional start/duration
  // bars against the run clock and marks the slowest completed step as a bottleneck.
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { stepDuration } from './runWords';
  import { entrySteps, timeBar, type StepEntry, type StepItem } from './stepOrder';

  interface Props {
    entries: readonly StepEntry[];
    clock: { start: number; end: number };
    now: number;
    selected: { node: string; child: string | null };
    onselect: (node: string, child: string | null) => void;
  }
  let { entries, clock, now, selected, onselect }: Props = $props();

  const flatSteps = $derived(entries.flatMap(entrySteps));
  const stepMs = (s: StepItem): number => {
    if (s.node.duration_ms != null) return s.node.duration_ms;
    if (s.start != null) return Math.max(0, (s.end ?? now) - s.start);
    return 0;
  };

  // Bottleneck depends ONLY on completed steps' recorded durations — decoupled from `now`.
  const bottleneckId = $derived.by(() => {
    let completed = 0;
    let best: StepItem | null = null;
    let bestMs = 0;
    for (const s of flatSteps) {
      if (s.node.status !== 'success' && s.node.status !== 'error') continue;
      completed++;
      const ms =
        s.node.duration_ms != null
          ? s.node.duration_ms
          : s.start != null && s.end != null
            ? Math.max(0, s.end - s.start)
            : 0;
      if (ms > bestMs) {
        bestMs = ms;
        best = s;
      }
    }
    return completed >= 2 && best && bestMs > 0 ? best.id : null;
  });

  const totalSpan = $derived(Math.max(1, clock.end - clock.start));
</script>

<div class="tl-axis" aria-hidden="true">
  <span>0s</span>
  <span>{stepDuration(Math.round(totalSpan / 2))}</span>
  <span>{stepDuration(totalSpan)}</span>
</div>

<ol class="tl-list" data-testid="wf-step-timeline">
  {#each flatSteps as s (s.id)}
    {@const b = timeBar(s, clock)}
    {@const ms = stepMs(s)}
    {@const active = selected.node === s.id && !selected.child}
    {@const slow = bottleneckId === s.id}
    <li>
      <button
        type="button"
        class="tl-row"
        class:on={active}
        class:failed={s.node.status === 'error'}
        aria-current={active ? 'true' : undefined}
        onclick={() => onselect(s.id, null)}
      >
        <div class="tl-head">
          <span class="tl-name ellipsis" dir="auto">
            {#if s.node.status === 'error'}<Icon name="x" size={12} />
            {:else if s.node.status === 'success'}<Icon name="check" size={12} />
            {:else if s.node.status === 'running'}<Icon name="clock" size={12} />{/if}
            {s.name}
            {#if s.node.status === 'error'}<span class="sr-only">, failed</span>
            {:else if s.node.status === 'success'}<span class="sr-only">, done</span>
            {:else if s.node.status === 'running'}<span class="sr-only">, running</span>{/if}
          </span>
          {#if slow}<Badge label="Slowest" tone="warn" />{/if}
          <span class="tl-dur">{ms > 0 ? stepDuration(ms) : s.node.status === 'skipped' ? 'Skipped' : '—'}</span>
        </div>
        <div class="tl-track" aria-hidden="true">
          {#if b}
            <span
              class="tl-bar {s.node.status} {s.node.phase ?? ''}"
              class:slow
              style:inset-inline-start="{b.at}%"
              style:inline-size="{Math.max(b.w, 2)}%"
            ></span>
          {/if}
        </div>
      </button>
    </li>
  {/each}
</ol>

<style>
  .tl-axis {
    display: flex;
    justify-content: space-between;
    padding-inline: var(--sp-3);
    padding-block-end: var(--sp-1);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    border-block-end: 1px solid var(--border);
  }
  .tl-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .tl-row {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    inline-size: 100%;
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .tl-row:hover {
    background: var(--hover);
  }
  .tl-row.on {
    background: var(--accent-soft);
  }
  .tl-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .tl-name {
    flex: 1;
    min-inline-size: 0;
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-s);
  }
  .tl-row.failed .tl-name {
    color: var(--danger);
  }
  .tl-dur {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .tl-track {
    position: relative;
    block-size: 8px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    overflow: hidden;
  }
  .tl-bar {
    position: absolute;
    inset-block: 0;
    border-radius: var(--radius-s);
    background: var(--accent);
  }
  .tl-bar.success {
    background: var(--success);
  }
  .tl-bar.slow {
    background: var(--warning);
  }
  .tl-bar.error {
    background: var(--danger);
  }
  .tl-bar.needs_you {
    background: var(--warning);
  }
  .tl-bar.skipped {
    background: var(--border-strong);
  }
</style>
