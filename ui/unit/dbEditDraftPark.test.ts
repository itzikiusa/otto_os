import * as blobText from '../src/lib/database/blob-text.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as plural from '../src/lib/plural.ts';

const sql = loadSource(new URL('../src/modules/database/edit-sql.ts', import.meta.url), {
  '../../lib/database/blob-text.ts': blobText,
  './results-format': { compactJson: JSON.stringify, cellStr: String, isComplex: () => false },
}, {}, { relative: true });

// A half-typed cell edit used to vanish when the grid's view state was parked
// (switching to Structure, another tab or module): only the already-parked
// pending changes were saved. `parkDraft` turns a changed draft into one.
function flow() {
  const { EditFlow } = loadSource(new URL('../src/modules/database/EditFlow.svelte.ts', import.meta.url), {
    '../../lib/database/blob-text': blobText,
    '../../lib/toast.svelte': { toasts: { info() {}, success() {}, error() {}, warn() {} } },
    './review-batch': {},
    './review-reconcile': {},
    './delete-guard': {},
    '../../lib/stores/database.svelte': { database: {} },
    './results-format': { prettyJson: JSON.stringify, compactJson: JSON.stringify, cellStr: (v: unknown) => String(v), looksLikeSql: () => false, isComplex: (v: unknown) => typeof v === 'object' && v !== null, SET_NULL: '\u0000otto:set-null', SET_EMPTY: '\u0000otto:set-empty' },
    './edit-types': { adapterFor: () => sql.sqlAdapter },
    './edit-sql': sql, './edit-mongo': {}, '../../lib/jsonTree/expansion-plan': {},
    './edit-typed': {}, './edit-check': loadSource(new URL('../src/modules/database/edit-check.ts', import.meta.url), {}, {}, { relative: true }), './insert-flow.svelte': { InsertFlow: class { target = null; form = null; } },
    '../../lib/toastError': { toastError() {} }, '../../lib/plural': plural,
  });
  const f = new EditFlow();
  Object.assign(f, {
    editable: true, result: { columns: [{ name: 'id' }, { name: 'v' }] }, engine: 'mysql',
    statement: 'SELECT * FROM t', ranNode: 'app', editDb: 'app', editTable: 't', editPkCols: ['id'],
    connectionId: 'c1', liveRows: [[1, 'a'], [2, 'b']],
  });
  return f;
}

test('a changed in-progress cell edit is parked as a pending change', () => {
  const f = flow();
  f.beginEdit(1, 1);
  f.editing.value = 'b2';
  const pending = f.parkDraft();
  assert.equal(pending.get(1)?.cells.get(1), 'b2');
  assert.equal(f.editing, null);
});

test('an unchanged draft parks nothing', () => {
  const f = flow();
  f.beginEdit(0, 1);
  assert.equal(f.parkDraft().size, 0);
  assert.equal(f.editing, null);
});

test('a draft whose row is gone is dropped, never thrown on', () => {
  const f = flow();
  f.beginEdit(1, 1);
  f.editing.value = 'zz';
  f.liveRows = [[1, 'a']];
  assert.equal(f.parkDraft().size, 0);
  assert.equal(f.editing, null);
});

test('with no edit open the pending map is returned as is', () => {
  const f = flow();
  f.parkValue(0, 1, 'x');
  assert.equal(f.parkDraft().get(0)?.cells.get(1), 'x');
});

// C-258: an <input> drops line breaks, so a multi-line value is edited in the
// cell viewer's textarea and the saved draft keeps them.
test('a multi-line value opens the viewer editor, not the one-line input', () => {
  const f = flow();
  f.liveRows = [[1, 'a\nb']];
  f.beginEdit(0, 1);
  assert.equal(f.editing, null);
  assert.equal(f.viewerEditing, true);
  assert.equal(f.viewerDraft, 'a\nb');
  f.viewerDraft = 'a\nc';
  f.saveViewerEdit();
  assert.equal(f.pending.get(0)?.cells.get(1), 'a\nc');
});

// C-271: ⌘Z / ⇧⌘Z walk the parked drafts; a batch (a paste) is one step.
const cells = (f: { pending: Map<number, { cells: Map<number, string> }> }) => [...f.pending.values()].reduce((n, p) => n + p.cells.size, 0);
test('undo x3 empties the drafts and redo x3 restores them', () => {
  const f = flow();
  f.liveRows = [[1, 'a', 'x'], [2, 'b', 'y']];
  f.result = { columns: [{ name: 'id' }, { name: 'v' }, { name: 'w' }] };
  f.beginEdit(0, 1); f.editing.value = 'a2'; f.commitEdit();
  f.beginEdit(1, 1); f.editing.value = 'b2'; f.commitEdit();
  f.parkValue(1, 2, 'NULL');
  assert.equal(cells(f), 3);
  for (const n of [2, 1, 0]) { assert.equal(f.undoRedo(-1), true); assert.equal(cells(f), n); }
  assert.equal(f.undoRedo(-1), false);
  for (const n of [1, 2, 3]) { assert.equal(f.undoRedo(1), true); assert.equal(cells(f), n); }
  assert.equal(f.pending.get(1)?.cells.get(2), 'NULL');
  assert.equal(f.undoRedo(1), false);
});

test('Discard is undoable, a batch is one step, a new result forgets the history', () => {
  const f = flow();
  f.parkValue(0, 1, 'x');
  f.discardPending();
  f.undoRedo(-1);
  assert.equal(f.pendingValue(0, 1), 'x');
  f.batchEdits(() => { f.parkValue(0, 1, 'p'); f.parkValue(1, 1, 'q'); });
  assert.equal(cells(f), 2);
  f.undoRedo(-1);
  assert.equal(f.pendingValue(0, 1), 'x');
  assert.equal(cells(f), 1);
  f.undoRedo(-1);
  assert.equal(cells(f), 0, 'the step before the batch is the state before x was parked');
  f.undoRedo(1);
  f.parkValue(1, 1, 'r');
  assert.equal(f.undoRedo(1), false, 'a new change drops the redo steps');
  f.resetForResult();
  assert.equal(f.undoRedo(-1), false);
});

// C-273: a draft the column can't hold stays in the editor with an error.
test('"abc" on an int column is not parked and sets an error', () => {
  const f = flow();
  f.result = { columns: [{ name: 'id', type_hint: 'INT' }, { name: 'v', type_hint: 'int' }] };
  f.beginEdit(0, 1);
  f.editing.value = 'abc';
  assert.equal(f.commitEdit(), false);
  assert.equal(f.pending.size, 0);
  assert.equal(f.editError, 'Not a number');
  assert.ok(f.editing, 'the editor stays open');
  f.editing.value = '42';
  assert.equal(f.commitEdit(), true);
  assert.equal(f.pending.get(0)?.cells.get(1), '42');
  assert.equal(f.editError, null);
});
test('an enum draft outside its members is refused (C-282)', () => {
  const f = flow();
  f.editSchema = [{ name: 'v', data_type: "enum('new','done')", nullable: true }];
  f.beginEdit(0, 1);
  f.editing.value = 'dnoe';
  assert.equal(f.commitEdit(), false);
  f.editing.value = 'done';
  assert.equal(f.commitEdit(), true);
});
// C-274: emptying a NOT NULL text cell means '', not NULL.
test('an emptied NOT NULL varchar cell parks the empty string; a nullable one parks NULL', () => {
  const f = flow();
  f.result = { columns: [{ name: 'id' }, { name: 'v', type_hint: 'VARCHAR' }] };
  f.editSchema = [{ name: 'v', data_type: 'varchar(20)', nullable: false }];
  f.beginEdit(0, 1);
  f.editing.value = '';
  f.commitEdit();
  assert.equal(f.pending.get(0)?.cells.get(1), '\u0000otto:set-empty');
  f.editSchema = [{ name: 'v', data_type: 'varchar(20)', nullable: true }];
  f.beginEdit(1, 1);
  f.editing.value = '';
  f.commitEdit();
  assert.equal(f.pending.get(1)?.cells.get(1), '');
});

// C-279: an edit opened over a range writes its value to every selected cell.
test('a bulk edit parks the typed value in all selected cells as one undo step; empty is NULL', () => {
  const f = flow();
  f.liveRows = [[1, 'a'], [2, 'b'], [3, 'c'], [4, 'd'], [5, 'e']];
  const sel = [0, 1, 2, 3, 4].map((rowIdx) => ({ rowIdx, colIdx: 1 }));
  f.beginEdit(0, 1, 'done', sel);
  assert.equal(f.commitEdit(), true);
  assert.deepEqual([...f.pending.values()].map((p) => p.cells.get(1)), ['done', 'done', 'done', 'done', 'done']);
  f.undoRedo(-1);
  assert.equal(f.pending.size, 0, 'one undo step');
  f.beginEdit(0, 1, '', sel.slice(0, 2));
  f.commitEdit();
  assert.deepEqual([...f.pending.values()].map((p) => p.cells.get(1)), ['', '']);
  f.beginEdit(1, 1, 'x');
  f.commitEdit();
  assert.equal(f.pending.get(0)?.cells.get(1), '', 'a plain edit after it is not bulk');
});
// C-280: Delete parks NULL on nullable cells and leaves NOT NULL / key cells alone.
test('Delete over a range: NULL on nullable cells, NOT NULL non-text and key cells refused', () => {
  const f = flow();
  f.result = { columns: [{ name: 'id', type_hint: 'INT' }, { name: 'v', type_hint: 'VARCHAR' }, { name: 'n', type_hint: 'INT' }] };
  f.editSchema = [{ name: 'v', data_type: 'varchar(9)', nullable: true }, { name: 'n', data_type: 'int', nullable: false }];
  f.liveRows = [[1, 'a', 7]];
  const bad = f.parkCells([0, 1, 2].map((colIdx) => ({ rowIdx: 0, colIdx, value: null })));
  assert.equal(bad, 2);
  assert.equal(f.pending.get(0).cells.size, 1);
  assert.equal(f.pending.get(0).cells.get(1), '');
  assert.equal(f.editing, null);
});

// C-277: leaving the cell viewer parks a changed draft instead of dropping it.
test('closing the viewer parks a changed draft; an unchanged one parks nothing', () => {
  const f = flow();
  f.openCell('a', 0, 1);
  f.startViewerEdit();
  f.closeViewer();
  assert.equal(f.pending.size, 0);
  assert.equal(f.viewer, null);
  f.openCell('a', 0, 1);
  f.startViewerEdit();
  f.viewerDraft = 'long text';
  f.closeViewer();
  assert.equal(f.pending.get(0)?.cells.get(1), 'long text');
  assert.equal(f.viewer, null);
});

test('the cell viewer cannot start editing a different row after refresh', () => {
  const f = flow();
  f.openCell('a', 0, 1);
  f.resetForResult();
  f.liveRows = [[3, 'c']];
  f.startViewerEdit();
  assert.equal(f.viewerEditing, false);
});

test('whole-document changes survive result replacement for copying but cannot target the new row', () => {
  const f = flow();
  f.openDocEditor(0);
  const draft = '{"id":1,"v":"edited"}';
  f.docEditor.draft = draft;
  f.resetForResult();
  f.liveRows = [[3, 'c']];
  f.saveDocEdit();
  assert.equal(f.docEditor?.draft, draft);
  assert.match(f.docEditor?.err, /result changed/i);
  assert.equal(f.reviewSql, null);
});
