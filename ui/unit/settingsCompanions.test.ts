import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

test('plugin themes refresh their accent and radii after changing workspace styles', () => {
  const ui = { theme: 'native', resolvedScheme: 'dark', look: { id: 'atlas' }, accent: '', palette: '', corners: '' };
  let value = 'initial';
  const c = componentFunctions(new URL('../src/modules/plugins/PluginFrame.svelte', import.meta.url),
    ['themeVars', 'themeKey'], { ui, document: { documentElement: {} }, cachedThemeKey: '', cachedThemeVars: {},
      THEME_KEYS: ['accent', 'radius-s'], getComputedStyle: () => ({ getPropertyValue: () => value }) });
  assert.equal(c.themeVars()['--accent'], 'initial');
  ui.look.id = 'focus';
  value = 'focus';
  assert.equal(c.themeVars()['--accent'], value);
  ui.palette = 'paper';
  value = 'paper';
  assert.equal(c.themeVars()['--accent'], value);
  ui.corners = 'square';
  value = '0px';
  assert.equal(c.themeVars()['--radius-s'], value);
});

test('a phone rename keeps the entire character where UTF-16 slicing would break JSON decoding', async () => {
  const name = '📱'.repeat(39) + 'A📱';
  const row = { id: 'one', name: 'Phone' };
  const c = componentFunctions(new URL('../src/modules/settings/PhoneAccess.svelte', import.meta.url),
    ['mark', 'rename'], { devices: [row], busy: new Set(), confirmer: { promptText: async () => name },
      phoneApi: { rename: async (id: string, name: string) => ({ id, name }) } });
  await c.rename(row);
  assert.equal(c.devices[0].name, name);
});

test('a delayed plugin refresh cannot undo a successful restart in Settings', async () => {
  const old = { slug: 'demo', name: 'Demo', pid: 123 };
  const pending = deferred<object[]>();
  const c = componentFunctions(new URL('../src/modules/settings/PluginsSettings.svelte', import.meta.url),
    ['load', 'restartHelper'], { alive: true, busy: null, loading: false, loadSeq: 0, list: [old], loadError: '',
      api: { get: () => pending.promise, post: async () => ({ ...old, pid: 456 }) },
      plugins: { load: async () => {} }, toasts: { success() {} } });
  const refresh = c.load();
  await c.restartHelper(old);
  pending.resolve([old]);
  await refresh;
  assert.equal(c.list[0].pid, 456);
  assert.equal(c.loading, false);
});

test('quickly turning a channel notification back off saves the final choice last', async () => {
  const first = deferred<void>();
  const key = 'channels.notify_review_done';
  let value = false;
  const c = componentFunctions(new URL('../src/modules/settings/Notifications.svelte', import.meta.url),
    ['toggleFlag'], { flagValues: { [key]: false }, savingFlags: new Set(),
      api: { put: async (_url: string, data: Record<string, boolean>) => {
        if (data[key]) await first.promise;
        value = data[key];
      } } });
  const on = c.toggleFlag(key, true);
  const off = c.toggleFlag(key, false);
  first.resolve();
  await Promise.all([on, off]);
  assert.equal(value, false);
  assert.equal(c.flagValues[key], value);
});

test('a rejected trailing notification write restores the actual acknowledged value and can retry', async () => {
  const first = deferred<void>();
  const key = 'channels.notify_insight_ready';
  const writes: boolean[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/Notifications.svelte', import.meta.url),
    ['toggleFlag'], { flagValues: { [key]: false }, savingFlags: new Set(), toasts: { error() {} }, loadErrorText: String,
      api: { put: async (_url: string, data: Record<string, boolean>) => {
        writes.push(data[key]);
        if (writes.length === 1) await first.promise;
        else if (writes.length === 2) throw new Error('offline');
      } } });
  const on = c.toggleFlag(key, true);
  const off = c.toggleFlag(key, false);
  first.resolve();
  await Promise.all([on, off]);
  assert.equal(c.flagValues[key], true);
  await c.toggleFlag(key, false);
  assert.deepEqual(writes, [true, false, false]);
  assert.equal(c.flagValues[key], false);
});
