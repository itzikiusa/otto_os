import * as blobText from '../src/lib/database/blob-text.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as plural from '../src/lib/plural.ts';

// The daemon runs a Redis "statement" one command per LINE, splitting on line
// breaks before it tokenizes quotes. A key / field / member / value that holds a
// `\n` must therefore never reach a built command — a set member `x\nFLUSHALL`
// deleted through SREM would otherwise run FLUSHALL as the next command.
const SET_NULL = '\u0000<null>';
const SET_EMPTY = '\u0000<empty>';
const mod = loadSource(new URL('../src/modules/database/edit-redis.ts', import.meta.url), {
  '../../lib/plural': plural,
  './results-format': { cellStr: (v: unknown) => (typeof v === 'string' ? v : JSON.stringify(v)), SET_NULL, SET_EMPTY },
});
const adapter = mod.redisAdapter;

for (const fixture of [
  { statement: 'LRANGE k 0 -1', rows: [['__otto_deleted__'], ['chosen'], ['__otto_deleted__']], indices: [1] },
  { statement: 'LRANGE k 40 42', rows: [['duplicate'], ['duplicate'], ['__otto_deleted__']], indices: [0, 1] },
  { statement: 'LRANGE k 4 4', rows: [['chosen']], indices: [0] },
]) test(`list index deletion is refused without an executable mutation: ${fixture.statement}`, () => {
  assert.equal(adapter.buildDelete(fixture.indices, ctx(fixture.statement, fixture.rows)), null);
});

test('refusing list deletion retains safe edits at the actual LRANGE offset', () => {
  const patch = { cells: new Map([[0, 'replacement']]), set: new Map(), unset: new Set(), rename: new Map() };
  const built = adapter.buildUpdate([{ rowIdx: 1, patch }], ctx('LRANGE k 40 42', [['same'], ['same']]));
  assert.equal(built.sql, 'LSET k 41 "replacement"');
});

test('the grid delete flow cannot open or execute a Redis list mutation', async () => {
  let writes = 0;
  const explanations: string[][] = [];
  const { EditFlow } = loadSource(new URL('../src/modules/database/EditFlow.svelte.ts', import.meta.url), {
    '../../lib/database/blob-text': blobText,
    '../../lib/toast.svelte': { toasts: { info: (...message: string[]) => explanations.push(message) } },
    '../../lib/stores/database.svelte': { database: { runManagedStatement: () => { writes++; } } },
    './results-format': { SET_NULL, SET_EMPTY },
    './edit-types': { adapterFor: () => adapter },
    './edit-sql': {}, './edit-mongo': {}, '../../lib/jsonTree/expansion-plan': {},
    // "Add row" (InsertFlow) is covered by dbInsertForm.test.ts.
    './edit-typed': {}, './edit-check': loadSource(new URL('../src/modules/database/edit-check.ts', import.meta.url), {}, {}, { relative: true }), './insert-flow.svelte': { InsertFlow: class { target = null; form = null; } }, './review-batch': {},
    './review-reconcile': {}, './delete-guard': { resolveDeleteTargets: async (s: ReadonlySet<number>, n: number) => [...s].filter((i) => i >= 0 && i < n) },
    '../../lib/toastError': {}, '../../lib/plural': plural,
  });
  const flow = new EditFlow();
  // The source harness runs plain runes; explicitly supply the resolved
  // editable target that the real grid's reactive target resolution produces.
  Object.assign(flow, {
    editable: true, result: { columns: [{ name: 'value' }] }, engine: 'redis',
    editDb: 'LRANGE k 40 42', editTable: 'k', editPkCols: ['key'],
    connectionId: 'fixture', liveRows: [['__otto_deleted__'], ['chosen'], ['chosen']],
    selected: new Set([1, 2]),
  });
  flow.deleteSelected();
  assert.equal(flow.reviewSql, null);
  await flow.runReview();
  assert.equal(writes, 0);
  flow.deleteRows([1]);
  assert.equal(flow.reviewSql, null);
  assert.equal(explanations.length, 2, 'both delete entry points explain the refusal');
  assert.match(explanations[0].join(' '), /cannot be deleted safely/i);
});

function ctx(statement: string, rows: unknown[][], columns = ['value']) {
  const t = adapter.target(statement, columns);
  assert.ok(t.target, t.reason ?? 'no target');
  return { engine: 'redis', columns: columns.map((name) => ({ name })), liveRows: rows, target: t.target, qid: (s: string) => s };
}

/** Every non-comment line the daemon would execute, as its command word. */
function commands(sql: string): string[] {
  return sql
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l && !l.startsWith('#'))
    .map((l) => l.split(/\s+/)[0]);
}

test('SREM: a member with a line break is skipped, never split into a second command', () => {
  const c = ctx('SMEMBERS k', [['ok'], ['x\nFLUSHALL']]);
  const built = adapter.buildDelete([0, 1], c);
  assert.deepEqual(commands(built.sql), ['SREM']);
  assert.ok(!built.sql.includes('FLUSHALL'));
  assert.match(built.sql, /^# 1 selected name with a line break/m);
  assert.match(built.sql, /^SREM k ok$/m);
  // Only unsafe rows selected: nothing executable at all.
  assert.deepEqual(commands(adapter.buildDelete([1], c).sql), []);
});

test('HDEL (flat HGETALL) and ZREM (WITHSCORES) refuse line-broken names', () => {
  const h = ctx('HGETALL k', [['f\nFLUSHALL'], ['v'], ['g'], ['w']]);
  const hd = adapter.buildDelete([0, 2], h);
  assert.deepEqual(commands(hd.sql), ['HDEL']);
  assert.match(hd.sql, /^HDEL k g$/m);
  const z = ctx('ZRANGE z 0 -1 WITHSCORES', [['m\r\nDEL other'], ['1']]);
  const zd = adapter.buildDelete([0], z);
  assert.deepEqual(commands(zd.sql), []);
  assert.ok(!zd.sql.includes('DEL other'));
  const zm = ctx('ZRANGE z 0 -1', [['a\nb'], ['c']]);
  assert.deepEqual(commands(adapter.buildDelete([0, 1], zm).sql), ['ZREM']);
});

test('Insert from JSON: a line-broken field or value refuses the whole document', () => {
  const c = ctx('HGETALL k', [['f'], ['v']]);
  const bad = adapter.buildInsertDoc({ ok: 'fine', bio: 'a\nb' }, c);
  assert.deepEqual(commands(bad), []);
  assert.match(bad, /"bio"/);
  assert.deepEqual(commands(adapter.buildInsertDoc({ 'x\nFLUSHALL': 'v' }, c)), []);
  assert.equal(adapter.buildInsertDoc({ ok: 'fine' }, c), 'HSET k ok "fine"');
});

test('a rename that re-emits a line-broken value from the data is refused as a whole', () => {
  // Renaming field `f` re-sets its value — which holds a line break — under
  // the new name: neither the HDEL nor the HSET may run.
  const c = ctx('HGETALL k', [['f'], ['v\nFLUSHALL']]);
  const patch = { cells: new Map([[0, 'g']]), set: new Map(), unset: new Set(), rename: new Map() };
  const built = adapter.buildUpdate([{ rowIdx: 0, patch }], c);
  assert.deepEqual(commands(built.sql), []);
  // A typed value with a line break is refused too; a clean one goes through.
  const typed = { cells: new Map([[0, 'a\nb']]), set: new Map(), unset: new Set(), rename: new Map() };
  assert.deepEqual(commands(adapter.buildUpdate([{ rowIdx: 1, patch: typed }], c).sql), []);
  const ok = { cells: new Map([[0, 'clean']]), set: new Map(), unset: new Set(), rename: new Map() };
  assert.deepEqual(commands(adapter.buildUpdate([{ rowIdx: 1, patch: ok }], ctx('HGETALL k', [['f'], ['v']])).sql), ['HSET']);
});

// A rename and a value edit of the same field in one batch write the NEW value
// under the NEW name (the value command used to re-set the old name, and the
// rename re-set the old value).
test('rename plus value edit of one hash field writes the new value under the new name', () => {
  const edit = (rowIdx: number, ci: number, v: string) => ({
    rowIdx,
    patch: { cells: new Map([[ci, v]]), set: new Map(), unset: new Set(), rename: new Map() },
  });
  const pairs = adapter.buildUpdate(
    [edit(0, 0, 'new'), edit(1, 0, 'v2')],
    ctx('HGETALL h', [['old'], ['v1']]),
  );
  assert.equal(pairs.sql, 'HSET h new "v2"\nHDEL h old\nHSET h new "v2"');
  const kvPatch = { cells: new Map([[0, 'new'], [1, 'v2']]), set: new Map(), unset: new Set(), rename: new Map() };
  const kv = adapter.buildUpdate([{ rowIdx: 0, patch: kvPatch }], ctx('HGETALL h', [['old', 'v1']], ['key', 'value']));
  assert.equal(kv.sql, 'HSET h new "v2"\nHDEL h old\nHSET h new "v2"');
});

// C-257 / C-264: the new name is written before the old one is removed, and a
// rename onto a loaded name is refused instead of overwriting that entry.
test('a rename writes the new name first and never lands on an existing one', () => {
  const rename = (rowIdx: number, v: string) => ({
    rowIdx,
    patch: { cells: new Map([[0, v]]), set: new Map(), unset: new Set(), rename: new Map() },
  });
  assert.equal(adapter.buildUpdate([rename(0, 'c')], ctx('HGETALL h', [['a'], ['1'], ['b'], ['2']])).sql, 'HSET h c "1"\nHDEL h a');
  assert.equal(adapter.buildUpdate([rename(0, 'c')], ctx('ZRANGE z 0 -1 WITHSCORES', [['a'], ['1']])).sql, 'ZADD z 1 c\nZREM z a');
  const onto = adapter.buildUpdate([rename(0, 'b')], ctx('HGETALL h', [['a'], ['1'], ['b'], ['2']]));
  assert.deepEqual(commands(onto.sql), []);
  assert.match(onto.sql, /"b" already exists/);
  assert.deepEqual(commands(adapter.buildUpdate([rename(0, 'b')], ctx('HGETALL h', [['a', '1'], ['b', '2']], ['key', 'value'])).sql), []);
  // A value row ('2') is not a name: renaming onto that text is fine.
  assert.deepEqual(commands(adapter.buildUpdate([rename(0, '2')], ctx('HGETALL h', [['a'], ['1'], ['b'], ['2']])).sql), ['HSET', 'HDEL']);
  // Swapping two names in one batch: each target is free once the other moved.
  assert.deepEqual(commands(adapter.buildUpdate([rename(0, 'b'), rename(2, 'c')], ctx('HGETALL h', [['a'], ['1'], ['b'], ['2']])).sql), ['HSET', 'HDEL', 'HSET', 'HDEL']);
});

// C-287: a score edit never re-creates a member removed since the load.
test('a sorted-set score edit is ZADD XX CH and the review shows the loaded score', () => {
  const patch = { cells: new Map([[0, '15']]), set: new Map(), unset: new Set(), rename: new Map() };
  const built = adapter.buildUpdate([{ rowIdx: 1, patch }], ctx('ZRANGE z 0 -1 WITHSCORES', [['m'], ['12.5']]));
  assert.equal(built.sql, 'ZADD z XX CH 15 m');
  assert.deepEqual([built.diff[0].before, built.diff[0].after], ['12.5', '15']);
});

// C-294: New key… prepares one creating command per type; a key with a line break is refused.
test('newKeyCommand per type, never over an existing string', () => {
  assert.equal(mod.newKeyCommand('string', 'user:1'), 'SET user:1 "value" NX');
  assert.equal(mod.newKeyCommand('hash', 'my key'), 'HSETNX "my key" "field" "value"');
  assert.equal(mod.newKeyCommand('list', 'q'), 'RPUSH q "value"');
  assert.equal(mod.newKeyCommand('set', 's'), 'SADD s "member"');
  assert.equal(mod.newKeyCommand('zset', 'z'), 'ZADD z NX 0 "member"');
  assert.equal(mod.newKeyCommand('string', 'x\nFLUSHALL'), null);
  assert.equal(mod.newKeyCommand('set', ''), null);
});

// C-261: the daemon opens a quoted span on `'`, so a bare `user:o'brien` fails
// with "unclosed quote" and a bare `'tmp'` reads as the key tmp.
test('redisQuote double-quotes names holding a single quote', () => {
  assert.equal(mod.redisQuote("user:o'brien"), '"user:o\'brien"');
  assert.equal(mod.redisQuote("'tmp'"), '"\'tmp\'"');
  assert.equal(mod.redisQuote('#tmp'), '#tmp'); // `#` mid-line is an ordinary character
  for (const name of ["user:o'brien", "'tmp'", '#tmp']) assert.deepEqual([...mod.splitArgs(`GET ${mod.redisQuote(name)}`)], ['GET', name]);
});

test('Redis edit and delete target the same quoted bytes the daemon read', () => {
  for (const [statement, expected] of [
    ["GET 'tmp'", 'DEL tmp'],
    [String.raw`HGET 'two words' 'it\'s'`, `HDEL "two words" "it's"`],
    [String.raw`HGET "user:\x41" "caf\xc3\xa9"`, 'HDEL user:A café'],
    [String.raw`GET "a\q"`, 'DEL aq'],
    [String.raw`GET "a\tb"`, 'DEL "a\tb"'],
    [`GET "a\u0085b"`, 'DEL "a\u0085b"'],
  ]) {
    const c = ctx(statement, [['value']]);
    assert.equal(adapter.buildDelete([0], c).sql, expected);
  }
  for (const statement of [String.raw`GET "\xff"`, String.raw`HGET h "a\nb"`, String.raw`GET "a\rb"`, "GET 'tmp", 'GET "tmp"tail']) {
    assert.equal(adapter.target(statement, ['value']).target, null, statement);
  }
});

const redisCell = (rowIdx: number, v: string) => ({
  rowIdx, patch: { cells: new Map([[0, v]]), set: new Map(), unset: new Set(), rename: new Map() },
});

test('a rename chain moves the occupant first, preserving both hash fields and sorted set members', () => {
  for (const statement of ['HGETALL h', 'ZRANGE z 0 -1 WITHSCORES']) {
    const c = ctx(statement, [['a'], ['1'], ['b'], ['2']]);
    const built = adapter.buildUpdate([redisCell(0, 'b'), redisCell(2, 'c')], c);
    const items = new Map([['a', '1'], ['b', '2']]);
    for (const line of built.sql.split('\n')) {
      const [verb, , left, right] = mod.splitArgs(line);
      if (verb === 'HSET') items.set(left, right);
      else if (verb === 'ZADD') items.set(right, left);
      else if (verb === 'ZREM' || verb === 'HDEL') items.delete(left);
    }
    assert.deepEqual(items, new Map([['b', '1'], ['c', '2']]));
    assert.deepEqual([...built.stmtRows], [2, 2, 0, 0]);
    assert.deepEqual(commands(adapter.buildUpdate([redisCell(0, 'b'), redisCell(2, 'a')], c).sql), []);
    assert.deepEqual(commands(adapter.buildUpdate([redisCell(0, 'a')], c)?.sql ?? ''), []);
  }
});

test('refusing a rename also blocks its companion edit from writing the occupied destination', () => {
  for (const statement of ['HGETALL h', 'ZRANGE z 0 -1 WITHSCORES']) {
    const c = ctx(statement, [['a'], ['1'], ['b'], ['2']]);
    assert.deepEqual(commands(adapter.buildUpdate([redisCell(0, 'b'), redisCell(1, '3')], c).sql), []);
  }
  const z = ctx('ZRANGE z 0 -1 WITHSCORES', [['a'], ['1']]);
  assert.deepEqual(commands(adapter.buildUpdate([redisCell(0, 'b'), redisCell(1, '3 extra 7')], z).sql), []);
});

test('binary Redis identifier previews never become literal base64 mutation targets', () => {
  const c = ctx('SMEMBERS k', [['/w=='], ['aGk=']]);
  Object.assign(c.columns[0], { binary: true });
  assert.equal(adapter.buildDelete([0], c), null);
  const h = ctx('HGETALL h', [['/w==', 'v']], ['key', 'value']);
  Object.assign(h.columns[0], { binary: true });
  assert.equal(adapter.buildUpdate([{ rowIdx: 0, patch: { ...redisCell(0, '').patch, cells: new Map([[1, 'new']]) } }], h), null);
});
