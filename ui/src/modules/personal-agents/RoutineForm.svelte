<!--
  Add or edit one routine: which days and when (in a timezone — yours by
  default), what it does and what it may do, with a live "Next: …" preview in
  your own time. "Every few minutes", "Once" and a raw cron stay one pick
  away under Repeats.
-->
<script lang="ts">
  import SearchSelect from '../../lib/pick/SearchSelect.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { confirmer } from '../../lib/confirm.svelte';
  import { routineLabel } from '../../lib/personalAgentBadges';
  import type { PersonalAgent, PersonalAgentPermission, PersonalAgentSchedule } from '../../lib/api/types';
  import { browserTz, buildCadence, intervalProblem, DAY_CHIPS, daysOf, loadCadence, nextForDays, nextForOnce, routineTimingKey, validRoutineTime, scheduleForDays, timezones, workdays, type CadenceForm } from './cadence';
  import { joinDirective, nextRunWords, splitDirective } from './agentHome';
  import { clockText } from '../../lib/intlCache';
  import { newId } from '../../lib/id';
  import { tick } from 'svelte';
  import { confirmResume } from './routineDelivery';

  interface Props {
    agent: PersonalAgent;
    /** null = a new routine. */
    routine: PersonalAgentSchedule | null;
    /** false: what it does and what it may do are the owner's (server S3-05). */
    ownerEditable?: boolean;
    onclose: () => void;
  }
  let { agent, routine, ownerEditable = true, onclose }: Props = $props();
  // A new routine starts from the agent's suggested first routine, if any.
  // svelte-ignore state_referenced_locally
  const draft = routine ? undefined : personalAgents.routineDrafts[agent.id];
  const uid = $props.id();

  // Mounted fresh per open: the routine's values seed the form once.
  // svelte-ignore state_referenced_locally
  const ownerAgentId = agent.id;
  // svelte-ignore state_referenced_locally
  const init = routine;
  $effect(() => {
    // UX #117: defense in depth — if the parent ever swaps `agent` without
    // unmounting, close instead of letting A's scheduleId submit under B.
    if (agent.id !== ownerAgentId) onclose();
  });
  const initialZone = init ? init.timezone.trim() || 'UTC' : browserTz();
  const parsed = init ? daysOf(init.schedule) : { days: workdays(), at: '09:00' };
  let repeats = $state<'days' | 'interval' | 'once' | 'cron'>(parsed ? 'days' : (loadCadence(init?.schedule ?? {}).cadence as 'interval' | 'once' | 'cron'));
  let days = $state<number[]>(parsed?.days ?? workdays());
  let at = $state(parsed?.at ?? '09:00');
  let other = $state<CadenceForm>(loadCadence(init?.schedule ?? { cadence: 'interval', every_min: 60 }, initialZone));
  let tz = $state(initialZone);
  const split = splitDirective(init?.directive ?? '');
  let name = $state(split.name || (draft?.name ?? ''));
  let directive = $state(split.instruction || (draft?.instruction ?? ''));
  let permission = $state<PersonalAgentPermission>(init?.permission ?? 'directed');
  let busy = $state(false);
  /** The message, and the control it belongs to (`''` = the form as a whole). */
  let error = $state<{ field: string; text: string } | null>(null);
  const ZONES = timezones(initialZone);
  const ZONE_OPTIONS = [
    ...ZONES.top.map((z) => ({ value: z, label: z.replaceAll('_', ' '), hint: z === browserTz() ? 'yours' : undefined })),
    ...ZONES.regions.flatMap(([, zones]) => zones.filter((z) => !ZONES.top.includes(z)).map((z) => ({ value: z, label: z.replaceAll('_', ' ') }))),
  ];
  /** One key per open: a retry after a lost response returns the same routine. */
  const idemKey = newId();
  const timing = (): string => JSON.stringify([repeats, days, at, other, tz]);
  /** An edit that leaves the timing alone keeps the stored schedule exactly
   *  (no minute rounding of a `once`, no "in the past" block on a renamed one). */
  const initialTiming = init ? timing() : '';
  const invalid = (field: string) => (error?.field === field ? { 'aria-invalid': true, 'aria-describedby': `${uid}-err` } : {});
  async function fail(field: string, text: string): Promise<void> {
    error = { field, text };
    await tick();
    if (field) document.getElementById(`${uid}-${field}`)?.focus();
  }

  function toggleDay(d: number): void {
    days = days.includes(d) ? days.filter((x) => x !== d) : [...days, d].sort((a, b) => a - b);
  }

  const preview = $derived.by(() => {
    // Editing an existing routine keeps a paused agent paused; adding a new
    // routine resumes the agent on the server, so show its upcoming run time.
    if (init && !agent.enabled) return 'Won’t run — the agent is paused';
    if (init && !init.enabled) return 'Paused — won’t run until you resume it';
    if (repeats === 'days') {
      const n = nextForDays(days, at, tz);
      if (!n) return '';
      const mine = tz === browserTz();
      return `Next: ${nextRunWords(n)}${mine ? '' : ` your time (${clockText(at)} ${tz})`}`;
    }
    if (repeats === 'interval') {
      const mins = Number(other.everyMin);
      const problem = intervalProblem(mins);
      if (problem) return problem;
      return `Next: ${nextRunWords(new Date(Date.now() + mins * 60_000))}`;
    }
    if (repeats === 'once') {
      if (!other.runAt) return '';
      const d = nextForOnce(other.runAt, tz);
      if (!d) return '';
      if (d.getTime() <= Date.now()) return 'That time is in the past — pick a future time.';
      const mine = tz === browserTz();
      return `Next: ${nextRunWords(d)}${mine ? '' : ` your time (${other.runAt.slice(0, 10)} ${clockText(other.runAt.slice(11, 16))} ${tz})`}`;
    }
    const fields = other.cronExpr.trim().split(/\s+/).filter(Boolean);
    if (fields.length !== 5) return `Needs 5 fields (minute hour day month weekday) — has ${fields.length}.`;
    const simple = daysOf({ cadence: 'cron', expr: other.cronExpr });
    if (simple) {
      const n = nextForDays(simple.days, simple.at, tz);
      if (n) {
        const mine = tz === browserTz();
        return `Next: ${nextRunWords(n)}${mine ? '' : ` your time (${clockText(simple.at)} ${tz})`}`;
      }
    }
    return `Runs on cron “${other.cronExpr.trim()}” (${tz}).`;
  });

  async function save(): Promise<void> {
    if (busy || (typeof ownerAgentId === 'string' && agent.id !== ownerAgentId)) return;
    error = null;
    const retimed = !init || timing() !== initialTiming;
    if (retimed) {
      if (repeats === 'days' && days.length === 0) return fail('day0', 'Pick at least one day.');
      if (repeats === 'days' && !validRoutineTime(at)) return fail('at', 'Pick the time it runs.');
      if (repeats === 'interval') {
        const problem = intervalProblem(Number(other.everyMin));
        if (problem) return fail('every', problem);
      }
      if (repeats === 'once') {
        if (!other.runAt) return fail('once', 'Pick the date and time it runs.');
        const d = nextForOnce(other.runAt, tz);
        if (!d || d.getTime() <= Date.now()) return fail('once', 'That time is in the past — pick a future time.');
      }
      if (repeats === 'cron' && other.cronExpr.trim().split(/\s+/).filter(Boolean).length !== 5) {
        return fail('cron', 'Cron expression needs 5 fields (minute hour day month weekday).');
      }
    }
    if (!directive.trim() && (!init || split.instruction || name.trim())) return fail('what', 'Say what it should do.');
    const schedule = !retimed && init ? init.schedule : repeats === 'days' ? scheduleForDays(days, at) : buildCadence({ ...other, cadence: repeats });
    const text = joinDirective(name, directive);
    const owner = agent;
    const creating = { schedule, timezone: tz, directive: text, permission, enabled: true, idempotency_key: idemKey };
    const body = {
      ...(retimed ? { schedule, timezone: tz } : {}),
      // Pause/resume is a separate action. A stale form must not undo it
      // or overwrite an unchanged owner field when only retiming.
      ...(ownerEditable && (name !== split.name || directive !== split.instruction) ? { directive: text } : {}),
      ...(ownerEditable && permission !== init?.permission ? { permission } : {}),
    };
    // Locked from here: a second click can't start a second save mid-confirm.
    busy = true;
    try {
      // Same time as another routine of this agent: usually a slip — ask, don't block.
      const list = personalAgents.schedulesByAgent[agent.id] ?? [];
      const twin = retimed && list.find((s) => s.id !== init?.id && (s.timezone.trim() || 'UTC') === tz && routineTimingKey(s.schedule) === routineTimingKey(schedule));
      if (twin) {
        const ok = await confirmer.ask(`Same time as “${routineLabel(twin.directive)}” — ${init ? 'save' : 'add'} anyway?`, { title: 'Two routines at the same time', confirmLabel: init ? 'Save anyway' : 'Add anyway' });
        if (!ok) return;
      }
      if (agent.id !== ownerAgentId) return;
      // Creating always starts a new routine. On a paused agent it also
      // restarts the other enabled routines.
      if (!init) {
        const others = owner.enabled ? [] : list;
        if (!(await confirmResume(owner.name, [...others, creating], owner.delivery, 'Add routine'))) return;
      }
      if (agent.id !== ownerAgentId) return;
      if (owner.enabled !== agent.enabled || JSON.stringify(owner.delivery) !== JSON.stringify(agent.delivery)) {
        return fail('', 'The agent changed. Review its delivery settings and try again.');
      }
      if (init) await personalAgents.updateSchedule(ownerAgentId, init.id, body);
      else {
        await personalAgents.createSchedule(ownerAgentId, creating);
        if (draft) {
          const { [ownerAgentId]: _used, ...rest } = personalAgents.routineDrafts;
          personalAgents.routineDrafts = rest;
        }
      }
      onclose();
    } catch (e) {
      error = { field: '', text: `Couldn’t save the routine. ${loadErrorText(e)}` };
    } finally {
      busy = false;
    }
  }
</script>

{#snippet zonePick(id: string)}
  <SearchSelect {id} value={tz} noun="timezones" onchange={(z) => (tz = z)} options={ZONE_OPTIONS} />
{/snippet}

<Modal title={init ? 'Edit routine' : `New routine for ${agent.name}`} width={520} dismissable={!busy} {onclose}>
  <form class="rf" inert={busy} onsubmit={(e) => { e.preventDefault(); void save(); }} data-testid="pa-routine-form">
    {#if error}<p class="rf-err" id="{uid}-err" use:announceShown={{ text: error.text, assertive: true }}>{error.text}</p>{/if}
    {#if !init}<p class="rf-note" data-testid="pa-routine-chat-hint">Or just tell {agent.name} in chat: “every weekday at 9, brief me”.</p>{/if}
    <div class="field">
      <label for="{uid}-name">Name <span class="rf-opt">(optional)</span></label>
      <input id="{uid}-name" class="input" dir="auto" maxlength="60" disabled={!ownerEditable} bind:value={name} placeholder="e.g. Morning PR brief" />
    </div>
    <div class="field">
      <label for="{uid}-what">What should it do?</label>
      <textarea id="{uid}-what" class="grow input" style:--min-rows={4} dir="auto" disabled={!ownerEditable} {...invalid('what')} bind:value={directive} placeholder="e.g. Brief me on my open pull requests and anything failing"></textarea>
    </div>
    <div class="field">
      <label for="{uid}-repeats">Repeats</label>
      <select id="{uid}-repeats" class="input" bind:value={repeats}>
        <option value="days">On these days</option>
        <option value="interval">Every few minutes</option>
        <option value="once">Once</option>
        <option value="cron">Custom (cron)</option>
      </select>
    </div>
    {#if repeats === 'days'}
      <fieldset class="rf-days">
        <legend>Days</legend>
        {#each DAY_CHIPS as d, i (d)}
          <button type="button" id={i === 0 ? `${uid}-day0` : undefined} class="rf-day" aria-pressed={days.includes(i)} {...(i === 0 ? invalid('day0') : {})} onclick={() => toggleDay(i)}>{d}</button>
        {/each}
      </fieldset>
      <div class="rf-row">
        <div class="field">
          <label for="{uid}-at">At</label>
          <input id="{uid}-at" class="input" type="time" dir="ltr" {...invalid('at')} bind:value={at} />
        </div>
        <div class="field rf-grow">
          <label for="{uid}-tz">Timezone</label>
          {@render zonePick(`${uid}-tz`)}
        </div>
      </div>
    {:else if repeats === 'interval'}
      <div class="field">
        <label for="{uid}-every">Every (minutes, at least 5)</label>
        <input id="{uid}-every" class="input" type="number" min="5" {...invalid('every')} bind:value={other.everyMin} />
      </div>
    {:else if repeats === 'once'}
      <div class="rf-row">
        <div class="field">
          <label for="{uid}-once">On</label>
          <input id="{uid}-once" class="input" type="datetime-local" {...invalid('once')} bind:value={other.runAt} />
        </div>
        <div class="field rf-grow">
          <label for="{uid}-tz2">Timezone</label>
          {@render zonePick(`${uid}-tz2`)}
        </div>
      </div>
    {:else}
      <div class="rf-row">
        <div class="field rf-grow">
          <label for="{uid}-cron">Cron (5 fields)</label>
          <input id="{uid}-cron" class="input" dir="ltr" {...invalid('cron')} bind:value={other.cronExpr} placeholder="0 9 * * 0-4" />
        </div>
        <div class="field rf-grow">
          <label for="{uid}-tz3">Timezone</label>
          {@render zonePick(`${uid}-tz3`)}
        </div>
      </div>
    {/if}
    <div class="field">
      <label for="{uid}-may">It can</label>
      <select id="{uid}-may" class="input" disabled={!ownerEditable} bind:value={permission}>
        <option value="directed">Make changes (asks you first)</option>
        <option value="read_only">Only read and report</option>
      </select>
    </div>
    {#if !ownerEditable}<p class="rf-note">Only its owner can change what it does and what it can do.</p>{/if}
    {#if preview}<p class="rf-next" data-testid="pa-routine-preview">{preview}</p>{/if}
    {#if !agent.enabled}
      <p class="rf-note">
        {init
          ? `${agent.name} is paused — your changes will be saved, but this routine won’t run until you resume ${agent.name}.`
          : `${agent.name} is paused — adding a routine resumes it.`}
      </p>
    {/if}
  </form>
  {#snippet footer()}
    <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={busy} onclick={() => void save()}>{busy ? 'Saving…' : init ? 'Save routine' : 'Add routine'}</button>
  {/snippet}
</Modal>

<style>
  .rf { display: flex; flex-direction: column; gap: 12px; }
  .rf :global(.field) { margin: 0; }
  .rf-row { display: flex; gap: 12px; flex-wrap: wrap; }
  .rf-row > .field { min-inline-size: 120px; }
  .rf-grow { flex: 1; min-inline-size: 180px; }
  .rf-days { display: flex; flex-wrap: wrap; gap: 6px; border: 0; padding: 0; margin: 0; }
  .rf-days legend { font-size: var(--fs-s); color: var(--text-dim); margin-block-end: 4px; }
  .rf-day {
    min-inline-size: 44px; padding: 6px 8px; border-radius: var(--radius-m); border: 1px solid var(--border);
    background: var(--surface); color: var(--text); font: inherit; font-size: var(--fs-s); cursor: pointer;
  }
  .rf-day[aria-pressed='true'] { border-color: var(--accent-line-strong); background: var(--accent-soft); color: var(--accent-text); font-weight: 600; }
  .rf-day:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
  .rf-next { margin: 0; font-size: var(--fs-m); color: var(--text); }
  .rf-note { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .rf-err { margin: 0; color: var(--danger); font-size: var(--fs-s); }
  .rf-opt { color: var(--text-dim); font-weight: normal; }
</style>
