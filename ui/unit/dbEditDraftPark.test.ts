import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as plural from '../src/lib/plural.ts';

// A half-typed cell edit used to vanish when the grid's view state was parked
// (switching to Structure, another tab or module): only the already-parked
// pending changes were saved. `parkDraft` turns a changed draft into one.
function flow() {
  const { EditFlow } = loadSource(new URL('../src/modules/database/EditFlow.svelte.ts', import.meta.url), {
    '../../lib/toast.svelte': { toasts: { info() {}, success() {}, error() {} } },
    './review-batch': {},
    './review-reconcile': {},
    './delete-guard': {},
    '../../lib/stores/database.svelte': { database: {} },
    './results-format': { cellStr: (v: unknown) => String(v), looksLikeSql: () => false, isComplex: (v: unknown) => typeof v === 'object' && v !== null, SET_NULL: '\u0000otto:set-null', SET_EMPTY: '\u0000otto:set-empty' },
    './edit-types': { adapterFor: () => ({}) },
    './edit-sql': { scopeDatabase: (n: string | null) => n }, './edit-mongo': {}, '../../lib/jsonTree/expansion-plan': {},
    './edit-typed': {}, './insert-flow.svelte': { InsertFlow: class { target = null; form = null; } },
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
