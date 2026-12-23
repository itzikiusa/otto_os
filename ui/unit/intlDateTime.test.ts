// formatDateTime with options that name no field keeps the time of day.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { clockText, formatDateTime, formatTime, getDateTimeFormat } from '../src/lib/intlCache.ts';

const at = '2026-03-05T21:07:09Z';

test('a time zone alone keeps the date and the time, in that zone', () => {
  assert.equal(formatDateTime(at, { timeZone: 'UTC' }, 'en-GB'), '05/03/2026, 21:07:09');
  assert.equal(formatDateTime(at, { timeZone: 'Asia/Tokyo' }, 'en-GB'), '06/03/2026, 06:07:09');
  assert.match(formatDateTime(at, { timeZone: undefined }, 'en-GB'), /:07:09$/);
});

test('named fields are used exactly as asked', () => {
  assert.equal(formatDateTime(at, { timeZone: 'UTC', hour: '2-digit', minute: '2-digit' }, 'en-GB'), '21:07');
  assert.equal(formatDateTime(at, { timeZone: 'UTC', dateStyle: 'medium' }, 'en-GB'), '5 Mar 2026');
});

test('a locale that counts to 24 reads two digits', () => {
  const morning = '2026-03-05T09:00:00Z';
  for (const locale of ['en-GB', 'en-IL', 'he-IL', 'de']) {
    assert.equal(formatTime(morning, { timeZone: 'UTC', hour: '2-digit', minute: '2-digit' }, locale), '09:00', locale);
    assert.equal(formatTime(morning, { timeZone: 'UTC', hour: 'numeric', minute: '2-digit' }, locale), '09:00', locale);
    assert.equal(formatTime(at, { timeZone: 'UTC', hour: 'numeric', minute: '2-digit' }, locale), '21:07', locale);
  }
  assert.equal(formatTime('2026-03-05T00:05:00Z', { timeZone: 'UTC', hour: '2-digit', minute: '2-digit' }, 'en-GB'), '00:05', 'midnight is not 24:05');
  assert.equal(clockText('09:00', 'en-GB'), '09:00');
  assert.equal(clockText('9:05', 'he-IL'), '09:05');
});

test('a locale that counts to 12 reads AM and PM, without a leading zero', () => {
  const morning = '2026-03-05T09:00:00Z';
  for (const hour of ['2-digit', 'numeric'] as const) {
    assert.match(formatTime(morning, { timeZone: 'UTC', hour, minute: '2-digit' }, 'en-US'), /^9:00\sAM$/);
    assert.match(formatTime(at, { timeZone: 'UTC', hour, minute: '2-digit' }, 'en-US'), /^9:07\sPM$/);
  }
  assert.match(formatDateTime(at, { timeZone: 'UTC', dateStyle: 'medium', timeStyle: 'short' }, 'en-US'), /^Mar 5, 2026, 9:07\sPM$/);
  assert.match(formatTime('2026-03-05T00:05:00Z', { timeZone: 'UTC', hour: '2-digit', minute: '2-digit' }, 'en-US'), /^12:05\sAM$/);
  assert.match(clockText('09:00', 'en-US'), /^9:00\sAM$/);
  assert.equal(clockText('soon', 'en-US'), 'soon', 'what is no time stays as it is');
});

test('without a locale the reader’s own clock decides', () => {
  const to12 = new Intl.DateTimeFormat(undefined, { hour: 'numeric' }).resolvedOptions().hour12;
  if (to12) {
    assert.equal(formatDateTime(at), new Date(at).toLocaleString());
    assert.equal(formatTime(at), new Date(at).toLocaleTimeString());
  } else {
    for (const text of [formatDateTime(at), formatTime(at)]) assert.doesNotMatch(text, /[AP]M/);
  }
  assert.equal(/21/.test(clockText('21:07')), !to12);
});

test('a caller that names its clock keeps it, and a date alone is untouched', () => {
  assert.match(getDateTimeFormat('en-US', { timeZone: 'UTC', hour: 'numeric', hour12: true }).format(new Date(at)), /9\sPM/);
  assert.equal(getDateTimeFormat('en-US', { timeZone: 'UTC', month: 'short', day: 'numeric' }).format(new Date(at)), 'Mar 5');
});
