import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { defaultSpaces, patchTurn, pushTurn } from '../src/lib/floatingBar.ts';

function bar(reply: object) {
  const state = defaultSpaces();
  const calls: string[] = [];
  let current = 'a';
  const pending = deferred<object>();
  const confirm = async (_: unknown, sp: { workspaceId?: string }) => {
    calls.push(sp.workspaceId ?? current);
    return { tone: 'ok', text: 'done' };
  };
  const c = componentFunctions(new URL('../src/lib/components/FloatingBar.svelte', import.meta.url),
    ['submitAsk', 'resolveTurn', 'replyPatch', 'newId'], {
      spaceIdx: 0, askHost: { currentWorkspace: () => current }, busy: {}, inApp: true, focused: false,
      query: '', editing: false, unread: false, ask: () => pending.promise, confirmPlan: confirm, confirmClose: confirm,
      barStore: {
        state,
        addTurn(i: number, t: any) { state.spaces[i].thread = pushTurn(state.spaces[i].thread, t); },
        updateTurn(i: number, id: string, patch: any) { state.spaces[i].thread = patchTurn(state.spaces[i].thread, id, patch); },
      },
    });
  return { c, state, calls, switchTo: (id: string) => { current = id; },
    complete: () => pending.resolve({ ...reply, text: 'Run?', tone: 'pending' }) };
}

test('an Ask plan returned after switching the followed workspace cannot run there', async () => {
  const { c, state, calls, switchTo, complete } = bar({ plan: [{ action: 'broadcast' }] });
  const waiting = c.submitAsk('send a greeting');
  switchTo('b');
  complete();
  await waiting;
  const space = state.spaces[0];
  await c.resolveTurn(space.thread[0], true);
  assert.deepEqual(calls, []);
  assert.equal(space.thread[0].tone, 'warn');
  assert.equal(space.thread[0].plan, undefined);
});

test('repinning the space invalidates an existing close proposal', async () => {
  const { c, state, calls, complete } = bar({ closeIds: ['x'], closePermanent: true });
  complete();
  await c.submitAsk('delete session 1');
  state.spaces[0].workspaceId = 'b';
  await c.resolveTurn(state.spaces[0].thread[0], true);
  assert.deepEqual(calls, []);
  assert.equal(state.spaces[0].thread[0].closeIds, undefined);
});

test('a pinned space keeps its own workspace when Otto switches', async () => {
  const { c, state, calls, switchTo, complete } = bar({ plan: [{ action: 'broadcast' }] });
  state.spaces[0].workspaceId = 'fixed';
  complete();
  await c.submitAsk('send a greeting');
  switchTo('b');
  await c.resolveTurn(state.spaces[0].thread[0], true);
  assert.deepEqual(calls, ['fixed']);
});

function askFixture() {
  const refreshed = deferred<void>();
  const nav: string[] = [];
  const ws = {
    currentId: 'a', sessions: [{ id: 'child' }], refreshSessions: () => refreshed.promise,
    navigateToSession: (id: string) => nav.push(id),
  };
  const api = { post: async () => ({ results: [
    { action_index: 0, ok: false, detail: 'partial spawn', session_ids: ['child'] },
    { action_index: 1, ok: true, detail: 'sent', session_ids: ['recipient'] },
    { action_index: 2, ok: true, detail: 'done', session_ids: ['target'] },
  ] }) };
  const mod = loadSource(new URL('../src/lib/ask.ts', import.meta.url), {
    './api/client': { api }, './stores/workspace.svelte': { ws }, './providers': { allProviders: () => [] },
    './stores/splitLayout': {}, './stores/splitLayout.svelte': {}, './storage': {}, './labels': {},
  }, {}, { relative: true });
  return { ws, nav, refreshed, mod };
}

test('the floating bar routes to partial spawns only, excluding all message recipients', async () => {
  const { mod } = askFixture();
  const opened: string[] = [];
  const reply = await mod.confirmPlan([{ action: 'spawn_sessions' }, { action: 'broadcast' }, { action: 'run_command' }],
    { workspaceId: 'a' }, { afterExecute: (_id: string, ids: string[]) => opened.push(...ids) });
  assert.deepEqual(opened, ['child']);
  assert.equal(reply.route, 'agents/child');
});

test('a workspace switch during the after-execute refresh cancels navigation', async () => {
  const { ws, nav, refreshed, mod } = askFixture();
  const wait = mod.appHost.afterExecute('a', ['child']);
  ws.currentId = 'b';
  refreshed.resolve();
  await wait;
  assert.deepEqual(nav, []);
});

test('the desktop panel follows selection changes and refreshes the workspace before reloading commands', () => {
  const events = new Map<string, () => void>();
  const target = new EventTarget();
  let current = 'a';
  const loaded: string[] = [];
  const c = componentFunctions(new URL('../src/lib/components/FloatingBar.svelte', import.meta.url),
    ['installPanel'], {
      askHost: { currentWorkspace: () => current }, followedWorkspace: 'a', window: target,
      onDesktopEvent: async (type: string, handler: () => void) => { events.set(type, handler); return () => {}; },
      popout: { load() { loaded.push(c.followedWorkspace); }, cancel() {} }, openBar() {},
    });
  const cleanup = c.installPanel();
  current = 'b';
  const changed = () => target.dispatchEvent(Object.assign(new Event('storage'), { key: 'otto_workspace' }));
  changed();
  assert.equal(c.followedWorkspace, 'b');
  current = 'c';
  events.get('otto://bar-shown')!();
  assert.deepEqual(loaded, ['c']);
  cleanup();
  current = 'd';
  changed();
  assert.equal(c.followedWorkspace, 'c');
});

test('unmount before desktop subscriptions resolve removes both late listeners', async () => {
  const ready = deferred<() => void>();
  let removed = 0;
  const c = componentFunctions(new URL('../src/lib/components/FloatingBar.svelte', import.meta.url),
    ['installPanel'], {
      askHost: { currentWorkspace: () => 'a' }, followedWorkspace: 'a', window: new EventTarget(),
      onDesktopEvent: () => ready.promise, popout: { cancel() {} }, openBar() {},
    });
  const cleanup = c.installPanel();
  cleanup();
  ready.resolve(() => { removed++; });
  await ready.promise;
  await Promise.resolve();
  assert.equal(removed, 2);
});

test('a canceled leave guard does not switch Ask to the rejected workspace', async () => {
  const state = defaultSpaces();
  state.spaces[1].workspaceId = 'b';
  const changed: number[] = [];
  const c = componentFunctions(new URL('../src/lib/components/FloatingBar.svelte', import.meta.url),
    ['selectSpace'], {
      spaceIdx: 0, inApp: true, editing: false,
      ws: { currentId: 'a', workspaces: [{ id: 'b' }], select: async () => false },
      barStore: { state, get active() { return state.spaces[state.active]; },
        setActive(i: number) { changed.push(i); state.active = i; } },
    });
  await c.selectSpace(1);
  assert.deepEqual(changed, []);
  c.ws.select = async () => { c.ws.currentId = 'b'; return true; };
  await c.selectSpace(1);
  assert.deepEqual(changed, [1]);
});
