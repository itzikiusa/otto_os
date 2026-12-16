import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function themes() {
  const created = deferred<void>();
  const selection = deferred<object>();
  const removed = deferred<void>();
  const started = deferred<void>();
  const custom = { id: 'custom', label: 'First', capacity: 1 };
  const resp = { active: 'none', themes: [custom] };
  const calls: string[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/SessionNames.svelte', import.meta.url),
    ['createTheme', 'load', 'setActive', 'deleteTheme', 'busy', 'draftChanged'], {
      resp, newLabel: 'Second', newNames: 'Name', saving: false, creating: false, deleting: null,
      loading: false, loadError: '', loadedAt: '', pendingDraft: null,
      plural: () => 'one', confirmer: { ask: async () => true },
      toasts: { success() {}, error(e: string) { throw new Error(e); } },
      api: {
        post: () => { calls.push('create'); return created.promise; },
        get: async () => { calls.push('refresh'); return { active: 'none', themes: [] }; },
        put: () => { calls.push('select'); return selection.promise; },
        del: () => { calls.push('delete'); started.resolve(); return removed.promise; },
      },
    });
  return { c, calls, created, selection, removed, custom, started };
}

test('typing a new name list before the create reply preserves the edited draft', async () => {
  const { c, created } = themes();
  const pending = c.createTheme();
  c.newLabel = 'Third';
  c.newNames = 'Next name';
  created.resolve();
  await pending;
  assert.equal(c.newLabel, 'Third');
  assert.equal(c.newNames, 'Next name');
});

test('a successful create clears just the submitted draft and refreshes the themes', async () => {
  const { c, calls, created } = themes();
  const pending = c.createTheme();
  created.resolve();
  await pending;
  assert.deepEqual(calls, ['create', 'refresh']);
  assert.equal(c.newLabel, '');
  assert.equal(c.newNames, '');
});

test('a late selection reply cannot resurrect a deleted theme', async () => {
  const { c, calls, custom, selection, removed } = themes();
  const selecting = c.setActive(custom.id);
  removed.resolve();
  await c.deleteTheme(custom);
  selection.resolve({ active: custom.id, themes: [custom] });
  await selecting;
  assert.deepEqual(calls, ['select']);
  await c.deleteTheme(custom);
  assert.deepEqual(calls, ['select', 'delete', 'refresh']);
  assert.equal(c.resp.active, 'none');
  assert.equal(c.resp.themes.length, 0);
});

test('a pending delete blocks simultaneous creation and selection until the refresh finishes', async () => {
  const { c, calls, custom, created, selection, removed, started } = themes();
  const deleting = c.deleteTheme(custom);
  await started.promise;
  created.resolve();
  selection.resolve({ active: custom.id, themes: [custom] });
  await c.setActive(custom.id);
  await c.createTheme();
  removed.resolve();
  await deleting;
  assert.deepEqual(calls, ['delete', 'refresh']);
});
