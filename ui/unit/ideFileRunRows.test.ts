// rc.7 should #7 / #8: the editor's ⋯ menu runs a .sql file's statement (or the whole
// file) on its connection, and expands the Rust macro at the caret. Other files get neither.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

function rows(path: string, hasSelection = false, content = 'SELECT 1;') {
  const mod = loadSource(new URL('../src/modules/ide/editor/ideEditorMoreMenu.ts', import.meta.url), {
    '../../../lib/contextmenu.svelte': { ctxMenu: { showAt() {} } },
    '../ideStore.svelte': { ide: {} },
    './ideEditorStoreBridge.svelte': { flushAutoLocalHistorySnapshot() {}, toggleFormatOnSave() {} },
  }, {}, { relative: true });
  const tab = { path, name: path.split('/').pop(), language: '', content, readOnly: false };
  return [...(mod.ideFileRunRows(tab, hasSelection) as { label: string; disabled?: boolean }[])];
}

test('a .sql file offers its statement and the whole file', () => {
  assert.equal(rows('/r/q.sql').map((r) => r.label).join(' | '), 'Run SQL statement | Run SQL file');
  assert.equal(rows('/r/Q.SQL', true).map((r) => r.label).join(' | '), 'Run selected SQL | Run SQL file');
  assert.ok(rows('/r/empty.sql', false, '  \n').every((r) => r.disabled), 'an empty file runs nothing');
});

test('a .rs file offers Expand macro recursively; other files nothing', () => {
  assert.equal(rows('/r/src/main.rs').map((r) => r.label).join(' | '), 'Expand macro recursively');
  assert.equal(rows('/r/main.go').length, 0);
  assert.equal(rows('/r/notes.sql.md').length, 0);
});
