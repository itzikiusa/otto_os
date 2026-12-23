// syncResource (src/lib/resourceSync.ts): a list follows `resource_changed`
// cues from other clients — one coalesced refetch per burst, its workspace
// only, nothing while hidden (one read when shown), a refetch after a
// reconnect / lag resync, and a deleted open object closes. Plus the guard:
// every kind the daemon emits (`LIVE_RESOURCE_KINDS`) has a subscriber in ui/src.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { loadSource } from './sourceHarness.ts';

function fakeClock() {
  let seq = 0;
  let now = 1_000_000;
  const pending = new Map<number, { fn: () => void; at: number }>();
  return {
    setTimeout: (fn: () => void, ms: number) => {
      pending.set(++seq, { fn, at: now + ms });
      return seq;
    },
    clearTimeout: (id: number) => void pending.delete(id),
    advance(ms: number) {
      const target = now + ms;
      for (;;) {
        const due = [...pending.entries()].filter(([, t]) => t.at <= target).sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        pending.delete(due[0]);
        now = due[1].at;
        due[1].fn();
      }
      now = target;
    },
    Date: class {
      static now() {
        return now;
      }
    },
  };
}

function fakeDocument() {
  const listeners = new Set<() => void>();
  const doc = {
    visibilityState: 'visible' as 'visible' | 'hidden',
    addEventListener: (_: string, fn: () => void) => void listeners.add(fn),
    removeEventListener: (_: string, fn: () => void) => void listeners.delete(fn),
    set(state: 'visible' | 'hidden') {
      doc.visibilityState = state;
      for (const fn of listeners) fn();
    },
  };
  return doc;
}

const flush = () => new Promise((r) => setImmediate(r));

function setup(opts: Record<string, unknown> = {}, random = () => 0) {
  const clock = fakeClock();
  const document = fakeDocument();
  const globals = { setTimeout: clock.setTimeout, clearTimeout: clock.clearTimeout, Date: clock.Date, document, Math: Object.assign(Object.create(Math), { random }) };
  const lanes: string[] = [];
  const poll = loadSource(new URL('../src/lib/poll.ts', import.meta.url), { './api/lane': { inLane: (_: string, fn: () => unknown) => fn(), tagSignal() {} } }, globals);
  const live = loadSource(new URL('../src/lib/live.ts', import.meta.url), { './poll': poll }, globals);
  const mod = loadSource(new URL('../src/lib/resourceSync.ts', import.meta.url), {
    './live': live,
    './api/origin': { CLIENT_ORIGIN: 'me' },
    './api/lane': { inLane: (lane: string, fn: () => unknown) => { lanes.push(lane); return fn(); } },
  }, globals);
  const source = new live.LiveRegistry();
  source.setConnected(true);
  let fetches = 0;
  let ws = 'w1';
  const sync = mod.syncResource({
    kinds: ['jenkins_controller'],
    workspaceId: () => ws,
    refetch: () => { fetches++; },
    source,
    ...opts,
  });
  const cue = (extra: Record<string, unknown> = {}) =>
    source.dispatch({ type: 'resource_changed', kind: 'jenkins_controller', op: 'updated', ...extra });
  return { clock, document, source, sync, cue, mod, lanes, fetches: () => fetches, setWs: (id: string) => { ws = id; } };
}

test('created, updated and deleted cues refetch once per burst', () => {
  const t = setup();
  t.cue({ op: 'created' });
  t.cue({ op: 'updated' });
  t.cue({ op: 'deleted' });
  assert.equal(t.fetches(), 0, 'debounced');
  t.clock.advance(250);
  assert.equal(t.fetches(), 1, 'one read for the burst');
  t.cue();
  t.clock.advance(250);
  assert.equal(t.fetches(), 2);
});

test('a continuous stream still reads within maxWait', () => {
  const t = setup();
  for (let i = 0; i < 20; i++) {
    t.cue();
    t.clock.advance(200);
  }
  assert.ok(t.fetches() >= 1 && t.fetches() <= 3, `bounded reads: ${t.fetches()}`);
});

test('another kind or another workspace is ignored; a workspace-less cue is not', () => {
  const t = setup();
  t.source.dispatch({ type: 'resource_changed', kind: 'git_account', op: 'updated' });
  t.cue({ workspace_id: 'w2', id: 'x' });
  t.clock.advance(500);
  assert.equal(t.fetches(), 0);
  t.cue({ workspace_id: 'w1', id: 'x' });
  t.clock.advance(250);
  assert.equal(t.fetches(), 1);
  t.cue();
  t.clock.advance(250);
  assert.equal(t.fetches(), 2, 'no workspace_id = applies to every list of the kind');
});

test("ignoreOwn skips this window's own echo; others still refetch", () => {
  const own = setup({ ignoreOwn: true });
  own.cue({ origin: 'me' });
  own.clock.advance(500);
  assert.equal(own.fetches(), 0);
  own.cue({ origin: 'someone-else' });
  own.clock.advance(250);
  assert.equal(own.fetches(), 1);
  const plain = setup();
  plain.cue({ origin: 'me' });
  plain.clock.advance(250);
  assert.equal(plain.fetches(), 1, 'without ignoreOwn the own echo refetches');
});

test('onCue tells which cues a refetch is for; null when some may have been missed', () => {
  const seen: (string | null)[] = [];
  const t = setup({ ignoreOwn: true, onCue: (c: { id?: string } | null) => seen.push(c && (c.id ?? 'no id')) });
  t.cue({ id: 'a' });
  t.cue({ id: 'other-workspace', workspace_id: 'w2' });
  t.cue({ id: 'own', origin: 'me' });
  t.cue();
  t.source.resync();
  assert.deepEqual(seen, ['a', 'no id', null]);
  t.document.set('hidden');
  t.cue({ id: 'b' });
  t.clock.advance(5 * 60_000);
  t.document.set('visible');
  assert.deepEqual(seen.slice(3), ['b', null]);
});

test('every read is background work: it takes no slot from what the person clicks', () => {
  const t = setup();
  t.cue();
  t.clock.advance(250);
  t.source.resync();
  t.clock.advance(250);
  assert.equal(t.fetches(), 2);
  assert.deepEqual(t.lanes, ['bg', 'bg']);
});

test('after a reconnect the lists read at different moments, each once', () => {
  const t = setup({}, () => 0.5);
  t.source.resync();
  t.source.resync();
  t.clock.advance(900);
  assert.equal(t.fetches(), 0, 'its share of the 1.5 s has not passed');
  t.clock.advance(100);
  assert.equal(t.fetches(), 1);
  t.clock.advance(5_000);
  assert.equal(t.fetches(), 1);
  // A cue meanwhile reads as fast as ever, and that read covers the gap too.
  t.source.resync();
  t.cue();
  t.clock.advance(250);
  assert.equal(t.fetches(), 2);
  t.clock.advance(5_000);
  assert.equal(t.fetches(), 2);
  t.source.resync();
  t.sync.stop();
  t.clock.advance(5_000);
  assert.equal(t.fetches(), 2);
});

test('a reconnect / lag resync refetches', () => {
  const t = setup();
  t.source.resync();
  t.clock.advance(250);
  assert.equal(t.fetches(), 1);
});

test('hidden: nothing is fetched, one read when shown', () => {
  const t = setup();
  t.document.set('hidden');
  t.cue();
  t.cue();
  t.source.resync();
  t.clock.advance(5_000);
  assert.equal(t.fetches(), 0);
  t.document.set('visible');
  t.clock.advance(250);
  assert.equal(t.fetches(), 1);
});

test('shown after a long hide re-reads even without a cue', () => {
  const t = setup();
  t.document.set('hidden');
  t.clock.advance(t.mod.LONG_HIDDEN_MS);
  t.document.set('visible');
  t.clock.advance(250);
  assert.equal(t.fetches(), 1);
  t.document.set('hidden');
  t.clock.advance(1_000);
  t.document.set('visible');
  t.clock.advance(250);
  assert.equal(t.fetches(), 1, 'a short hide costs nothing');
});

test('an inactive kept-alive page reads once on resume', () => {
  let active = false;
  const t = setup({ active: () => active });
  t.cue();
  t.clock.advance(500);
  assert.equal(t.fetches(), 0);
  active = true;
  t.sync.resume();
  t.clock.advance(250);
  assert.equal(t.fetches(), 1);
  t.sync.resume();
  t.clock.advance(250);
  assert.equal(t.fetches(), 1, 'resume without a missed cue is free');
});

test('a deleted open object closes: by id, or when the refetched list lacks it', async () => {
  const closed: string[] = [];
  let list = ['c1', 'c2'];
  let open: string | null = 'c1';
  const t = setup({
    openId: () => open,
    has: (id: string) => list.includes(id),
    onOpenDeleted: (id: string) => { closed.push(id); open = null; },
  });
  t.cue({ op: 'deleted', id: 'c1', workspace_id: 'w1' });
  assert.deepEqual(closed, ['c1'], 'immediately, from the id');
  // An id-less (workspace-less) delete: noticed after the refetch.
  open = 'c2';
  list = ['c1'];
  t.cue({ op: 'deleted' });
  t.clock.advance(250);
  await flush();
  assert.deepEqual(closed, ['c1', 'c2']);
  // The writer's own window already moved on: no notice for its own delete.
  open = 'c1';
  t.cue({ op: 'deleted', id: 'c1', workspace_id: 'w1', origin: 'me' });
  list = ['c1'];
  assert.deepEqual(closed, ['c1', 'c2']);
});

test('stop() unsubscribes and cancels a pending read', () => {
  const t = setup();
  t.cue();
  t.sync.stop();
  t.clock.advance(500);
  t.cue();
  t.source.resync();
  t.clock.advance(500);
  assert.equal(t.fetches(), 0);
});

// ---- guard: every kind has a subscriber ------------------------------------

const SRC = new URL('../src/', import.meta.url);

function sources(dir: URL, out: string[] = []): string[] {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const u = new URL(e.name + (e.isDirectory() ? '/' : ''), dir);
    if (e.isDirectory()) sources(u, out);
    else if (/\.(ts|svelte)$/.test(e.name)) out.push(readFileSync(u, 'utf8'));
  }
  return out;
}

test('every LIVE_RESOURCE_KINDS kind is passed to syncResource / useResourceSync / cueMatches somewhere in ui/src', () => {
  const types = readFileSync(new URL('lib/api/types/events.ts', SRC), 'utf8');
  const block = /export const LIVE_RESOURCE_KINDS = \[([\s\S]*?)\] as const/.exec(types);
  assert.ok(block, 'LIVE_RESOURCE_KINDS in lib/api/types/events.ts');
  const kinds = [...block[1].matchAll(/'([a-z_]+)'/g)].map((m) => m[1]);
  assert.ok(kinds.length >= 20, `parsed ${kinds.length} kinds`);
  const subscribed = new Set<string>();
  for (const src of sources(SRC)) {
    for (const call of src.matchAll(/(?:syncResource|useResourceSync)\(\{[\s\S]*?kinds:\s*\[([^\]]*)\]/g)) {
      for (const k of call[1].matchAll(/'([a-z_]+)'/g)) subscribed.add(k[1]);
    }
    // A `liveQuery` that listens to other events too picks its cues itself.
    for (const call of src.matchAll(/cueMatches\(ev, \[([^\]]*)\]/g)) {
      for (const k of call[1].matchAll(/'([a-z_]+)'/g)) subscribed.add(k[1]);
    }
  }
  const orphans = kinds.filter((k) => !subscribed.has(k));
  assert.deepEqual(orphans, [], 'the daemon emits these kinds but no list follows them — wire a syncResource (lib/resourceSync.ts)');
});
