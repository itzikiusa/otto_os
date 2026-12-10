import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { JenkinsLogBlock, JenkinsLogOutline, JenkinsLogStage } from '../src/lib/api/types/jenkinsLog.ts';
import { buildRows, foldAll, type StagePage } from '../src/modules/ci/jenkins/log/logRows.ts';

// Design §11: open or close a block within a frame (16 ms) up to 1,000
// lines. The rows of a 21,600-line log (the largest sample's size) with
// everything open are rebuilt on each fold; budget with CI headroom.

function bigLog(stages: number, blocksPerStage: number, linesPerBlock: number) {
  const st: JenkinsLogStage[] = [{ id: 0, depth: 0, name: '', kind: 'root', status: 'success', lines: [0, stages * blocksPerStage * linesPerBlock], bytes: [0, 0], blocks: 0, errors: 0, warnings: 0 }];
  const pages = new Map<number, StagePage>([[0, { list: [], total: 0 }]]);
  let line = 0;
  let id = 0;
  for (let s = 1; s <= stages; s++) {
    const from = line;
    const list: JenkinsLogBlock[] = [];
    for (let b = 0; b < blocksPerStage; b++) {
      list.push({ id: id++, stage: s, kind: 'plain', title: 'x', status: 'ok', lines: [line, line + linesPerBlock], bytes: [0, 0], errors: 0, warnings: 0 });
      line += linesPerBlock;
    }
    st.push({ id: s, parent: 0, depth: 1, name: `S${s}`, kind: 'stage', status: 'success', lines: [from, line], bytes: [0, 0], blocks: blocksPerStage, errors: 0, warnings: 0 });
    pages.set(s, { list, total: list.length });
  }
  const outline: JenkinsLogOutline = { job: 'j', number: 1, fetched: 0, lines: line, more: false, complete: true, errors: 0, warnings: 0, stages: st };
  return { outline, pages, bodies: new Map() };
}

test('rows of a 21,600-line log, all open, build within the frame budget', () => {
  const d = bigLog(24, 30, 30);
  buildRows(d, foldAll(true), { steps: false }); // warm up
  const t0 = performance.now();
  let rows = 0;
  for (let k = 0; k < 5; k++) rows = buildRows(d, foldAll(true), { steps: false }).length;
  const ms = (performance.now() - t0) / 5;
  assert.equal(rows, 24 + 24 * 30 + 21_600);
  assert.ok(ms < 16, `buildRows took ${ms.toFixed(1)} ms`);
});

test('folding one 1,000-line block closed rebuilds fast too', () => {
  const d = bigLog(4, 5, 1000);
  const t0 = performance.now();
  const open = buildRows(d, { all: 'open', folds: {} }, { steps: false }).length;
  const closed = buildRows(d, { all: 'open', folds: { b0: false } }, { steps: false }).length;
  const ms = (performance.now() - t0) / 2;
  assert.equal(open - closed, 1000);
  assert.ok(ms < 16, `a fold took ${ms.toFixed(1)} ms`);
});
