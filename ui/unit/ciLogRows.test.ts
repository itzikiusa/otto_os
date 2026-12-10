import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { JenkinsLogBlock, JenkinsLogOutline, JenkinsLogStage } from '../src/lib/api/types/jenkinsLog.ts';
import {
  blockOpenByDefault,
  anchorFor,
  buildFilterRows,
  buildRows,
  seekRow,
  stepHit,
  tailPatches,
  focusFold,
  foldAll,
  isOpen,
  revealFolds,
  rowForLine,
  siblingIds,
  stagePath,
  stageOpenByDefault,
  type BodyRow,
  type FoldState,
  type LogData,
  type StagePage,
} from '../src/modules/ci/jenkins/log/logRows.ts';

const stage = (id: number, name: string, lines: [number, number], status: JenkinsLogStage['status'] = 'success', parent = 0, depth = 1): JenkinsLogStage => ({
  id, parent: id === 0 ? undefined : parent, depth: id === 0 ? 0 : depth, name, kind: id === 0 ? 'root' : 'stage', status, lines, bytes: [0, 0], blocks: 0, errors: 0, warnings: 0,
});
const block = (id: number, st: number, kind: JenkinsLogBlock['kind'], lines: [number, number], status: JenkinsLogBlock['status'] = 'ok'): JenkinsLogBlock => ({
  id, stage: st, kind, title: `${kind} ${id}`, status, lines, bytes: [0, 0], errors: 0, warnings: 0,
});

/** setup (root) · Build (ok: sh, json) · Test (failed: sh failed, nested "Unit" running) · post (root). */
type Data = LogData & { pages: Map<number, StagePage>; bodies: Map<number, BodyRow[]>; forced?: Set<number> };
function fixture(): Data {
  const outline: JenkinsLogOutline = {
    job: 'svc-gateway', number: 7, fetched: 100, lines: 100, more: false, complete: true, errors: 1, warnings: 0,
    first_error: { line: 45, stage: 2, block: 3 },
    stages: [
      stage(0, '', [0, 100]),
      stage(1, 'Build', [10, 30]),
      stage(2, 'Test', [30, 90], 'failed'),
      stage(3, 'Unit', [60, 80], 'running', 2, 2),
    ],
  };
  const page = (list: JenkinsLogBlock[], total = list.length, next?: number): StagePage => ({ list, total, next });
  const pages = new Map<number, StagePage>([
    [0, page([block(0, 0, 'setup', [0, 10]), block(9, 0, 'plain', [90, 100])])],
    [1, page([block(1, 1, 'shell', [10, 20]), block(2, 1, 'marker', [20, 22]), block(8, 1, 'json', [22, 30])])],
    [2, page([block(3, 2, 'shell', [30, 50], 'failed'), block(4, 2, 'plain', [50, 60]), block(5, 2, 'plain', [80, 90])])],
  ]);
  return { outline, pages, bodies: new Map() };
}
const DEF: FoldState = { all: 'default', folds: {} };
const keys = (d: LogData, f: FoldState, steps = false) => buildRows(d, f, { steps }).map((r) => r.key);

test('§4.2 defaults: successful stages closed, failed / running open; failed blocks open', () => {
  const d = fixture();
  assert.equal(stageOpenByDefault(d.outline.stages[1]), false);
  assert.equal(stageOpenByDefault(d.outline.stages[2]), true);
  assert.equal(stageOpenByDefault(d.outline.stages[3]), true);
  assert.equal(blockOpenByDefault(block(1, 0, 'shell', [0, 1])), false);
  assert.equal(blockOpenByDefault(block(1, 0, 'shell', [0, 1], 'failed')), true);
  assert.equal(blockOpenByDefault(block(1, 0, 'input', [0, 1])), true);
  const rows = buildRows(d, DEF, { steps: false });
  // Root's setup, Build (closed), Test (open) with its failed shell open (body loading), plain, nested Unit (open, blocks not loaded), the rest, post.
  assert.deepEqual(rows.map((r) => r.key), ['b0', 's1', 's2', 'b3', 'b3~', 'b4', 's3', 's3>0', 'b5', 'b9']);
  assert.deepEqual(rows.map((r) => r.depth), [0, 0, 0, 1, 2, 1, 1, 2, 1, 0]);
});

test('rows stay in line order; nested stages sit between their parent’s blocks', () => {
  const d = fixture();
  const rows = buildRows(d, foldAll(true), { steps: true });
  for (let i = 1; i < rows.length; i++) assert.ok(rows[i].line >= rows[i - 1].line, `row ${i} (${rows[i].key}) is before ${rows[i - 1].key}`);
  // A plain block's body is its lines, no request.
  assert.ok(rows.some((r) => r.key === 'l50'));
  assert.ok(rows.some((r) => r.key === 'b8~'), 'a json block waits for its body');
});

test('marker blocks show only with "Show pipeline steps"', () => {
  const d = fixture();
  const open = { all: 'default' as const, folds: { s1: true } };
  assert.ok(!keys(d, open).includes('b2'));
  assert.ok(keys(d, open, true).includes('b2'));
});

test('a stage with more pages ends in a "more" row; child stages past the loaded part follow it', () => {
  const d = fixture();
  d.pages.set(2, { list: [block(3, 2, 'shell', [30, 50], 'failed')], total: 3, next: 1 });
  const k = keys(d, { all: 'default', folds: { b3: false } });
  assert.deepEqual(k.slice(k.indexOf('s2'), k.indexOf('s2') + 4), ['s2', 'b3', 's2>1', 's3']);
});

test('the person’s choice beats Expand / Collapse all, which beats the default', () => {
  assert.equal(isOpen({ all: 'default', folds: {} }, 's1', true), true);
  assert.equal(isOpen({ all: 'closed', folds: {} }, 's1', true), false);
  assert.equal(isOpen({ all: 'closed', folds: { s1: true } }, 's1', false), true);
  assert.equal(isOpen({ all: 'open', folds: { s1: false } }, 's1', true), false);
  const d = fixture();
  assert.deepEqual(keys(d, foldAll(false)), ['b0', 's1', 's2', 'b9']);
});

test('⌥-click opens the row and folds its siblings', () => {
  const d = fixture();
  const rows = buildRows(d, DEF, { steps: false });
  const i = rows.findIndex((r) => r.key === 'b4');
  const sibs = siblingIds(rows, i);
  assert.deepEqual(sibs, ['b3', 'b4', 's3', 'b5']);
  assert.deepEqual(focusFold(DEF, 'b4', sibs), { b3: false, b4: true, s3: false, b5: false });
  // Top level.
  assert.deepEqual(siblingIds(rows, 0), ['b0', 's1', 's2', 'b9']);
});

test('revealing a line opens its stage chain and block', () => {
  const d = fixture();
  assert.deepEqual(revealFolds(d.outline, 3, 7), { s2: true, s3: true, b7: true });
  assert.deepEqual(revealFolds(d.outline, 0, 9), { b9: true });
});

test('rowForLine finds the row showing a line, else the closest one above', () => {
  const rows = [{ line: 0 }, { line: 10 }, { line: 10 }, { line: 12 }, { line: 40 }];
  assert.equal(rowForLine(rows, 10), 1);
  assert.equal(rowForLine(rows, 11), 2);
  assert.equal(rowForLine(rows, 39), 3);
  assert.equal(rowForLine(rows, 99), 4);
  assert.equal(rowForLine([], 3), -1);
  // A renderer that put failures first: still found.
  assert.equal(rowForLine([{ line: 5 }, { line: 30 }, { line: 6 }, { line: 7 }], 6), 2);
});

test('sub-folds in a body follow their own default and the person’s choice', () => {
  const d = fixture();
  d.bodies.set(3, [
    { r: 'title', line: 30, text: 'make test' },
    { r: 'fold', line: 31, id: 'p0.out', label: 'Output', rows: [{ r: 'line', line: 31 }, { r: 'line', line: 32 }] },
  ]);
  let k = keys(d, DEF);
  assert.ok(k.includes('b3/p0.out+'));
  assert.ok(!k.some((x) => x.startsWith('b3/p0.out.')));
  k = keys(d, { all: 'default', folds: { 'b3/p0.out': true } });
  assert.deepEqual(k.filter((x) => x.startsWith('b3/p0.out.')), ['b3/p0.out.0', 'b3/p0.out.1']);
  // Expand all does not open sub-folds (they can be huge).
  assert.ok(!keys(d, foldAll(true)).some((x) => x.startsWith('b3/p0.out.')));
});

test('filter rows keep each run of hits under its stage path and block header; paging adds a "more" row', () => {
  const d = fixture();
  assert.equal(stagePath(d.outline, 3), 'Test › Unit');
  assert.equal(stagePath(d.outline, 0), '');
  const b3 = d.pages.get(2)!.list[0];
  const rows = buildFilterRows(d.outline, {
    hits: [
      { line: 31, stage: 2, block: 3, text: 'ERROR a' },
      { line: 33, stage: 2, block: 3, text: 'ERROR b' },
      { line: 65, stage: 3, block: 6, text: 'ERROR c' },
    ],
    blocks: new Map([[3, b3]]),
    next: 3,
  });
  assert.deepEqual(rows.map((r) => r.t), ['ctx', 'hit', 'hit', 'ctx', 'hit', 'more']);
  assert.ok(rows[0].t === 'ctx' && rows[0].path === 'Test' && rows[0].block === b3);
  assert.ok(rows[3].t === 'ctx' && rows[3].path === 'Test › Unit' && rows[3].block === undefined);
  assert.equal(buildFilterRows(d.outline, { hits: [], blocks: new Map() }).length, 0);
});

test('an oversized block stays plain lines until "Format anyway"', () => {
  const d = fixture();
  const big = { ...d.pages.get(1)!.list[2], oversize: true };
  d.pages.set(1, { list: [big], total: 1 });
  const f = { all: 'default' as const, folds: { s1: true, b8: true } };
  assert.ok(keys(d, f).includes('l22'));
  d.forced = new Set([8]);
  assert.ok(keys(d, f).includes('b8~'));
});

test('seekRow: there once a row shows the line, or nothing loads between; not on a "more" or loading row', () => {
  const d = fixture();
  let rows = buildRows(d, { all: 'default', folds: { s1: true } }, { steps: false });
  // Line 15 is inside the closed shell block b1 (10..20): its header is the place.
  assert.deepEqual(seekRow(rows, 15), { index: rows.findIndex((r) => r.key === 'b1'), there: true });
  // Line 25 is in the json block (8) whose body is loading → keep going.
  rows = buildRows(d, { all: 'default', folds: { s1: true, b8: true } }, { steps: false });
  assert.equal(seekRow(rows, 25).there, false);
  assert.equal(rows[seekRow(rows, 25).index].t, 'wait');
  // Line 65 sits in "Unit" whose blocks are not loaded: the "more" row, not there yet.
  const s = seekRow(buildRows(d, DEF, { steps: false }), 65);
  assert.equal(s.there, false);
  assert.deepEqual(seekRow([], 3), { index: -1, there: false });
});

test('anchorFor measures from the first row on the line (where a restore lands)', () => {
  const rows = [{ line: 0 }, { line: 10 }, { line: 10 }, { line: 10 }, { line: 11 }];
  const h = (i: number) => [28, 26, 20, 20, 20][i];
  assert.deepEqual(anchorFor(rows, 3, 5, h), { line: 10, offset: 5 + 20 + 26 });
  assert.deepEqual(anchorFor(rows, 1, 4.4, h), { line: 10, offset: 4 });
  assert.deepEqual(anchorFor(rows, 4, 0, h), { line: 11, offset: 0 });
  // A restore of that anchor lands on the same row: first row on the line + offset.
  const a = anchorFor(rows, 3, 5, h);
  const first = rows.findIndex((r) => r.line === a.line);
  let y = a.offset;
  let i = first;
  while (y >= h(i)) y -= h(i++);
  assert.equal(i, 3);
  assert.equal(y, 5);
});

test('a running build: a stage that grew only through its running child stage is not re-read', () => {
  const d = fixture();
  const prev = structuredClone(d.outline);
  prev.stages[0] = { ...prev.stages[0], lines: [0, 90] };
  prev.stages[2] = { ...prev.stages[2], lines: [30, 90], status: 'running' };
  prev.stages[3] = { ...prev.stages[3], lines: [60, 90] };
  const next = structuredClone(prev);
  next.lines = 95;
  for (const i of [0, 2, 3]) next.stages[i] = { ...next.stages[i], lines: [next.stages[i].lines[0], 95] };
  d.pages.set(3, { list: [block(6, 3, 'shell', [60, 90], 'running')], total: 1 });
  // Root and Test end with Unit: only Unit's own block grew.
  assert.deepEqual(tailPatches(prev, next, d.pages), { stages: [3], lines: true });
  // Test's own tail (after Unit ended) grows: Test is read again.
  const own = structuredClone(next);
  own.stages[3] = { ...prev.stages[3], lines: [60, 80], status: 'success' };
  const was = structuredClone(prev);
  was.stages[3] = own.stages[3];
  assert.deepEqual(tailPatches(was, own, d.pages).stages, [2]);
});

test('stepHit wraps both ways', () => {
  assert.equal(stepHit(0, -1, 5), 4);
  assert.equal(stepHit(4, 1, 5), 0);
  assert.equal(stepHit(2, 1, 5), 3);
  assert.equal(stepHit(7, 0, 5), 2);
  assert.equal(stepHit(3, 1, 0), 0);
});

test('a running build re-reads only the open tail: loaded-to-the-end stages that changed', () => {
  const d = fixture();
  const next = structuredClone(d.outline);
  next.lines = 120;
  next.stages[2] = { ...next.stages[2], lines: [30, 120], blocks: 4, status: 'running' };
  next.stages[3] = { ...next.stages[3], lines: [60, 85] };
  // Stage 1 (finished, unchanged) and stage 3 (not loaded) cost nothing.
  assert.deepEqual(tailPatches(d.outline, next, d.pages), { stages: [2], lines: true });
  d.pages.set(2, { list: d.pages.get(2)!.list, total: 9, next: 3 });
  assert.deepEqual(tailPatches(d.outline, next, d.pages).stages, [], 'a stage not read to its end is read on scroll');
  assert.deepEqual(tailPatches(d.outline, d.outline, d.pages), { stages: [], lines: false });
});
