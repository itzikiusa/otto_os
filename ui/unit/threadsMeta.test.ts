// Pins / History / "seen" on the thread itself (threadMeta.svelte.ts): a write
// shows at once and rolls back with the error toast when the daemon refuses,
// the old local lists move onto the threads once, and "Done" across devices
// is "the last turn ended after thread_seen_at" (threadInbox.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import { loadSource } from './sourceHarness.ts';

const hook =
  'export async function resolve(s, c, n) {' +
  "  if (/^\\.{1,2}\\//.test(s) && !/\\.[a-z]+$/i.test(s)) { try { return await n(s + '.ts', c); } catch {} }" +
  '  return n(s, c);' +
  '}';
register('data:text/javascript,' + encodeURIComponent(hook));
const inbox = await import('../src/modules/threads/threadInbox.ts');

function createFakeTimers() {
  let now = 0;
  let nextId = 1;
  const pending = new Map<number, { at: number; fn: () => void }>();
  const setTimer = (fn: () => void, ms = 0): number => {
    const id = nextId++;
    pending.set(id, { at: now + Math.max(0, ms), fn });
    return id;
  };
  const clearTimer = (id?: number): void => {
    if (id !== undefined) pending.delete(id);
  };
  /** Advance past threadMeta's SEEN_COALESCE_MS (1500 ms) and flush async writes. */
  const settle = async (ms = 1600): Promise<void> => {
    now += ms;
    for (;;) {
      let earliest: [number, { at: number; fn: () => void }] | null = null;
      for (const entry of pending.entries()) {
        if (entry[1].at <= now && (!earliest || entry[1].at < earliest[1].at)) earliest = entry;
      }
      if (!earliest) break;
      pending.delete(earliest[0]);
      earliest[1].fn();
      await Promise.resolve();
    }
    await new Promise<void>((r) => setImmediate(r));
  };
  return { setTimer, clearTimer, settle };
}

function load(patch: (path: string, body: unknown) => Promise<unknown>, rows: Record<string, Record<string, unknown>> = {}) {
  const toasts: string[] = [];
  const patched: [string, unknown][] = [];
  const store = {
    byId: rows,
    get: (id: string) => rows[id] ?? null,
    patchMeta: (id: string, meta: Record<string, unknown> | null) => { if (rows[id]) rows[id] = { ...rows[id], meta }; },
    removed: () => false,
    loadAll: async () => {},
  };
  const wsMock = { getSession: () => null, otherWsSessions: [], archivedSessions: [], updateSessionMeta: async () => {}, sessionsLoading: false, listSettled: true, refreshOtherSessions: async () => {} };
  const ls = new Map<string, string>();
  const doc = { hidden: false };
  const timers = createFakeTimers();
  const { threadMeta } = loadSource(new URL('../src/modules/threads/threadMeta.svelte.ts', import.meta.url), {
    '../../lib/api/client': { api: { patch: (p: string, b: unknown) => { patched.push([p, b]); return patch(p, b); } } },
    '../../lib/stores/auth.svelte': { auth: { me: { id: 'me' } } },
    '../../lib/stores/workspace.svelte': { ws: wsMock },
    '../../lib/live': { onLive: () => () => {} },
    '../../lib/toastError': { toastError: (t: string) => void toasts.push(t) },
    './runtime/runtimeThreads.svelte': { runtimeThreads: store },
    './threadInbox': inbox,
  }, {
    localStorage: { getItem: (k: string) => ls.get(k) ?? null, setItem: (k: string, v: string) => void ls.set(k, v) },
    document: doc,
    setTimeout: timers.setTimer,
    clearTimeout: timers.clearTimer,
  }) as { threadMeta: { write: (id: string, p: unknown) => Promise<boolean>; pinned: (id: string) => boolean; history: (id: string) => boolean; unread: (id: string, live: boolean) => boolean; migrate: (p: string[], h: string[]) => Promise<{ pins: string[]; history: string[] } | null>; markSeen: (id: string) => void } };
  return { threadMeta, toasts, patched, rows, ls, wsMock, doc, settle: timers.settle };
}
const row = (meta: Record<string, unknown> = {}) => ({ id: 'a', status: 'idle', created_by: 'me', last_turn_status: 'completed', last_active_at: '2026-11-23T10:00:00Z', meta });

test('a pin shows at once; a refused write rolls back with the shared error toast', async () => {
  let fail: (e: Error) => void = () => {};
  const t = load(() => new Promise((_, no) => (fail = no)), { a: row() });
  const done = t.threadMeta.write('a', { thread_pinned: true });
  assert.equal(t.threadMeta.pinned('a'), true);
  fail(new Error('403 forbidden'));
  assert.equal(await done, false);
  assert.equal(t.threadMeta.pinned('a'), false);
  assert.deepEqual(t.toasts, ['Couldn’t save that change']);
  assert.equal(JSON.stringify(t.patched), JSON.stringify([['/runtime-sessions/a', { meta: { thread_pinned: true } }]]));
});

test('a write that lands keeps the daemon’s meta on the row', async () => {
  const t = load(async () => ({ meta: { thread_history: true } }), { a: row() });
  assert.equal(await t.threadMeta.write('a', { thread_history: true }), true);
  assert.equal(t.threadMeta.history('a'), true);
  assert.equal(JSON.stringify(t.rows.a.meta), JSON.stringify({ thread_history: true }));
});

test('the local lists move onto threads that still exist, once', async () => {
  const t = load(async (_p, b) => ({ meta: (b as { meta: unknown }).meta }), { a: row(), b: { ...row(), id: 'b' } });
  assert.equal(JSON.stringify(await t.threadMeta.migrate(['a', 'gone'], ['b', 'a'])), JSON.stringify({ pins: [], history: [] }));
  assert.equal(JSON.stringify(t.patched.sort()), JSON.stringify([
    ['/runtime-sessions/a', { meta: { thread_pinned: true, thread_history: true } }],
    ['/runtime-sessions/b', { meta: { thread_history: true } }],
  ]));
  assert.equal(JSON.stringify(await t.threadMeta.migrate(['a'], [])), JSON.stringify({ pins: [], history: [] }));
  assert.equal(t.patched.length, 2);
});

test('Done = the last turn ended after thread_seen_at; seeing it writes once', async () => {
  assert.equal(inbox.unseen('2026-11-23T10:05:00Z', '2026-11-23T10:00:00Z'), true);
  assert.equal(inbox.unseen('2026-11-23T10:05:00Z', '2026-11-23T10:06:00Z'), false);
  assert.equal(inbox.unseen('2026-11-23T10:05:00Z', undefined), false);
  assert.equal(inbox.unseen(null, '2026-11-23T10:00:00Z'), false);
  const t = load(async (_p, b) => ({ meta: { last_turn_ended_at: '2026-11-23T10:05:00Z', ...(b as { meta: object }).meta } }), {
    a: row({ last_turn_ended_at: '2026-11-23T10:05:00Z', thread_seen_at: '2026-11-23T10:00:00Z' }),
  });
  t.doc.hidden = false;
  assert.equal(t.threadMeta.unread('a', false), true);
  // A burst (focus + turn end + window back) is one trailing write.
  t.threadMeta.markSeen('a');
  t.threadMeta.markSeen('a');
  t.threadMeta.markSeen('a');
  assert.equal(t.patched.length, 0);
  await t.settle();
  assert.equal(t.threadMeta.unread('a', true), false); // seen elsewhere beats this window's flag
  assert.equal(t.patched.length, 1);
  t.threadMeta.markSeen('a'); // nothing new: no second write
  await t.settle();
  assert.equal(t.patched.length, 1);
  // Never marked seen anywhere: this window's own flag decides.
  const fresh = load(async () => ({}), { b: { ...row(), id: 'b' } });
  assert.equal(fresh.threadMeta.unread('b', true), true);
  assert.equal(fresh.threadMeta.unread('b', false), false);
  assert.deepEqual(inbox.migrationPatches(['x'], ['x', 'y'], (id) => id !== 'y'), [['x', { thread_pinned: true, thread_history: true }]]);
});

test('a pending approval keeps its revision when an earlier seen timer fires', async () => {
  const t = load(async (_, data) => ({ meta: (data as { meta: unknown }).meta }), { a: row() });
  t.threadMeta.markSeen('a');
  t.rows.a.status = 'awaiting_permission';
  await t.settle();
  assert.equal(t.patched.length, 0);
  t.rows.a.status = 'idle';
  t.threadMeta.markSeen('a');
  await t.settle();
  assert.equal(t.patched.length, 1);
  assert.ok((t.patched[0][1] as { meta: { thread_seen_at: string } }).meta.thread_seen_at);
});

test('a seen mark that fails is tried once per ended turn, not in a loop', async () => {
  const t = load(async () => { throw new Error('daemon down'); }, {
    a: row({ last_turn_ended_at: '2026-11-23T10:05:00Z', thread_seen_at: '2026-11-23T10:00:00Z' }),
  });
  t.doc.hidden = false;
  t.threadMeta.markSeen('a');
  await t.settle();
  t.threadMeta.markSeen('a');
  await t.settle();
  t.threadMeta.markSeen('a');
  await t.settle();
  assert.equal(t.patched.length, 1);
  assert.deepEqual(t.toasts, []);
  // A newer turn end is a new attempt.
  (t.rows.a.meta as Record<string, unknown>).last_turn_ended_at = '2026-11-23T10:09:00Z';
  t.threadMeta.markSeen('a');
  await t.settle();
  assert.equal(t.patched.length, 2);
});

test('the migration waits for the session lists and keeps what failed to write', async () => {
  const t = load(async (p) => { if (p.endsWith('/b')) throw new Error('refused'); return { meta: {} }; }, { a: row(), b: { ...row(), id: 'b' } });
  // Still loading: not now (a terminal thread could look gone), nothing written.
  t.wsMock.sessionsLoading = true;
  assert.equal(await t.threadMeta.migrate(['a', 'b'], ['b']), null);
  assert.equal(t.patched.length, 0);
  t.wsMock.sessionsLoading = false;
  const left = await t.threadMeta.migrate(['a', 'b'], ['b']);
  assert.equal(JSON.stringify(left), JSON.stringify({ pins: ['b'], history: ['b'] }));
  // Not marked done: the next load tries b again.
  assert.equal(t.ls.get('otto_threads_meta_migrated'), undefined);
});
