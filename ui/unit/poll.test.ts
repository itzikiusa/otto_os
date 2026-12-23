import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

/** A controllable document: visibility + visibilitychange listeners. */
function fakeDocument() {
  const listeners = new Set<() => void>();
  return {
    visibilityState: 'visible' as 'visible' | 'hidden',
    addEventListener: (_: string, fn: () => void) => listeners.add(fn),
    removeEventListener: (_: string, fn: () => void) => listeners.delete(fn),
    set(state: 'visible' | 'hidden') {
      this.visibilityState = state;
      for (const fn of [...listeners]) fn();
    },
    listeners,
  };
}

/** Manual timers so cadence/backoff are asserted without real waiting. */
function fakeTimers() {
  let seq = 0;
  let now = 1_000_000;
  const pending = new Map<number, { fn: () => void; ms: number }>();
  return {
    setTimeout: (fn: () => void, ms: number) => { pending.set(++seq, { fn, ms }); return seq; },
    clearTimeout: (id: number) => { pending.delete(id); },
    pending,
    Date: { now: () => now },
    advance: (ms: number) => { now += ms; },
    /** Fire every armed timer once; returns the delays that were armed. */
    fire(): number[] {
      const due = [...pending.values()];
      pending.clear();
      for (const t of due) t.fn();
      return due.map((t) => t.ms);
    },
  };
}

const flush = () => new Promise((r) => setImmediate(r));

function load(doc?: ReturnType<typeof fakeDocument>, timers?: ReturnType<typeof fakeTimers>) {
  return loadSource(
    new URL('../src/lib/poll.ts', import.meta.url),
    {
      svelte: { untrack: <T>(fn: () => T) => fn() },
      './api/lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
    },
    {
      ...(doc ? { document: doc } : {}),
      ...(timers ? { setTimeout: timers.setTimeout, clearTimeout: timers.clearTimeout, Date: timers.Date } : {}),
    },
  );
}

test('in-flight guard: a due tick never overlaps a pending run', async () => {
  const timers = fakeTimers();
  const { pollWhileVisible } = load(undefined, timers);
  let calls = 0;
  const releases: (() => void)[] = [];
  const p = pollWhileVisible(() => { calls++; return new Promise<void>((r) => releases.push(r)); }, { ms: 1000, jitter: 0 });
  assert.equal(calls, 1);
  assert.equal(timers.pending.size, 0, 'no timer armed while the run is pending');
  p.now(); p.now();
  assert.equal(calls, 1);
  releases[0](); await flush();
  assert.equal(calls, 2, 'one coalesced rerun');
  releases[1](); await flush();
  assert.deepEqual([...timers.pending.values()].map((t) => t.ms), [1000], 'then exactly one chain');
  p.stop();
  assert.equal(timers.pending.size, 0);
});

test('failures back off x2 up to maxBackoff, success resets', async () => {
  const timers = fakeTimers();
  const { pollWhileVisible } = load(undefined, timers);
  let fail = true;
  const p = pollWhileVisible(async () => { if (fail) throw new Error('down'); return true; }, { ms: 1000, jitter: 0, maxBackoff: 4 });
  await flush();
  assert.deepEqual(timers.fire(), [2000]); await flush();
  assert.deepEqual(timers.fire(), [4000]); await flush();
  assert.deepEqual(timers.fire(), [4000], 'capped'); await flush();
  fail = false;
  timers.fire(); await flush();
  assert.deepEqual([...timers.pending.values()].map((t) => t.ms), [1000], 'reset after success');
  p.stop();
});

test('resolving false counts as a failure', async () => {
  const timers = fakeTimers();
  const { pollWhileVisible } = load(undefined, timers);
  const p = pollWhileVisible(async () => false, { ms: 500, floorMs: 500, jitter: 0 });
  await flush();
  assert.deepEqual([...timers.pending.values()].map((t) => t.ms), [1000]);
  p.stop();
});

test('hidden: pause skips ticks with no timer, and runs once on return', async () => {
  const doc = fakeDocument();
  const timers = fakeTimers();
  const { pollWhileVisible } = load(doc, timers);
  let calls = 0;
  const p = pollWhileVisible(async () => { calls++; }, { ms: 1000, jitter: 0 });
  await flush();
  assert.equal(calls, 1);
  doc.set('hidden');
  assert.equal(timers.pending.size, 0, 'disarm immediately on hide');
  timers.advance(1_001);
  timers.fire(); await flush();
  assert.equal(calls, 1, 'no run while hidden');
  assert.equal(timers.pending.size, 0, 'and no timer chain while hidden');
  doc.set('visible'); await flush();
  assert.equal(calls, 2, 'the owed tick runs on return');
  assert.equal(timers.pending.size, 1);
  p.stop();
  assert.equal(doc.listeners.size, 0, 'stop removes the visibility listener');
});

test('hidden: a numeric cadence keeps polling slower while hidden', async () => {
  const doc = fakeDocument();
  const timers = fakeTimers();
  const { pollWhileVisible } = load(doc, timers);
  let calls = 0;
  const p = pollWhileVisible(async () => { calls++; }, { ms: 1000, hidden: 5000, jitter: 0 });
  await flush();
  doc.set('hidden');
  assert.deepEqual(timers.fire(), [1000]); await flush();
  assert.equal(calls, 2, 'still runs while hidden');
  assert.deepEqual([...timers.pending.values()].map((t) => t.ms), [5000], 'at the hidden cadence');
  doc.set('visible');
  assert.deepEqual([...timers.pending.values()].map((t) => t.ms), [1000], 're-armed at the visible cadence');
  p.stop();
});

test('stop aborts the in-flight run and never reschedules', async () => {
  const timers = fakeTimers();
  const { pollWhileVisible } = load(undefined, timers);
  let seen: AbortSignal | null = null;
  let release!: () => void;
  const p = pollWhileVisible((signal: AbortSignal) => { seen = signal; return new Promise<void>((r) => { release = r; }); }, { ms: 1000 });
  p.stop();
  assert.equal(seen!.aborted, true);
  release(); await flush();
  assert.equal(timers.pending.size, 0);
});

test('an owner signal stops the poller; immediate:false waits one cadence', async () => {
  const timers = fakeTimers();
  const { pollWhileVisible } = load(undefined, timers);
  const owner = new AbortController();
  let calls = 0;
  pollWhileVisible(async () => { calls++; }, { ms: 2000, jitter: 0, immediate: false, signal: owner.signal });
  assert.equal(calls, 0);
  assert.deepEqual([...timers.pending.values()].map((t) => t.ms), [2000]);
  owner.abort();
  assert.equal(timers.pending.size, 0);
});

test('jitter stays within ±fraction', async () => {
  const timers = fakeTimers();
  const { pollWhileVisible } = load(undefined, timers);
  for (let i = 0; i < 20; i++) {
    const p = pollWhileVisible(async () => {}, { ms: 10_000, jitter: 0.1 });
    await flush();
    const [ms] = [...timers.pending.values()].map((t) => t.ms);
    assert.ok(ms >= 9000 && ms <= 11_000, `delay ${ms}`);
    p.stop();
  }
});

test('mapLimit caps concurrency and keeps order', async () => {
  const { mapLimit } = load();
  let active = 0, peak = 0;
  const out = await mapLimit([1, 2, 3, 4, 5, 6], 2, async (n: number) => {
    active++; peak = Math.max(peak, active);
    await new Promise((r) => setTimeout(r, 1));
    active--;
    return n * 10;
  });
  assert.equal(peak, 2);
  assert.deepEqual([...out], [10, 20, 30, 40, 50, 60]);
});

test('short hides keep the original deadline and a duplicate wake never adds a timer', async () => {
  const doc = fakeDocument();
  const timers = fakeTimers();
  const { pollWhileVisible } = load(doc, timers);
  let calls = 0;
  const p = pollWhileVisible(() => { calls++; }, { ms: 1000, jitter: 0, immediate: false });
  timers.advance(200);
  doc.set('hidden');
  assert.equal(timers.pending.size, 0);
  timers.advance(300);
  doc.set('visible');
  doc.set('visible');
  assert.equal(calls, 0);
  assert.deepEqual(timers.fire(), [500]);
  await flush();
  assert.equal(calls, 1);
  p.stop();
});

test('a pending fetch can settle while hidden without arming a timeout or dropping a later invalidation', async () => {
  const doc = fakeDocument();
  const timers = fakeTimers();
  const { pollWhileVisible } = load(doc, timers);
  let calls = 0;
  let release!: () => void;
  const p = pollWhileVisible(() => {
    calls++;
    if (calls === 1) return new Promise<void>(done => { release = done; });
  }, { ms: 60_000 });
  doc.set('hidden');
  release();
  await flush();
  assert.equal(timers.pending.size, 0);
  p.now({ background: true });
  p.now({ background: true });
  assert.equal(timers.pending.size, 0);
  doc.set('visible');
  doc.set('visible');
  const wake = [...timers.pending.values()];
  assert.equal(wake.length, 1);
  assert.ok(wake[0].ms >= 50 && wake[0].ms <= 450);
  doc.set('hidden');
  assert.equal(timers.pending.size, 0);
  doc.set('visible');
  timers.fire();
  await flush();
  assert.equal(calls, 2);
  p.stop();
});

test('only identical focus reads join an in-flight request while updates can still queue a new read', async () => {
  const timers = fakeTimers();
  const { pollWhileVisible } = load(undefined, timers);
  const releases: (() => void)[] = [];
  let calls = 0;
  const p = pollWhileVisible(() => {
    calls++;
    return new Promise<void>(r => releases.push(r));
  }, { ms: 1000 });
  for (let i = 0; i < 10; i++) p.now({ ifIdle: true, background: true });
  releases.shift()!();
  await flush();
  assert.equal(calls, 1);
  p.now({ ifIdle: true, background: true });
  p.now({ background: true });
  p.now({ ifIdle: true, background: true });
  releases.shift()!();
  await flush();
  assert.equal(calls, 3);
  releases.shift()!();
  await flush();
  p.stop();
});

const provisional = { providers: ['shell'], tools: [], provider_models_provisional: true };
const settled = { ...provisional, provider_models_provisional: false };

function catalog(read: (n: number) => unknown, hash = '#/home') {
  const doc = fakeDocument();
  const timers = fakeTimers();
  let reads = 0;
  const api = { async get(path: string) {
    if (path === '/meta') return read(++reads);
    if (path === '/auth/me') return { user: { id: 'fixture' } };
    return { capabilities: {} };
  } };
  const { auth } = loadSource(new URL('../src/lib/stores/auth.svelte.ts', import.meta.url), {
    '../poll': load(doc, timers),
    '../api/client': {
      api, getToken: () => 'fixture', getImpersonationToken: () => null, setAltLoopbackBase() {},
    },
    '../storage': { lsRemove() {}, ssGet: () => null, ssRemove() {} },
  }, { document: doc, location: { hash }, setTimeout: timers.setTimeout, clearTimeout: timers.clearTimeout });
  return { auth, doc, timers, reads: () => reads };
}

test('provisional tools settle after boot even if a complete model catalog arrived first', async () => {
  const models = { example: [{ id: 'default' }] };
  const { auth, timers, reads } = catalog(n => ({
    providers: ['example'], provider_models: models,
    tools: n < 3 ? [] : [{ name: 'example', found: true }],
    provider_models_provisional: n < 3,
  }));
  await auth.boot();
  assert.equal(auth.phase, 'ready');
  assert.equal(reads(), 1);
  for (const delay of [3500, 7000]) {
    assert.deepEqual(timers.fire(), [delay]);
    await flush();
  }
  assert.equal(auth.meta.tools[0].found, true);
  assert.equal(timers.pending.size, 0);
});

test('catalog warm-up keeps the deadline across short hides and pays an overdue read once', async () => {
  const { auth, doc, timers, reads } = catalog(n => n === 3 ? settled : provisional);
  await auth.boot();
  assert.equal(reads(), 1);
  doc.set('hidden');
  assert.equal(timers.pending.size, 0);
  timers.advance(500);
  doc.set('visible');
  assert.deepEqual(timers.fire(), [3000]);
  await flush();
  assert.equal(reads(), 2);
  doc.set('hidden');
  timers.advance(60_000);
  assert.deepEqual(timers.fire(), []);
  assert.equal(reads(), 2);
  doc.set('visible');
  doc.set('visible');
  await flush();
  assert.equal(reads(), 3);
  assert.equal(doc.listeners.size, 0);
  assert.equal(timers.pending.size, 0);
});

test('hidden boot loads initial metadata but explicit refresh retires pending catalog warm-up', async () => {
  const { auth, doc, timers, reads } = catalog(() => provisional);
  doc.set('hidden');
  await auth.boot();
  assert.equal(reads(), 1);
  assert.equal(timers.pending.size, 0);
  timers.advance(60_000);
  await auth.refreshMeta();
  assert.equal(doc.listeners.size, 0);
  doc.set('visible');
  assert.equal(reads(), 2);
  assert.equal(timers.pending.size, 0);
});

test('following a settings change elsewhere keeps an unfinished catalog warm-up going', async () => {
  const { auth, timers, reads } = catalog(n => n < 3 ? provisional : settled);
  await auth.boot();
  assert.equal(await auth.followMeta(), true);
  assert.equal(reads(), 2);
  assert.deepEqual(timers.fire(), [3500]);
  await flush();
  assert.equal(auth.meta.provider_models_provisional, false);
  assert.equal(timers.pending.size, 0);
});

test('a late catalog warm-up cannot supersede an explicit refresh or restart the timer', async () => {
  const pending = deferred<typeof provisional>();
  const { auth, doc, timers, reads } = catalog(n => n === 1 ? provisional : n === 2 ? pending.promise : settled);
  await auth.boot();
  assert.deepEqual(timers.fire(), [3500]);
  assert.equal(reads(), 2);
  doc.set('hidden');
  await auth.refreshMeta();
  pending.resolve(provisional);
  await flush();
  doc.set('visible');
  assert.equal(auth.meta.provider_models_provisional, false);
  assert.equal(reads(), 3);
  assert.equal(timers.pending.size, 0);
  assert.equal(doc.listeners.size, 0);
});

test('a catalog reply during a hide leaves no timer and a providerless reply ends warm-up', async () => {
  const pending = deferred<typeof provisional>();
  const { auth, doc, timers, reads } = catalog(n => n === 1 ? provisional : n === 2 ? pending.promise : { ...provisional, providers: [] });
  await auth.boot();
  timers.fire();
  doc.set('hidden');
  pending.resolve(provisional);
  await flush();
  assert.equal(timers.pending.size, 0);
  timers.advance(7_000);
  doc.set('visible');
  await flush();
  assert.equal(reads(), 3);
  assert.equal(timers.pending.size, 0);
  assert.equal(doc.listeners.size, 0);
});

test('catalog warm-up remains capped, missing tools get one retry and tray gets none', async () => {
  for (const [meta, hash, delays] of [
    [provisional, '#/home', [3500, 7000, 14000, 28000, ...Array(6).fill(30000)]],
    [{ ...settled, providers: ['example'] }, '#/home', [3500]],
    [provisional, '#/tray', []],
    [settled, '#/home', []],
  ] as const) {
    const { auth, timers, reads, doc } = catalog(() => meta, hash);
    await auth.boot();
    for (const delay of delays) {
      assert.deepEqual(timers.fire(), [delay]);
      await flush();
    }
    assert.equal(reads(), delays.length + 1);
    assert.equal(timers.pending.size, 0);
    assert.equal(doc.listeners.size, 0);
  }
});
