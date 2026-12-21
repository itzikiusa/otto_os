import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function setup() {
  const writes: string[] = [], errors: string[] = [], successes: string[] = [];
  const approval = deferred<boolean>();
  const picker = deferred<unknown>();
  const state = componentFunctions(new URL('../src/modules/database/ExportDialog.svelte', import.meta.url),
    ['runPathExport', 'runDownload', 'joinPath', 'sourceCurrent', 'rowLimitError', 'allowedFormat'], {
      database: { activeDb: 'orders' }, connectionId: 'c1', node: 'orders', statement: 'SELECT * FROM orders',
      source: { id: 'c1', node: 'orders', statement: 'SELECT * FROM orders', mask: true, current: () => true },
      canExport: true, writeVerb: null, auth: { isRoot: true }, closed: false,
      exportingPath: false, diskWarning: '', exportProgress: null, exportAbort: null, exportName: 'out.csv', exportLimit: '',
      exportDir: 'exports', mask: true, exportFormat: 'csv', limitError: null, AbortController, DOMException,
      LS_FORMAT: 'fmt', LS_DIR: 'dir', lsSet: () => {}, fmtBytes: String, pluralNoun: () => 'rows',
      ondone: () => {}, onclose: () => {}, confirmer: { ask: () => approval.promise },
      window: { showSaveFilePicker: () => picker.promise },
      rawRequest: async (path: string) => { writes.push(path); throw new Error('unexpected dispatch'); },
      postNdjsonStream: async (path: string, body: any, report: (msg: object) => void) => {
        writes.push(path);
        report(body.overwrite ? { done: true, bytes: 10, rows: 1 } : { error: 'file_exists: out.csv' });
      },
      announce: () => {},
      toastError: (_: string, err: Error) => errors.push(err.message),
      toasts: { info() {}, success: (v: string) => successes.push(v) },
    });
  return { state, writes, errors, successes, approval, picker };
}

test('host overwrite approval cannot dispatch a replacement query to the original file', async () => {
  const h = setup();
  const run = h.state.runPathExport();
  await Promise.resolve();
  h.state.connectionId = 'other';
  h.state.statement = 'SELECT * FROM customers';
  h.state.mask = false;
  h.approval.resolve(true);
  await run;
  assert.deepEqual(h.writes, ['/connections/c1/db/export-to-path']);
  assert.equal(h.successes.length, 0);
});

test('host overwrite still succeeds while the reviewed export stays current', async () => {
  const h = setup();
  h.approval.resolve(true);
  await h.state.runPathExport();
  assert.equal(h.writes.length, 2);
  assert.equal(h.successes.length, 1);
});

test('a lost export stream without a final status reports an unknown outcome', async () => {
  const h = setup();
  h.state.postNdjsonStream = async () => {};
  await h.state.runPathExport();
  assert.match(h.errors[0] ?? '', /status|confirm/i);
  assert.equal(h.state.exportingPath, false);
});

test('a stale file picker releases the writer and never downloads another query', async () => {
  const h = setup();
  const run = h.state.runDownload();
  h.state.node = 'other';
  let aborted = false;
  h.picker.resolve({ createWritable: async () => ({ abort() { aborted = true; } }) });
  await run;
  assert.equal(h.writes.length, 0);
  assert.equal(aborted, true);
  assert.equal(h.state.exportingPath, false);
});

test('a remembered ClickHouse binary format falls back to CSV on text-only engines', () => {
  const { state } = setup();
  const text = [{ value: 'csv_with_names' }];
  assert.equal(state.allowedFormat('parquet', text), 'csv_with_names');
  assert.equal(state.allowedFormat('parquet', [...text, { value: 'parquet' }]), 'parquet');
});

test('export limits must fit a positive integer or be blank', () => {
  const { state } = setup();
  for (const v of [2.5, -1, 0, '1e75']) assert.ok(state.rowLimitError(v));
  for (const v of [null, '', 50, '200']) assert.equal(state.rowLimitError(v), null);
});

test('a low-space receipt keeps the query draft and reports the reserve without retrying', async () => {
  const { state, successes, errors } = setup();
  let attempts = 0;
  const warning = 'Export stopped. Only 511 MiB free. Otto reserves 512 MiB for drafts and local state.';
  state.postNdjsonStream = async (_: string, _body: unknown, report: (data: object) => void) => {
    attempts++;
    report({ error: warning });
  };
  await state.runPathExport();
  assert.equal(attempts, 1);
  assert.equal(state.diskWarning, warning);
  assert.equal(state.statement, 'SELECT * FROM orders');
  assert.equal(state.exportingPath, false);
  assert.deepEqual([successes, errors], [[], []]);
});
