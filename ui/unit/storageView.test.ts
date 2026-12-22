import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  DEFAULT_DAYS, STORAGE_VIEW_KEY, cleanSummary, daysFor, groupCategories, groupSummary, incompleteCategory,
  loadStorageView, parseStorageView, saveStorageView, unlistedBytes,
} from '../src/modules/settings/storageView.ts';
import type { StorageReport } from '../src/lib/api/types';

test('sleeping store retains its folder size and separate files while table sizes stay unknown', () => {
  const usage = {
    id: 'usage', label: 'Usage history', group: 'usage' as const, hint: '', bytes: 1024,
    parts: [{ label: 'usage-ingestion.sqlite3', bytes: 1024 }], cleanable: true, retention_days: 0,
  };
  const folder = { ...usage, id: 'usage-other', bytes: 2048, parts: [{ label: 'server files', bytes: 2048 }], cleanable: false };
  const report: StorageReport = {
    computed_at: '', outdated: false, data_dir_bytes: 3072, db_file_bytes: 0, db_free_bytes: 0,
    usage_store_bytes: 2048, usage_store_note: 'Sleeping', categories: [usage, folder],
  };
  assert.equal(groupSummary(report, 'usage'), '3 KB');
  assert.equal(incompleteCategory(folder, report.usage_store_note), false);
  assert.equal(incompleteCategory(usage, report.usage_store_note), true);
  assert.equal(incompleteCategory(usage, null), false);
  assert.equal(groupSummary({ ...report, categories: [usage] }, 'usage'), 'Breakdown unavailable');
});

test('storage breakdown accounts for the bytes outside the largest 12 parts', () => {
  const parts = Array.from({ length: 12 }, (_, i) => ({ label: String(i), bytes: 100 }));
  assert.equal(unlistedBytes({ bytes: 1242, parts }), 42);
  assert.equal(unlistedBytes({ bytes: 1200, parts }), 0);
});

test('clean-up totals count rows and folder contents across the entire preview', () => {
  const item = { what: 'table', bytes: 10, count: 7 };
  assert.equal(cleanSummary([{ ...item, kind: 'rows' }]), '7 rows');
  assert.equal(cleanSummary(Array.from({ length: 31 }, () => ({ ...item, kind: 'partition' }))), '217 rows');
  assert.equal(cleanSummary([
    { ...item, kind: 'rows' }, { ...item, kind: 'file', count: 1 },
    { ...item, kind: 'folder' }, { ...item, kind: 'folder', count: 0 },
  ]), '7 rows, 1 file, 2 folders (7 files inside)');
  assert.equal(cleanSummary([{ ...item, kind: 'folder', count: 0 }]), '1 folder (0 files inside)');
  assert.equal(cleanSummary([]), '0 items');
});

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
    computed_at: '', outdated: false, data_dir_bytes: 0, db_file_bytes: 0, db_free_bytes: 0, usage_store_bytes: 0, usage_store_note: null,
    categories: [cat('a', 'database', 1), cat('b', 'files', 9), cat('c', 'database', 5)],
  } as StorageReport;
  assert.deepEqual(groupCategories(report, 'database').map((c) => c.id), ['c', 'a']);
  assert.deepEqual(groupCategories(report, 'usage'), []);
});
