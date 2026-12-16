import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function storage() {
  const category = { id: 'reviews', label: 'Reviews', retention_days: 30 };
  const report = { categories: [category] };
  const response = deferred<typeof report>();
  const puts: number[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/StorageSettings.svelte', import.meta.url),
    ['load', 'setRetention', 'runPreview', 'apply'], {
      report, storageCache: { report }, loading: false, loadError: '', preview: null, busy: false,
      api: { get: () => response.promise, put: async (_: string, { days }: { days: number }) => puts.push(days) },
      toasts: { success() {} }, loadErrorText: (err: Error) => err.message,
      toastError: (_: string, err: unknown) => { throw err; },
    });
  return { c, response, category, puts };
}

test('a measurement in progress prevents retention writes to a superseded row', async () => {
  const { c, response, category, puts } = storage();
  const pending = c.load(true);
  const select = { value: '0' };
  await c.setRetention(category, { currentTarget: select });
  response.resolve({ categories: [{ ...category, retention_days: 30 }] });
  await pending;
  assert.deepEqual(puts, []);
  assert.equal(select.value, '30');
  await c.setRetention(c.report.categories[0], { currentTarget: { value: '0' } });
  assert.deepEqual(puts, [0]);
  assert.equal(c.report.categories[0].retention_days, 0);
});

test('after a failed refresh, reopening Storage retries instead of showing stale sizes as current', async () => {
  const { c, response } = storage();
  const pending = c.load(true);
  response.reject(new Error('offline'));
  await pending;
  assert.equal(c.loadError, 'offline');
  assert.ok(c.report, 'the current view still has an explicitly stale snapshot');
  assert.equal(c.storageCache.report, null);
});
