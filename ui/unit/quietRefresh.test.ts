import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

// lib/quietRefresh.ts: how a list re-reads behind what is shown.
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

function fixture() {
  let now = 100_000;
  let id = 0;
  const timers = new Map<number, { at: number; run: () => void }>();
  const { QuietRefresh } = loadSource(new URL('../src/lib/quietRefresh.ts', import.meta.url), {}, {
    Date: { now: () => now },
    setTimeout: (run: () => void, ms: number) => { timers.set(++id, { at: now + ms, run }); return id; },
    clearTimeout: (t: number) => { timers.delete(t); },
  });
  const advance = async (ms: number) => {
    now += ms;
    for (const [t, x] of [...timers]) if (x.at <= now) { timers.delete(t); x.run(); }
    await flush();
  };
  return { QuietRefresh, advance };
}

test('a burst costs one read now and one after the gap', async () => {
  const f = fixture();
  let runs = 0;
  const q = new f.QuietRefresh(() => { runs++; }, () => true, 4000);
  for (let i = 0; i < 5; i++) q.request();
  await flush();
  assert.equal(runs, 1);
  await f.advance(4000);
  assert.equal(runs, 2, 'the last change of the burst is never lost');
  await f.advance(60_000);
  assert.equal(runs, 2);
});

test('never two reads at once; a failed one does not stop the next', async () => {
  const f = fixture();
  const gates: ReturnType<typeof deferred<void>>[] = [];
  const q = new f.QuietRefresh(() => { const d = deferred<void>(); gates.push(d); return d.promise; }, () => true, 1000);
  q.request();
  await f.advance(5000);
  q.request();
  await f.advance(5000);
  assert.equal(gates.length, 1);
  gates[0].reject(new Error('offline'));
  await flush();
  assert.equal(gates.length, 2);
});

test('nothing while hidden, one read when shown, none after stop', async () => {
  const f = fixture();
  let runs = 0;
  let visible = false;
  const q = new f.QuietRefresh(() => { runs++; }, () => visible, 1000);
  q.request();
  q.request();
  await f.advance(5000);
  assert.equal(runs, 0);
  visible = true;
  q.resume();
  await flush();
  assert.equal(runs, 1);
  q.resume();
  await f.advance(5000);
  assert.equal(runs, 1, 'showing again without a change is free');
  q.stop();
  q.request();
  await f.advance(5000);
  assert.equal(runs, 1);
});
