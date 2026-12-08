import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  analyzeStatement,
  countStatements,
  extractVars,
  isSingleRead,
  statementLine,
  looksLikeMongoshScript,
  stmtPreview,
  statementAtCursor, runMarkRange,
  type SplitMode,
} from '../src/lib/database/sql-util.ts';

test('MySQL delimiter scripts run intact from inside a routine', () => {
  const sql = "DELIMITER $$\nCREATE PROCEDURE p() BEGIN SELECT :x; SELECT 2; END$$\nDELIMITER ;\nCALL p();";
  assert.equal(statementAtCursor(sql, sql.indexOf('SELECT 2')), sql);
  assert.equal(countStatements(sql), 1);
  assert.deepEqual(analyzeStatement(sql), { count: 1, vars: ['x'] });
});

test('quoted MySQL delimiter scripts retain their whole buffer', () => {
  const sql = "DELIMITER 'x y'\nSELECT 1x y\nDELIMITER ;\nSELECT 2;";
  assert.equal(statementAtCursor(sql, sql.indexOf('SELECT 2')), sql);
  assert.equal(countStatements(sql), 1);
});

test('delimiter text inside a string or comment does not change execution selection', () => {
  for (const sql of ["SELECT '\nDELIMITER $$\n'; SELECT 2;", "/*\nDELIMITER $$\n*/ SELECT 1; SELECT 2;"]) {
    assert.equal(statementAtCursor(sql, sql.indexOf('SELECT 2')), 'SELECT 2');
  }
});

test('a caret just past a line\'s ; runs that line, not the next statement', () => {
  const sql = 'SELECT 1;\nSELECT 2;\nSELECT 3;';
  const after = (s: string) => sql.indexOf(s) + s.length;
  assert.equal(statementAtCursor(sql, after('SELECT 1;')), 'SELECT 1');
  assert.equal(statementAtCursor('SELECT 1;  \nSELECT 2;', 'SELECT 1;  '.length), 'SELECT 1');
  assert.equal(statementAtCursor(sql, after('SELECT 2;')), 'SELECT 2');
  assert.equal(statementAtCursor(sql, sql.indexOf('SELECT 2')), 'SELECT 2');
  assert.equal(statementAtCursor('SELECT 1; SELECT 2;', 'SELECT 1;'.length), 'SELECT 2');
  assert.equal(statementAtCursor('SELECT 1; SELECT 2;', 'SELECT 1; '.length), 'SELECT 2');
  assert.equal(statementAtCursor('GET a\nGET b\n', 'GET a\n'.length, 'line'), 'GET b');
});

test('the run mark covers exactly what ⌘↵ runs (C-123)', () => {
  const sql = 'SELECT 1;\nSELECT\n  2;\n-- done\nSELECT 3;';
  const at = (s: string) => sql.indexOf(s);
  const mark = (c: number) => { const r = runMarkRange(sql, c); return r && sql.slice(r.from, r.to); };
  assert.equal(mark(at('  2')), 'SELECT\n  2', 'caret inside the second statement');
  assert.equal(mark(at('SELECT 1;') + 'SELECT 1;'.length), 'SELECT 1', 'caret just past a ;');
  assert.equal(mark(at('-- done') + 3), '-- done\nSELECT 3', 'a comment line before a statement is part of it, as Run sends it');
  assert.equal(runMarkRange('SELECT 1;\n\nSELECT 2;', 'SELECT 1;\n'.length), null, 'blank line between: no mark');
  assert.equal(runMarkRange('GET a\nGET b', 2, 'line'), null, 'one command per line needs no mark');
  const long = `SELECT 1;\nSELECT ${'1,\n'.repeat(501)}2;`;
  assert.equal(runMarkRange(long, long.length - 3), null, 'over 500 lines: skipped');
});

test('a trailing comment belongs to the statement before it; a blank line between runs nothing (C-085)', () => {
  const sql = 'SELECT 1; -- note\nDELETE FROM t;';
  assert.equal(statementAtCursor(sql, 'SELECT 1; -- note'.length), 'SELECT 1', 'end of the comment line');
  assert.equal(statementAtCursor(sql, 'SELECT 1; -- no'.length), 'SELECT 1', 'inside the comment');
  assert.equal(statementAtCursor(sql, sql.indexOf('DELETE')), 'DELETE FROM t', 'the next line is the next statement');
  assert.equal(statementAtCursor('SELECT 1; # note\nDELETE FROM t;', 16), 'SELECT 1', 'MySQL # comment');
  const gap = 'SELECT 1;\n\nDELETE FROM t;';
  assert.equal(statementAtCursor(gap, 'SELECT 1;\n'.length), '', 'blank line between two statements');
  const indented = 'SELECT 1;\n\n    DELETE FROM t;';
  assert.equal(statementAtCursor(indented, 'SELECT 1;\n\n  '.length), 'DELETE FROM t', 'indentation before DELETE');
  const done = 'SELECT 1;\n-- done';
  assert.equal(statementAtCursor(done, done.length), 'SELECT 1', 'a comment-only tail is not a statement');
  assert.equal(statementAtCursor('SELECT 1; /* a\nb */ SELECT 2;', 25), '/* a\nb */ SELECT 2', 'a block comment that crosses lines stays put');
});

// The editor derives "Run all N" and the Variables bar from `analyzeStatement`
// (one pass, no mask array) instead of `countStatements` + `extractVars` (two
// full-buffer scans per keystroke). Both must agree EXACTLY — this pins it.

function parity(sql: string, mode: SplitMode): void {
  const want = { count: countStatements(sql, mode), vars: extractVars(sql, mode) };
  assert.deepEqual(analyzeStatement(sql, mode), want, `${mode}: ${JSON.stringify(sql)}`);
}

const FIXTURES: string[] = [
  '',
  '   \n\t ',
  ';',
  ';;; ;',
  'SELECT 1',
  'SELECT 1;',
  'SELECT 1; SELECT 2;\n',
  'SELECT 1; -- trailing comment',
  'SELECT 1; /* block */',
  '/* unterminated block ; SELECT 2',
  "SELECT 'a;b', \"c;d\", `e;f`; SELECT 2",
  "SELECT 'it''s; fine'; SELECT \"q\"\"x;\"",
  "SELECT 'back\\'slash;'; SELECT 3",
  "SELECT 'unterminated ; string",
  "SELECT 'ends with backslash \\",
  '# hash comment ; still comment\nSELECT 1;',
  '-- dash comment ; x\nSELECT 1;\n-- only a comment',
  // Variables: colon (not ::casts / key:value), brace, mustache, in and out of strings.
  "SELECT * FROM t WHERE a = :id AND b = {{x}} AND c = {y} AND d::int = 1 AND e = 'x:y';",
  "SELECT ':in_string', '{also}', \"{{nope}}\" FROM t WHERE k = :real -- :comment {c}",
  'SELECT {{{a}}}, {{b}, {c}}, x{d}, }{e}, :_u1, 1:no, a:b, }:after, ::cast',
  'SELECT :a, :a, {a}, {{a}}; SELECT :b',
  // Backtick identifiers (a string in SQL mode, NOT in line mode).
  'SELECT `weird;col`, `x``y:z` FROM `t:1`;',
  // Postgres dollar-quoting: code in `sql` mode, a string in `pg` mode — the
  // scanner must match codeMask in both.
  'CREATE FUNCTION f() RETURNS int AS $$ SELECT 1; $$ LANGUAGE sql; SELECT :v',
  // Mongo buffers (sql mode) and a mongosh script.
  'db.users.find({ name: "a;b", age: { $gt: 1 } }); db.orders.find({})',
  'db.users.find({"active":true,"b":null,"_id":ObjectId("x")}); SELECT arr[:n], \'k\':v, `c`:w',
  'const x = 1;\nfunction f() { return db.c.find({ k: "{v}" }); }\nprint(f());',
  // Redis (line mode): one command per line, `{tag}` is a hash tag, `;` lines.
  'SET user:1 "a;b"\nGET {user}:1\n;\n  ;  \n\nHGETALL :key\nSET k `v:x`',
  // Unicode whitespace that trim() strips.
  ' ;﻿; ;SELECT　:u',
];

test('analyzeStatement matches countStatements + extractVars on fixtures', () => {
  for (const sql of FIXTURES) for (const mode of ['sql', 'line', 'pg'] as const) parity(sql, mode);
});

test('analyzeStatement matches on a 200-INSERT paste (the lag report)', () => {
  const rows: string[] = [];
  for (let i = 0; i < 200; i++) {
    rows.push(
      `INSERT INTO players (id, login, note) VALUES (${i}, 'user_${i}', 'it''s row ${i}; -- not a comment :nope');`,
    );
  }
  const sql = rows.join('\n') + '\nSELECT * FROM players WHERE id = :id;';
  parity(sql, 'sql');
  assert.deepEqual(analyzeStatement(sql), { count: 201, vars: ['id'] });
});

test('analyzeStatement matches on randomized buffers (differential)', () => {
  const alphabet = [
    "'", '"', '`', '\\', ';', ';', ':', ':', '{', '{', '}', '}', '-', '#', '/', '*',
    '\n', '\n', ' ', '\t', '\r', 'a', 'b', '_', 'x', '1', '$', ' ', '﻿', 'Z', '$', 'E',
  ];
  let seed = 20260927;
  const rnd = () => (seed = (seed * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff;
  for (let t = 0; t < 20_000; t++) {
    const len = 1 + Math.floor(rnd() * 60);
    let s = '';
    for (let k = 0; k < len; k++) s += alphabet[Math.floor(rnd() * alphabet.length)];
    parity(s, 'sql');
    parity(s, 'line');
    parity(s, 'pg');
  }
});

test('stmtPreview bounds list rows and tooltips', () => {
  assert.equal(stmtPreview('SELECT  1\n  FROM t'), 'SELECT 1 FROM t');
  const huge = 'INSERT INTO t VALUES (1);\n'.repeat(10_000);
  const p = stmtPreview(huge, 300);
  assert.ok(p.length <= 301, `preview is bounded (${p.length})`);
  assert.ok(p.endsWith('…'));
  assert.ok(!p.includes('\n'));
  assert.equal(stmtPreview('x'.repeat(300), 300), 'x'.repeat(300));
});


test('Mongo script keywords tolerate whitespace and leading comments without matching document keys', () => {
  for (const script of [
    "do { print('42'); } while(false)",
    "switch(1) { case 1: print('42'); break; }",
    "for await (const x of [42]) { print(x); }",
    "if\t(true) { print('42'); }",
    "/* leading */ const x=42; print(x);",
    "/* multi\nline */ /* second */ do { print('42'); } while(false)",
    "async function answer() { return 42; }\nprint(await answer());",
  ]) assert.equal(looksLikeMongoshScript(script), true, script);
  for (const key of ['if', 'do', 'switch', 'const', 'async', 'print']) {
    const query = `db.c.find({\n ${key} /* key */ : 1\n})`;
    assert.equal(looksLikeMongoshScript(query), false, query);
  }
});


test('Mongo shell marker text in native literals and trailing comments stays native', () => {
  for (const query of [
    "db.c.find({note:'process.env'})",
    "db.c.find({note:'db.getSiblingDB('})",
    "db.c.find({}) // process.env db.getSiblingDB(",
  ]) assert.equal(looksLikeMongoshScript(query), false, query);
});

test('compact JSON keys are not variables; placeholders still are', () => {
  const find = 'db.users.find({"active":true,"b":null,"_id":ObjectId("x")})';
  assert.deepEqual(extractVars(find), []);
  assert.deepEqual(analyzeStatement(find).vars, []);
  assert.deepEqual(extractVars('SELECT * FROM t WHERE a=:id AND b IN (:ids)'), ['id', 'ids']);
});

// C-082: the released-result Re-run must never repeat a batch or a write.
test('isSingleRead: one read statement only', () => {
  assert.equal(isSingleRead('SELECT * FROM t'), true);
  assert.equal(isSingleRead('-- note\nSELECT 1;'), true);
  assert.equal(isSingleRead("INSERT INTO t VALUES (1); SELECT * FROM t"), false);
  assert.equal(isSingleRead('SELECT 1; SELECT 2'), false);
  assert.equal(isSingleRead('UPDATE t SET a = 1'), false);
});

// Messages → editor: the line a batch statement starts on in the buffer.
test('statementLine finds the i-th statement, repeats included', () => {
  const buf = '-- setup\nSELECT 1;\nSELECT 1;\n\nUPDATE t SET a = 2;';
  assert.equal(statementLine(buf, buf, 0), 2);
  assert.equal(statementLine(buf, buf, 1), 3, 'the second of two equal statements');
  assert.equal(statementLine(buf, buf, 2), 5);
  assert.equal(statementLine('SELECT 9', buf, 0), null, 'the buffer moved on');
  assert.equal(statementLine(buf, buf, 7), null);
});
