// "Apply code changes" (Java HotSwap): offered only for a live session whose adapter says
// it can; saves the open edits first, then shows what the daemon reloaded or why it refused.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function load(post: (path: string, body: unknown) => Promise<unknown>) {
  const shown: string[] = [];
  const hotSwapRun = { busy: false };
  const m = loadSource(new URL('../src/modules/ide/debug/ideHotSwap.ts', import.meta.url), {
    // A rebuild holds the request for minutes: the long lane.
    '../../../lib/api/client': { api: { long: { post } } },
    './ideHotSwapState.svelte': { hotSwapRun },
    '../../../lib/toast.svelte': {
      toasts: {
        info: (t: string) => (shown.push(`info:${t}`), 1),
        success: (t: string, b: string) => (shown.push(`success:${t}:${b}`), 2),
        dismiss: () => {},
      },
    },
    '../../../lib/toastError': { toastError: (t: string, e: Error) => (shown.push(`error:${t}:${e.message}`), 3) },
  });
  return { canHotSwap: m.canHotSwap, applyCodeChanges: m.applyCodeChanges, shown, hotSwapRun };
}

const session = (over: Record<string, unknown> = {}) => ({ id: 's 1', state: 'paused', supports_hot_swap: true, ...over });

test('offered only for a live session of an adapter that can reload code', () => {
  const { canHotSwap } = load(async () => ({}));
  assert.equal(canHotSwap(session()), true);
  assert.equal(canHotSwap(session({ state: 'running' })), true);
  assert.equal(canHotSwap(session({ state: 'terminated' })), false);
  assert.equal(canHotSwap(session({ supports_hot_swap: false })), false);
  assert.equal(canHotSwap(null), false);
});

test('saves the edits, posts hot_swap and shows what was reloaded', async () => {
  const calls: string[] = [];
  const { applyCodeChanges, shown } = load(async (path, body) => {
    calls.push(`post ${path} ${JSON.stringify(body)}`);
    return { session: session({ revision: 9 }), notice: 'reloaded 1 class(es): com.acme.App.' };
  });
  let applied: unknown = null;
  await applyCodeChanges({
    activeDebug: session(),
    saveAll: async () => void calls.push('saveAll'),
    applyDebugSnapshot: (s: unknown) => (applied = s),
  });
  assert.deepEqual(calls, ['saveAll', 'post /ide/debug/sessions/s%201/command {"action":"hot_swap"}']);
  assert.equal((applied as { revision: number }).revision, 9);
  assert.ok(shown.includes('success:Apply code changes:Reloaded 1 class(es): com.acme.App.'), shown.join('|'));
});

test('a refused change is shown as the reason, not applied', async () => {
  const { applyCodeChanges, shown } = load(async () => {
    throw new Error('cannot apply these changes while the program runs: it adds a method.');
  });
  let applied = false;
  await applyCodeChanges({ activeDebug: session(), saveAll: async () => {}, applyDebugSnapshot: () => (applied = true) });
  assert.equal(applied, false);
  assert.ok(shown.some((s) => s.startsWith('error:Couldn’t apply code changes:') && s.includes('adds a method')), shown.join('|'));
});

test('marks the rebuild as running until it answers, and one Apply at a time', async () => {
  let release!: () => void;
  let posts = 0;
  const { applyCodeChanges, hotSwapRun } = load(async () => {
    posts += 1;
    await new Promise<void>((r) => (release = r));
    return { session: session(), notice: 'no code changes to apply' };
  });
  const host = { activeDebug: session(), saveAll: async () => {}, applyDebugSnapshot: () => {} };
  const first = applyCodeChanges(host);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(hotSwapRun.busy, true);
  await applyCodeChanges(host);
  assert.equal(posts, 1);
  release();
  await first;
  assert.equal(hotSwapRun.busy, false);
});

test('a Stop during the rebuild ends it without an error toast', async () => {
  const host = { activeDebug: session(), saveAll: async () => {}, applyDebugSnapshot: () => {} };
  const { applyCodeChanges, shown } = load(async () => {
    host.activeDebug = session({ state: 'terminated' });
    throw new Error("upstream: DAP adapter closed during 'ottoHotSwap'");
  });
  await applyCodeChanges(host);
  assert.ok(!shown.some((s) => s.startsWith('error:')), shown.join('|'));
});

test('Apply code changes stops if the save failed or the selected session changed', async () => {
  for (const switchSession of [true, false]) {
    let posts = 0;
    const { applyCodeChanges, hotSwapRun } = load(async () => { posts++; return { session: session() }; });
    const host = { activeDebug: session(), saveAll: async () => {
      if (switchSession) host.activeDebug = session({ id: 'new' });
      return switchSession;
    }, applyDebugSnapshot: () => {} };
    await applyCodeChanges(host);
    assert.equal(posts, 0);
    assert.equal(hotSwapRun.busy, false);
  }
});
