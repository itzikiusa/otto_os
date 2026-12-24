// Session times in Usage: on the reader's clock, and an instant in their zone.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { clockText } from '../src/lib/intlCache.ts';
import { activityTime, fmtLastActive, shortDay } from '../src/modules/usage/tokenParts.ts';

function inZone(zone: string, check: () => void): void {
  const before = process.env.TZ;
  process.env.TZ = zone;
  try { check(); } finally {
    if (before === undefined) delete process.env.TZ;
    else process.env.TZ = before;
  }
}

test('the time follows the locale: 24 hours, or AM and PM', () => {
  assert.equal(fmtLastActive('2026-06-16 14:32:05.123', 'en-GB'), '16 Jun, 14:32');
  assert.match(fmtLastActive('2026-06-16 14:32:05.123', 'en-US'), /^Jun 16, 2:32\sPM$/);
  assert.match(fmtLastActive('2026-06-16 00:05:00', 'en-US'), /^Jun 16, 12:05\sAM$/);
  assert.equal(fmtLastActive('2026-06-16 14:32'), `${shortDay('2026-06-16')}, ${clockText('14:32')}`, 'the reader’s own clock by default');
});

test('a stored wall time has no zone, so it does not move', () => {
  for (const zone of ['UTC', 'Asia/Jerusalem', 'America/New_York']) {
    inZone(zone, () => assert.equal(fmtLastActive('2026-06-16 14:32:05.123', 'en-GB'), '16 Jun, 14:32', zone));
  }
});

test('an instant moves to the reader’s zone, date included', () => {
  const at = '2026-06-16T22:32:05.007Z';
  inZone('UTC', () => assert.equal(fmtLastActive(at, 'en-GB'), '16 Jun, 22:32'));
  inZone('Asia/Jerusalem', () => {
    assert.equal(fmtLastActive(at, 'en-GB'), '17 Jun, 01:32');
    assert.equal(fmtLastActive('2026-06-16T22:32:05+00:00', 'en-GB'), '17 Jun, 01:32');
    assert.equal(activityTime(at), '2026-06-17 01:32:05.007');
    // Sorted as text beside a measured session's wall time, the later one wins.
    assert.ok(activityTime(at) > activityTime('2026-06-16 23:50:00.000'));
  });
  inZone('America/New_York', () => assert.equal(fmtLastActive(at, 'en-GB'), '16 Jun, 18:32'));
});

test('what is no time stays as it is', () => {
  for (const text of ['', '2026-06-16', 'soon', 'T99:99Z']) assert.equal(fmtLastActive(text, 'en-GB'), text);
});

test('a day is written as the locale does, and stays that day in every zone', () => {
  for (const zone of ['UTC', 'Pacific/Kiritimati', 'America/New_York']) {
    inZone(zone, () => {
      assert.equal(shortDay('2026-11-24', 'en-GB'), '24 Nov', zone);
      assert.equal(shortDay('2026-11-24', 'en-US'), 'Nov 24', zone);
    });
  }
  assert.equal(shortDay('11-24'), '11-24');
});
