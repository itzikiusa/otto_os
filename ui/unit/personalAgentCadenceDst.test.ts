import { test } from 'node:test';
import assert from 'node:assert/strict';
import { nextForDays, nextForOnce } from '../src/modules/personal-agents/cadence.ts';

// The preview follows the daemon (otto-core cadence.rs resolve_local).
test('a spring-forward gap time previews at the jump, like the daemon', () => {
  assert.equal(nextForOnce('2026-03-08T02:30', 'America/New_York')?.toISOString(), '2026-03-08T07:00:00.000Z');
  assert.equal(nextForOnce('2026-03-29T02:30', 'Europe/Berlin')?.toISOString(), '2026-03-29T01:00:00.000Z');
  // Sunday 02:30 every week: the gap Sunday fires at 03:00 EDT.
  assert.equal(nextForDays([0], '02:30', 'America/New_York', new Date('2026-03-07T12:00:00Z'))?.toISOString(), '2026-03-08T07:00:00.000Z');
});

test('an ambiguous fall-back time previews the earlier instant', () => {
  assert.equal(nextForOnce('2026-11-01T01:30', 'America/New_York')?.toISOString(), '2026-11-01T05:30:00.000Z');
  assert.equal(nextForOnce('2026-10-25T02:30', 'Europe/Berlin')?.toISOString(), '2026-10-25T00:30:00.000Z');
});

test('ordinary times are unchanged', () => {
  assert.equal(nextForOnce('2026-07-01T09:00', 'America/New_York')?.toISOString(), '2026-07-01T13:00:00.000Z');
  assert.equal(nextForOnce('2026-01-15T09:00', 'Asia/Jerusalem')?.toISOString(), '2026-01-15T07:00:00.000Z');
  assert.equal(nextForOnce('2026-01-15T09:00', 'UTC')?.toISOString(), '2026-01-15T09:00:00.000Z');
});
