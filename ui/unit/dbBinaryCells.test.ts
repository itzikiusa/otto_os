import * as blobText from '../src/lib/database/blob-text.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import * as dialect from '../src/lib/database/sql-dialect.ts';
import { binaryCellBytes, binaryFilterOff, bytesToHex, bytesToHexCompact } from '../src/lib/database/binary-cells.ts';
import { plural } from '../src/lib/plural.ts';
import { imageMime } from '../src/modules/database/grid-format.ts';

// MySQL BINARY / VARBINARY / BLOB and Postgres BYTEA cells arrive as base64
// TEXT. Every statement the grid builds from them must write / compare the
// BYTES — quoted, the base64 text was stored instead (Duplicate row, Copy as
// INSERT) and a BINARY(16) key matched nothing (`WHERE id = '<base64>'`).
function sqlModule(): Record<string, any> {
  const ctx = { exports: {} as Record<string, any>, require: () => ({ isComplex: () => false, cellStr: String, compactJson: JSON.stringify, plural, ...dialect, ...blobText }) };
  runInNewContext(ts.transpileModule(readFileSync(new URL('../src/modules/database/edit-sql.ts', import.meta.url), 'utf8'),
    { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, ctx);
  return ctx.exports;
}

// A 16-byte UUID key and a small blob, as the daemon sends them.
const KEY = Buffer.from('0123456789abcdef0123456789abcdef', 'hex').toString('base64');
const BLOB = Buffer.from([0, 1, 2, 255]).toString('base64');

function ctxFor(engine: 'mysql' | 'postgres', keyType: string, blobType: string) {
  const { qid } = sqlModule();
  return {
    engine,
    target: { db: 'app', table: 'files', pkCols: ['id'] },
    columns: [{ name: 'id', type_hint: keyType, binary: true }, { name: 'body', type_hint: blobType, binary: true }, { name: 'name', type_hint: 'VARCHAR' }],
    liveRows: [[KEY, BLOB, 'a.bin'], [KEY, null, 'b.bin']],
    qid: (s: string) => qid(engine, s),
  };
}

const CASES = [
  { engine: 'mysql', key: 'BINARY', blob: 'BLOB', dec: (b: string) => `FROM_BASE64('${b}')`, q: (s: string) => `\`${s}\``, ref: '`app`.`files`' },
  { engine: 'postgres', key: 'BYTEA', blob: 'BYTEA', dec: (b: string) => `decode('${b}', 'base64')`, q: (s: string) => `"${s}"`, ref: '"app"."files"' },
] as const;

for (const c of CASES) {
  test(`${c.engine}: INSERT / Copy as INSERT decode binary cells`, () => {
    const { sqlAdapter } = sqlModule();
    const sql = sqlAdapter.buildInsert([0, 1], ctxFor(c.engine, c.key, c.blob));
    assert.equal(sql, [
      `INSERT INTO ${c.ref} (${c.q('id')}, ${c.q('body')}, ${c.q('name')}) VALUES (${c.dec(KEY)}, ${c.dec(BLOB)}, 'a.bin');`,
      `INSERT INTO ${c.ref} (${c.q('id')}, ${c.q('body')}, ${c.q('name')}) VALUES (${c.dec(KEY)}, NULL, 'b.bin');`,
    ].join('\n'));
  });

  test(`${c.engine}: Duplicate row decodes the blob (single key regenerates)`, () => {
    const { sqlAdapter } = sqlModule();
    const { sql } = sqlAdapter.buildDuplicate(0, ctxFor(c.engine, c.key, c.blob));
    assert.equal(sql, `INSERT INTO ${c.ref} (${c.q('body')}, ${c.q('name')}) VALUES (${c.dec(BLOB)}, 'a.bin');`);
  });

  test(`${c.engine}: UPDATE targets a binary primary key by its bytes`, () => {
    const { sqlAdapter } = sqlModule();
    const { sql } = sqlAdapter.buildUpdate([{ rowIdx: 0, patch: { cells: new Map([[2, 'c.bin']]) } }], ctxFor(c.engine, c.key, c.blob));
    assert.equal(sql, `UPDATE ${c.ref} SET ${c.q('name')} = 'c.bin' WHERE ${c.q('id')} = ${c.dec(KEY)} AND ${c.q('name')} = 'a.bin';`);
  });

  test(`${c.engine}: UTF-8 edits guard the loaded BLOB bytes and restore them on undo`, () => {
    const { sqlAdapter } = sqlModule();
    const ctx = ctxFor(c.engine, c.key, c.blob);
    const before = blobText.blobBase64('{"text":"東京","big":18446744073709551615}');
    const after = 'Hello 🪐';
    const edits = [{ rowIdx: 0, patch: { cells: new Map([[1, after]]) } }];
    assert.equal(sqlAdapter.buildUpdate(edits, ctx), null, 'opaque binary');
    ctx.liveRows[0][1] = before;
    const { sql, undoSql } = sqlAdapter.buildUpdate(edits, ctx);
    const start = `UPDATE ${c.ref} SET ${c.q('body')} = `;
    const pk = `WHERE ${c.q('id')} = ${c.dec(KEY)}`;
    assert.equal(sql, `${start}${c.dec(blobText.blobBase64(after))} ${pk} AND ${c.q('body')} = ${c.dec(before)};`);
    assert.equal(undoSql, `${start}${c.dec(before)} ${pk};`);
  });

  test(`${c.engine}: DELETE targets binary primary keys by their bytes`, () => {
    const { sqlAdapter } = sqlModule();
    const { sql } = sqlAdapter.buildDelete([0, 1], ctxFor(c.engine, c.key, c.blob));
    assert.equal(sql, `DELETE FROM ${c.ref} WHERE ${c.q('id')} IN (${c.dec(KEY)}, ${c.dec(KEY)});`);
  });

  test(`${c.engine}: a composite key with a binary part decodes it in the per-row predicate`, () => {
    const { sqlAdapter } = sqlModule();
    const ctx = { ...ctxFor(c.engine, c.key, c.blob), target: { db: 'app', table: 'files', pkCols: ['id', 'name'] } };
    const { sql } = sqlAdapter.buildDelete([0], ctx);
    assert.equal(sql, `DELETE FROM ${c.ref} WHERE (${c.q('id')} = ${c.dec(KEY)} AND ${c.q('name')} = 'a.bin');`);
  });
}

test('text columns are untouched; non-base64 text in a binary column is quoted as typed', () => {
  const { valueLiteral } = sqlModule();
  assert.equal(valueLiteral('mysql', KEY, 'VARCHAR'), `'${KEY}'`);
  assert.equal(valueLiteral('mysql', 'not base64!', 'BLOB'), "'not base64!'");
  assert.equal(valueLiteral('mysql', null, 'BLOB'), 'NULL');
  assert.equal(valueLiteral('mysql', '', 'VARBINARY'), "FROM_BASE64('')");
});

test('isBinaryType mirrors the daemon list exactly', () => {
  for (const t of ['BINARY', 'VARBINARY', 'TINYBLOB', 'BLOB', 'MEDIUMBLOB', 'LONGBLOB', 'GEOMETRY', 'BYTEA', 'bytea']) assert.equal(dialect.isBinaryType(t), true, t);
  for (const t of ['VARCHAR', 'TEXT', 'String', 'BYTEA[]', 'JSON', 'geometry', 'BIT', null, undefined]) assert.equal(dialect.isBinaryType(t), false, String(t));
  assert.equal(dialect.binaryLiteral('mongodb', KEY), null);
  assert.equal(dialect.binaryLiteral('mysql', 'abc'), null, 'length not a multiple of 4');
});

test('the cell viewer renders bytes as hex with their length', () => {
  const bytes = binaryCellBytes(KEY);
  assert.ok(bytes);
  assert.equal(bytes.length, 16);
  assert.equal(bytesToHexCompact(bytes), '0123456789abcdef0123456789abcdef');
  assert.equal(bytesToHex(bytes, 8), '01 23 45 67 89 ab cd ef\n01 23 45 67 89 ab cd ef');
  assert.equal(binaryCellBytes('…[truncated 9 chars]'), null);
});

test('WHERE-building cell actions are disabled for binary cells, with the reason', () => {
  const off = binaryFilterOff({ binary: true }, KEY);
  assert.equal(off.disabled, true);
  assert.match(off.title ?? '', /base64/);
  assert.deepEqual({ ...binaryFilterOff({ binary: true }, null) }, {}, 'NULL still filters as IS NULL');
  assert.deepEqual({ ...binaryFilterOff({ name: 'x' } as never, 'abc') }, {});
  assert.deepEqual({ ...binaryFilterOff(undefined, 'abc') }, {});
});

// C-202: the cell viewer previews an image blob by its leading bytes.
test('image signatures are recognised, other bytes are not', () => {
  const b = (...xs: number[]) => Uint8Array.from(xs);
  assert.equal(imageMime(b(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0)), 'image/png');
  assert.equal(imageMime(b(0xff, 0xd8, 0xff, 0xe0)), 'image/jpeg');
  assert.equal(imageMime(Buffer.from('GIF89a..')), 'image/gif');
  assert.equal(imageMime(Buffer.from('GIF87a..')), 'image/gif');
  assert.equal(imageMime(Buffer.from('RIFF\0\0\0\0WEBPVP8 ')), 'image/webp');
  assert.equal(imageMime(Buffer.from('RIFF\0\0\0\0WAVEfmt ')), null, 'a WAV is RIFF but not an image');
  assert.equal(imageMime(b(0x89, 0x50, 0x4e)), null, 'a truncated PNG header');
  assert.equal(imageMime(b(0, 1, 2, 255)), null);
});

// C-293: Duplicate row leaves the engine-filled columns out (schema known).
test('Duplicate row omits AUTO_INCREMENT / generated columns and keeps a natural key', () => {
  const { sqlAdapter, qid } = sqlModule();
  const base = {
    engine: 'mysql', target: { db: 'app', table: 't', pkCols: ['code'] },
    columns: [{ name: 'id', type_hint: 'INT' }, { name: 'code', type_hint: 'VARCHAR' }, { name: 'total', type_hint: 'INT' }],
    liveRows: [[7, 'A1', 9]], qid: (s: string) => qid('mysql', s),
  };
  assert.equal(sqlAdapter.buildDuplicate(0, { ...base, owned: new Set(['id', 'total']) }).sql, 'INSERT INTO `app`.`t` (`code`) VALUES (\'A1\');');
  assert.equal(sqlAdapter.buildDuplicate(0, base).sql, 'INSERT INTO `app`.`t` (`id`, `total`) VALUES (7, 9);', 'no schema: the single key regenerates');
});

// C-286: the review offers the statement that puts the loaded values back.
test('UPDATE undo restores both edited cells: NULL and an exact 64-bit integer', () => {
  const { sqlAdapter, qid } = sqlModule();
  const ctx = {
    engine: 'mysql', target: { db: 'app', table: 't', pkCols: ['id'] },
    columns: [{ name: 'id', type_hint: 'BIGINT' }, { name: 'n', type_hint: 'BIGINT' }, { name: 'note', type_hint: 'VARCHAR' }],
    liveRows: [['9007199254740993', '9007199254740995', null]], qid: (s: string) => qid('mysql', s),
  };
  const built = sqlAdapter.buildUpdate([{ rowIdx: 0, patch: { cells: new Map([[1, '1'], [2, 'x']]) } }], ctx);
  assert.equal(built.undoSql, 'UPDATE `app`.`t` SET `n` = 9007199254740995, `note` = NULL WHERE `id` = 9007199254740993;');
});
