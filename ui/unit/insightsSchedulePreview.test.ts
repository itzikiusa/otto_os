import { test } from 'node:test';
import assert from 'node:assert/strict';
import { schedulePreview } from '../src/lib/insightsSchedulePreview.ts';
import type { InsightsConfig, InsightsScheduleRow } from '../src/lib/api/types';

const all = { daily: true, weekly: true, monthly: true };
const day: InsightsScheduleRow = { cadence: 'daily', start: '2027-01-31', end: '2027-01-31', state: 'due', next_at: '2027-02-01T15:00:00Z' };
const week: InsightsScheduleRow = { ...day, cadence: 'weekly', start: '2027-01-25', next_at: '2027-02-07T15:00:00Z' };
const month: InsightsScheduleRow = { ...day, cadence: 'monthly', start: '2027-01-01', next_at: '2027-02-28T15:00:00Z' };

test('the next host midnight translates into the remote zone but report days stay fixed', () => {
  const cfg = { ...all, schedule_preview: [month, week, day] };
  const east = schedulePreview(cfg, 'Asia/Tokyo');
  const west = schedulePreview(cfg, 'America/Los_Angeles');
  assert.equal(east.earliest, Date.parse(day.next_at!));
  assert.deepEqual(east.labels, ['Daily']);
  assert.notEqual(east.next, west.next);
  assert.deepEqual(east.due, west.due);
  assert.deepEqual(east.due.map(value => value.split(' · ')[0]), ['Daily', 'Weekly', 'Monthly']);
});

test('coincident future dates share one line, completed, stopped and active periods stay out of catch-up', () => {
  const cfg: InsightsConfig = { ...all, schedule_preview: [
    { ...day, state: 'complete' }, { ...week, state: 'running', next_at: day.next_at }, { ...month, state: 'paused' },
  ] };
  const p = schedulePreview(cfg);
  assert.deepEqual(p.labels, ['Daily', 'Weekly']);
  assert.deepEqual(p.due, []);
  assert.match(p.running[0], /Weekly/);
  assert.match(p.paused[0], /Monthly/);
  assert.equal(schedulePreview({ ...all, daily: false, schedule_preview: [day, week, { ...month, state: 'no_activity' }] }).due.length, 1);
});

test('missing or incomplete schedule data cannot produce a confident next run', () => {
  assert.deepEqual(schedulePreview(all).unknown, ['Daily', 'Weekly', 'Monthly']);
  const p = schedulePreview({ ...all, schedule_preview: [{ ...day, next_at: null }, week, month] });
  assert.equal(p.next, null);
  assert.deepEqual(p.unknown, ['Daily']);
});
