// Edit history that refreshes while it is open (live updates, B/V2): the newest
// page is re-read and joined to the older pages already loaded.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { HISTORY_PAGE, joinHistory } from '../src/modules/vault/historyPage.ts';

const rows = (from: number, to: number, tag = '') => Array.from({ length: from - to + 1 }, (_, i) => ({ id: String(from - i), tag }));

test('new edits go on top and older pages stay', () => {
  const shown = rows(400, 1);
  const out = joinHistory(rows(402, 203, 'fresh'), shown, false);
  assert.equal(out.rows.length, 402);
  assert.deepEqual(out.rows.slice(0, 3).map((r) => r.id), ['402', '401', '400']);
  assert.equal(out.rows[0].tag, 'fresh');
  assert.equal(out.rows.at(-1)!.id, '1');
  assert.equal(new Set(out.rows.map((r) => r.id)).size, 402);
  assert.equal(out.more, false);
});

test('a short page is the whole history', () => {
  const out = joinHistory(rows(3, 1), rows(5, 1), true);
  assert.deepEqual(out.rows.map((r) => r.id), ['3', '2', '1']);
  assert.equal(out.more, false);
});

test('more new edits than one page: no hidden gap', () => {
  const out = joinHistory(rows(900, 701), rows(500, 301), false);
  assert.equal(out.rows.length, HISTORY_PAGE);
  assert.equal(out.more, true, 'the rest is behind “Load older edits”');
});
