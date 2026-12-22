// formatDateTime with options that name no field keeps the time of day.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { formatDateTime } from '../src/lib/intlCache.ts';

const at = '2026-03-05T21:07:09Z';

test('a time zone alone keeps the date and the time, in that zone', () => {
  assert.equal(formatDateTime(at, { timeZone: 'UTC' }, 'en-GB'), '05/03/2026, 21:07:09');
  assert.equal(formatDateTime(at, { timeZone: 'Asia/Tokyo' }, 'en-GB'), '06/03/2026, 6:07:09');
  assert.match(formatDateTime(at, { timeZone: undefined }, 'en-GB'), /:07:09$/);
});

test('named fields are used exactly as asked', () => {
  assert.equal(formatDateTime(at, { timeZone: 'UTC', hour: '2-digit', minute: '2-digit' }, 'en-GB'), '21:07');
  assert.equal(formatDateTime(at, { timeZone: 'UTC', dateStyle: 'medium' }, 'en-GB'), '5 Mar 2026');
});
