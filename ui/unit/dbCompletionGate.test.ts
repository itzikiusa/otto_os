import { test } from 'node:test';
import assert from 'node:assert/strict';
import { EditorState } from '@codemirror/state';
import { sql } from '@codemirror/lang-sql';
import { isInertAt, snippetCompletions, toCompletions } from '../src/modules/database/completion-gate.ts';
import type { Transaction } from '@codemirror/state';
import { sqlDialect, sqlDialectForKind, type SqlDialectName } from '../src/lib/sql-dialects.ts';

// The query editor gates auto-completion on the syntax tree (no identifier
// completion inside literals / comments). That tree is only right when the
// editor tokenizes with the connection's dialect — StandardSQL ends MySQL's
// `'O\'Brien'` at the `\'` and inverts every later string/code boundary.

function stateFor(doc: string, dialect: SqlDialectName): EditorState {
  return EditorState.create({ doc, extensions: [sql({ dialect: sqlDialect(dialect) })] });
}

/** Inert-ness at the `|` marker (removed from the doc). */
function inertAt(marked: string, dialect: SqlDialectName): boolean {
  const pos = marked.indexOf('|');
  assert.ok(pos >= 0, 'fixture needs a | cursor marker');
  const doc = marked.slice(0, pos) + marked.slice(pos + 1);
  return isInertAt(stateFor(doc, dialect), pos, false);
}

test('connection kinds map to their SQL dialect', () => {
  assert.equal(sqlDialectForKind('mysql'), 'mysql');
  assert.equal(sqlDialectForKind('postgres'), 'postgres');
  assert.equal(sqlDialectForKind('clickhouse'), 'clickhouse');
  assert.equal(sqlDialectForKind('redis'), 'standard');
  assert.equal(sqlDialectForKind(undefined), 'standard');
});

test('MySQL: a backslash-escaped quote does not end the string', () => {
  // After the literal closes, `, na|` is code — completion must fire there.
  const doc = "INSERT INTO t VALUES ('O\\'Brien', na|";
  assert.equal(inertAt(doc, 'mysql'), false);
  // Inside the literal, past the escape: still a string.
  assert.equal(inertAt("SELECT 'O\\'Bri|en'", 'mysql'), true);
  // StandardSQL gets this wrong (the regression the dialect fixes).
  assert.equal(inertAt(doc, 'standard'), true);
});

test('MySQL and ClickHouse: # starts a comment', () => {
  assert.equal(inertAt('SELECT 1 # a com|ment', 'mysql'), true);
  assert.equal(inertAt('SELECT 1 # a com|ment', 'clickhouse'), true);
  assert.equal(inertAt('SELECT 1 -- a com|ment', 'postgres'), true);
});

test('ClickHouse: a double quote is an identifier, not a string', () => {
  assert.equal(inertAt('SELECT "us|er_id" FROM t', 'clickhouse'), false);
  assert.equal(inertAt("SELECT 'us|er_id' FROM t", 'clickhouse'), true);
});

test('code positions stay completable', () => {
  for (const d of ['standard', 'mysql', 'postgres', 'clickhouse'] as const) {
    assert.equal(inertAt('SELECT id FROM us|', d), false, d);
    assert.equal(inertAt('SELECT 12|3', d), true, d);
  }
});

test('a saved query named snippets/<prefix> completes and lands on its first stop (C-134)', () => {
  const opts = snippetCompletions([
    { name: 'snippets/sel', statement: 'SELECT ${1:cols} FROM ${2:table}' },
    { name: 'reports/daily', statement: 'SELECT 1' },
    { name: 'snippets/', statement: 'x' },
  ]);
  assert.deepEqual(opts.map((o) => o.label), ['sel']);
  let state = EditorState.create({ doc: 'sel' });
  let tr: Transaction | null = null;
  (opts[0].apply as (e: unknown, c: unknown, from: number, to: number) => void)({ state, dispatch: (t: Transaction) => (tr = t) }, opts[0], 0, 3);
  state = tr!.state;
  assert.equal(state.doc.toString(), 'SELECT cols FROM table');
  const sel = state.selection.main;
  assert.equal(state.sliceDoc(sel.from, sel.to), 'cols', 'the cursor selects the first stop');
});

test('server items map to CodeMirror options with their icon type', () => {
  const [col, kw, other] = toCompletions([
    { label: 'id', kind: 'column', detail: 'int', score: 5 },
    { label: 'SELECT', kind: 'keyword', insert_text: 'SELECT ' },
    { label: 'x', kind: 'mystery' as never },
  ] as never);
  assert.deepEqual([col.type, col.detail, col.boost, kw.type, kw.apply, other.type], ['property', 'int', 5, 'keyword', 'SELECT ', 'variable']);
});
