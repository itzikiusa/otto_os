// lib/heldRow.svelte.ts under the real runtime: the text typed in a row's form
// while its list refreshes by itself.
import assert from 'node:assert/strict';
import test from 'node:test';
import { flush, inComponent, initComponent, loadRunes, reactive } from './componentInit.ts';

interface Row { id: string; text: string; other?: string }
const { editedRow } = loadRunes('lib/heldRow.svelte', { real: ['lib/heldRow'] });

function form(rows: Row[], id: string | null) {
  const s = reactive({ rows, id, typed: rows.find((r) => r.id === id)?.text ?? '', saved: rows.find((r) => r.id === id)?.text ?? '' });
  const calls: string[] = [];
  let e!: { rows: Row[]; change: string | null; rebase(): void };
  const stop = inComponent(() => {
    e = editedRow({
      rows: () => s.rows,
      id: () => s.id,
      text: (r: Row) => r.text,
      dirty: () => s.typed !== s.saved,
      refill: (r: Row) => { calls.push('refill'); s.typed = s.saved = r.text; },
      close: () => { calls.push('close'); s.id = null; },
    });
  });
  return { s, calls, stop, get e() { return e; }, ids: () => e.rows.map((r) => r.id) };
}
const A = { id: 'a', text: 'A' }, B = { id: 'b', text: 'B' }, C = { id: 'c', text: 'C' };

test('typed text stays when its row changed, with a notice', () => {
  const f = form([A, B], 'a');
  f.s.typed = 'mine'; flush();
  f.s.rows = [{ ...A, text: 'theirs' }, B]; flush();
  assert.equal(f.e.change, 'changed');
  assert.equal(f.s.typed, 'mine');
  assert.deepEqual(f.calls, []);
  f.stop();
});

test('typed text stays when its row was deleted, at the place it had', () => {
  const f = form([A, B, C], 'b');
  f.s.typed = 'mine'; flush();
  assert.deepEqual(f.ids(), ['a', 'b', 'c']);
  f.s.rows = [A, C]; flush();
  assert.equal(f.e.change, 'deleted');
  assert.deepEqual(f.ids(), ['a', 'b', 'c']);
  assert.equal(f.s.id, 'b');
  f.s.id = null; flush();
  assert.deepEqual(f.ids(), ['a', 'c'], 'closing the form lets the row go');
  f.stop();
});

test('an untouched form takes the newer text, without a notice', () => {
  const f = form([A, B], 'a');
  f.s.rows = [{ ...A, text: 'theirs' }, B]; flush();
  assert.deepEqual(f.calls, ['refill']);
  assert.equal(f.s.typed, 'theirs');
  assert.equal(f.e.change, null);
  f.stop();
});

test('an untouched form closes when its row was deleted', () => {
  const f = form([A, B], 'a');
  f.s.rows = [B]; flush();
  assert.deepEqual(f.calls, ['close']);
  assert.deepEqual(f.ids(), ['b']);
  f.stop();
});

test('a change to a field the form does not edit says nothing', () => {
  const f = form([A, B], 'a');
  f.s.typed = 'mine'; flush();
  f.s.rows = [{ ...A, other: 'x' }, B]; flush();
  assert.equal(f.e.change, null);
  assert.deepEqual(f.calls, []);
  f.stop();
});

test('after this window saves, the saved row is the new base', () => {
  const f = form([A, B], 'a');
  f.s.typed = 'mine'; flush();
  f.s.rows = [{ ...A, text: 'mine' }, B]; f.e.rebase(); f.s.saved = 'mine'; flush();
  assert.equal(f.e.change, null);
  assert.deepEqual(f.calls, []);
  f.s.typed = 'more'; flush();
  f.s.rows = [{ ...A, text: 'theirs' }, B]; flush();
  assert.equal(f.e.change, 'changed', 'a later change elsewhere still shows');
  f.stop();
});

// `editedRow` reads its options during init, so state declared below the call
// makes the whole component throw. Start every component that uses it.
for (const key of [
  'modules/product/NotesTab.svelte',
  'modules/product/LearningsView.svelte',
  'modules/product/QuestionsTab.svelte',
  'modules/browser/NotesRail.svelte',
  'modules/skills-eval/GoldenTasksView.svelte',
]) {
  test(`${key} starts`, () => {
    const { destroy } = initComponent(key, { imports: { 'lib/heldRow.svelte': { editedRow: (o: { id: () => unknown }) => { o.id(); return { rows: [], change: null, rebase() {} }; } } } });
    destroy();
  });
}
