<script lang="ts">
  // The row above the schedule: Week | List, and in the week view which seven
  // days are shown and in whose time.
  import Icon from '../../lib/components/Icon.svelte';
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import type { ScheduleView } from './firesNext';

  interface Props {
    view: ScheduleView;
    /** Weeks after this one. The week starts today, so there is no earlier one. */
    week: number;
    tz: string;
    onview: (view: ScheduleView) => void;
    onweek: (week: number) => void;
  }
  let { view, week, tz, onview, onweek }: Props = $props();

  const DAY = 86_400_000;
  // Calendar dates, not hours: a 23 or 25 hour day must not move the label.
  const range = $derived.by(() => {
    const day = getDateTimeFormat('en-CA', { timeZone: tz, year: 'numeric', month: '2-digit', day: '2-digit' }).format(nowMinute());
    const first = Date.parse(`${day}T00:00:00Z`) + week * 7 * DAY;
    const fmt = getDateTimeFormat(undefined, { day: 'numeric', month: 'short', timeZone: 'UTC' });
    return `${fmt.format(first)} – ${fmt.format(first + 6 * DAY)}`;
  });
</script>

<div class="bar">
  <div class="segmented" role="group" aria-label="Schedule view" data-testid="schedule-view">
    <button type="button" aria-pressed={view === 'week'} onclick={() => onview('week')}>Week</button>
    <button type="button" aria-pressed={view === 'list'} onclick={() => onview('list')}>List</button>
  </div>
  {#if view === 'week'}
    <div class="nav">
      <button type="button" class="icon-btn" aria-label="Earlier week" title="Earlier week" disabled={week === 0} onclick={() => onweek(week - 1)}><Icon name="chevronLeft" size={14} /></button>
      <h2 class="range" aria-live="polite">{range}</h2>
      <button type="button" class="icon-btn" aria-label="Later week" title="Later week" onclick={() => onweek(week + 1)}><Icon name="chevronRight" size={14} /></button>
      {#if week > 0}<button type="button" class="btn small ghost" onclick={() => onweek(0)}>Today</button>{/if}
    </div>
    <span class="tz" title="Every time below is in your own timezone">Times in {tz}</span>
  {/if}
</div>

<style>
  .bar { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-4) var(--sp-5); margin-block-end: var(--sp-5); }
  .nav { display: flex; align-items: center; gap: var(--sp-2); }
  .range { margin: 0; font-size: var(--fs-m); font-weight: 600; font-variant-numeric: tabular-nums; }
  .tz { margin-inline-start: auto; font-size: var(--fs-s); color: var(--text-dim); }
  @media (max-width: 640px) {
    .segmented > button, .nav button { min-block-size: 44px; }
    .nav button { min-inline-size: 44px; }
    .tz { margin-inline-start: 0; flex-basis: 100%; }
  }
</style>
