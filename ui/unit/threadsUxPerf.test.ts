import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import type { RuntimeReplay, RuntimeSession } from '../src/lib/api/types';

const flush = () => new Promise<void>((r) => setImmediate(r));

function makeReplay(sessionId: string, lastSequence: number, text = 'hello'): RuntimeReplay {
  return {
    kind: 'snapshot',
    snapshot_sequence: lastSequence,
    snapshot: {
      session: {
        id: sessionId,
        workspace_id: 'ws-1',
        provider: 'claude',
        title: `Thread ${sessionId}`,
        status: 'idle',
        cwd: '/repo',
        created_by: 'u1',
        created_at: '2026-11-24T00:00:00Z',
        last_active_at: '2026-11-24T00:00:01Z',
        last_sequence: lastSequence,
      } as unknown as RuntimeSession,
      turns: [],
      turn_items: [{
        id: `m-${lastSequence}`,
        turn_id: 't-1',
        ordinal: 1,
        type: 'assistant_message',
        message_id: `m-${lastSequence}`,
        status: 'completed',
        title: null,
        text,
        streaming: false,
        started_at: '2026-11-24T00:00:00Z',
        completed_at: '2026-11-24T00:00:01Z',
        updated_at: '2026-11-24T00:00:01Z',
      }],
      requests: [],
      queued_prompts: [],
      has_older: false,
      older_turns: 0,
      oldest_turn_ordinal: null,
    },
  } as unknown as RuntimeReplay;
}

function makeRuntimeViewsHarness() {
  const gets: string[] = [];
  const gates: ReturnType<typeof deferred<RuntimeReplay>>[] = [];
  let liveActive = false;
  const mod = loadSource(
    new URL('../src/modules/threads/runtime/runtimeView.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': {
        api: {
          get(path: string) {
            gets.push(path);
            const g = deferred<RuntimeReplay>();
            gates.push(g);
            return g.promise;
          },
        },
      },
      '../../../lib/perfCount': { perfCount() {} },
      '../../../lib/poll': { pollWhileVisible: () => ({ stop() {} }) },
      '../../../lib/api/lane': { inLane: async (_: string, fn: () => Promise<unknown>) => fn() },
      '../../../lib/live': {
        onLive: () => { liveActive = true; return () => { liveActive = false; }; },
        appLive: { onResync: () => () => {}, onConnection: () => () => {} },
      },
      '../../../lib/telemetry': { startMeasurement: () => null },
      './runtimeThreads.svelte': {
        runtimeThreads: {
          removed: () => false,
          isActiveOrWaiting: () => false,
          onSequence: () => () => {},
        },
      },
      '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { hold: () => () => {} } },
    },
    {},
    { relative: true },
  );
  return { views: mod.runtimeViews, MAX: mod.MAX_CACHED_PROJECTIONS, gets, gates, isLive: () => liveActive };
}

test('RuntimeViews retains LRU cache of 10 parked projections + scrollTop and catches up incrementally on reopen', async () => {
  const h = makeRuntimeViewsHarness();
  assert.equal(h.MAX, 10);

  // Open s-0, resolve snapshot at seq=7, save scrollTop=420, then close.
  const release0 = h.views.open('s-0');
  h.gates.shift()!.resolve(makeReplay('s-0', 7, 'first'));
  await flush();
  assert.equal(h.views.projections['s-0']?.lastSequence, 7);
  h.views.saveScroll('s-0', 420, false);
  release0();

  // Listeners stop while parked, yet projection and scroll state remain cached!
  assert.equal(h.isLive(), false, 'live listeners stop while parked');
  assert.equal(h.views.parkedCount, 1);
  assert.equal(h.views.projections['s-0']?.lastSequence, 7);
  assert.equal(h.views.getSavedScroll('s-0'), 420);
  const s0 = h.views.getSavedScrollState('s-0');
  assert.equal(s0?.scrollTop, 420);
  assert.equal(s0?.atBottom, false);

  // Saving bottom-pinned state preserves atBottom=true across page switches.
  h.views.saveScroll('s-0', 1200, true);
  const s0Bottom = h.views.getSavedScrollState('s-0');
  assert.equal(s0Bottom?.scrollTop, 1200);
  assert.equal(s0Bottom?.atBottom, true);

  // Reopen s-0: projection is immediately available, catch-up requests after_sequence=7!
  const reopen0 = h.views.open('s-0');
  assert.equal(h.views.projections['s-0']?.lastSequence, 7, 'renders cached projection immediately');
  assert.ok(h.gets.at(-1)?.includes('after_sequence=7'), `expected incremental catch-up, got ${h.gets.at(-1)}`);
  h.gates.shift()!.resolve({ kind: 'events', events: [] } as unknown as RuntimeReplay);
  await flush();
  reopen0();

  // Park 11 more distinct threads (s-1..s-11): oldest (s-0 and s-1) get evicted beyond 10!
  for (let i = 1; i <= 11; i++) {
    const rel = h.views.open(`s-${i}`);
    h.gates.shift()!.resolve(makeReplay(`s-${i}`, i));
    await flush();
    h.views.saveScroll(`s-${i}`, i * 100);
    rel();
  }
  assert.equal(h.views.parkedCount, 10, 'LRU cache caps at 10 parked projections');
  assert.equal(h.views.projections['s-0'], undefined, 'oldest entry s-0 evicted');
  assert.equal(h.views.getSavedScroll('s-0'), null, 'oldest scrollTop evicted');
  assert.equal(h.views.projections['s-1'], undefined, 'second oldest entry s-1 evicted');
  assert.equal(h.views.projections['s-2']?.lastSequence, 2, '10th newest s-2 retained');
  assert.equal(h.views.projections['s-11']?.lastSequence, 11, 'newest s-11 retained');
});

test('parked reading anchors and work choices stay with their connection, workspace and pane', async () => {
  const h = makeRuntimeViewsHarness();
  const close = h.views.open('same-id');
  h.gates.shift()!.resolve(makeReplay('same-id', 7));
  await flush();
  const local = 'local/ws-a/left';
  const remote = 'remote/ws-a/left';
  const anchor = { attribute: 'data-rt-msg', id: 'm-7', rowTop: -34 };
  h.views.saveScroll('same-id', 423, false, local, anchor);
  h.views.rowChoices('same-id', local).set('fold:a', true);
  h.views.saveScroll('same-id', 721, true, remote, anchor);
  close();
  assert.equal(h.views.getSavedScrollState('same-id', local)?.anchor, anchor);
  assert.equal(h.views.getSavedScrollState('same-id', remote)?.anchor, null);
  assert.equal(h.views.rowChoices('same-id', local).get('fold:a'), true);
  for (const other of [remote, 'local/ws-b/left', 'local/ws-a/right']) {
    assert.equal(h.views.rowChoices('same-id', other).get('fold:a'), undefined);
    if (other !== remote) assert.equal(h.views.getSavedScrollState('same-id', other), null);
  }
  const toggles = h.views.rowChoices('same-id', local);
  for (let n = 0; n < 300; n++) toggles.set('step-' + n, true);
  h.views.saveScroll('same-id', 425, false, local, anchor);
  assert.equal(toggles.size, 256);
  assert.equal(toggles.get('step-299'), true);
  h.views.evict('same-id');
  assert.equal(h.views.getSavedScrollState('same-id', local), null);
  assert.equal(h.views.rowChoices('same-id', local).size, 0);
});

test('runtimeThreads.loadAll coalesces concurrent calls, respects freshness TTL, and marks workspaces loaded', async () => {
  let calls = 0;
  const gate = deferred<RuntimeSession[]>();
  const row = {
    id: 'rt-1', workspace_id: 'ws-a', provider: 'claude', title: 'One',
    status: 'idle', cwd: '/a', created_by: 'u1',
    created_at: '2026-11-24T00:00:00Z', last_active_at: '2026-11-24T00:00:02Z',
  } as unknown as RuntimeSession;

  const { runtimeThreads } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), {
    '../../../lib/api/client': {
      api: {
        get: () => {
          calls++;
          return calls === 1 ? gate.promise : Promise.resolve([row]);
        },
      },
    },
    '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
    '../../../lib/live': { onLive: () => () => {}, appLive: { onResync: () => () => {} } },
    '../../../lib/router.svelte': { router: {} },
    '../../../lib/stores/runtimeAttention.svelte': { noteRuntimeWaiting: () => {}, syncRuntimeWaiting: () => {} },
    '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
    '../threadsStore.svelte': { threads: {} },
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { forget: () => () => {} } },
    './childThreads': { inWatchedFamily: () => false, isEngineThread: () => false },
    '../../../lib/providers': {
      isRuntimeProvider: () => true,
      RUNTIME_PROVIDERS: ['claude'],
      sessionProviderSlug: (r: { provider: string }) => r.provider,
    },
  });

  // Two concurrent loadAll calls coalesce into a single HTTP GET.
  const p1 = runtimeThreads.loadAll({ ttlMs: 10_000, workspaces: ['ws-a', 'ws-scratch'] });
  const p2 = runtimeThreads.loadAll({ ttlMs: 10_000, workspaces: ['ws-a', 'ws-scratch'] });
  assert.equal(p1, p2, 'single-flight returns same promise');
  assert.equal(calls, 1);
  gate.resolve([row]);
  await p1;

  assert.equal(runtimeThreads.loaded['ws-a'], true);
  assert.equal(runtimeThreads.loaded['ws-scratch'], true);

  // Within freshness TTL, another loadAll skips the network request.
  await runtimeThreads.loadAll({ ttlMs: 10_000, workspaces: ['ws-b'] });
  assert.equal(calls, 1, 'fresh cache hit skips network');
  assert.equal(runtimeThreads.loaded['ws-b'], true);

  // force: true bypasses TTL.
  await runtimeThreads.loadAll({ force: true });
  assert.equal(calls, 2);
});

test('threadsStore persists sidebarSearch, historyExpanded, workingExpanded, foldedFamilies, and clamped splitRatio', () => {
  const storage = new Map<string, string>();
  const make = (windowId = 'main') => loadSource(
    new URL('../src/modules/threads/threadsStore.svelte.ts', import.meta.url),
    {
      '../../lib/win': loadSource(new URL('../src/lib/win.ts', import.meta.url), {}, {
        URLSearchParams, window: { location: { search: '?win=' + windowId } },
      }),
      '../../lib/api/client': { api: {} },
      '../../lib/live': { onLive: () => () => {} },
      '../../lib/router.svelte': { router: {} },
      '../../lib/stores/openfile.svelte': { openFile: {} },
      '../../lib/stores/workspace.svelte': { ws: {} },
      '../../lib/toast.svelte': { toasts: {} },
      '../../lib/toastError': { toastError: () => {} },
      './projectFolder': { needsProject: () => false },
    './threadsChrome.svelte': { threadsChrome: { addSurface: () => {} } },
      './threadUndo': { offerUndo: () => {} },
      './threadMeta.svelte': { threadMeta: { markSeen: () => {} } },
      './worktreeProjects.svelte': { worktreeProjects: { root: (c: string | null | undefined) => c ?? '', of: () => null } },
    },
    {
      localStorage: {
        getItem: (k: string) => storage.get(k) ?? null,
        setItem: (k: string, v: string) => storage.set(k, v),
        removeItem: (k: string) => storage.delete(k),
      },
    },
  ).threads;

  const t1 = make();
  t1.setSidebarSearch('billing');
  t1.setHistoryExpanded(true);
  t1.setWorkingExpanded(false);
  t1.setFoldedFamily('fam-1', false);
  t1.setSplitRatio(92); // clamps to 75
  assert.equal(t1.splitRatio, 75);

  const t2 = make();
  assert.equal(t2.sidebarSearch, 'billing');
  assert.equal(t2.historyExpanded, true);
  assert.equal(t2.workingExpanded, false);
  assert.deepEqual(JSON.parse(JSON.stringify(t2.foldedFamilies)), { 'fam-1': false });
  assert.equal(t2.splitRatio, 75);
  const secondWindow = make('second');
  assert.equal(secondWindow.sidebarSearch, '');
  secondWindow.setSidebarSearch('separate');
  assert.equal(make('second').sidebarSearch, 'separate');
  assert.equal(make().sidebarSearch, 'billing');
});
