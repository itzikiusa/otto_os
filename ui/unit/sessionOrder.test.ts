// Pure sidebar session-order helpers (node:test, Node's built-in type stripping).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { applyOrder, reorder } from '../src/lib/stores/sessionOrder.ts';
import { loadSource } from './sourceHarness.ts';

// Activity runs against creation: a new session's place must not follow it.
const S = (id: string, at: string) => ({ id, created_at: at, last_active_at: `20${99 - Number(at.slice(8, 10))}-01-01T00:00:00Z` });

test('applyOrder puts unknown ids on top newest-first, then known in order, ignores dead ids', () => {
  const sessions = [
    S('a', '2026-09-01T00:00:00Z'),
    S('b', '2026-09-03T00:00:00Z'),
    S('c', '2026-09-02T00:00:00Z'),
    S('d', '2026-09-05T00:00:00Z'),
    S('e', '2026-09-04T00:00:00Z'),
  ];
  const out = applyOrder(sessions, ['c', 'dead', 'a', 'c']);
  assert.deepEqual(out.map((s) => s.id), ['d', 'e', 'b', 'c', 'a']);
});

test('reorder pulls from and reinserts at to; unknown ids unchanged', () => {
  const ids = ['a', 'b', 'c', 'd'];
  assert.deepEqual(reorder(ids, 'd', 'a'), ['d', 'a', 'b', 'c']);
  assert.deepEqual(reorder(ids, 'a', 'c'), ['b', 'c', 'a', 'd']);
  assert.equal(reorder(ids, 'a', 'a'), ids);
  assert.equal(reorder(ids, 'x', 'a'), ids);
  assert.equal(reorder(ids, 'a', 'x'), ids);
});

test('applyOrder with an empty order puts the newest created first', () => {
  const sessions = [
    S('a', '2026-09-01T00:00:00Z'),
    S('b', '2026-09-03T00:00:00Z'),
    S('c', '2026-09-02T00:00:00Z'),
  ];
  assert.deepEqual(applyOrder(sessions, []).map((s) => s.id), ['b', 'c', 'a']);
  assert.deepEqual(applyOrder([], ['a']), []);
});

test('applyTokenOrder: most tokens first, unused sessions keep recent order after', async () => {
  const { applyTokenOrder } = await import('../src/lib/stores/sessionOrder.ts');
  const rows = [{ id: 'a' }, { id: 'b' }, { id: 'c' }, { id: 'd' }];
  const got = applyTokenOrder(rows, { c: 500, a: 10, d: 500 }).map((r) => r.id);
  assert.deepEqual(got, ['c', 'd', 'a', 'b']);
});

test('the order is fixed by default, and a saved choice is kept', () => {
  const saved = new Map<string, string>();
  const localStorage = { getItem: (k: string) => saved.get(k) ?? null, setItem: (k: string, v: string) => void saved.set(k, v) };
  const { sessionOrder } = loadSource(
    new URL('../src/lib/stores/sessionOrder.svelte.ts', import.meta.url),
    { '../win': { winKey: (k: string) => k } }, { localStorage }, { relative: true },
  );
  assert.equal(sessionOrder.mode, 'fixed');
  sessionOrder.load('new');
  assert.equal(sessionOrder.mode, 'fixed');
  for (const mode of ['fixed', 'recent', 'manual', 'tokens']) {
    saved.set('otto_session_order_w1', JSON.stringify({ mode, order: ['b', 'a'] }));
    sessionOrder.load('w1');
    assert.equal(sessionOrder.mode, mode);
    assert.deepEqual([...sessionOrder.order], ['b', 'a']);
  }
  for (const bad of ['{nope', JSON.stringify({ mode: 'status', order: [] }), JSON.stringify({ mode: 'recent' })]) {
    saved.set('otto_session_order_w1', bad);
    sessionOrder.load('w1');
    assert.equal(sessionOrder.mode, 'fixed');
  }
  // Reset hands the list back to the default and says so on disk.
  sessionOrder.dragTo(['a', 'b'], 'b', 'a');
  assert.equal(sessionOrder.mode, 'manual');
  sessionOrder.reset();
  assert.deepEqual(JSON.parse(saved.get('otto_session_order_w1')!), { mode: 'fixed', order: [] });
});
