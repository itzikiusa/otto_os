import { test } from 'node:test';
import assert from 'node:assert/strict';
import { cellRange, rangeTsv } from '../src/modules/database/grid-range.ts';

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
