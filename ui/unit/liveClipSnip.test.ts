// The copy ring is one list for every Otto window, and a snip open in two
// windows follows the other one's save.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

/** One browser: a stored ring, a channel and localStorage, shared by windows. */
let pending = 0;
const later = (fn: () => void): void => { pending++; setTimeout(() => { pending--; fn(); }, 0); };
function browser() {
  const disk = new Map<string, unknown>(), local = new Map<string, string>();
  const channels: { onmessage: (() => void) | null; self: unknown }[] = [];
  const storageListeners: { win: object; fn: (e: unknown) => void }[] = [];
  const db = {
    objectStoreNames: { contains: () => true },
    transaction: () => {
      const tx: any = { oncomplete: null };
      let open = 0;
      const end = () => later(() => { if (open === 0) tx.oncomplete?.(); });
      tx.objectStore = () => ({
        get: (k: string) => { const req: any = {}; open++; later(() => { req.result = structuredClone(disk.get(k)); req.onsuccess?.(); open--; end(); }); return req; },
        put: (v: unknown, k: string) => { disk.set(k, structuredClone(v)); },
      });
      return tx;
    },
  };
  const windowOf = () => {
    const win = {};
    const timers: (() => void)[] = [];
    const { clipHistory } = loadSource(new URL('../src/lib/stores/clipHistory.svelte.ts', import.meta.url), {}, {
      indexedDB: { open: () => { const req: any = { result: db }; later(() => req.onsuccess()); return req; } },
      BroadcastChannel: class {
        onmessage: (() => void) | null = null;
        constructor() { channels.push(this as any); }
        postMessage() { for (const c of channels) if (c !== (this as any)) later(() => c.onmessage?.()); }
      },
      window: { addEventListener: (_t: string, fn: (e: unknown) => void) => storageListeners.push({ win, fn }) },
      localStorage: {
        getItem: (k: string) => local.get(k) ?? null,
        setItem: (k: string, v: string) => { local.set(k, v); for (const l of storageListeners) if (l.win !== win) l.fn({ key: k, newValue: v }); },
      },
      setTimeout: (fn: () => void) => timers.push(fn), clearTimeout: () => { timers.length = 0; },
    });
    return { clip: clipHistory, flush: async () => { for (const fn of timers.splice(0)) fn(); await wait(); } };
  };
  return { windowOf, disk };
}
/** Until the fake disk and channel have nothing left to deliver, however busy the machine is. */
const wait = async (): Promise<void> => { for (let quiet = 0; quiet < 3; quiet = pending ? 0 : quiet + 1) await new Promise((r) => setTimeout(r, 0)); };
const texts = (clip: any) => Array.from(clip.entries, (e: any) => e.text);

test('a copy in one window appears in the other, and the last window to copy erases nothing', async () => {
  const b = browser(), one = b.windowOf(), two = b.windowOf();
  await one.clip.load(); await two.clip.load();
  one.clip.record('from one', 'Results');
  await one.flush();
  assert.deepEqual(texts(two.clip), ['from one']);
  two.clip.record('from two', 'Editor');
  one.clip.record('one again', 'Results');
  await two.flush();
  assert.deepEqual(texts(one.clip), ['one again', 'from two', 'from one'], 'a copy not written yet stays on top');
  await one.flush();
  assert.deepEqual(texts(two.clip), ['one again', 'from two', 'from one']);
  const fresh = b.windowOf();
  await fresh.clip.load();
  assert.deepEqual(texts(fresh.clip), ['one again', 'from two', 'from one'], 'after a reload nothing is gone');
});

test('a copy made while the ring is being written is written next', async () => {
  const b = browser(), one = b.windowOf();
  await one.clip.load();
  one.clip.record('first', 'Results');
  const writing = one.flush();
  one.clip.record('second', 'Results');
  await writing;
  await one.flush();
  assert.deepEqual((b.disk.get('entries') as any[]).map((e) => e.text), ['second', 'first']);
});

test('without a store the copies still show, and none waits in memory for a write', async () => {
  const timers: (() => void)[] = [];
  const { clipHistory } = loadSource(new URL('../src/lib/stores/clipHistory.svelte.ts', import.meta.url), {}, {
    localStorage: { getItem: () => null, setItem() {} }, setTimeout: (fn: () => void) => timers.push(fn), clearTimeout() {},
  });
  clipHistory.record('kept here', 'Results');
  for (const fn of timers) fn();
  await wait();
  assert.deepEqual(texts(clipHistory), ['kept here']);
  assert.equal(clipHistory.pending.length, 0);
});

test('turned off in one window it is off and empty in every one, unwritten copies included', async () => {
  const b = browser(), one = b.windowOf(), two = b.windowOf();
  await one.clip.load(); await two.clip.load();
  two.clip.record('secret', 'Results');
  one.clip.setEnabled(false);
  await one.flush(); await two.flush();
  assert.equal(two.clip.enabled, false);
  assert.deepEqual([texts(one.clip), texts(two.clip), b.disk.get('entries')], [[], [], []]);
});

class ApiError extends Error {
  status: number;
  constructor(status: number) { super(String(status)); this.status = status; }
}

function snip(state: { untouched: boolean }) {
  const shown: string[] = [], revoked: string[] = [];
  let saved: () => Promise<Blob> = async () => new Blob(['one']), gone = 0, asked = 0;
  const { SnipFollow } = loadSource(new URL('../src/modules/snip/snipFollow.svelte.ts', import.meta.url), {
    '../../lib/api/client': { ApiError }, '../../lib/toastError': { toastError: assert.fail },
    '../../lib/confirm.svelte': { confirmer: { ask: async () => { asked++; return true; } } },
    '../../lib/snip': {
      snipApi: { saved: () => saved() },
      sameImage: async (a: Blob | null, b: Blob) => !!a && (await a.text()) === (await b.text()),
    },
  }, {
    URL: { createObjectURL: () => 'blob:new', revokeObjectURL: (u: string) => revoked.push(u) },
    Image: class { src = ''; async decode() {} },
  });
  const f = new SnipFollow({
    id: 's', showing: () => true, untouched: () => state.untouched, settled: async () => {},
    show: (_i: unknown, url: string) => { shown.push(url); state.untouched = true; }, gone: () => { gone++; },
  });
  f.is(new Blob(['one']));
  return { f, shown, revoked, set: (fn: typeof saved) => { saved = fn; }, gone: () => gone, asked: () => asked };
}

test('an open snip without annotations shows what another window drew; another snip\'s save changes nothing', async () => {
  const h = snip({ untouched: true });
  await h.f.follow();
  assert.deepEqual(h.shown, []);
  h.set(async () => new Blob(['two']));
  await h.f.follow();
  assert.deepEqual(h.shown, ['blob:new']);
  assert.equal(h.f.elsewhere, null);
});

test('annotations made here stay, with a notice; the saved version comes on request', async () => {
  const h = snip({ untouched: false });
  h.set(async () => new Blob(['two']));
  await h.f.follow();
  assert.deepEqual([h.shown.length, h.f.elsewhere], [0, 'changed']);
  await h.f.take();
  assert.deepEqual([h.asked(), h.shown.length, h.f.elsewhere], [1, 1, null]);
});

test('an annotation begun while the new image loads is kept', async () => {
  const state = { untouched: true }, h = snip(state), slow = deferred<Blob>();
  h.set(() => slow.promise);
  const pending = h.f.follow();
  state.untouched = false;
  slow.resolve(new Blob(['two']));
  await pending;
  assert.deepEqual([h.shown.length, h.f.elsewhere], [0, 'changed']);
});

test('deleted elsewhere: the calm end state, or a notice over unsaved annotations; an outage says nothing', async () => {
  const clean = snip({ untouched: true });
  clean.set(async () => { throw new ApiError(404); });
  await clean.f.follow();
  assert.deepEqual([clean.gone(), clean.f.elsewhere], [1, null]);
  const edited = snip({ untouched: false });
  edited.set(async () => { throw new ApiError(404); });
  await edited.f.follow();
  assert.deepEqual([edited.gone(), edited.f.elsewhere], [0, 'gone']);
  const offline = snip({ untouched: true });
  offline.set(async () => { throw new ApiError(503); });
  await offline.f.follow();
  assert.deepEqual([offline.gone(), offline.f.elsewhere], [0, null]);
});

test('a snip deleted elsewhere is gone, though the browser still keeps its original', async () => {
  class ApiError extends Error { status: number; constructor(status: number) { super('x'); this.status = status; } }
  const asked: string[] = [];
  const { snipApi } = loadSource(new URL('../src/lib/snip.ts', import.meta.url), {
    './api/client': { ApiError, authedBlob: async (path: string, cache?: string) => {
      asked.push(path);
      if (path.endsWith('/annotated') || cache === 'no-cache') throw new ApiError(404);
      return new Blob(['kept by the browser']);
    } },
    './router.svelte': {}, './toast.svelte': {}, './stores/ui.svelte': {},
  });
  await assert.rejects(() => snipApi.saved('s1'), (e: any) => e.status === 404);
  assert.deepEqual(asked, ['/snips/s1/annotated', '/snips/s1/image']);
});
