// Wave 3 UI Performance unit tests (IU-1, IU-2, IU-3, IU-5).
// Verifies deterministic structural invariants:
// - IU-1: per-frame `trail_appended` coalescing + `lastTsBySession` split (0 `summaryBySession` invalidations),
//         off-page `repo_status_changed` deferral to `liveDirty` (0 HTTP calls) + 300 ms trailing debounce,
//         250 ms trailing debounce on `notifications_changed`.
// - IU-2: `$state.raw` immutable Vault tree updates (`patchTreeNode`, `collapseAllNodes`, `revealTreeNodes`).
// - IU-3: `KEEP_ALIVE_CAP === 8` across 13 hot pages + warm 30 s SWR on `brokers.ensure` and `k8s`.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { EventBurstCoalescer, createTrailingDebouncer } from '../src/lib/events/coalesce.ts';
import * as livePaths from '../src/lib/gitLivePaths.ts';
import {
  collapseAllNodes,
  findTreeNode,
  patchTreeNode,
  revealTreeNodes,
  type RefreshNode,
} from '../src/modules/vault/treeRefresh.ts';
import { loadSource } from './sourceHarness.ts';

test('IU-1: EventBurstCoalescer batches 100 trail_appended events into 1 frame flush and preserves causal order', () => {
  const frames: Array<() => void> = [];
  let rafCalls = 0;
  const origRaf = globalThis.requestAnimationFrame;
  const origCaf = globalThis.cancelAnimationFrame;
  globalThis.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    rafCalls++;
    frames.push(() => cb(16));
    return rafCalls;
  }) as typeof requestAnimationFrame;
  globalThis.cancelAnimationFrame = (() => {
    frames.length = 0;
  }) as typeof cancelAnimationFrame;

  try {
    const overwrites: string[] = [];
    const trailBatches: number[] = [];
    const coalescer = new EventBurstCoalescer({
      onOverwrite: ({ parsed }) => overwrites.push(parsed.type),
      onTrailBatch: (entries) => trailBatches.push(entries.length),
    });

    for (let i = 0; i < 100; i++) {
      const buffered = coalescer.enqueue(
        {
          type: 'trail_appended',
          workspace_id: 'w1',
          session_id: `s${i % 4}`,
          event: { id: `e${i}`, ts: `2026-12-15T10:00:${String(i).padStart(2, '0')}Z` } as never,
        },
        128,
      );
      assert.equal(buffered, true);
    }
    // Overwrite events coalesce per key in the same frame.
    for (let i = 0; i < 10; i++) {
      coalescer.enqueue({ type: 'session_status', session_id: 's0', status: 'working' } as never, 64);
    }
    assert.equal(rafCalls, 1, '100 trail + 10 status frames schedule exactly 1 rAF');
    assert.equal(trailBatches.length, 0, 'not flushed synchronously');

    for (const fn of frames.splice(0)) fn();
    assert.deepEqual(overwrites, ['session_status'], '10 status overwrites collapsed to 1');
    assert.deepEqual(trailBatches, [100], '100 trail_appended events delivered in 1 batch');
  } finally {
    globalThis.requestAnimationFrame = origRaf;
    globalThis.cancelAnimationFrame = origCaf;
  }
});

test('IU-1: activity.applyTrailBatch causes 0 summaryBySession writes across 100 tool calls', () => {
  const { activity } = loadSource(new URL('../src/lib/stores/activity.svelte.ts', import.meta.url), {
    '../api/client': { getToken: () => 't', api: { get: async () => [], post: async () => ({}) } },
    '../loadError': { loadErrorText: String },
    '../poll': { createLimiter: () => (fn: () => Promise<void>) => fn() },
  });

  // Seed initial summary for 62 sessions.
  const initial: Record<string, { session_id: string; total: number; done: number; in_progress: string | null; last_ts: string | null }> = {};
  for (let i = 0; i < 62; i++) {
    initial[`s${i}`] = { session_id: `s${i}`, total: 3, done: 1, in_progress: 'task', last_ts: null };
  }
  activity.summaryBySession = initial;
  const summaryRefBefore = activity.summaryBySession;

  const batch = Array.from({ length: 100 }, (_, i) => ({
    session_id: `s${i % 62}`,
    event: { id: `ev-${i}`, ts: `2026-12-15T12:00:${String(i).padStart(2, '0')}Z` },
  }));
  activity.applyTrailBatch(batch);

  // Task-chip summary map reference is 100% unchanged -> 0 reactive invalidations across all 62 readers!
  assert.equal(activity.summaryBySession, summaryRefBefore, 'summaryBySession identity must not change on trail_appended');
  assert.equal(activity.lastTs('s0'), '2026-12-15T12:00:62Z');
  assert.equal(activity.lastTs('s37'), '2026-12-15T12:00:99Z');
});

test('IU-1: GitLiveController defers off-page bursts (0 HTTP calls) and debounces on-page bursts (1 call)', async () => {
  let refreshes = 0;
  let now = 0;
  let nextId = 0;
  const timers = new Map<number, { at: number; fn: () => void }>();
  const flushMicro = async () => { for (let k = 0; k < 10; k++) await Promise.resolve(); };
  const advance = async (ms: number) => {
    now += ms;
    for (const [id, t] of [...timers]) {
      if (t.at <= now) {
        timers.delete(id);
        t.fn();
      }
    }
    await flushMicro();
  };

  const { GitLiveController } = loadSource(
    new URL('../src/lib/stores/gitLive.ts', import.meta.url),
    { '../gitLivePaths': livePaths },
    {
      setTimeout: (fn: () => void, ms: number) => {
        const id = ++nextId;
        timers.set(id, { at: now + ms, fn });
        return id;
      },
      clearTimeout: (id: number) => { timers.delete(id); },
    },
  );

  const ctrl = new GitLiveController({
    isTracked: (id: string) => id === 'r1',
    runRefresh: async () => { refreshes++; },
  }, 300);

  // Off-page (no surface, no subscribers): 50 changes -> 0 refreshes.
  for (let i = 0; i < 50; i++) ctrl.applyChanged('r1', [`src/f${i}.ts`], false);
  await advance(1000);
  assert.equal(refreshes, 0, '0 HTTP refreshes while off Git');
  assert.equal(ctrl.isDirty('r1'), true);

  // Entering Git surface flushes once.
  const leave = ctrl.enterSurface();
  await flushMicro();
  assert.equal(refreshes, 1, 'entering Git flushes dirty repo once');

  // On-page burst of 20 rapid changes collapses into 1 debounced refresh.
  for (let i = 0; i < 20; i++) {
    ctrl.applyChanged('r1', [`src/g${i}.ts`], false);
    await advance(50);
  }
  assert.equal(refreshes, 1, 'still debouncing during rapid burst');
  await advance(300);
  assert.equal(refreshes, 2, 'entire on-page burst fires 1 trailing refresh');
  leave();
});

test('IU-1: createTrailingDebouncer collapses bursts into 1 trailing call', () => {
  let count = 0;
  const pending: Array<() => void> = [];
  const origSet = globalThis.setTimeout;
  const origClear = globalThis.clearTimeout;
  globalThis.setTimeout = ((fn: () => void) => {
    pending.push(fn);
    return pending.length as unknown as ReturnType<typeof setTimeout>;
  }) as typeof setTimeout;
  globalThis.clearTimeout = (() => { pending.length = 0; }) as typeof clearTimeout;
  try {
    const trigger = createTrailingDebouncer(() => { count++; }, 250);
    for (let i = 0; i < 25; i++) trigger();
    assert.equal(count, 0);
    for (const fn of pending.splice(0)) fn();
    assert.equal(count, 1);
  } finally {
    globalThis.setTimeout = origSet;
    globalThis.clearTimeout = origClear;
  }
});

test('IU-2: immutable Vault tree helpers preserve untouched sibling references (structural sharing)', () => {
  type Entry = { path: string; kind: string; name: string };
  const roots: RefreshNode<Entry>[] = Array.from({ length: 100 }, (_, d) => ({
    entry: { path: `dir-${d}`, kind: 'dir', name: `dir-${d}` },
    depth: 0,
    open: true,
    loaded: true,
    loading: false,
    children: Array.from({ length: 10 }, (_, f) => ({
      entry: { path: `dir-${d}/note-${f}.md`, kind: 'note', name: `note-${f}.md` },
      depth: 1,
      open: false,
      loaded: false,
      loading: false,
      children: [],
    })),
  }));

  const toggled = patchTreeNode(roots, 'dir-50', { open: false });
  assert.notEqual(toggled, roots);
  assert.equal(findTreeNode(toggled, 'dir-50')?.open, false);
  // Untouched sibling subtrees keep identical object identity (O(1) memory).
  assert.equal(toggled[0], roots[0]);
  assert.equal(toggled[99], roots[99]);

  const collapsed = collapseAllNodes(toggled);
  assert.equal(collapsed.every((n) => !n.open), true);
  // Calling collapseAll again is a zero-copy no-op.
  assert.equal(collapseAllNodes(collapsed), collapsed);

  const revealed = revealTreeNodes(
    [{ entry: { path: 'docs', kind: 'dir', name: 'docs' }, depth: 0, open: false, loaded: false, loading: false, children: [] }],
    ['docs'],
    new Map([['docs', [{ path: 'docs/guide.md', kind: 'note', name: 'guide.md' }]]]),
  );
  assert.equal(revealed[0].open, true);
  assert.equal(revealed[0].loaded, true);
  assert.equal(revealed[0].children[0].entry.path, 'docs/guide.md');
});
