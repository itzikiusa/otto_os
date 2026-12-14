import * as blobText from '../src/lib/database/blob-text.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as plural from '../src/lib/plural.ts';

// A binary column's cells are base64 TEXT on the wire; a text box over them
// would write the base64 instead of the bytes. Every way a cell draft gets
// parked — the inline editor (beginEdit → commitEdit), the menu's Set NULL / Set empty (parkValue) and Vertical path
// ops (canEditPath) — must refuse a binary column. Only validated UTF-8 viewer edits may stage bytes.
function flow() {
  const { EditFlow } = loadSource(new URL('../src/modules/database/EditFlow.svelte.ts', import.meta.url), {
    '../../lib/database/blob-text': blobText,
    '../../lib/toast.svelte': { toasts: { info() {}, success() {}, error() {} } },
    './review-batch': {},
    './review-reconcile': {},
    './delete-guard': {},
    '../../lib/stores/database.svelte': { database: {} },
    './results-format': { cellStr: (v: unknown) => String(v), SET_NULL: '\u0000otto:set-null', SET_EMPTY: '\u0000otto:set-empty' },
    './edit-types': { adapterFor: () => ({}) },
    './edit-sql': { scopeDatabase: (n: string | null) => n }, './edit-mongo': {}, '../../lib/jsonTree/expansion-plan': {},
    './edit-typed': {}, './edit-check': loadSource(new URL('../src/modules/database/edit-check.ts', import.meta.url), {}, {}, { relative: true }), './insert-flow.svelte': { InsertFlow: class { target = null; form = null; } },
    '../../lib/toastError': { toastError() {} }, '../../lib/plural': plural,
  });
  const f = new EditFlow();
  Object.assign(f, {
    editable: true,
    result: { columns: [{ name: 'id' }, { name: 'name' }, { name: 'body', type_hint: 'BLOB', binary: true }] },
    engine: 'mysql', statement: 'SELECT * FROM t', ranNode: 'app', editDb: 'app', editTable: 't', editPkCols: ['id'],
    connectionId: 'c1', liveRows: [[1, 'a', 'AAEC/w==']],
  });
  return f;
}

test('a binary column is not editable; a text column of the same result is', () => {
  const f = flow();
  assert.equal(f.isEditableCell(1), true);
  assert.equal(f.isEditableCell(2), false);
  assert.equal(f.isEditableCell(0), false, 'the key stays read-only too');
});

test('the inline editor does not open on a binary cell', () => {
  const f = flow();
  f.beginEdit(0, 2);
  assert.equal(f.editing, null);
  f.beginEdit(0, 1);
  assert.ok(f.editing, 'the text column still opens');
});

test('a draft forced onto a binary cell is never parked (commitEdit / viewer Save)', () => {
  const f = flow();
  f.editing = { rowIdx: 0, colIdx: 2, value: 'not the bytes' };
  f.commitEdit();
  assert.equal(f.pending.size, 0);
  assert.equal(f.editing, null);
});

test('Set NULL / Set empty (parkValue) refuse a binary cell', () => {
  const f = flow();
  f.parkValue(0, 2, '\u0000otto:set-null');
  assert.equal(f.pending.size, 0);
  f.parkValue(0, 1, '\u0000otto:set-null');
  assert.equal(f.pending.get(0)?.cells.get(1), '\u0000otto:set-null');
});

test('the cell viewer opens a binary cell read-only, as bytes', () => {
  const f = flow();
  f.openCell('AAEC/w==', 0, 2);
  assert.equal(f.viewer?.binary, true);
  assert.equal(f.viewer?.edit, null);
});

// C-275: a generated column is computed by the engine; an UPDATE of it fails
// only after review, so the grid never offers it for editing.
test('a generated column is not editable', () => {
  const f = flow();
  f.editSchema = [{ name: 'name', data_type: 'text', nullable: true, extra: 'STORED GENERATED' }];
  assert.equal(f.isEditableCell(1), false);
  f.editSchema = [{ name: 'name', data_type: 'text', nullable: true, extra: null }];
  assert.equal(f.isEditableCell(1), true);
});

test('BLOB viewer validates, preserves CRLF and reverts only its parked value', () => {
  const f = flow();
  const source = '{\r\n "key": 18446744073709551615\r\n}';
  const encoded = f.liveRows[0][2] = blobText.blobBase64(source);
  function open() { f.openCell(encoded, 0, 2); f.startViewerEdit(); }
  open();
  assert.equal(f.viewerDraft, source);
  f.viewerDraft = '{';
  f.saveViewerEdit();
  assert.match(f.viewerErr, /Invalid JSON/);
  assert.equal(f.pending.size, 0);
  f.viewerDraft = source.replaceAll('\r\n','\n');
  f.saveViewerEdit();
  assert.equal(f.pending.size, 0);
  open();
  f.viewerDraft = source.replaceAll('\r\n','\n').replace('key','value');
  f.saveViewerEdit();
  assert.equal(f.pending.get(0)?.cells.get(2), source.replace('key','value'));
  open();
  assert.equal(f.viewerDraft, source.replace('key','value'));
  f.viewerDraft = source;
  f.saveViewerEdit();
  assert.equal(f.pending.size, 0);
});

test('BLOB drafts stop if the cell changes or becomes read-only before saving', () => {
  for (const change of ['masked', 'cells_truncated', 'changed', 'editable']) {
    const f = flow();
    const encoded = f.liveRows[0][2] = blobText.blobBase64('text');
    f.openCell(encoded, 0, 2);
    f.startViewerEdit();
    f.viewerDraft = 'new';
    if (change === 'changed') f.liveRows[0][2] = blobText.blobBase64('changed');
    else if (change === 'editable') f.editable = false;
    else f.result[change] = true;
    f.saveViewerEdit();
    assert.match(f.viewerErr, /read-only/);
    assert.equal(f.pending.size, 0);
  }
});
