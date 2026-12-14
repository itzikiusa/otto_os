import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';

function fixture() {
  const costs = deferred<string[]>();
  const calls: string[] = [];
  const auth = { me: { id: 'original' } };
  const stop = new AbortController();
  let allowed = true;
  let eligible = () => false;
  const { warmPages } = loadSource(new URL('../src/shell/warmPages.ts', import.meta.url), {
    '../lib/prefetchPlan': { idleQueue: () => { calls.push('costs'); return costs.promise; } },
    '../lib/stores/auth.svelte': { auth },
    '../lib/stores/ui.svelte': { ui: { sidebarOrder: [], sidebarHidden: [], sidebarFavorites: [] } },
    '../lib/sidebar': { resolveOrder: () => [], visibleOrder: () => [] },
    './idlePrefetch': {
      prefetchPagesWhenIdle: (queue: string[], _delay: number, active: () => boolean) => {
        calls.push(...queue);
        eligible = active;
        return () => calls.push('cancel');
      },
    },
    './pagePerformance': { recentPages: () => [] },
    './pages.svelte': { pageKeyOf: () => null },
  });
  const start = () => warmPages([], 'home', () => allowed, stop.signal);
  return { auth, costs, calls, stop, start, hide: () => { allowed = false; }, active: () => eligible() };
}

test('a superseded window never starts its idle cost read', async () => {
  for (const transition of ['hide', 'leave']) {
    const f = fixture();
    if (transition === 'hide') f.hide();
    else f.stop.abort();
    f.costs.resolve(['settings']);
    await f.start();
    assert.deepEqual(f.calls, []);
  }
});

test('idle cost responses cannot start jobs for a closed, hidden or replaced owner', async () => {
  for (const transition of ['leave', 'hide', 'switch']) {
    const f = fixture();
    const run = f.start();
    if (transition === 'leave') f.stop.abort();
    if (transition === 'hide') f.hide();
    if (transition === 'switch') f.auth.me = { id: 'next' };
    f.costs.resolve(['settings']);
    await run;
    assert.deepEqual(f.calls, ['costs']);
  }
});

test('a visible local window warms the queue, checks eligibility on dispatch and cancels once', async () => {
  const f = fixture();
  f.costs.resolve(['settings']);
  await f.start();
  assert.equal(f.active(), true);
  f.hide();
  assert.equal(f.active(), false);
  f.stop.abort();
  f.stop.abort();
  assert.deepEqual(f.calls, ['costs', 'settings', 'cancel']);
});

test('updating agent CLIs waits for confirmation in the original workspace', async () => {
  for (const result of ['cancel', 'switch', 'confirm']) {
    const confirmed = deferred<boolean>();
    const calls: string[] = [];
    const ws = { currentId: 'test', addSession: () => calls.push('added') };
    const { confirmUpdate } = loadSource(new URL('../src/shell/sessionCommands.ts', import.meta.url), {
      '../lib/api/client': { api: { post: async (path: string) => calls.push(path) } },
      '../lib/stores/workspace.svelte': { ws },
      '../lib/toast.svelte': { toasts: { info: () => calls.push('notice') } },
      '../lib/confirm.svelte': { confirmer: { ask: () => confirmed.promise } },
    });
    const run = confirmUpdate('test');
    assert.deepEqual(calls, []);
    if (result === 'switch') ws.currentId = 'next';
    confirmed.resolve(result !== 'cancel');
    await run;
    assert.deepEqual(calls, result === 'confirm' ? ['/workspaces/test/providers/update', 'added', 'notice'] : []);
  }
});

test('rename confirms the captured session and skips cancel or unchanged input', async () => {
  for (const result of [null, '', 'Today', 'Tomorrow']) {
    const calls: string[] = [];
    const { confirmRename } = loadSource(new URL('../src/shell/sessionCommands.ts', import.meta.url), {
      '../lib/api/client': {},
      '../lib/stores/workspace.svelte': { ws: {
        activeSession: { id: 'other' },
        renameSession: async (id: string, title: string) => calls.push(id, title),
      } },
      '../lib/toast.svelte': {},
      '../lib/confirm.svelte': { confirmer: { promptText: async () => result } },
    });
    await confirmRename({ id: 'original', title: 'Today' });
    assert.deepEqual(calls, result === 'Tomorrow' ? ['original', result] : []);
  }
});
