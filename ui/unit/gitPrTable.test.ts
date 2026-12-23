import { test } from 'node:test';
import assert from 'node:assert/strict';
import { checksCell, reviewCell, rowAction } from '../src/modules/git/prTable.ts';
import { checksFailed, noteChecksFailed, prChecksKey, setCachedPrChecks } from '../src/modules/git/prChecksCache.ts';
import { CHECKS_BATCH, PrChecksQueue } from '../src/modules/git/prTableChecks.ts';
import type { PrSummary } from '../src/lib/api/types.ts';

const pr = (over: Partial<PrSummary> = {}): PrSummary => ({
  number: 7, title: 't', author: 'maya', state: 'open', source_branch: 'f', target_branch: 'main', updated_at: '2026-01-05T00:00:00Z', url: '', ...over,
} as PrSummary);

test('the Checks column says how many failed once the checks were read', () => {
  assert.equal(checksCell(pr({ ci_status: 'failure' }), 1).word, '1 failed');
  assert.equal(checksCell(pr({ ci_status: 'failing' })).word, 'Failed');
  assert.deepEqual([checksCell(pr({ ci_status: 'success' })).word, checksCell(pr({ ci_status: 'success' })).tone], ['Passed', 'success']);
  assert.equal(checksCell(pr({ ci_status: 'pending' })).word, 'Running');
  assert.equal(checksCell(pr({ ci_status: 'none' })).word, 'None');
  assert.equal(checksCell(pr({ ci_status: 'unknown' })).word, 'Unknown', 'an unreadable status never reads as passed');
  assert.equal(checksCell(pr()).word, 'Checking…');
  assert.equal(checksCell(pr({ state: 'merged' })).word, '—');
});

test('the Review column: what blocks it first, then who it waits for', () => {
  const word = (over: Partial<PrSummary>) => reviewCell(pr(over)).word;
  assert.equal(word({ state: 'merged', review: { status: 'approved', approvals: 1 } as PrSummary['review'] }), 'Merged');
  assert.equal(word({ state: 'declined' }), 'Closed');
  assert.equal(word({ asks_me: true, review: { status: 'changes_requested', approvals: 0 } as PrSummary['review'] }), 'Changes requested');
  assert.equal(word({ draft: true, asks_me: true }), 'Draft');
  assert.equal(word({ asks_me: true, review: { status: 'approved', approvals: 1 } as PrSummary['review'] }), 'Waiting for you');
  assert.equal(word({ review: { status: 'approved', approvals: 1 } as PrSummary['review'] }), 'Approved');
  assert.equal(word({ review: { status: 'waiting', approvals: 0 } as PrSummary['review'] }), 'Waiting for review');
  assert.equal(word({}), 'Not started');
});

test('one action per row: See failure, Review or Merge…, and none once closed', () => {
  const approved = { status: 'approved', approvals: 1 } as PrSummary['review'];
  assert.equal(rowAction(pr({ ci_status: 'failure', asks_me: true }), false), 'failure');
  assert.equal(rowAction(pr({ ci_status: 'pending', asks_me: true }), false), 'review');
  assert.equal(rowAction(pr({ ci_status: 'success', review: approved }), true), 'merge');
  assert.equal(rowAction(pr({ ci_status: 'none', review: approved }), true), 'merge');
  assert.equal(rowAction(pr({ ci_status: 'success', review: approved, draft: true }), true), null, 'a draft is not merged from here');
  assert.equal(rowAction(pr({ ci_status: 'unknown', review: approved }), true), null, 'unread checks never offer Merge');
  assert.equal(rowAction(pr({ review: approved }), false), null, 'nothing until its checks are read');
  assert.equal(rowAction(pr({ ci_status: 'success' }), true), null, 'your own waits for somebody else');
  assert.equal(rowAction(pr({ ci_status: 'success' }), false), 'review');
  assert.equal(rowAction(pr({ state: 'merged', ci_status: 'failure' }), false), null);
});

test('the failed count is remembered per commit, and says when it changed', () => {
  const key = prChecksKey('r', 1, 'a');
  assert.equal(noteChecksFailed(key, 2), true);
  assert.equal(noteChecksFailed(key, 2), false);
  assert.equal(checksFailed(key), 2);
  assert.equal(checksFailed(prChecksKey('r', 1, 'b')), 0);
  setCachedPrChecks(key, { ci: { state: 'success', total: 1, passed: 1, failed: 0, url: null }, checks: [] });
  assert.equal(checksFailed(key), 0);
});

/** A table of `n` open rows, all on screen, whose reads `answer` decides. */
function table(n: number, answer: (batch: PrSummary[], q: { rows: PrSummary[]; asked: Set<number> }) => void) {
  const q = { rows: Array.from({ length: n }, (_, i) => pr({ number: i + 1 })), asked: new Set<number>(), reads: [] as number[][] };
  const queue = new PrChecksQueue(() => q.rows, (p) => (q.asked.has(p.number) ? Date.now() : 0), async (batch) => {
    q.reads.push(batch.map((p) => p.number));
    answer(batch, q);
  });
  return { q, queue };
}
const settle = () => new Promise((r) => setImmediate(r));

test('rows on screen read their checks a batch at a time; closed, known and hidden rows never ask', async () => {
  const { q, queue } = table(CHECKS_BATCH + 3, (batch, t) => {
    for (const p of batch) t.asked.add(p.number);
    t.rows = t.rows.map((p) => (batch.some((b) => b.number === p.number) ? { ...p, ci_status: 'success' } : p));
  });
  q.rows[0] = pr({ number: 1, state: 'merged' });
  q.rows[1] = pr({ number: 2, ci_status: 'failure' });
  for (const p of q.rows.slice(0, -1)) queue.observe(p.number)({} as Element);
  await settle();
  assert.deepEqual(q.reads.flat(), Array.from({ length: CHECKS_BATCH }, (_, i) => i + 3));
  assert.ok(q.reads.every((r) => r.length <= CHECKS_BATCH));
});

test('a busy reader is not asked in a loop, and a scrolled-away or disposed row is dropped', async () => {
  const { q, queue } = table(2, () => {}); // answers nothing, asks nothing
  const off = queue.observe(1)({} as Element);
  await settle();
  assert.equal(q.reads.length, 1);
  off();
  await queue.kick();
  assert.equal(q.reads.length, 1);
  queue.observe(2)({} as Element);
  await settle();
  assert.equal(q.reads.length, 2);
  queue.dispose();
  await queue.kick();
  assert.equal(q.reads.length, 2);
});
