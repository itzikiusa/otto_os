import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  DEFAULT_DAYS, STORAGE_VIEW_KEY, daysFor, groupCategories, loadStorageView, parseStorageView, saveStorageView,
} from '../src/modules/settings/storageView.ts';
import type { StorageReport } from '../src/lib/api/types';

function memoryStore() {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), m };
}

test('leave and return: the open category, each window and the scroll position come back', () => {
  const store = memoryStore();
  assert.deepEqual(loadStorageView(store), { open: null, days: {}, scroll: 0 });
  const view = loadStorageView(store);
  view.open = 'reviews';
  view.days.reviews = 90;
  view.days.caches = 7;
  view.scroll = 420;
  saveStorageView(view, store);
  // A new page instance (switching page, window, a reload or a restart) reads the same state.
  assert.deepEqual(loadStorageView(store), { open: 'reviews', days: { reviews: 90, caches: 7 }, scroll: 420 });
  assert.equal(daysFor(loadStorageView(store), 'reviews'), 90);
  assert.equal(daysFor(loadStorageView(store), 'flows'), DEFAULT_DAYS);
  // Closing the category is kept too.
  saveStorageView({ ...view, open: null }, store);
  assert.equal(loadStorageView(store).open, null);
  assert.ok(store.m.has(STORAGE_VIEW_KEY));
});

test('a corrupt or foreign entry falls back to the defaults field by field', () => {
  assert.deepEqual(parseStorageView('not json'), { open: null, days: {}, scroll: 0 });
  assert.deepEqual(parseStorageView('[1,2]'), { open: null, days: {}, scroll: 0 });
  assert.deepEqual(
    parseStorageView(JSON.stringify({ open: 5, scroll: -3, days: { a: 30, b: 3, c: '30', d: 365 } })),
    { open: null, days: { a: 30, d: 365 }, scroll: 0 },
  );
  // No storage at all (private mode, plain-http phone page): defaults, no throw.
  assert.deepEqual(loadStorageView(undefined), { open: null, days: {}, scroll: 0 });
  const throwing = { getItem: () => { throw new Error('denied'); }, setItem: () => { throw new Error('denied'); } };
  assert.deepEqual(loadStorageView(throwing), { open: null, days: {}, scroll: 0 });
  assert.doesNotThrow(() => saveStorageView({ open: 'x', days: {}, scroll: 0 }, throwing));
});

test('a group lists its own categories, largest first', () => {
  const cat = (id: string, group: 'database' | 'usage' | 'files', bytes: number) =>
    ({ id, label: id, group, hint: '', bytes, parts: [], cleanable: false, retention_days: 0 });
  const report = {
    computed_at: '', data_dir_bytes: 0, db_file_bytes: 0, db_free_bytes: 0, usage_store_bytes: 0, usage_store_note: null,
    categories: [cat('a', 'database', 1), cat('b', 'files', 9), cat('c', 'database', 5)],
  } as StorageReport;
  assert.deepEqual(groupCategories(report, 'database').map((c) => c.id), ['c', 'a']);
  assert.deepEqual(groupCategories(report, 'usage'), []);
});
