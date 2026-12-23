import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { buildWeek, occurrences, parseCron, type WeekSource } from '../src/lib/scheduleWeek.ts';
import { savedScheduleView, weekSources } from '../src/modules/scheduled-tasks/firesNext.ts';

// The week follows the daemon (otto-core cadence.rs): every expectation below
// is the instant the scheduler itself would fire. The cases both sides must
// agree on are shared: docs/contracts/schedule-cases.json is read here and by
// crates/otto-core/tests/schedule_cases.rs. Add a cadence or a rule there.
const at = (iso: string): number => Date.parse(iso);
const iso = (list: number[]): string[] => list.map((t) => new Date(t).toISOString().slice(0, 16) + 'Z');
const run = (schedule: Record<string, unknown>, tz: string, next: string | null, from: string, to: string): string[] =>
  iso(occurrences(schedule, tz, next, at(from), at(to)));

interface Case {
  name: string; schedule: Record<string, unknown>; timezone: string; enabled?: boolean;
  next_run_at: string | null; from: string; to: string; runs: string[];
}
const cases = (JSON.parse(readFileSync(new URL('../../docs/contracts/schedule-cases.json', import.meta.url), 'utf8')) as { cases: Case[] }).cases;

/** The case as a scheduled task and as an agent's routine, the way the page
 *  reads them from the daemon. */
function asSaved(c: Case): WeekSource[] {
  const row = { enabled: c.enabled ?? true, schedule: c.schedule, timezone: c.timezone, next_run_at: c.next_run_at };
  return weekSources(
    [{ ...row, id: 'task', name: c.name, kind: 'agent_prompt' }] as never,
    [{ id: 'agent', enabled: true, name: 'Scout' }] as never,
    { agent: [{ ...row, id: 'routine', directive: c.name }] } as never,
  );
}

test('the shared cases: a task and a routine show the runs the daemon makes, and no other', () => {
  assert.deepEqual([...new Set(cases.map((c) => c.schedule.cadence))].sort(), ['cron', 'daily', 'interval', 'once', 'weekly']);
  for (const c of cases) {
    const saved = asSaved(c);
    assert.equal(saved.length, c.enabled === false ? 0 : 2, c.name);
    if (c.enabled === false) assert.deepEqual(c.runs, [], c.name);
    for (const s of saved) {
      assert.deepEqual(iso(occurrences(s.schedule, s.timezone, s.nextRunAt, at(c.from), at(c.to))), iso(c.runs.map(at)), `${s.kind}: ${c.name}`);
    }
  }
});

test('the shared cases: the first run in the week is the saved next run', () => {
  for (const c of cases) {
    for (const viewer of ['UTC', 'America/New_York', 'Asia/Jerusalem']) {
      const days = buildWeek(asSaved(c), viewer, at(c.from));
      for (const kind of ['task', 'routine']) {
        const first = days.flatMap((d) => d.entries).find((e) => e.source.kind === kind);
        const next = c.enabled === false || !c.next_run_at ? null : at(c.next_run_at);
        const shown = next !== null && next < days[6].end ? next : undefined;
        assert.equal(first?.at, shown, `${kind}, ${viewer}: ${c.name}`);
        assert.equal(first?.due, shown === undefined ? undefined : shown < at(c.from), `${kind}, ${viewer}: ${c.name}`);
      }
    }
  }
});

test('daily keeps its local time across both daylight-saving changes', () => {
  // New York: 09:00 is 14:00Z in winter, 13:00Z in summer.
  assert.deepEqual(run({ cadence: 'daily', at: '09:00' }, 'America/New_York', '2026-03-07T14:00:00Z', '2026-03-07T00:00:00Z', '2026-03-10T00:00:00Z'),
    ['2026-03-07T14:00Z', '2026-03-08T13:00Z', '2026-03-09T13:00Z']);
  assert.deepEqual(run({ cadence: 'daily', at: '09:00' }, 'America/New_York', '2026-10-31T13:00:00Z', '2026-10-31T00:00:00Z', '2026-11-03T00:00:00Z'),
    ['2026-10-31T13:00Z', '2026-11-01T14:00Z', '2026-11-02T14:00Z']);
});

test('a time that does not exist runs at the jump; one that happens twice runs once, the first time', () => {
  assert.deepEqual(run({ cadence: 'daily', at: '02:30' }, 'America/New_York', '2026-03-08T07:00:00Z', '2026-03-08T00:00:00Z', '2026-03-09T00:00:00Z'), ['2026-03-08T07:00Z']);
  assert.deepEqual(run({ cadence: 'cron', expr: '30 1 * * *' }, 'America/New_York', '2026-11-01T05:30:00Z', '2026-11-01T00:00:00Z', '2026-11-02T00:00:00Z'), ['2026-11-01T05:30Z']);
  // Two fixed hours that land on the same instant after the jump are one run.
  assert.deepEqual(run({ cadence: 'cron', expr: '0 2,3 * * *' }, 'America/New_York', '2026-03-08T07:00:00Z', '2026-03-08T04:00:00Z', '2026-03-09T04:00:00Z'), ['2026-03-08T07:00Z']);
});

test('an every-hour cron runs in real time through the change: 23 and 25 runs', () => {
  const spring = run({ cadence: 'cron', expr: '15 * * * *' }, 'Europe/Berlin', '2026-03-28T23:15:00Z', '2026-03-28T23:00:00Z', '2026-03-29T22:00:00Z');
  const autumn = run({ cadence: 'cron', expr: '15 * * * *' }, 'Europe/Berlin', '2026-10-24T22:15:00Z', '2026-10-24T22:00:00Z', '2026-10-25T23:00:00Z');
  assert.equal(spring.length, 23);
  assert.equal(autumn.length, 25);
  assert.equal(new Set(autumn).size, 25);
});

test('weekly counts its weekday from Monday', () => {
  // Wed 23 Dec 2026; weekday 6 = Sunday.
  assert.deepEqual(run({ cadence: 'weekly', at: '08:00', weekday: 6 }, 'UTC', '2026-12-27T08:00:00Z', '2026-12-23T00:00:00Z', '2026-12-30T00:00:00Z'), ['2026-12-27T08:00Z']);
});

test('cron: steps, ranges, Sunday as 0 or 7, and either day field when both are set', () => {
  assert.deepEqual(parseCron('*/20 9-11/2 * * 7')?.minutes, [0, 20, 40]);
  assert.deepEqual(parseCron('*/20 9-11/2 * * 7')?.hours, [9, 11]);
  assert.ok(parseCron('0 9 * * 7')?.dow.has(0));
  for (const bad of ['0 9 * *', '61 9 * * *', '0 9 * * 5-1', '0/0 9 * * *', 'x 9 * * *', '0 9 * * MON']) assert.equal(parseCron(bad), null, bad);
  // The 25th OR a Monday (Fri 25 and Mon 28 Dec 2026).
  assert.deepEqual(run({ cadence: 'cron', expr: '0 9 25 * 1' }, 'UTC', '2026-12-25T09:00:00Z', '2026-12-23T00:00:00Z', '2026-12-30T00:00:00Z'), ['2026-12-25T09:00Z', '2026-12-28T09:00Z']);
});

test('interval counts from the next run, also when that is overdue', () => {
  assert.deepEqual(run({ cadence: 'interval', every_min: 480 }, 'UTC', '2026-12-23T05:00:00Z', '2026-12-23T00:00:00Z', '2026-12-24T00:00:00Z'), ['2026-12-23T05:00Z', '2026-12-23T13:00Z', '2026-12-23T21:00Z']);
  assert.deepEqual(run({ cadence: 'interval', every_min: 480 }, 'UTC', '2026-12-22T05:00:00Z', '2026-12-23T00:00:00Z', '2026-12-24T00:00:00Z'), ['2026-12-23T05:00Z', '2026-12-23T13:00Z', '2026-12-23T21:00Z']);
});

test('a later week keeps the steps of an interval', () => {
  // Every 1000 minutes from 16:40 on the 23rd; that week starts on the 30th.
  const days = buildWeek([source({ schedule: { cadence: 'interval', every_min: 1000 }, timezone: 'UTC', nextRunAt: '2026-12-23T16:40:00Z' })], 'UTC', at('2026-12-23T00:00:00Z'), 7);
  assert.deepEqual(iso(days.slice(0, 2).flatMap((d) => d.entries.map((e) => e.at))), ['2026-12-30T15:20Z', '2026-12-31T08:00Z']);
});

test('an overdue run stands first today with its saved time, and only this week', () => {
  const late = source({ schedule: { cadence: 'daily', at: '09:00' }, timezone: 'UTC', nextRunAt: '2026-12-22T09:00:00Z' });
  const now = at('2026-12-23T10:00:00Z');
  const days = buildWeek([late], 'UTC', now);
  assert.deepEqual(days[0].entries.map((e) => [e.at, e.due]), [[at('2026-12-22T09:00:00Z'), true]]);
  assert.deepEqual(days[1].entries.map((e) => [e.at, e.due]), [[at('2026-12-24T09:00:00Z'), false]]);
  assert.ok(buildWeek([late], 'UTC', now, 7).every((d) => d.entries.every((e) => !e.due)));
});

test('a schedule the daemon never runs shows nothing, even with a saved next run', () => {
  const next = '2026-12-24T09:00:00Z';
  for (const schedule of [{ cadence: 'monthly' }, { cadence: 'cron', expr: '0 9 * *' }, { cadence: 'cron' }]) {
    assert.deepEqual(run(schedule, 'UTC', next, '2026-12-23T00:00:00Z', '2026-12-30T00:00:00Z'), [], JSON.stringify(schedule));
    assert.ok(buildWeek([source({ schedule, nextRunAt: '2026-12-22T09:00:00Z' })], 'UTC', at('2026-12-23T00:00:00Z')).every((d) => d.entries.length === 0));
  }
});

test('values saved before they were checked are read the way the daemon reads them', () => {
  const day = (schedule: Record<string, unknown>, next: string): string[] => run(schedule, 'UTC', next, '2026-12-23T00:00:00Z', '2026-12-24T12:00:00Z');
  // Not a whole number: every hour. Below the floor: every 5 minutes.
  assert.deepEqual(day({ cadence: 'interval', every_min: '720' }, '2026-12-24T10:30:00Z'), ['2026-12-24T10:30Z', '2026-12-24T11:30Z']);
  assert.deepEqual(day({ cadence: 'interval', every_min: 0 }, '2026-12-24T11:50:00Z'), ['2026-12-24T11:50Z', '2026-12-24T11:55Z']);
  assert.deepEqual(day({ cadence: 'daily', at: 'noon' }, '2026-12-23T09:00:00Z'), ['2026-12-23T09:00Z', '2026-12-24T09:00Z']);
  assert.deepEqual(day({ cadence: 'daily', at: '25:70' }, '2026-12-23T23:59:00Z'), ['2026-12-23T23:59Z']);
});

test('in a timezone this browser does not know, only the saved run is shown', () => {
  assert.deepEqual(run({ cadence: 'daily', at: '09:00' }, 'Mars/Base', '2026-12-24T09:00:00Z', '2026-12-23T00:00:00Z', '2026-12-30T00:00:00Z'), ['2026-12-24T09:00Z']);
});

test('once is its next run only; without a next run nothing is planned', () => {
  assert.deepEqual(run({ cadence: 'once', run_at: '2026-12-24T09:00' }, 'UTC', '2026-12-24T09:00:00Z', '2026-12-23T00:00:00Z', '2026-12-30T00:00:00Z'), ['2026-12-24T09:00Z']);
  assert.deepEqual(run({ cadence: 'daily', at: '09:00' }, 'UTC', null, '2026-12-23T00:00:00Z', '2026-12-30T00:00:00Z'), []);
});

test('nothing is shown before the saved next run', () => {
  assert.deepEqual(run({ cadence: 'daily', at: '09:00' }, 'UTC', '2026-12-25T09:00:00Z', '2026-12-23T00:00:00Z', '2026-12-27T00:00:00Z'), ['2026-12-25T09:00Z', '2026-12-26T09:00Z']);
});

const source = (over: Partial<WeekSource>): WeekSource => ({
  id: 's', kind: 'routine', title: 'Morning brief', owner: 'Scout', schedule: { cadence: 'daily', at: '09:00' },
  timezone: 'America/New_York', nextRunAt: '2026-10-31T13:00:00Z', route: 'personal-agents/a/routines', ...over,
});

test('days are the viewer’s own, 25 hours long when the clocks go back there', () => {
  const days = buildWeek([source({})], 'Europe/Berlin', at('2026-10-24T10:00:00Z'));
  assert.deepEqual(days.map((d) => d.key), ['2026-10-24', '2026-10-25', '2026-10-26', '2026-10-27', '2026-10-28', '2026-10-29', '2026-10-30']);
  assert.equal(days[1].hours, 25);
  assert.equal(days[0].hours, null);
  assert.equal((days[1].end - days[1].start) / 3_600_000, 25);
  assert.equal(days[6].end, at('2026-10-30T23:00:00Z'));
});

test('a run lands on the viewer’s day, not the schedule’s', () => {
  // 21:00 in New York is 04:00 the next day in Jerusalem.
  const days = buildWeek([source({ schedule: { cadence: 'daily', at: '21:00' }, nextRunAt: '2026-12-24T02:00:00Z' })], 'Asia/Jerusalem', at('2026-12-23T10:00:00Z'));
  assert.equal(days[0].entries.length, 0);
  assert.equal(days[1].entries[0].at, at('2026-12-24T02:00:00Z'));
});

test('a day of many runs is one row; a few stay apart, in time order with the tasks', () => {
  const days = buildWeek([
    source({ id: 'poll', kind: 'task', title: 'Poll', schedule: { cadence: 'interval', every_min: 60 }, timezone: 'UTC', nextRunAt: '2026-12-23T00:30:00Z' }),
    source({ id: 'twice', schedule: { cadence: 'cron', expr: '0 0,12 * * *' }, timezone: 'UTC', nextRunAt: '2026-12-23T12:00:00Z' }),
  ], 'UTC', at('2026-12-23T00:10:00Z'));
  assert.deepEqual(days[0].entries.map((e) => [e.source.id, e.count]), [['poll', 24], ['twice', 1]]);
  assert.deepEqual(days[1].entries.map((e) => [e.source.id, e.count]), [['twice', 1], ['poll', 24], ['twice', 1]]);
  assert.equal(days[0].entries[0].until, at('2026-12-23T23:30:00Z'));
});

test('later weeks start where this one ends', () => {
  const now = at('2026-12-23T10:00:00Z');
  assert.equal(buildWeek([], 'UTC', now, 7)[0].start, buildWeek([], 'UTC', now)[6].end);
});

test('only what the daemon will run is laid out', () => {
  const task = { id: 't', enabled: true, name: 'Report', kind: 'agent_prompt', schedule: {}, timezone: 'UTC', next_run_at: null };
  const agent = (id: string, enabled: boolean) => ({ id, enabled, name: id });
  const routine = (id: string, enabled: boolean) => ({ id, enabled, directive: 'Morning brief\n\nDo it', schedule: {}, timezone: 'UTC' });
  const out = weekSources(
    [task, { ...task, id: 'paused', enabled: false }] as never,
    [agent('on', true), agent('off', false)] as never,
    { on: [routine('r1', true), routine('r2', false)], off: [routine('r3', true)] } as never,
  );
  assert.deepEqual(out.map((s) => [s.id, s.title, s.route]), [['t', 'Report', 'scheduled-tasks/t'], ['r1', 'Morning brief', 'personal-agents/on/routines']]);
});

test('the schedule opens on the week unless List was chosen', () => {
  assert.equal(savedScheduleView(null), 'week');
  assert.equal(savedScheduleView('list'), 'list');
  assert.equal(savedScheduleView('junk'), 'week');
});
