<script lang="ts">
  // The week view: agent routines and scheduled tasks on the same seven days,
  // in the viewer's own time. The days and times come from the saved cadences
  // (lib/scheduleWeek.ts), daylight-saving changes included. A click opens the
  // routine on its agent, or the task with its runs in the list.
  import Icon from '../../lib/components/Icon.svelte';
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { plural } from '../../lib/plural';
  import { router } from '../../lib/router.svelte';
  import { buildWeek, type WeekEntry } from '../../lib/scheduleWeek';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import type { ScheduledTask } from '../../lib/api/types';
  import { weekSources } from './firesNext';

  interface Props {
    wsId: string;
    tasks: readonly ScheduledTask[];
    week: number;
    tz: string;
    onopentask: (id: string) => void;
    onlist: () => void;
  }
  let { wsId, tasks, week, tz, onopentask, onlist }: Props = $props();

  const agents = $derived(personalAgents.agents.filter((a) => a.workspace_id === wsId));
  const sources = $derived(weekSources(tasks, agents, personalAgents.schedulesByAgent));
  const days = $derived(buildWeek(sources, tz, nowMinute(), week * 7));
  const total = $derived(days.reduce((n, d) => n + d.entries.length, 0));
  const paused = $derived(tasks.filter((t) => !t.enabled).length);

  const weekday = $derived(getDateTimeFormat(undefined, { weekday: 'short', timeZone: tz }));
  const dayNo = $derived(getDateTimeFormat(undefined, { day: 'numeric', timeZone: tz }));
  const clock = $derived(getDateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit', timeZone: tz }));

  const dayClock = $derived(getDateTimeFormat(undefined, { day: 'numeric', month: 'short', hour: 'numeric', minute: '2-digit', timeZone: tz }));

  // A run the daemon still owes keeps its saved time, with its day once that is over.
  const when = (e: WeekEntry): string => {
    if (e.due) return `Due since ${(e.at < days[0].start ? dayClock : clock).format(e.at)}`;
    return e.count === 1 ? clock.format(e.at) : `${clock.format(e.at)}–${clock.format(e.until)}`;
  };
  function open(e: WeekEntry): void {
    if (e.source.kind === 'task') onopentask(e.source.id);
    else router.go(e.source.route);
  }
</script>

<section class="week" aria-label="Routines and tasks this week" data-testid="schedule-week">
  <ol class="days">
    {#each days as day, i (day.key)}
      {@const today = week === 0 && i === 0}
      <li class="day" class:today data-day={day.key}>
        <h3 class="day-head">
          <span>{today ? 'Today' : weekday.format(day.start)}</span>
          <span class="no">{dayNo.format(day.start)}</span>
        </h3>
        {#if day.hours !== null}<p class="shift">Clocks change: {day.hours} hours</p>{/if}
        {#if day.entries.length}
          <ul class="entries">
            {#each day.entries as e (e.key)}
              <li>
                <button type="button" class="entry" class:routine={e.source.kind === 'routine'} data-kind={e.source.kind} data-task-id={e.source.kind === 'task' ? e.source.id : undefined} onclick={() => open(e)}>
                  <span class="time">{when(e)}{#if e.count > 1}<span class="runs">{plural(e.count, 'run')}</span>{/if}</span>
                  <span class="title" dir="auto">{e.source.title}</span>
                  <span class="owner"><Icon name={e.source.kind === 'routine' ? 'assistant' : 'calendar'} size={12} /><span dir="auto">{e.source.owner}</span></span>
                </button>
              </li>
            {/each}
          </ul>
        {:else}
          <p class="none">Nothing planned</p>
        {/if}
      </li>
    {/each}
  </ol>
  {#if total === 0}<p class="note">No routine or task runs in these seven days.</p>{/if}
  {#if paused}
    <p class="note">{plural(paused, 'paused task')} not shown. <button type="button" class="link" onclick={onlist}>Show the list</button></p>
  {/if}
</section>

<style>
  .week { container-type: inline-size; }
  .days { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)); border: 1px solid var(--separator); border-radius: var(--radius-m); overflow: hidden; background: var(--surface); }
  .day { min-inline-size: 0; min-block-size: 280px; padding: var(--sp-4); }
  .day + .day { border-inline-start: 1px solid var(--separator); }
  .day-head { display: flex; align-items: baseline; justify-content: space-between; gap: var(--sp-2); margin: 0; padding: 2px 4px var(--sp-4); font-size: var(--fs-s); font-weight: 500; color: var(--text-dim); }
  .no { font-variant-numeric: tabular-nums; }
  .today .day-head { font-weight: 600; color: var(--accent-text); }
  .shift, .none { margin: 0; padding: 0 4px var(--sp-4); font-size: var(--fs-xs); color: var(--text-dim); }
  .entries { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .entry { inline-size: 100%; display: flex; flex-direction: column; gap: 2px; padding: 6px 8px; border: 0; border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); font: inherit; font-size: var(--fs-s); text-align: start; cursor: pointer; }
  .entry.routine { background: var(--accent-soft); }
  .entry:hover { box-shadow: inset 0 0 0 1px var(--border); }
  .time { display: flex; flex-wrap: wrap; gap: 0 6px; font-size: var(--fs-xs); font-variant-numeric: tabular-nums; color: var(--text-dim); }
  .title { font-weight: 500; overflow-wrap: anywhere; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .owner { display: flex; align-items: center; gap: 4px; min-inline-size: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .owner > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .note { margin: var(--sp-5) 0 0; font-size: var(--fs-s); color: var(--text-dim); }
  .link { padding: 0; border: 0; background: none; font: inherit; color: var(--accent-text); cursor: pointer; }
  .link:hover { text-decoration: underline; }
  /* No room for seven columns: one day under the other. */
  @container (max-width: 820px) {
    .days { grid-template-columns: minmax(0, 1fr); }
    .day { min-block-size: 0; }
    .day + .day { border-inline-start: 0; border-block-start: 1px solid var(--separator); }
    .day-head { justify-content: flex-start; }
    .none { padding-block-end: 4px; }
  }
  @media (max-width: 640px) {
    .entry { min-block-size: 44px; }
    .link { min-block-size: 44px; }
  }
</style>
