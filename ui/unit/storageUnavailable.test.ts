import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadStorageView, saveStorageView } from '../src/modules/settings/storageView.ts';
import { readIdeUndoDraft, readJournalMap, removeIdeUndoDraft, writeIdeUndoDraftImmediate } from '../src/lib/components/cm-ide-drafts.ts';
import { readIdeClipboardHistory, recordIdeClipboardEntry } from '../src/lib/components/cm-ide-history.ts';

function blocked(run: () => void) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true, get() { throw new DOMException('Storage blocked', 'SecurityError'); },
  });
  try { run(); } finally {
    if (previous) Object.defineProperty(globalThis, 'localStorage', previous);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  }
}

test('Storage settings can open and change when even accessing storage is denied', () => blocked(() => {
  assert.deepEqual(loadStorageView(), { open: null, days: {}, scroll: 0 });
  saveStorageView({ open: 'reviews', days: {}, scroll: 1 });
}));

test('IDE draft and journal access remain optional when the storage accessor throws', () => blocked(() => {
  writeIdeUndoDraftImmediate('/app/a.ts', 'a', 'ab');
  assert.equal(readIdeUndoDraft('/app/a.ts'), null);
  assert.deepEqual(readJournalMap(), {});
  removeIdeUndoDraft('/app/a.ts');
}));

test('a blocked storage accessor does not interrupt clipboard actions', () => blocked(() => {
  assert.deepEqual(readIdeClipboardHistory(), []);
  assert.equal(recordIdeClipboardEntry('hello')[0].text, 'hello');
}));
