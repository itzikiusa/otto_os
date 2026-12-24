<script lang="ts">
  // One line of "What’s left": who, over which period, a meter, what is left,
  // a note and at most one action. The columns are the list's (WhatsLeft), so
  // every line starts them at the same place. Only the meter carries the colour.
  // Narrow, a line folds to three short ones.
  import type { Snippet } from 'svelte';

  interface Meter {
    /** 0–100: what is left of a plan, what is used of a budget. */
    value: number;
    tone: 'ok' | 'warning' | 'danger';
    label: string;
    text: string;
    /** An old reading, or a window that is not in effect: the fill fades. */
    faded?: boolean;
  }
  let { name, period, meter, noMeter, main, note, action, testid }: {
    name?: Snippet; period: string; meter?: Meter;
    /** Names the empty bar of a window that has no number right now. */
    noMeter?: string; main: string;
    note?: Snippet; action?: Snippet; testid?: string;
  } = $props();
</script>

<div class="left-row" class:stale={meter?.faded} data-testid={testid}>
  <div class="who">{@render name?.()}</div>
  <span class="period">{period}</span>
  <div class="gauge">
    {#if meter}
      <div class="bar {meter.tone}" class:faded={meter.faded} role="meter" aria-valuemin="0" aria-valuemax="100"
        aria-valuenow={Math.max(0, Math.min(100, meter.value))} aria-valuetext={meter.text} aria-label={meter.label}>
        <div class="fill" style:inline-size="{Math.max(0, Math.min(100, meter.value))}%"></div>
      </div>
    {:else if noMeter}<div class="bar" role="img" aria-label={noMeter}></div>{/if}
  </div>
  <span class="main">{main}</span>
  <div class="note">{@render note?.()}</div>
  <div class="do">{@render action?.()}</div>
</div>

<style>
  .left-row {
    display: grid;
    grid-column: 1 / -1;
    grid-template-columns: subgrid;
    align-items: center;
    min-block-size: 40px;
    padding-block: var(--sp-2);
    min-inline-size: 0;
    font-size: var(--fs-m);
  }
  .left-row > * { min-inline-size: 0; }
  .who { display: flex; align-items: center; gap: var(--sp-3); }
  .period, .note { font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  .bar { block-size: 6px; border-radius: var(--radius-s); background: var(--separator); overflow: hidden; }
  .fill { block-size: 100%; background: var(--accent-solid); }
  .warning .fill { background: var(--warning); }
  .danger .fill { background: var(--danger); }
  .faded .fill { opacity: 0.55; }
  .do { display: flex; justify-content: flex-end; }
  @container (max-width: 720px) {
    .left-row {
      grid-template-columns: minmax(0, 1fr) auto;
      gap: var(--sp-1) var(--sp-4);
      padding-block: var(--sp-3);
    }
    .who { grid-column: 1; }
    .who:empty { display: none; }
    .period { grid-column: 1; }
    .main { grid-column: 2; grid-row: 1; text-align: end; }
    .gauge { grid-column: 1 / -1; }
    .period:empty, .gauge:empty, .note:empty, .do:empty { display: none; }
    .note { grid-column: 1; }
    .do { grid-column: 2; }
  }
</style>
