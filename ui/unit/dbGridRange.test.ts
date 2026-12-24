import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { cellRange, navTarget, rangeTsv } from '../src/modules/database/grid-range.ts';
import { clipboardBlock, forgetCopy, parseTsv as pasteTsv, pasteNote, planPaste, rememberCopy } from '../src/modules/database/grid-paste.ts';

// C-193 / C-187: the grid's anchor + cursor rectangle and its ⌘C TSV.
test('the range is the rectangle between anchor and cursor, in either direction', () => {
  assert.equal(cellRange(null, { r: 1, c: 1 }), null);
  assert.equal(cellRange({ r: 2, c: 3 }, { r: 2, c: 3 }), null, 'one cell is not a range');
  assert.deepEqual(cellRange({ r: 4, c: 1 }, { r: 1, c: 2 }), { r0: 1, r1: 4, c0: 1, c1: 2 });
  assert.deepEqual(cellRange({ r: 0, c: 5 }, { r: 3, c: 4 }), { r0: 0, r1: 3, c0: 4, c1: 5 });
});

/** A spreadsheet's TSV reader: quoted fields may hold tabs, line breaks and "". */
function parseTsv(s: string): (string | null)[][] {
  const rows: (string | null)[][] = [[]];
  let i = 0;
  while (i <= s.length) {
    let v: string | null;
    if (s[i] === '"') {
      let j = i + 1;
      v = '';
      for (;;) {
        if (s[j] === '"' && s[j + 1] === '"') { v += '"'; j += 2; } else if (s[j] === '"') { j++; break; } else v += s[j++];
      }
      i = j;
    } else {
      const m = /[\t\n]|$/.exec(s.slice(i))!;
      v = m.index === 0 ? null : s.slice(i, i + m.index);
      i += m.index;
    }
    rows[rows.length - 1].push(v);
    if (s[i] === '\n') rows.push([]);
    i++;
  }
  return rows;
}

test('a range copies as TSV in display order and round-trips NULL, tabs and quotes', () => {
  const rows = [
    ['a', null, 'skip', 'x\ty'],
    ['', 'say "hi"\nthere', 'skip', 'z'],
  ];
  // Display order puts result column 3 before 1; column 2 is outside the range.
  const cols = [0, 3, 1, 2];
  const tsv = rangeTsv({ r0: 0, r1: 1, c0: 0, c1: 2 }, (r) => rows[r], cols, String);
  assert.equal(tsv, 'a\t"x\ty"\t\n""\tz\t"say ""hi""\nthere"');
  assert.deepEqual(parseTsv(tsv), [['a', 'x\ty', null], ['', 'z', 'say "hi"\nthere']]);
});

// C-270: paste parsing (dbx2#74 rules) and the mapping onto the grid.
test('paste TSV parsing follows the spreadsheet rules', () => {
  assert.deepEqual(pasteTsv('a\t"b\nc"\r\nd\te'), [['a', 'b\nc'], ['d', 'e']]);
  assert.deepEqual(pasteTsv('a\t"b'), [['a', '"b']], 'an unclosed quote re-parses unquoted');
  assert.deepEqual(pasteTsv('a\tb\n'), [['a', 'b']], 'a final line break adds no row');
  assert.deepEqual(pasteTsv('x\ry\r\nz'), [['x'], ['y'], ['z']]);
  assert.deepEqual(pasteTsv('\t""\t"say ""hi"""\tq"t'), [[null, '', 'say "hi"', 'q"t']], 'empty = NULL, "" = empty string');
  assert.deepEqual(pasteTsv('"a"b\tc'), [['"a"b', 'c']], 'a quote not before a delimiter does not close the field');
  assert.deepEqual(pasteTsv('"a"b"\tc'), [['a"b', 'c']]);
  assert.throws(() => pasteTsv('1\n'.repeat(100_001)), RangeError);
  assert.throws(() => pasteTsv(('a\t'.repeat(999) + 'a\n').repeat(1001)), RangeError);
});

test('what the grid copies, paste reads back unchanged', () => {
  const rows = [['a\tb\nc', null, ''], ['say "hi"', 'x', '\r']];
  const tsv = rangeTsv({ r0: 0, r1: 1, c0: 0, c1: 2 }, (r) => rows[r], [0, 1, 2], String);
  assert.deepEqual(pasteTsv(tsv), rows);
});

test('a paste maps from the cursor, clips at the edges and skips read-only cells', () => {
  const block = [['1', '2', '3'], ['4', '5', '6'], ['7', '8', '9']];
  const all = () => true;
  assert.equal(planPaste(block, { r: 0, c: 0 }, null, 5, 5, all).cells.length, 9);
  const p = planPaste(block, { r: 3, c: 3 }, null, 5, 5, (q) => q.c !== 4 || q.r !== 3);
  assert.deepEqual(p.cells, [{ r: 3, c: 3, value: '1' }, { r: 4, c: 3, value: '4' }, { r: 4, c: 4, value: '5' }]);
  assert.deepEqual([p.rowsLeft, p.clipped, p.skipped], [1, 2, 1]);
  assert.equal(pasteNote(p), '1 clipboard row did not fit · 2 past the last column · 1 read-only cell skipped');
  assert.equal(pasteNote(planPaste(block, { r: 0, c: 0 }, null, 5, 5, all)), null);
  const fill = planPaste([['z']], { r: 1, c: 1 }, { r0: 1, r1: 2, c0: 0, c1: 2 }, 5, 5, all);
  assert.equal(fill.cells.length, 6, 'one value fills the selected range');
  assert.ok(fill.cells.every((x) => x.value === 'z'));
  assert.equal(planPaste([['a', 'b'], ['c', 'd'], ['e', 'f']], { r: 0, c: 0 }, null, 5, 5, all).cells.length, 6, '3x2 block = 6 cells');
});

// C-209: ⌘/Ctrl + arrows / Home / End jump to the result's edges.
test('navigation keys: plain steps, modified jumps to the edges', () => {
  const cur = { r: 40, c: 3 };
  const go = (key: string, mod = false) => navTarget(key, mod, cur, false, 5000, 12, 20);
  assert.deepEqual(go('ArrowDown'), { r: 41, c: 3 });
  assert.deepEqual(go('ArrowDown', true), { r: 4999, c: 3 });
  assert.deepEqual(go('ArrowUp', true), { r: 0, c: 3 });
  assert.deepEqual(go('ArrowRight', true), { r: 40, c: 11 });
  assert.deepEqual(go('ArrowLeft', true), { r: 40, c: 0 });
  assert.deepEqual(go('End'), { r: 40, c: 11 });
  assert.deepEqual(go('End', true), { r: 4999, c: 11 });
  assert.deepEqual(go('Home', true), { r: 0, c: 0 });
  assert.deepEqual(go('PageDown'), { r: 60, c: 3 });
  assert.deepEqual(navTarget('ArrowDown', false, { r: 0, c: 0 }, true, 10, 3, 5), { r: 0, c: 0 }, 'the first arrow lands on row 1');
  assert.equal(go('x'), null);
});

// C-210: selection stats add decimals exactly and skip NULL / text.
test('rangeStats: exact decimal sum, NULL and text skipped', async () => {
  const { rangeStats } = await import('../src/modules/database/grid-range.ts');
  assert.equal(rangeStats([0.1, 0.2]), '2 cells · sum 0.3 · avg 0.15 · min 0.1 · max 0.2');
  assert.equal(rangeStats(['1.10', null, 'abc', -3, undefined]), '5 cells · sum -1.9 · avg -0.95 · min -3 · max 1.10');
  assert.equal(rangeStats(['9007199254740993', '1']), '2 cells · sum 9007199254740994 · avg 4,503,599,627,370,497 · min 1 · max 9007199254740993');
  assert.equal(rangeStats([null, 'x']), '2 cells');
});

// C-288: NULL survives copy → paste.
test('NULL survives copy → paste: single cell, range, literal NULL text', () => {
  rememberCopy('', null);
  assert.deepEqual(clipboardBlock(''), [[null]], 'a copied NULL cell pastes NULL');
  rememberCopy('', '');
  assert.deepEqual(clipboardBlock(''), [['']], 'a copied empty string pastes the empty string');
  rememberCopy('a\r\n', 'a');
  assert.deepEqual(clipboardBlock('a\n'), [['a']], 'line endings normalised');
  const tsv = rangeTsv({ r0: 0, r1: 0, c0: 0, c1: 2 }, () => [null, 'NULL', ''], [0, 1, 2], String);
  assert.equal(tsv, '\t"NULL"\t""');
  assert.deepEqual(clipboardBlock(tsv), [[null, 'NULL', '']], 'a range keeps NULL, the text NULL and the empty string apart');
  assert.deepEqual(clipboardBlock('x\tNULL'), [['x', null]], 'a bare NULL from a spreadsheet is NULL');
});

test('a copied single column ending in NULL pastes both rows without filling the selection', () => {
  const rows = [['a'], [null]];
  const tsv = rangeTsv({ r0: 0, r1: 1, c0: 0, c1: 0 }, (r) => rows[r], [0], String);
  const pasted = clipboardBlock(tsv);
  assert.deepEqual(pasted, rows);
  assert.deepEqual(planPaste(pasted, { r: 0, c: 0 }, { r0: 0, r1: 4, c0: 0, c1: 0 }, 5, 1, () => true).cells.map(x => x.value), ['a', null]);
});

test('TSV row and cell caps also cover the last unterminated line', () => {
  assert.throws(() => pasteTsv('x\n'.repeat(100_000) + 'x'), RangeError);
  assert.throws(() => pasteTsv('\t'.repeat(1_000_000)), RangeError);
});

test('copying a range replaces an identical-looking earlier single cell', () => {
  rememberCopy('A\tB', 'A\tB');
  let text = '';
  const grid = componentFunctions(new URL('../src/modules/database/GridView.svelte', import.meta.url), ['onGridKeydown'], {
    navTarget, rangeTsv, forgetCopy, mini: false, result: {}, flow: {}, focusCell: { r: 0, c: 1 },
    range: { r0: 0, r1: 0, c0: 0, c1: 1 }, viewRows: [{ row: ['A', 'B'] }], cols: [0, 1],
    viewportH: 600, headH: () => 20, ROW_H: 18, cellStr: String, copyWithToast: (s: string) => { text = s; },
  });
  grid.onGridKeydown({ key: 'c', metaKey: true, preventDefault() {} });
  assert.deepEqual(clipboardBlock(text), [['A', 'B']]);
});
