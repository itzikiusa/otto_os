import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// G-087: click row 2, Shift-click row 7 → one request with rows 2-7, even
// though row 2 has already moved to the other list.

const file = (p: string) => ({ key: `f:${p}`, depth: 0, node: { type: 'file', change: { path: p } } });

function section(paths: string[]) {
  const ctx = componentFunctions(new URL('../src/modules/git/wip/WipSection.svelte', import.meta.url), ['pick'], { rows: paths.map(file), anchor: null, shift: false });
  return ctx as Record<string, any>;
}

test('Shift-click stages the range since the last clicked row, in one call', () => {
  const s = section(['1', '2', '3', '4', '5', '6', '7', '8']);
  assert.deepEqual([...s.pick('f:2', ['2'])], ['2'], 'a plain click acts on its row');
  s.rows = s.rows.filter((r: { key: string }) => r.key !== 'f:2'); // row 2 moved to Included
  s.shift = true;
  assert.deepEqual([...s.pick('f:7', ['7'])], ['3', '4', '5', '6', '7']);
});

test('upwards, after the anchor left, the range stops at the row above it', () => {
  const s = section(['1', '2', '3', '4', '5', '6', '7', '8']);
  s.pick('f:7', ['7']);
  s.rows = s.rows.filter((r: { key: string }) => r.key !== 'f:7');
  s.shift = true;
  assert.deepEqual([...s.pick('f:2', ['2'])], ['2', '3', '4', '5', '6']);
});

test('a range ending inside an expanded folder excludes files below the clicked row', () => {
  const s = section(['first']);
  const folder = { key: 'd:src', depth: 0, node: { type: 'folder', files: [{ path: 'src/a' }, { path: 'src/b' }] } };
  s.rows.push(folder, { ...file('src/a'), depth: 1 }, { ...file('src/b'), depth: 1 });
  s.pick('f:first', ['first']);
  s.rows.shift();
  s.shift = true;
  assert.deepEqual([...s.pick('f:src/a', ['src/a'])], ['src/a']);
});

test('a shift range still includes a whole collapsed folder and an explicit folder target', () => {
  for (const key of ['f:last', 'd:src']) {
    const s = section(['first']);
    s.rows.push({ key: 'd:src', depth: 0, node: { type: 'folder', files: [{ path: 'src/a' }, { path: 'src/b' }] } });
    if (key === 'd:src') s.rows.push({ ...file('src/a'), depth: 1 });
    s.rows.push(file('last'));
    s.pick('f:first', ['first']);
    s.rows.shift();
    s.shift = true;
    assert.deepEqual([...s.pick(key, [])], ['src/a', 'src/b', ...(key === 'f:last' ? ['last'] : [])]);
  }
});
