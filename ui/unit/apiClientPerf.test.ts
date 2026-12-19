// Transport & nav-prefetch performance invariants:
// - In-flight GET coalescing with ref-counted AbortController + isolated clones
// - Memoized baseUrl/getToken with setter + cross-tab storage invalidation
// - Pre-aborted withDeadline short-circuit, direct resp.json(), in-place traceparent
// - 20 ms hover-intent + immediate pointerdown nav prefetch & lazy whenIdle listeners
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

type FetchFn = (url: string, init?: RequestInit) => Promise<Response>;

function loadClient(fetchImpl: FetchFn, extra: Record<string, unknown> = {}) {
  return loadSource(
    new URL('../src/lib/api/client.ts', import.meta.url),
    {
      '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
      './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
    },
    {
      location: { port: '7700', origin: 'http://localhost:7700' },
      fetch: fetchImpl,
      ...extra,
    },
  );
}

test('concurrent identical GETs coalesce into one fetch with isolated parsed objects', async () => {
  let fetches = 0;
  const gate = deferred<Response>();
  const { api } = loadClient(() => {
    fetches += 1;
    return gate.promise;
  });

  const p1 = api.get('/items');
  const p2 = api.get('/items');
  assert.equal(fetches, 1, 'second concurrent GET shares the in-flight fetch');

  gate.resolve(new Response(JSON.stringify({ list: [1, 2], nested: { ok: true } }), {
    status: 200,
    headers: { 'content-type': 'application/json' },
  }));

  const [r1, r2] = await Promise.all([p1, p2]);
  assert.deepEqual(JSON.parse(JSON.stringify(r1)), { list: [1, 2], nested: { ok: true } });
  assert.deepEqual(JSON.parse(JSON.stringify(r2)), { list: [1, 2], nested: { ok: true } });
  r1.list.push(99);
  r1.nested.ok = false;
  assert.deepEqual(JSON.parse(JSON.stringify(r2)), { list: [1, 2], nested: { ok: true } }, 'mutating one caller copy never leaks to another');
});

test('a deduped schema response shares headers with all live subscribers, including late joiners', async () => {
  const gate = deferred<Response>();
  let fetches = 0;
  const { api } = loadClient(() => { fetches++; return gate.promise; });
  const path = '/connections/mongo/db/schema';
  const versions: (string | null)[] = [];
  const opts = { onHeaders: (headers: Headers) => versions.push(headers.get('X-Otto-Server-Version')) };
  const plain = api.get(path);
  const first = api.get(path, undefined, opts);
  const cancel = new AbortController();
  const stopped = api.get(path, cancel.signal, opts);
  const last = api.get(path, undefined, opts);
  cancel.abort();
  await assert.rejects(stopped, { name: 'AbortError' });
  gate.resolve(new Response('[]', { headers: { 'x-otto-server-version': '7.0.15' } }));
  await Promise.all([plain, first, last]);
  assert.equal(fetches, 1);
  assert.deepEqual(versions, ['7.0.15', '7.0.15']);
});

test('unshared schema reads return missing headers and ignore failed responses', async () => {
  let reads = 0;
  const { api } = loadClient(async () => ++reads === 1
    ? new Response('[]') : new Response('unavailable', { status: 503, headers: { 'x-otto-server-version': 'old' } }));
  const versions: (string | null)[] = [];
  const opts = { noDedupe: true, onHeaders: (headers: Headers) => versions.push(headers.get('X-Otto-Server-Version')) };
  await api.get('/schema', undefined, opts);
  await assert.rejects(api.get('/schema', undefined, opts));
  assert.deepEqual(versions, [null]);
});

test('ref-counted AbortController keeps fetch alive when only one of two callers aborts', async () => {
  const signals: (AbortSignal | undefined)[] = [];
  const gate = deferred<Response>();
  const { api, isAbortError } = loadClient((_url, init) => {
    signals.push(init?.signal ?? undefined);
    return gate.promise;
  });

  const a = new AbortController();
  const b = new AbortController();
  const pA = api.get('/shared', a.signal);
  const pB = api.get('/shared', b.signal);
  assert.equal(signals.length, 1);

  a.abort();
  await assert.rejects(pA, (e: unknown) => isAbortError(e));
  assert.equal(signals[0]?.aborted, false, 'underlying fetch continues while caller B is active');

  gate.resolve(new Response(JSON.stringify({ ok: 1 }), {
    status: 200,
    headers: { 'content-type': 'application/json' },
  }));
  assert.deepEqual(JSON.parse(JSON.stringify(await pB)), { ok: 1 });
});

test('ref-counted AbortController aborts underlying fetch only once ALL callers abort', async () => {
  const signals: (AbortSignal | undefined)[] = [];
  const { api, isAbortError } = loadClient((_url, init) => {
    signals.push(init?.signal ?? undefined);
    return new Promise<Response>((resolve, reject) => {
      init?.signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
      if (signals.length === 2) resolve(new Response('{"fresh":true}', { status: 200, headers: { 'content-type': 'application/json' } }));
    });
  });

  const a = new AbortController();
  const b = new AbortController();
  const pA = api.get('/cancel-all', a.signal);
  const pB = api.get('/cancel-all', b.signal);
  assert.equal(signals.length, 1);

  a.abort();
  await assert.rejects(pA, (e: unknown) => isAbortError(e));
  assert.equal(signals[0]?.aborted, false);

  b.abort();
  await assert.rejects(pB, (e: unknown) => isAbortError(e));
  assert.equal(signals[0]?.aborted, true, 'underlying fetch aborted when last caller aborted');

  // Next request starts a fresh fetch cleanly.
  assert.deepEqual(await api.get('/cancel-all'), { fresh: true });
  assert.equal(signals.length, 2);
});

test('noDedupe bypasses coalescing and POST requests never coalesce', async () => {
  let fetches = 0;
  const gates: Array<ReturnType<typeof deferred<Response>>> = [];
  const { api } = loadClient(() => {
    fetches += 1;
    const d = deferred<Response>();
    gates.push(d);
    return d.promise;
  });

  const g1 = api.get('/dup', undefined, { noDedupe: true });
  const g2 = api.get('/dup', undefined, { noDedupe: true });
  assert.equal(fetches, 2);

  const m1 = api.post('/act', { n: 1 });
  const m2 = api.post('/act', { n: 1 });
  assert.equal(fetches, 4);

  for (const d of gates) d.resolve(new Response('{}', { status: 200, headers: { 'content-type': 'application/json' } }));
  await Promise.all([g1, g2, m1, m2]);
});

test('port 5173 targets a local development daemon only on a loopback dev page', () => {
  for (const origin of ['https://studio.example:5173', 'https://192.168.1.2:5173', 'http://remote.local:5173']) {
    const client = loadClient(async () => new Response('{}'), { location: new URL(origin) });
    assert.equal(client.baseUrl(), origin);
    assert.equal(client.wsUrl('/ws'), origin.replace(/^http/, 'ws') + '/ws');
  }
  for (const origin of ['http://localhost:5173', 'http://127.0.0.1:5173', 'http://[::1]:5173']) {
    const client = loadClient(async () => new Response('{}'), { location: new URL(origin) });
    assert.equal(client.baseUrl(), 'http://127.0.0.1:7700');
  }
});

test('baseUrl and getToken are memoized and invalidated by setters and cross-tab storage events', () => {
  const store = new Map<string, string>([
    ['otto_base', 'http://127.0.0.1:7700'],
    ['otto_token', 'tok-1'],
  ]);
  let reads = 0;
  const listeners = new Map<string, (e: { key: string | null }) => void>();
  const mod = loadClient(async () => new Response('{}'), {
    localStorage: {
      getItem: (k: string) => { reads += 1; return store.get(k) ?? null; },
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    },
    window: {
      addEventListener: (t: string, fn: (e: { key: string | null }) => void) => listeners.set(t, fn),
      dispatchEvent: () => true,
    },
  });

  assert.equal(mod.baseUrl(), 'http://127.0.0.1:7700');
  assert.equal(mod.getToken(), 'tok-1');
  const afterFirst = reads;
  assert.equal(mod.baseUrl(), 'http://127.0.0.1:7700');
  assert.equal(mod.getToken(), 'tok-1');
  assert.equal(reads, afterFirst, 'subsequent reads hit memory without localStorage IPC');

  mod.setToken('tok-2');
  mod.setBaseUrl('http://127.0.0.1:8800');
  assert.equal(mod.getToken(), 'tok-2');
  assert.equal(mod.baseUrl(), 'http://127.0.0.1:8800');
  assert.equal(reads, afterFirst, 'setters update cache without extra reads');

  store.set('otto_token', 'tok-from-other-tab');
  listeners.get('storage')?.({ key: 'otto_token' });
  assert.equal(mod.getToken(), 'tok-from-other-tab');
  assert.equal(reads, afterFirst + 1, 'storage event invalidated only otto_token');
});

test('withDeadline short-circuits pre-aborted signals without allocating a timer', () => {
  let timers = 0;
  const { withDeadline } = loadClient(async () => new Response('{}'), {
    setTimeout: () => { timers += 1; return timers; },
    clearTimeout: () => {},
  });
  const ctl = new AbortController();
  ctl.abort();
  const d = withDeadline(20_000, ctl.signal);
  assert.equal(d.signal.aborted, true);
  assert.equal(d.timedOut(), false);
  assert.equal(timers, 0, 'no setTimeout allocated for already-aborted signal');
  d.done();
});

test('direct resp.json() parses non-empty JSON bodies without calling resp.text(), and handles content-length 0', async () => {
  let jsonCalls = 0;
  let textCalls = 0;
  const { api } = loadClient(async (url) => {
    if (url.endsWith('/empty')) {
      return {
        ok: true,
        status: 200,
        headers: new Headers({ 'content-length': '0', 'content-type': 'application/json' }),
        json: async () => { jsonCalls += 1; return {}; },
        text: async () => { textCalls += 1; return ''; },
      } as unknown as Response;
    }
    return {
      ok: true,
      status: 200,
      headers: new Headers({ 'content-type': 'application/json; charset=utf-8' }),
      json: async () => { jsonCalls += 1; return { direct: true }; },
      text: async () => { textCalls += 1; return '{"direct":true}'; },
    } as unknown as Response;
  });

  assert.deepEqual(await api.get('/json'), { direct: true });
  assert.equal(jsonCalls, 1);
  assert.equal(textCalls, 0);

  assert.equal(await api.get('/empty'), undefined);
  assert.equal(jsonCalls, 1);
  assert.equal(textCalls, 0);
});

test('laneFetch mutates plain-object headers in place when attaching traceparent', async () => {
  let seenInit: RequestInit | undefined;
  const mod = loadSource(
    new URL('../src/lib/api/client.ts', import.meta.url),
    {
      '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
      './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
      '../telemetry': {
        apiComponent: () => 'git',
        clientSpanName: () => 'http.client',
        startMeasurement: () => ({ traceId: 't', spanId: 's', traceparent: '00-t-s-01', finish() {} }),
      },
    },
    {
      location: { port: '7700', origin: 'http://localhost:7700' },
      fetch: async (_u: string, init?: RequestInit) => {
        seenInit = init;
        return new Response('{}', { status: 200, headers: { 'content-type': 'application/json' } });
      },
    },
  );
  const headers: Record<string, string> = { Accept: 'application/json' };
  const init: RequestInit = { method: 'GET', headers };
  await mod.laneFetch('int', '/repos/r1/status', init);
  assert.equal(seenInit?.headers, headers, 'mutated existing headers object in place');
  assert.equal(headers['traceparent'], '00-t-s-01');
});

test('installNavPrefetch waits NAV_HOVER_INTENT_MS (20 ms) on hover-intent, fires immediately on pointerdown, and is idempotent', async () => {
  const docListeners = new Map<string, (e: unknown) => void>();
  const winListeners = new Map<string, Set<unknown>>();
  const timers = new Map<number, { fn: () => void; ms: number }>();
  let seq = 0;
  const gitComp = { name: 'GitPage' };
  const auth = { phase: 'ready', me: { id: 'one' }, capabilitiesError: false, can: () => true };
  let permitted = true;
  const apiComp = { name: 'ApiPage' };

  const browser = {
    window: {
      addEventListener: (t: string, fn: unknown) => {
        if (!winListeners.has(t)) winListeners.set(t, new Set());
        winListeners.get(t)!.add(fn);
      },
      removeEventListener: (t: string, fn: unknown) => {
        winListeners.get(t)?.delete(fn);
      },
    },
    document: {
      addEventListener: (t: string, fn: (e: unknown) => void) => docListeners.set(t, fn),
      removeEventListener: (t: string) => docListeners.delete(t),
    },
    setTimeout: (fn: () => void, ms: number) => {
      timers.set(++seq, { fn, ms });
      return seq;
    },
    clearTimeout: (id: number) => void timers.delete(id),
  };
  const pages = loadSource(
    new URL('../src/shell/pages.svelte.ts', import.meta.url),
    {
      '../lib/telemetry': { startMeasurement: () => null },
      '../lib/loadError': { loadErrorText: String },
      '../lib/staleChunk': { reloadForStaleChunk: () => false },
      'svelte/reactivity': { SvelteMap: Map },
      '../lib/stores/auth.svelte': { auth },
      '../lib/stores/ui.svelte': { ui: { rightOpenNow: false } },
      '../lib/toast.svelte': { toasts: { push() {} } },
      '../lib/sidebar': {
        ...loadSource(new URL('../src/lib/sidebar.ts', import.meta.url), {
          '../modules/git/GitPage.svelte': { __esModule: true, default: gitComp },
          '../modules/api/ApiPage.svelte': { __esModule: true, default: apiComp },
        }, {}, { relative: true }),
        routeAllowed: () => permitted,
      },
      '../lib/routeKeys': { knownRoute: () => true },
      '../lib/lightMode.svelte': { LIGHT_HOME: 'threads', lightMode: { active: false }, lightRouteAllowed: () => true },
    },
    browser,
  );
  const nav = loadSource(
    new URL('../src/shell/navPrefetch.ts', import.meta.url),
    { '../lib/stores/auth.svelte': { auth }, './pages.svelte': pages },
    browser,
  );
  const idle = loadSource(
    new URL('../src/shell/idlePrefetch.ts', import.meta.url),
    { '../lib/stores/auth.svelte': { auth }, './pages.svelte': pages },
    browser,
  );

  // Lazy whenIdle input listeners: zero attached at module load!
  const totalWinListeners = () => [...winListeners.values()].reduce((s, set) => s + set.size, 0);
  assert.equal(totalWinListeners(), 0, 'no global input listeners attached at boot');

  const stopNav = nav.installNavPrefetch();
  const makeTarget = (navId: string) => ({ closest: () => ({ dataset: { navId } }) });

  const fireTimer = () => {
    const [id, timer] = [...timers.entries()][0];
    timers.delete(id);
    timer.fn();
  };
  const hover = () => docListeners.get('pointerover')?.({ target: makeTarget('git') });
  auth.phase = 'loading';
  hover();
  assert.equal(timers.size, 0);
  auth.phase = 'ready';
  auth.capabilitiesError = true;
  hover();
  assert.equal(timers.size, 0);
  auth.capabilitiesError = false;
  hover();
  permitted = false;
  fireTimer();
  permitted = true;
  hover();
  auth.me = { id: 'two' };
  fireTimer();
  await new Promise(r => setImmediate(r));
  assert.equal(pages.loadedPage('git'), undefined, 'denied and superseded hover discarded');

  for (const change of [() => { permitted = false; }, () => { auth.me = { id: 'three' }; }]) {
    const stop = idle.prefetchPagesWhenIdle(['git'], 0);
    fireTimer();
    change();
    fireTimer();
    await new Promise(r => setImmediate(r));
    assert.equal(pages.loadedPage('git'), undefined, 'idle dispatch rechecks the owner and route');
    stop();
    permitted = true;
  }

  // Hover schedules a NAV_HOVER_INTENT_MS timer; moving away before it fires cancels without loading.
  docListeners.get('pointerover')?.({ target: makeTarget('git') });
  assert.equal(timers.size, 1);
  assert.equal(nav.NAV_HOVER_INTENT_MS, 20);
  assert.equal([...timers.values()][0].ms, nav.NAV_HOVER_INTENT_MS);
  docListeners.get('pointerout')?.({ relatedTarget: null });
  assert.equal(timers.size, 0, 'pointerout before hover-intent elapsed cancelled hover prefetch');
  await new Promise((r) => setImmediate(r));
  assert.equal(pages.loadedPage('git'), undefined, 'sweeping past nav item never loads its chunk');

  // Holding hover for NAV_HOVER_INTENT_MS loads the chunk once; repeat hover is idempotent (no new timer).
  docListeners.get('pointerover')?.({ target: makeTarget('git') });
  assert.equal(timers.size, 1);
  const hoverEntry = [...timers.entries()][0];
  timers.delete(hoverEntry[0]);
  hoverEntry[1].fn();
  await new Promise((r) => setImmediate(r));
  assert.equal(pages.loadedPage('git'), gitComp);
  docListeners.get('pointerover')?.({ target: makeTarget('git') });
  assert.equal(timers.size, 0, 'already-loaded module schedules no hover timer');

  // pointerdown clears any hover timer and loads immediately.
  docListeners.get('pointerover')?.({ target: makeTarget('api') });
  assert.equal(timers.size, 1);
  docListeners.get('pointerdown')?.({ target: makeTarget('api') });
  assert.equal(timers.size, 0, 'pointerdown cleared hover timer and fired immediately');
  await new Promise((r) => setImmediate(r));
  assert.equal(pages.loadedPage('api'), apiComp);

  stopNav();
  assert.equal(docListeners.size, 0);

  // whenIdle fallback attaches input listeners only while pending, then detaches on cancel.
  const stopIdle = idle.prefetchPagesWhenIdle(['home'], 0);
  const startTimer = [...timers.entries()][0];
  timers.delete(startTimer[0]);
  startTimer[1].fn();
  assert.equal(totalWinListeners(), 3, 'input listeners attached while idle fallback is pending');
  stopIdle();
  assert.equal(totalWinListeners(), 0, 'input listeners detached immediately when cancelled');
});
