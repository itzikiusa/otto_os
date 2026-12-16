import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import * as dialect from '../src/lib/database/sql-dialect.ts';

// Grid edits, "Copy as INSERT" and the post-apply refresh resolve the database
// a result RAN in from the tab's `ran_node` through this helper. It must mirror
// the daemon's `Scope` parse: tagged paths are paths, anything else a name.
function scopeDatabase(): (node: string | null | undefined) => string | null {
  const text = readFileSync(new URL('../src/modules/database/edit-sql.ts', import.meta.url), 'utf8');
  const start = text.indexOf('export function scopeDatabase(');
  const end = text.indexOf('\n}\n', start) + 3;
  const ctx: Record<string, any> = {};
  const source = text.slice(start, end).replace('export function', 'function');
  runInNewContext(ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, ctx);
  return ctx.scopeDatabase;
}

test('scope database: plain names, db: paths, Redis keyspaces', () => {
  const f = scopeDatabase();
  assert.equal(f(null), null);
  assert.equal(f(undefined), null);
  assert.equal(f('  '), null);
  assert.equal(f('shop'), 'shop');
  assert.equal(f('db:shop/table:orders'), 'shop');
  assert.equal(f('db:'), null);
  // A Redis keyspace is not a database — Redis edits carry their own scope.
  assert.equal(f('kdb:3'), null);
  // Databases literally named like a path tag keep their scope.
  assert.equal(f('db'), 'db');
  assert.equal(f('kdb'), 'kdb');
  assert.equal(f('games:v2'), 'games:v2');
});

// 64-bit integers beyond 2^53 arrive as exact digit strings; edits must emit
// them BARE (a quoted value is compared as a double by MySQL) and verbatim.
function literals(): Record<string, any> {
  const text = readFileSync(new URL('../src/modules/database/edit-sql.ts', import.meta.url), 'utf8');
  const start = text.indexOf('export function isIntegerType(');
  const end = text.indexOf('/** The cell DRAFT');
  const ctx: Record<string, any> = {
    escapeSqlText: (s: string) => s.replace(/'/g, "''"),
    backslashEscapes: () => false,
    boolLiteral: dialect.boolLiteral,
    isBinaryType: dialect.isBinaryType,
    binaryLiteral: dialect.binaryLiteral,
    isComplex: () => false,
    compactJson: (v: unknown) => JSON.stringify(v),
  };
  const source = text.slice(start, end).replace(/export function/g, 'function');
  runInNewContext(ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, ctx);
  return ctx;
}

test('big integer keys keep every digit and stay unquoted', () => {
  const c = literals();
  for (const t of ['BIGINT', 'BIGINT UNSIGNED', 'INT8', 'int4', 'Nullable(UInt64)', 'Int64', 'INTEGER']) {
    assert.equal(c.isIntegerType(t), true, t);
  }
  for (const t of ['POINT', 'INTERVAL', 'VARCHAR', 'TEXT', null, undefined]) {
    assert.equal(c.isIntegerType(t), false, String(t));
  }
  assert.equal(c.valueLiteral('mysql', '9007199254740993', 'BIGINT'), '9007199254740993');
  assert.equal(c.valueLiteral('postgres', '-9007199254740993', 'INT8'), '-9007199254740993');
  // A digit string in a text column is still a quoted string.
  assert.equal(c.valueLiteral('mysql', '9007199254740993', 'VARCHAR'), "'9007199254740993'");
  assert.equal(c.valueLiteral('mysql', 42, 'BIGINT'), '42');
});

function sqlModule(): Record<string, any> {
  const ctx = { exports: {} as Record<string, any>, require: () => ({isComplex:()=>false,cellStr:String,compactJson:JSON.stringify,...dialect}) };
  runInNewContext(ts.transpileModule(readFileSync(new URL('../src/modules/database/edit-sql.ts', import.meta.url), 'utf8'),
    { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, ctx);
  return ctx.exports;
}

test('row mutations require direct, unique column provenance and a complete single FROM', () => {
  const { parseSimpleSelect, sqlAdapter } = sqlModule();
  for (const sql of ['SELECT other_id AS id, name FROM app.users', 'SELECT id + 1 AS id FROM app.users',
    'SELECT name AS other_id, id FROM app.users', 'SELECT id, id FROM app.users',
    'SELECT * FROM app.users, app.other', 'SELECT * FROM app.users u',
    'SELECT * FROM app.users CROSS JOIN app.other', 'SELECT * FROM app.users FINAL']) {
    assert.equal(parseSimpleSelect(sql), null, sql);
  }
  assert.equal(JSON.stringify(parseSimpleSelect('SELECT id, name FROM app.users WHERE id = 1')), '{"db":"app","table":"users"}');
  assert.equal(JSON.stringify(parseSimpleSelect('SELECT * FROM "app"."users" ORDER BY id LIMIT 5')), '{"db":"app","table":"users"}');
  assert.equal(sqlAdapter.target('SELECT * FROM app.users', ['id', 'id']).target, null);
  assert.equal(sqlAdapter.target('SELECT "id", name FROM app.users', ['id','name'], {engine:'mysql',activeDb:'app'}).target, null);
  assert.notEqual(sqlAdapter.target('SELECT "id", name FROM app.users', ['id','name'], {engine:'postgres',activeDb:'app'}).target, null);
});

test('ClickHouse mutation builders reject nonunique keys while inserts remain available', () => {
  const { sqlAdapter } = sqlModule();
  const ctx = {engine:'clickhouse',target:{db:'app',table:'events',pkCols:['account_id']},
    columns:[{name:'account_id'},{name:'note'}],liveRows:[[7,'a']],qid:(s: string)=>s};
  assert.equal(sqlAdapter.buildDelete([0],ctx),null);
  assert.equal(sqlAdapter.buildUpdate([{rowIdx:0,patch:{cells:new Map([[1,'changed']])}}],ctx),null);
  assert.equal(sqlAdapter.buildReplace(0,{note:'changed'},ctx),null);
  assert.equal(sqlAdapter.buildInsert([0],ctx),"INSERT INTO app.events (account_id, note) VALUES (7, 'a');");
});

test('Postgres table and schema names fold only unquoted identifiers', () => {
  const {parseSimpleSelect} = sqlModule();
  for(const [sql,db,table] of [
    ['SELECT id FROM app.Users','app','users'],['SELECT id FROM APP.users','app','users'],
    ['SELECT id FROM app."Users"','app','Users'],['SELECT id FROM "APP".users','APP','users'],
  ]) assert.equal(JSON.stringify(parseSimpleSelect(sql,'postgres')),JSON.stringify({db,table}));
  assert.equal(parseSimpleSelect('SELECT id FROM `app`.`users`','postgres'),null);
});

test('Postgres mutation builder quotes the resolved source table, not its unquoted spelling', () => {
  const {parseSimpleSelect,sqlAdapter,qid}=sqlModule();
  for(const [source,expected] of [['app.Users','"app"."users"'],['app."Users"','"app"."Users"'],['APP.users','"app"."users"'],['"APP".users','"APP"."users"']]) {
    const target={...parseSimpleSelect(`SELECT id, name FROM ${source}`,'postgres'),pkCols:['id']};
    const ctx={engine:'postgres',target,columns:[{name:'id'},{name:'name'}],liveRows:[[1,'source']],qid:(s:string)=>qid('postgres',s)};
    const update=sqlAdapter.buildUpdate([{rowIdx:0,patch:{cells:new Map([[1,'changed']])}}],ctx);
    assert.equal(update.sql,`UPDATE ${expected} SET "name" = 'changed' WHERE "id" = 1 AND "name" = 'source';`);
  }
});

// C-266: every edited column must still hold the loaded value, so a row changed
// since the result loaded matches nothing instead of being overwritten.
test('UPDATE guards each edited column with its loaded value', () => {
  const {sqlAdapter}=sqlModule();
  const ctx={engine:'mysql',target:{db:'app',table:'t',pkCols:['id']},
    columns:[{name:'id'},{name:'name'},{name:'note'},{name:'score',type_hint:'DOUBLE'},{name:'at',type_hint:'TIMESTAMP'}],
    liveRows:[[1,"o'neil",null,0.5,'2026-01-01 00:00:00']],qid:(s: string)=>s};
  const cells=new Map([[1,'x'],[2,'y'],[3,'1'],[4,'2026-02-02 00:00:00']]);
  assert.equal(sqlAdapter.buildUpdate([{rowIdx:0,patch:{cells}}],ctx).sql,
    "UPDATE app.t SET name = 'x', note = 'y', score = 1, at = '2026-02-02 00:00:00' WHERE id = 1 AND name = 'o''neil' AND note IS NULL;");
});

// C-265: a typed decimal keeps every digit; exponent input still goes through Number().
test('typedCellDraft keeps a decimal exactly as typed', () => {
  const {typedCellDraft}=sqlModule();
  assert.equal(typedCellDraft('mysql',{kind:'number',raw:'0.1234567890123456789'}),'0.1234567890123456789');
  assert.equal(typedCellDraft('mysql',{kind:'number',raw:' -12345678901234567890.5 '}),'-12345678901234567890.5');
  assert.equal(typedCellDraft('mysql',{kind:'number',raw:'1e3'}),'1000');
});

// C-268: a table without a primary key is editable through a unique index whose
// columns are all NOT NULL and in the result; a nullable or partial one is not.
test('a unique NOT NULL index stands in for a missing primary key', () => {
  const { editKey } = sqlModule();
  const cols = [{ name: 'email' }, { name: 'note' }];
  const key = (indexes: unknown[], nullable = false, primary_key: string[] = []) =>
    JSON.stringify(editKey({ primary_key, indexes, columns: [{ name: 'email', nullable }, { name: 'note', nullable: true }] }, cols, 't'));
  assert.equal(key([{ name: 'u', columns: ['email'], unique: true }]), JSON.stringify({ cols: ['email'], unique: true }));
  assert.equal(key([], false, ['email']), JSON.stringify({ cols: ['email'], unique: false }), 'the primary key wins');
  assert.match(key([], false, ['id']), /Include the primary key column \(id\)/);
  for (const k of [
    key([{ name: 'u', columns: ['email'], unique: true }], true),
    key([{ name: 'u', columns: ['email'], unique: true, definition: 'CREATE UNIQUE INDEX u ON t (email) WHERE note IS NULL' }]),
    key([{ name: 'i', columns: ['email'], unique: false }]),
    key([{ name: 'u', columns: ['gone'], unique: true }]),
  ]) assert.match(k, /no primary key or unique NOT NULL key/);
});

// C-263: a comment or a "--" inside a literal no longer makes a result read-only.
test('comments and literals do not hide a simple SELECT', () => {
  const {parseSimpleSelect}=sqlModule();
  assert.equal(JSON.stringify(parseSimpleSelect("-- note\nSELECT * FROM t WHERE x = 'a--b' /* c */")), '{"db":null,"table":"t"}');
  assert.equal(JSON.stringify(parseSimpleSelect('SELECT * FROM t -- JOIN u')), '{"db":null,"table":"t"}');
  assert.equal(JSON.stringify(parseSimpleSelect("SELECT * FROM t WHERE x = 'it''s; JOIN'", 'postgres')), '{"db":null,"table":"t"}');
  assert.equal(parseSimpleSelect('SELECT * FROM t JOIN u ON t.id = u.id'), null);
  assert.equal(parseSimpleSelect('SELECT * FROM t /* x */ JOIN u ON true'), null);
});

// C-285: quoted names with a dash, a space, a non-ASCII letter or a doubled quote.
test('quoted identifiers hold any character', () => {
  const {parseSimpleSelect,sqlAdapter,qid}=sqlModule();
  assert.equal(JSON.stringify(parseSimpleSelect('SELECT * FROM `shop`.`order-items`', 'mysql')), '{"db":"shop","table":"order-items"}');
  assert.equal(JSON.stringify(parseSimpleSelect('SELECT * FROM "Order Items"', 'postgres')), '{"db":null,"table":"Order Items"}');
  assert.equal(JSON.stringify(parseSimpleSelect('SELECT "créé", id FROM t', 'postgres')), '{"db":null,"table":"t"}');
  assert.equal(JSON.stringify(parseSimpleSelect('SELECT * FROM `用户`', 'mysql')), '{"db":null,"table":"用户"}');
  const odd=parseSimpleSelect('SELECT * FROM `a``b`', 'mysql');
  assert.equal(odd.table, 'a`b');
  const ctx={engine:'mysql',target:{...odd,pkCols:['id']},columns:[{name:'id'},{name:'n'}],liveRows:[[1,'x']],qid:(s:string)=>qid('mysql',s)};
  assert.equal(sqlAdapter.buildUpdate([{rowIdx:0,patch:{cells:new Map([[1,'y']])}}],ctx).sql, "UPDATE `a``b` SET `n` = 'y' WHERE `id` = 1 AND `n` = 'x';");
});

test('Copy as INSERT can omit SQL NULL per row without shifting types or losing falsy data', () => {
  const { sqlAdapter } = sqlModule();
  const ctx = {
    engine: 'postgres', target: { db: 'app', table: 'events', pkCols: [] },
    columns: [{ name: 'a' }, { name: 'b' }, { name: 'c', type_hint: 'BIGINT' }, { name: 'd' }],
    liveRows: [[1, null, '9007199254740993', 3], [null, '', 0, false], ['NULL', 'text', null, null], [null, null, null, null]],
    qid: (name: string) => `"${name}"`,
  };
  const ref = 'INSERT INTO "app"."events"';
  assert.equal(sqlAdapter.buildInsert([0], ctx), `${ref} ("a", "b", "c", "d") VALUES (1, NULL, 9007199254740993, 3);`);
  const omit = { omitNulls: true };
  assert.equal(sqlAdapter.buildInsert([2, 0, 1, 3], ctx, omit), [
    `${ref} ("a", "b") VALUES ('NULL', 'text');`,
    `${ref} ("a", "c", "d") VALUES (1, 9007199254740993, 3);`,
    `${ref} ("b", "c", "d") VALUES ('', 0, FALSE);`,
    `${ref} DEFAULT VALUES;`,
  ].join('\n'));
  assert.equal(sqlAdapter.buildInsert([3], { ...ctx, engine: 'mysql' }, omit), `${ref} () VALUES ();`);
  assert.equal(sqlAdapter.buildInsert([3], { ...ctx, engine: 'clickhouse' }, omit), `${ref} ("a") VALUES (DEFAULT);`);
});

test('whole-document SQL edits guard each changed value against concurrent changes', () => {
  const { sqlAdapter } = sqlModule();
  const ctx = { engine: 'postgres', target: { db: 'app', table: 't', pkCols: ['id'] },
    columns: [{name:'id'}, {name:'name'}, {name:'note'}], liveRows:[[1,'a',null]], qid: String };
  assert.equal(sqlAdapter.buildReplace(0, {name:'b', note:'new'}, ctx).sql,
    "UPDATE app.t SET name = 'b', note = 'new' WHERE id = 1 AND name = 'a' AND note IS NULL;");
});

test('SQL documents only update or insert explicitly supplied fields', () => {
  const { sqlAdapter } = sqlModule();
  const ctx = { engine: 'mysql', target: { db: 'app', table: 't', pkCols: ['id'] },
    columns: [{name:'id'}, {name:'constructor'}, {name:'note'}], liveRows:[[1,'a','b']], qid: String };
  assert.equal(sqlAdapter.buildInsertDoc({note:'n'}, ctx), "INSERT INTO app.t (note) VALUES ('n');");
  assert.equal(sqlAdapter.buildReplace(0,{note:'n'},ctx).sql.includes('constructor'), false);
});

test('Duplicate row uses engine defaults when every selected column regenerates', () => {
  const { sqlAdapter } = sqlModule();
  const ctx = { target: { db: 'app', table: 't', pkCols: ['id'] },
    columns: [{name:'id'}], liveRows:[[1]], qid: String };
  assert.equal(sqlAdapter.buildDuplicate(0, {...ctx, engine: 'postgres'}).sql, 'INSERT INTO app.t DEFAULT VALUES;');
});
