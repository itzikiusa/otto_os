import * as blobText from '../src/lib/database/blob-text.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as plural from '../src/lib/plural.ts';

// The grid's "Review & apply" (EditFlow.runReview) against a stub store: what
// a successful write does to the parked drafts, and which cancel reasons toast.
const reviewBatch = loadSource(new URL('../src/modules/database/review-batch.ts', import.meta.url), {}, {}, { relative: true });
const reviewReconcile = loadSource(new URL('../src/modules/database/review-reconcile.ts', import.meta.url), {}, {}, { relative: true });

type Built = { title: string; sql: string; diff: unknown[]; stmtRows: number[] };
function setup(
  write: (sql: string) => unknown,
  opts: { during?: () => void; tabMoves?: boolean; engine?: string; rows?: number; buildUpdate?: (rows: { rowIdx: number }[]) => Built } = {},
) {
  const toasts: string[] = [];
  const reruns: unknown[] = [];
  const sent: string[] = [];
  const database = {
    tab: { id: 'tab-1' },
    selectedConnId: 'c1',
    activeDb: 'app',
    runManagedStatement: async (sql: string) => {
      sent.push(sql);
      const r = await write(sql);
      if (opts.tabMoves) database.tab = { id: 'tab-2' };
      return r;
    },
    runQuery: async (...a: unknown[]) => { reruns.push(a); await opts.during?.(); return null; },
  };
  const adapter = {
    buildUpdate: opts.buildUpdate ?? ((rows: { rowIdx: number }[]) => ({ title: 'Review UPDATE', sql: `UPDATE t SET -- rows ${rows.map((r) => r.rowIdx).join(',')}`, diff: [], stmtRows: rows.map((r) => r.rowIdx) })),
    buildDuplicate: () => ({ title: 'Review INSERT', sql: 'INSERT INTO t VALUES (1)' }),
    buildDelete: () => ({ title: 'Review DELETE', sql: 'DELETE FROM t' }),
    buildInsert: (idxs: number[]) => `INSERT ${idxs.join(',')}`,
  };
  const { EditFlow } = loadSource(new URL('../src/modules/database/EditFlow.svelte.ts', import.meta.url), {
    '../../lib/database/blob-text': blobText,
    '../../lib/toast.svelte': { toasts: { info: (t: string) => toasts.push(`info:${t}`), success: (t: string) => toasts.push(`success:${t}`), warn: (t: string) => toasts.push(`warn:${t}`), error: (t: string) => toasts.push(`error:${t}`) } },
    './review-batch': reviewBatch,
    './review-reconcile': reviewReconcile,
    './delete-guard': loadSource(new URL('../src/modules/database/delete-guard.ts', import.meta.url), {
      '../../lib/confirm.svelte': { confirmer: { choose: async () => ({ value: 'visible' }), ask: async () => false } },
    }, {}, { relative: true }),
    '../../lib/stores/database.svelte': { database },
    './results-format': {}, './edit-types': { adapterFor: () => adapter },
    './edit-sql': { scopeDatabase: (n: string | null) => n },
    './edit-mongo': { mongoStatementId: (s: string) => JSON.parse(/\((\{.*?\})[,)]/.exec(s)?.[1] ?? '{}')._id }, '../../lib/jsonTree/expansion-plan': {},
    // "Add row" (InsertFlow) is covered by dbInsertForm.test.ts.
    './edit-typed': {}, './edit-check': loadSource(new URL('../src/modules/database/edit-check.ts', import.meta.url), {}, {}, { relative: true }), './insert-flow.svelte': { InsertFlow: class { target = null; form = null; } },
    '../../lib/toastError': { toastError: (t: string) => toasts.push(`error:${t}`) }, '../../lib/plural': plural,
  });
  const flow = new EditFlow();
  const n = opts.rows ?? 2;
  Object.assign(flow, {
    editable: true, result: { columns: [{ name: 'id' }, { name: 'v' }] }, engine: opts.engine ?? 'mysql',
    statement: 'SELECT * FROM t', ranNode: 'app', editDb: 'app', editTable: 't', editPkCols: ['id'],
    connectionId: 'c1', liveRows: Array.from({ length: n }, (_, i) => [i + 1, String.fromCharCode(97 + i)]),
  });
  for (let i = 0; i < n; i++) flow.parkValue(i, 1, `v${i}`);
  return { flow, toasts, reruns, sent };
}

/** One `UPDATE …;` per row — what the SQL adapter builds. */
const perRowUpdate = (rows: { rowIdx: number }[]): Built => ({
  title: 'Review UPDATE',
  sql: rows.map((r) => `UPDATE t SET v = 'x' WHERE id = ${r.rowIdx + 1};`).join('\n'),
  diff: [],
  stmtRows: rows.map((r) => r.rowIdx),
});
const ok = (statement: string) => ({ columns: [], rows: [], affected_rows: 1, statement });
const failed = (statement: string) => ({ columns: [], rows: [], errored: true, statement, message: 'Duplicate entry' });

test('a successful edit review clears the drafts it applied, even when the refresh is skipped', async () => {
  const h = setup(() => ({ columns: [], rows: [], affected_rows: 2 }), { tabMoves: true });
  h.flow.reviewPending();
  assert.ok(h.flow.reviewSql);
  await h.flow.runReview();
  assert.equal(h.flow.pending.size, 0, 'applied drafts must not come back as pending');
  assert.equal(h.reruns.length, 0, 'tab moved: the refresh is skipped');
  assert.deepEqual(h.toasts, ['success:Applied', 'info:Applied in another tab']);
});

test('a duplicate-row review leaves the parked drafts alone', async () => {
  const h = setup(() => ({ columns: [], rows: [], affected_rows: 1 }));
  h.flow.duplicateRow(0);
  await h.flow.runReview();
  assert.equal(h.flow.pending.size, 2);
});

for (const [canceled, expected] of [['declined', ['info:Write canceled']], ['mismatch', []], ['stale', []]] as const) {
  test(`a canceled write (${canceled}) keeps the drafts and the modal; toasts only on a plain decline`, async () => {
    const h = setup(() => ({ canceled }));
    h.flow.reviewPending();
    await h.flow.runReview();
    assert.equal(h.flow.pending.size, 2);
    assert.ok(h.flow.reviewSql, 'the review modal stays open');
    assert.deepEqual(h.toasts, expected);
  });
}

test('a 3-row SQL review whose 2nd statement fails runs in one transaction: nothing applied, drafts and modal kept', async () => {
  // The driver stops at the failing statement and the BEGIN-marked session is
  // closed, not committed: the 200 says errored, the UI must not say Applied.
  const h = setup(() => ({ ...ok('BEGIN'), more_results: [ok('UPDATE … id = 1'), failed('UPDATE … id = 2')] }), {
    rows: 3, buildUpdate: perRowUpdate,
  });
  h.flow.reviewPending();
  await h.flow.runReview();
  assert.match(h.sent[0], /^BEGIN;\n/);
  assert.match(h.sent[0], /\nCOMMIT;$/);
  assert.equal(h.flow.pending.size, 3, 'a rolled-back batch wrote nothing: every draft stays pending');
  assert.ok(h.flow.reviewSql, 'the review modal stays open');
  assert.match(h.flow.reviewError ?? '', /Duplicate entry/);
  assert.match(h.flow.reviewError ?? '', /UPDATE … id = 2/);
  assert.match(h.flow.reviewError ?? '', /rolled back/);
  assert.equal(h.reruns.length, 0);
  assert.deepEqual(h.toasts, ['error:Nothing was written'], 'a rolled-back batch did not stop partway');
});

test('a Mongo review that fails partway clears only the drafts whose statements completed', async () => {
  const h = setup(() => ({ ...ok('updateOne #1'), more_results: [failed('updateOne #2')] }), {
    engine: 'mongodb', rows: 3, buildUpdate: perRowUpdate,
  });
  h.flow.reviewPending();
  await h.flow.runReview();
  assert.doesNotMatch(h.sent[0], /BEGIN/, 'no batch transaction on Mongo');
  assert.deepEqual([...h.flow.pending.keys()].sort(), [1, 2], 'row 0 was written; rows 1–2 stay pending');
  assert.ok(h.flow.reviewSql);
  assert.match(h.flow.reviewError ?? '', /1 statement before it ran/);
  assert.deepEqual(h.toasts, ['error:The write stopped partway']);
});

test('a review the person edited keeps every draft when it fails partway (no statement → row mapping)', async () => {
  const h = setup(() => ({ ...ok('a'), more_results: [failed('b')] }), { engine: 'mongodb', rows: 2, buildUpdate: perRowUpdate });
  h.flow.reviewPending();
  h.flow.setReviewSql(`${h.flow.reviewSql!.sql}\n// edited`);
  await h.flow.runReview();
  assert.equal(h.flow.pending.size, 2);
});

// A row that was deleted (or whose key changed) since the result loaded makes
// its UPDATE match 0 rows — a 200 with no error. That is not "Applied".
const counted = (statement: string, rows_affected: number) => ({ columns: [], rows: [], rows_affected, statement });

test('a single-row edit that matched no row keeps its draft and the modal, and does not say Applied', async () => {
  const h = setup(() => ({ columns: [], rows: [], rows_affected: 0 }), { rows: 1, buildUpdate: perRowUpdate });
  h.flow.reviewPending();
  await h.flow.runReview();
  assert.equal(h.flow.pending.size, 1, 'the draft stays pending');
  assert.ok(h.flow.reviewSql, 'the review modal stays open');
  assert.match(h.flow.reviewError ?? '', /did not match any row/);
  assert.equal(h.reruns.length, 0, 'a refresh would discard the kept draft');
  assert.deepEqual(h.toasts, ['error:Did not match any row']);
});

test('in a 3-row batch only the draft whose UPDATE matched nothing is kept', async () => {
  const h = setup(() => ({
    ...counted('BEGIN', 0),
    more_results: [counted('UPDATE … id = 1', 1), counted('UPDATE … id = 2', 0), counted('UPDATE … id = 3', 1), counted('COMMIT', 0)],
  }), { rows: 3, buildUpdate: perRowUpdate });
  h.flow.reviewPending();
  await h.flow.runReview();
  assert.deepEqual([...h.flow.pending.keys()], [1], 'rows 0 and 2 were written; row 1 matched nothing');
  assert.match(h.flow.reviewError ?? '', /other edits were written/);
  assert.deepEqual(h.toasts, ['error:Did not match any row']);
});

test('a single-row edit that changed several rows is applied with a warning', async () => {
  const h = setup(() => ({ columns: [], rows: [], rows_affected: 3 }), { rows: 1, buildUpdate: perRowUpdate });
  h.flow.reviewPending();
  await h.flow.runReview();
  assert.equal(h.flow.pending.size, 0);
  assert.equal(h.flow.reviewSql, null);
  assert.deepEqual(h.toasts, ['success:Applied', 'warn:An edit changed more than one row']);
});

/** One mongosh `updateOne` per row — what the Mongo adapter builds. */
const perRowUpdateOne = (rows: { rowIdx: number }[]): Built => ({
  title: 'Review update',
  sql: rows.map((r) => `db.t.updateOne({"_id": ${r.rowIdx + 1}}, {"$set": {"v": "x"}})`).join('\n'),
  diff: [],
  stmtRows: rows.map((r) => r.rowIdx),
});

test('Mongo reports MATCHED documents: an updateOne that matched none keeps its draft', async () => {
  const h = setup(() => ({ columns: [], rows: [], rows_affected: 0 }), { engine: 'mongodb', rows: 1, buildUpdate: perRowUpdateOne });
  h.flow.reviewPending();
  await h.flow.runReview();
  assert.equal(h.flow.pending.size, 1);
  assert.match(h.flow.reviewError ?? '', /^No document matched _id 1; it may have been changed or deleted\./);
  assert.deepEqual(h.toasts, ['error:Did not match any row']);
});

test('a Mongo updateOne that matched its document is Applied', async () => {
  const h = setup(() => ({ columns: [], rows: [], rows_affected: 1 }), { engine: 'mongodb', rows: 1, buildUpdate: perRowUpdateOne });
  h.flow.reviewPending();
  await h.flow.runReview();
  assert.equal(h.flow.pending.size, 0);
  assert.deepEqual(h.toasts, ['success:Applied']);
});

test('affectedCheck ignores the BEGIN / COMMIT wrapper and non-row statements', () => {
  const res = { ...counted('BEGIN', 0), more_results: [counted('UPDATE t SET v = 1 WHERE id = 1', 0), counted('COMMIT', 0)] };
  const plain = (v: unknown) => JSON.parse(JSON.stringify(v)); // the module runs in its own vm realm
  assert.deepEqual(plain(reviewBatch.affectedCheck('mysql', res, true, '')), { unmatched: [0], unmatchedStmts: ['UPDATE t SET v = 1 WHERE id = 1'], multi: [] });
  assert.equal(reviewBatch.affectedCheck('postgres', counted('INSERT INTO t VALUES (1)', 0), false, 'INSERT INTO t VALUES (1)'), null);
  assert.equal(reviewBatch.affectedCheck('mysql', { columns: [], rows: [] }, false, 'UPDATE t SET v = 1'), null, 'no count, no claim');
  assert.deepEqual(plain(reviewBatch.affectedCheck('postgres', { columns: [], rows: [], rows_affected: 0 }, false, 'DELETE FROM t WHERE id IN (1)')), { unmatched: [0], unmatchedStmts: ['DELETE FROM t WHERE id IN (1)'], multi: [] });
});

test('reviewBatchSql wraps only multi-statement MySQL / Postgres reviews that manage no transaction', () => {
  const two = "UPDATE t SET v = 1 WHERE id = 1;\nUPDATE t SET v = 2 WHERE id = 2;";
  assert.equal(reviewBatch.reviewBatchSql('postgres', two).atomic, true);
  assert.equal(reviewBatch.reviewBatchSql('mysql', 'UPDATE t SET v = 1 WHERE id = 1;').atomic, false);
  assert.equal(reviewBatch.reviewBatchSql('mongodb', two).atomic, false);
  assert.equal(reviewBatch.reviewBatchSql('mysql', `START TRANSACTION;\n${two}\nCOMMIT;`).atomic, false);
  // A `;` inside a string literal is not a statement break.
  assert.equal(reviewBatch.reviewBatchSql('mysql', "UPDATE t SET v = 'a;b' WHERE id = 1;").atomic, false);
  // C-260: "; end" / "; commit" inside a value is data, not transaction control.
  assert.equal(reviewBatch.reviewBatchSql('mysql', "UPDATE t SET v = 'done; end of shift' WHERE id = 1;\nUPDATE t SET v = 'a; commit later' WHERE id = 2;").atomic, true);
  assert.equal(reviewBatch.reviewBatchSql('postgres', `BEGIN;\n${two}`).atomic, false);
  assert.equal(reviewBatch.reviewBatchSql('postgres', `${two}\nSAVEPOINT s;`).atomic, false);
});

test('completedRows: a row split over several statements counts only once all of them ran', () => {
  assert.deepEqual([...reviewBatch.completedRows([0, 0, 1, 2], 1)], []);
  assert.deepEqual([...reviewBatch.completedRows([0, 0, 1, 2], 3)].sort(), [0, 1]);
});

// C-286: a DELETE's undo is the INSERT of its rows — only when every column was loaded.
test('delete review carries an INSERT undo for SELECT * only', () => {
  for (const [statement, want] of [['SELECT * FROM t', 'INSERT 0,1'], ['SELECT id, v FROM t', undefined]] as const) {
    const h = setup(() => ({}));
    Object.assign(h.flow, { statement, copyTarget: { db: 'app', table: 't' } });
    h.flow.deleteRows([0, 1]);
    assert.equal(h.flow.reviewSql?.undo, want, statement);
  }
});

test('selection waits for the filtered view, including Select All and shift-click ranges', () => {
  const { flow } = setup(() => ({}));
  flow.viewOrder = [0, 1];
  flow.filterStale = true;
  flow.toggleAllInView();
  assert.equal(flow.selected.size, 0);
  flow.lastClickedIdx = 0;
  flow.toggleRow(1, { shiftKey: true, stopPropagation() {} });
  assert.equal(flow.selected.size, 0);
  flow.filterStale = false;
  flow.viewOrder = [1];
  flow.toggleAllInView();
  assert.deepEqual([...flow.selected], [1]);
  flow.viewOrder = [0, 1];
  flow.filterStale = true;
  assert.deepEqual([...flow.selectedIndices()], [], 'no copy from the temporary unfiltered view');
  flow.viewOrder = [1];
  flow.filterStale = false;
  assert.deepEqual([...flow.selectedIndices()], [1]);
});

test('a visible-only delete choice never retargets indices after a refresh', async () => {
  for (const refresh of [false, true]) {
    const { flow } = setup(() => ({}));
    flow.viewOrder = [1];
    flow.selected = new Set([0, 1]);
    flow.deleteSelected();
    if (refresh) {
      flow.resetForResult();
      flow.liveRows = [[3, 'c'], [4, 'd']];
    }
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(flow.reviewSql?.undo, refresh ? undefined : 'INSERT 1');
  }
});

// C-292: the applied value stays on the cell while the refresh runs.
test('written drafts stay shown during the refresh and are cleared after it', async () => {
  let seen: unknown[] = [];
  const h = setup(() => ({ columns: [], rows: [], affected_rows: 2 }), { during: () => { seen = [h.flow.pending.size, h.flow.applied?.size]; } });
  h.flow.reviewPending();
  await h.flow.runReview();
  assert.deepEqual(seen, [2, 2], 'both drafts still on screen, marked applied');
  assert.equal(h.flow.pending.size, 0);
  assert.equal(h.flow.applied, null);
});
