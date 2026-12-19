import test from 'node:test';
import assert from 'node:assert/strict';
import {
  RENDER_CAP, dayLabel, formatSize, groupByDay, moveSelection, pasteLabel, title, type ClipEntry,
} from '../src/modules/clipboard/clipboardList.ts';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

const NOW = new Date(2026, 10, 20, 15, 0).getTime();
const DAY = 86_400_000;
let n = 0;
const entry = (over: Partial<ClipEntry>): ClipEntry => ({
  id: `e${n++}`, kind: 'text', text: 'hello', width: 0, height: 0, size: 5, source: null,
  first_ms: NOW, last_ms: NOW, count: 1, pinned: false, ...over,
});

test('entries group as Pinned, Today, Yesterday, then dates — in the shell’s order', () => {
  const list = [
    entry({ text: 'now' }),
    entry({ text: 'pinned old', pinned: true, last_ms: NOW - 9 * DAY }),
    entry({ text: 'yesterday', last_ms: NOW - DAY }),
    entry({ text: 'older', last_ms: NOW - 3 * DAY }),
  ];
  const groups = groupByDay(list, NOW);
  assert.deepEqual(groups.map((g) => g.label).slice(0, 3), ['Pinned', 'Today', 'Yesterday']);
  assert.equal(groups.length, 4);
  assert.deepEqual(groups.flatMap((g) => g.items.map((e) => e.text)), ['pinned old', 'now', 'yesterday', 'older']);
  assert.equal(dayLabel(NOW - 60_000, NOW), 'Today');
});

test('a long history renders at most RENDER_CAP rows', () => {
  const many = Array.from({ length: RENDER_CAP + 50 }, () => entry({}));
  assert.equal(groupByDay(many, NOW).flatMap((g) => g.items).length, RENDER_CAP);
});

test('row titles: image size, file name, first text line', () => {
  assert.equal(title(entry({ kind: 'image', width: 381, height: 60 })), 'Image (381×60)');
  assert.equal(title(entry({ kind: 'file', text: '/Users/me/Q3 report.pdf' })), 'Q3 report.pdf');
  assert.equal(title(entry({ kind: 'file', text: '/a/one.txt\n/a/two.txt\n/a/three' })), 'one.txt and 2 more');
  assert.equal(title(entry({ text: '\n\n  first line  \nsecond' })), 'first line');
});

test('sizes, selection and the default action read well', () => {
  assert.equal(formatSize(512), '512 B');
  assert.equal(formatSize(1536), '1.5 KB');
  assert.equal(formatSize(300 * 1024), '300 KB');
  assert.equal(formatSize(5 * 1024 * 1024), '5.0 MB');
  assert.equal(moveSelection(0, -1, 5), 0);
  assert.equal(moveSelection(4, 1, 5), 4);
  assert.equal(moveSelection(2, 1, 5), 3);
  assert.equal(moveSelection(3, 1, 0), 0);
  assert.equal(pasteLabel('Safari'), 'Paste to Safari');
  assert.equal(pasteLabel(null), 'Paste');
});

function bridge(isDesktopApp: boolean) {
  const calls: [string, unknown][] = [];
  const mod = loadSource(new URL('../src/lib/clipboardHistory.ts', import.meta.url), {
    './desktop': { isDesktopApp },
    '#desktop/core': {
      invoke: async (cmd: string, args: unknown) => {
        calls.push([cmd, args]);
        return cmd === 'clipboard_paste' ? false : [];
      },
    },
  }) as typeof import('../src/lib/clipboardHistory.ts');
  return { clip: mod.clip, calls };
}

test('the panel’s native calls map to the shell’s commands', async () => {
  const { clip, calls } = bridge(true);
  await clip.list('deploy', 'image');
  await clip.set({ paused: true });
  // The paste fallback: the shell answers false (copied only, no Accessibility).
  assert.equal(await clip.paste('abc', true), false);
  await clip.icon('com.apple.Safari');
  // Args come from the sandboxed module's realm: compare as plain data.
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    ['clipboard_list', { query: 'deploy', kind: 'image' }],
    ['clipboard_set', { enabled: null, paused: true }],
    ['clipboard_paste', { id: 'abc', paste: true }],
    ['clipboard_icon', { bundleId: 'com.apple.Safari' }],
  ]);
});

test('outside the desktop app every call refuses instead of pretending', async () => {
  const { clip, calls } = bridge(false);
  await assert.rejects(clip.status(), /desktop app/);
  assert.equal(calls.length, 0);
});

test('ClipboardPanel syncFilter bumps queryGen only inside untrack so it never loops infinitely (I3 High #1)', () => {
  let inUntrack = false;
  let backingGen = 0;
  const refreshes: Array<{ gen?: number; resetSelection?: boolean }> = [];
  const state: Record<string, unknown> = {
    untrack: <T>(fn: () => T): T => {
      const prev = inUntrack;
      inUntrack = true;
      try { return fn(); } finally { inUntrack = prev; }
    },
    searchTimer: null,
    initializedFilter: false,
    lastQuery: '',
    refresh: (opts: { gen?: number; resetSelection?: boolean }) => { refreshes.push(opts); },
  };
  const ctx = componentFunctions(new URL('../src/modules/clipboard/ClipboardPanel.svelte', import.meta.url), ['syncFilter'], state);
  Object.defineProperty(ctx, 'queryGen', {
    enumerable: true,
    configurable: true,
    get() {
      if (!inUntrack) throw new Error('effect_update_depth_exceeded: tracked read of queryGen');
      return backingGen;
    },
    set(v: number) {
      if (!inUntrack) throw new Error('effect_update_depth_exceeded: tracked write of queryGen');
      backingGen = v;
    },
  });
  ctx.syncFilter('', '');
  assert.equal(backingGen, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(refreshes)), [{ gen: 1, resetSelection: true }]);
  // Changing type triggers immediate refresh with untracked gen bump.
  ctx.syncFilter('', 'text');
  assert.equal(backingGen, 2);
  assert.equal(refreshes.length, 2);
  // Typing a query debounces and returns a cleanup without tracking queryGen.
  const cleanup = ctx.syncFilter('abc', 'text');
  assert.equal(backingGen, 3);
  assert.equal(typeof cleanup, 'function');
  cleanup();
});

test('clipBlobs deduplicates in-flight reads, enforces full-image byte budget, and prevents late URL leaks', async () => {
  const { createClipBlobStore } = await import('../src/modules/clipboard/clipBlobs.ts');
  const map = new Map<string, string>();
  let nextId = 1;
  const revoked: string[] = [];
  const store = createClipBlobStore(map, {
    createUrl: (buf) => `blob://u${nextId++}:${buf.byteLength}`,
    revokeUrl: (u) => revoked.push(u),
    maxFullBytes: 100,
    maxFullCount: 4,
  });

  // Deduplicates concurrent loads for the same key.
  let resolveFetch!: (buf: ArrayBuffer) => void;
  let fetchCalls = 0;
  const fetcher = () => {
    fetchCalls++;
    return new Promise<ArrayBuffer>((r) => {
      resolveFetch = r;
    });
  };
  const p1 = store.load('f:1', fetcher, { isFull: true, priority: true });
  const p2 = store.load('f:1', fetcher, { isFull: true, priority: true });
  assert.equal(fetchCalls, 1);
  resolveFetch(new ArrayBuffer(60));
  await Promise.all([p1, p2]);
  assert.equal(map.get('f:1'), 'blob://u1:60');

  // Adding another 60-byte image evicts f:1 when f:2 is pinned active.
  store.setActiveFullKey('f:2');
  await store.load('f:2', async () => new ArrayBuffer(60), { isFull: true, priority: true });
  assert.equal(map.has('f:1'), false);
  assert.equal(map.get('f:2'), 'blob://u2:60');
  assert.deepEqual(revoked, ['blob://u1:60']);

  // Late full-image load after releaseFullPreviews must NOT populate map or leak a URL.
  let resolveLate!: (buf: ArrayBuffer) => void;
  const late = store.load('f:3', () => new Promise<ArrayBuffer>((r) => { resolveLate = r; }), { isFull: true, priority: true });
  store.releaseFullPreviews();
  assert.equal(map.has('f:2'), false);
  resolveLate(new ArrayBuffer(10));
  await late;
  assert.equal(map.has('f:3'), false);
  assert.equal(nextId, 3); // createUrl was never called for stale f:3
});

test('groupByDay supports expanding beyond RENDER_CAP', () => {
  const many = Array.from({ length: RENDER_CAP + 25 }, () => entry({}));
  assert.equal(groupByDay(many, NOW, RENDER_CAP * 2).flatMap((g) => g.items).length, RENDER_CAP + 25);
});

test('ClipboardPanel P0: failed refresh clears stale entries and runEntryAction/openActions gate mutations', async () => {
  let called = false;
  const shownMenus: Array<{ items: Array<{ label?: string; disabled?: boolean; action?: () => void }> }> = [];
  const state: Record<string, unknown> = {
    seq: 0,
    query: 'abc',
    kind: '',
    queryGen: 2,
    settledGen: 1,
    settledOkGen: 1,
    resultsSettled: false,
    entries: [entry({ id: 'old-1', text: 'stale' })],
    selectedId: 'old-1',
    current: entry({ id: 'old-1', text: 'stale' }),
    status: { enabled: true, paused: false, access: 'allowed', accessibility: true, count: 1, target: null },
    loadError: '',
    previewText: 'stale',
    previewError: '',
    previewLoading: false,
    actionsBtn: {},
    clip: {
      status: async () => ({ enabled: true, paused: false, access: 'allowed', accessibility: true, count: 1, target: null }),
      list: async () => { throw new Error('disk busy'); },
    },
    loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
    pruneStaleBlobs: () => {},
    pasteLabel: () => 'Paste',
    ctxMenu: { showAt: (_el: unknown, items: Array<{ label?: string; disabled?: boolean; action?: () => void }>) => shownMenus.push({ items }) },
    run: async (what: () => Promise<unknown>) => { await what(); },
  };
  const ctx = componentFunctions(
    new URL('../src/modules/clipboard/ClipboardPanel.svelte', import.meta.url),
    ['refresh', 'openActions', 'runEntryAction'],
    state,
  );
  // openActions disables Paste, Copy, Pin, and Delete while resultsSettled is false.
  ctx.openActions();
  assert.equal(shownMenus.length, 1);
  const entryItems = shownMenus[0].items.filter((i) => i.label && ['Paste', 'Copy to Clipboard', 'Pin', 'Delete Entry'].includes(i.label));
  assert.equal(entryItems.length, 4);
  assert.ok(entryItems.every((i) => i.disabled === true));

  // runEntryAction ignores stale mutation when resultsSettled is false.
  await ctx.runEntryAction('old-1', 2, async () => { called = true; });
  assert.equal(called, false);

  // Failed refresh clears entries/selectedId and does NOT advance settledOkGen.
  await ctx.refresh({ gen: 2, resetSelection: true });
  assert.equal(ctx.entries.length, 0);
  assert.equal(ctx.selectedId, null);
  assert.equal(ctx.loadError, 'disk busy');
  assert.equal(ctx.settledGen, 2);
  assert.equal(ctx.settledOkGen, 1);
});
