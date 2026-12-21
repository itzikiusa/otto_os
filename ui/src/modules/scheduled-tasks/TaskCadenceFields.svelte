<script lang="ts">
  import LoadState from '../../lib/components/LoadState.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { fireLabel } from './firePreview';

  interface Props {
    fCadence: 'interval' | 'daily' | 'weekly' | 'cron' | 'once';
    fEveryMin: number;
    fRunAt: string;
    fCronExpr: string;
    fAt: string;
    fWeekday: number;
    fTimezone: string;
    intervalError: string;
    missingTime: boolean;
    enabled: boolean;
    onretry: () => void;
    fieldError: { id: string; message: string } | null;
    cronFieldCount: number;
    tzOk: boolean;
    onIntervalInput: (event: Event) => void;
    shownPreview: { times: string[]; transition?: string[]; tz: string; error: string } | null;
  }
  let {
    fCadence = $bindable(), fEveryMin = $bindable(), fRunAt = $bindable(),
    fCronExpr = $bindable(), fAt = $bindable(), fWeekday = $bindable(), fTimezone = $bindable(),
    missingTime, onretry, enabled, intervalError, fieldError, cronFieldCount, tzOk, onIntervalInput, shownPreview,
  }: Props = $props();

  /** Known IANA zones for the timezone field's suggestions (empty on engines
   *  without `Intl.supportedValuesOf`, where the field is plain free text). */
  const tzNames: string[] = (() => {
    try {
      return (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf?.('timeZone') ?? [];
    } catch {
      return [];
    }
  })();
</script>

<div class="frow">
  <label class="field">
    <span>Cadence</span>
    <select class="input" bind:value={fCadence}>
      <option value="interval">Interval</option>
      <option value="daily">Daily</option>
      <option value="weekly">Weekly</option>
      <option value="cron">Cron</option>
      <option value="once">Once</option>
    </select>
  </label>
  {#if fCadence === 'interval'}
    <label class="field">
      <span>Every (minutes, min 5)</span>
      <input id="sched-every" class="input" type="number" bind:value={fEveryMin} oninput={onIntervalInput}
        aria-invalid={!!intervalError}
        aria-describedby={intervalError ? 'sched-every-err' : undefined} />
      {#if intervalError}<small id="sched-every-err" class="field-hint bad" use:announceShown={{ text: intervalError, assertive: true }}>{intervalError}</small>{/if}
    </label>
  {:else if fCadence === 'once'}
    <label class="field">
      <span>Runs once at (in the timezone)</span>
      <input id="sched-run-at" class="input" type="datetime-local" bind:value={fRunAt}
        aria-invalid={fieldError?.id === 'sched-run-at'}
        aria-describedby={fieldError?.id === 'sched-run-at' ? 'sched-run-at-err' : undefined} />
      {#if fieldError?.id === 'sched-run-at'}<small id="sched-run-at-err" class="field-hint bad" use:announceShown={{ text: fieldError.message, assertive: true }}>{fieldError.message}</small>{/if}
    </label>
  {:else if fCadence === 'cron'}
    <label class="field">
      <span>Cron expression (5 fields)</span>
      <input id="sched-cron" dir="ltr" class="input mono" bind:value={fCronExpr} placeholder="0 9 * * 1"
        aria-invalid={cronFieldCount !== 5} aria-describedby="sched-cron-hint" />
      <small id="sched-cron-hint" class="field-hint" class:bad={cronFieldCount !== 5}>
        {cronFieldCount === 5
          ? 'minute · hour · day of month · month · day of week (0 or 7 = Sun)'
          : `Needs 5 fields (minute hour day month weekday) — has ${cronFieldCount}`}
      </small>
    </label>
  {:else}
    <label class="field">
      <span>At (24h, in the timezone)</span>
      <input id="sched-at" class="input" type="time" bind:value={fAt} aria-invalid={missingTime}
        aria-describedby={missingTime ? 'sched-at-err' : undefined} />
      {#if missingTime}
        <small id="sched-at-err" class="field-hint bad" use:announceShown={{ text: 'Choose a time for this schedule.', assertive: true }}>Choose a time for this schedule.</small>
      {/if}
    </label>
    {#if fCadence === 'weekly'}
      <label class="field">
        <span>Weekday</span>
        <select class="input" bind:value={fWeekday}>
          {#each ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'] as d, i (i)}
            <option value={i}>{d}</option>
          {/each}
        </select>
      </label>
    {/if}
  {/if}
    <label class="field">
      <span>Timezone</span>
      <input id="sched-tz" dir="ltr" class="input" bind:value={fTimezone} placeholder="e.g. Europe/London" list="sched-tz-list"
        aria-invalid={!tzOk} aria-describedby={tzOk ? undefined : 'sched-tz-err'} />
      {#if !tzOk}<small id="sched-tz-err" class="field-hint bad">Unknown timezone — use an IANA name like Europe/London</small>{/if}
      {#if tzNames.length}
        <datalist id="sched-tz-list">{#each tzNames as z (z)}<option value={z}></option>{/each}</datalist>
      {/if}
    </label>
</div>
{#if shownPreview}
  <div class="fire-preview" data-testid="sched-next-fires">
    {#if shownPreview.error}
      <LoadState what="the next runs" errorTitle="Couldn’t preview the next runs" variant="compact" error={shownPreview.error} empty {onretry} />
    {:else if shownPreview.times.length}
      <span class="fp-h">{enabled ? 'Next fires' : 'If enabled'} ({shownPreview.tz})</span>
      <ul>
        {#each shownPreview.times.slice(0, 3) as at (at)}<li>{fireLabel(at, shownPreview.tz)}</li>{/each}
      </ul>
      {#if shownPreview.transition?.length}
        <span>Clock change · {shownPreview.transition.map((at) => fireLabel(at, shownPreview!.tz)).join(' → ')}</span>
      {/if}
    {:else}
      <span class="fp-h">This schedule has no upcoming run.</span>
    {/if}
  </div>
{/if}

<style>
  .frow { display: flex; gap: 12px; flex-wrap: wrap; }
  /* Shared .field (app.css); the form's gap spaces the rows, so no bottom margin. */
  .frow .field { flex: 1; min-inline-size: 180px; }
  .field { margin-block-end: 0; font-size: var(--fs-s); color: var(--text); min-inline-size: 0; }
  .field > span { color: var(--text-dim); font-weight: 500; }
  .field :global(.input) { inline-size: 100%; }
  .field .field-hint { color: var(--text-dim); font-size: var(--fs-xs); display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .field .field-hint.bad { color: var(--danger); }
  .fire-preview { display: flex; align-items: baseline; gap: 6px; flex-wrap: wrap; font-size: var(--fs-xs); color: var(--text-dim); }
  .fire-preview .fp-h { font-weight: 600; }
  .fire-preview ul { display: flex; flex-wrap: wrap; gap: 4px 12px; margin: 0; padding: 0; list-style: none; }
  .fire-preview li { font-variant-numeric: tabular-nums; }
</style>
