// The IDE dock reopens on the tool window it was left on, whichever it was.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { loadSource } from './sourceHarness.ts';

const { IDE_BOTTOM_TABS, restoreBottomTab } = loadSource(new URL('../src/modules/ide/store/ideTypes.ts', import.meta.url), {
  'lib/api/client': {},
}, {}, { relative: true });
const { IDE_DOCK_ORDER } = loadSource(new URL('../src/modules/ide/ideDockTabs.svelte.ts', import.meta.url), {});

test('the SQL, Devices and Macro panels come back after a restart', () => {
  for (const tab of ['sql', 'devices', 'macro']) assert.equal(restoreBottomTab(tab), tab);
});

test('no saved tab, or one this build does not know, opens Run', () => {
  assert.equal(restoreBottomTab(null), 'run');
  assert.equal(restoreBottomTab('nope'), 'run');
});

test('every tool window the dock can show is restorable', () => {
  assert.deepEqual([...IDE_BOTTOM_TABS].sort(), [...IDE_DOCK_ORDER].sort());
  for (const tab of IDE_DOCK_ORDER) assert.equal(restoreBottomTab(tab), tab);
});

test('the store restores its tab through restoreBottomTab', () => {
  const store = readFileSync(new URL('../src/modules/ide/ideStore.svelte.ts', import.meta.url), 'utf8');
  assert.match(store, /activeBottomTab = \$state<IdeBottomTab>\(restoreBottomTab\(lsGet\(DOCK_TAB_KEY\)\)\)/);
});
