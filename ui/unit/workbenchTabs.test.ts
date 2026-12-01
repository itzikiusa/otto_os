// Unified outer connection tab strip helpers (DB, Kafka, SSH): ordering,
// Close / Close others / Close to the right / Close all targeting, safe
// batch-close ordering (non-selected DB tabs closed before selected DB tab),
// and menu item enabled/disabled states.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  closeWorkbenchTabs,
  orderedWorkbenchTabs,
  tabsToClose,
  workbenchTabCloseMenuItems,
  type WorkbenchTabRef,
} from '../src/lib/database/workbenchTabs.ts';

test('orderedWorkbenchTabs keeps DB → Kafka → SSH display order', () => {
  const all = orderedWorkbenchTabs(['db1', 'db2'], ['k1'], ['ssh1', 'ssh2']);
  assert.deepEqual(all, [
    { kind: 'db', id: 'db1' },
    { kind: 'db', id: 'db2' },
    { kind: 'kafka', id: 'k1' },
    { kind: 'ssh', id: 'ssh1' },
    { kind: 'ssh', id: 'ssh2' },
  ]);
});

test('tabsToClose resolves one, others, right, and all across mixed tab kinds', () => {
  const all = orderedWorkbenchTabs(['db1', 'db2'], ['k1'], ['ssh1']);
  const mid: WorkbenchTabRef = { kind: 'db', id: 'db2' };
  assert.deepEqual(tabsToClose(all, mid, 'one'), [{ kind: 'db', id: 'db2' }]);
  assert.deepEqual(tabsToClose(all, mid, 'others'), [
    { kind: 'db', id: 'db1' },
    { kind: 'kafka', id: 'k1' },
    { kind: 'ssh', id: 'ssh1' },
  ]);
  assert.deepEqual(tabsToClose(all, mid, 'right'), [
    { kind: 'kafka', id: 'k1' },
    { kind: 'ssh', id: 'ssh1' },
  ]);
  assert.deepEqual(tabsToClose(all, { kind: 'ssh', id: 'ssh1' }, 'right'), []);
  assert.deepEqual(tabsToClose(all, mid, 'all'), all);
});

test('closeWorkbenchTabs closes non-selected DB tabs before the selected DB tab, then Kafka, then SSH', async () => {
  const closed: string[] = [];
  const all = orderedWorkbenchTabs(['db1', 'db2', 'db3'], ['k1'], ['ssh1']);
  await closeWorkbenchTabs(all, {
    selectedDbId: 'db1',
    closeDb: (id) => closed.push(`db:${id}`),
    closeKafka: (id) => closed.push(`kafka:${id}`),
    closeSsh: async (id) => {
      closed.push(`ssh:${id}`);
    },
  });
  assert.deepEqual(closed, ['db:db2', 'db:db3', 'db:db1', 'kafka:k1', 'ssh:ssh1']);
});

test('workbenchTabCloseMenuItems disables Close others on single tab and Close to the right on rightmost tab', () => {
  const noop = { closeDb() {}, closeKafka() {}, closeSsh() {} };

  const single = orderedWorkbenchTabs(['db1'], [], []);
  const singleMenu = workbenchTabCloseMenuItems(single, { kind: 'db', id: 'db1' }, noop);
  assert.deepEqual(
    singleMenu.map((m) => [m.label, !!m.disabled]),
    [
      ['Close', false],
      ['Close others', true],
      ['Close to the right', true],
      ['Close all', false],
    ],
  );

  const multi = orderedWorkbenchTabs(['db1'], ['k1'], ['ssh1']);
  const leftMenu = workbenchTabCloseMenuItems(multi, { kind: 'db', id: 'db1' }, noop);
  assert.deepEqual(
    leftMenu.map((m) => [m.label, !!m.disabled]),
    [
      ['Close', false],
      ['Close others', false],
      ['Close to the right', false],
      ['Close all', false],
    ],
  );

  const rightMenu = workbenchTabCloseMenuItems(multi, { kind: 'ssh', id: 'ssh1' }, noop);
  assert.deepEqual(
    rightMenu.map((m) => [m.label, !!m.disabled]),
    [
      ['Close', false],
      ['Close others', false],
      ['Close to the right', true],
      ['Close all', false],
    ],
  );
});
