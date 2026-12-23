import { test } from 'node:test';
import assert from 'node:assert/strict';
import { appendBacklinks, backlinksRemaining, matchBacklinks, orderBacklinks, toBacklinkPage } from '../src/modules/vault/backlinkPaging.ts';

const row = (path: string, kind = 'wiki') => ({ path, kind, title: path, context: '' });

test('a paged reply passes through; a bare array is every backlink at once', () => {
  const page = { backlinks: [row('a.md')], total: 250, offset: 100, limit: 100 };
  assert.equal(toBacklinkPage(page, 100), page);
  const legacy = toBacklinkPage([row('a.md'), row('b.md')], 100);
  assert.deepEqual([legacy.total, legacy.backlinks.length, legacy.offset], [2, 2, 100]);
});

test('the next page appends without repeating a row the list already shows', () => {
  const shown = [row('a.md'), row('b.md')];
  const next = [row('b.md'), row('b.md', 'embed'), row('c.md')];
  assert.deepEqual(appendBacklinks(shown, next).map((r) => `${r.path}:${r.kind}`), ['a.md:wiki', 'b.md:wiki', 'b.md:embed', 'c.md:wiki']);
});

test('notes this one links to come first in its own order, then by path with 2 before 10', () => {
  const rows = ['bulk/note-0.md', 'bulk/note-1.md', 'bulk/note-10.md', 'bulk/note-2.md', 'runbooks/deploy.md', 'services/orders-api.md'].map((p) => row(p));
  const outgoing = [{ dst_path: 'services/orders-api.md' }, { dst_path: null }, { dst_path: 'runbooks/deploy.md' }, { dst_path: 'services/orders-api.md' }];
  assert.deepEqual(orderBacklinks(rows, outgoing).map((r) => r.path),
    ['services/orders-api.md', 'runbooks/deploy.md', 'bulk/note-0.md', 'bulk/note-1.md', 'bulk/note-2.md', 'bulk/note-10.md']);
  assert.equal(rows[0].path, 'bulk/note-0.md', 'the loaded list is not changed');
});

test('the filter reads the title, the path and the sentence; empty keeps every row', () => {
  const rows = [
    { path: 'ops/login.md', kind: 'wiki', title: 'Login', context: 'calls the token service' },
    { path: 'api/refresh.md', kind: 'wiki', title: 'Refresh', context: '' },
  ];
  assert.deepEqual(matchBacklinks(rows, ' TOKEN ').map((r) => r.title), ['Login']);
  assert.deepEqual(matchBacklinks(rows, 'api/').map((r) => r.title), ['Refresh']);
  assert.equal(matchBacklinks(rows, '  '), rows);
  assert.deepEqual(matchBacklinks(rows, 'nothing'), []);
});

test('"show more" counts what is not loaded and never goes negative', () => {
  assert.equal(backlinksRemaining(100, 250), 150);
  assert.equal(backlinksRemaining(250, 250), 0);
  assert.equal(backlinksRemaining(260, 250), 0);
});
