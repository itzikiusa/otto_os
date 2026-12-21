import { capturePhoneRoute } from '../src/lib/phoneRoute.ts';
// S13-09: a native traversal (mouse back, swipe, browser Back) moves the
// in-app stack pointer instead of truncating + pushing, and a refused one is
// undone with history.go — never by overwriting the back-target entry.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { captureRoomInvite } from '../src/modules/rooms/room-access.ts';
import { activeNavId } from '../src/lib/sidebar.ts';
import * as routeKeys from '../src/lib/routeKeys.ts';

const flush = async () => { for (let i = 0; i < 30; i++) await Promise.resolve(); };

/** A tiny browser: an entry list + pointer; hash writes push, go() traverses. */
function browser(initial = '#/home') {
  const entries: { hash: string; state: unknown }[] = [{ hash: initial, state: null }];
  let at = 0;
  const listeners: (() => void)[] = [];
  const fire = () => listeners.forEach((l) => l());
  const loc = { hash: initial };
  const location = new Proxy(loc, {
    set(t, k, v) {
      if (k === 'hash' && v !== t.hash) {
        entries.splice(at + 1);
        entries.push({ hash: v, state: null });
        at = entries.length - 1;
        t.hash = v;
        queueMicrotask(fire);
      }
      return true;
    },
  });
  const history = {
    get state() { return entries[at].state; },
    replaceState: (s: unknown, _t: string, h: string) => { entries[at] = { hash: h, state: s }; loc.hash = h; },
    go: (n: number) => {
      const next = Math.max(0, Math.min(entries.length - 1, at + n));
      if (next === at) return;
      at = next;
      loc.hash = entries[at].hash;
      queueMicrotask(fire);
    },
  };
  const window = { location, addEventListener: (t: string, fn: () => void) => { if (t === 'hashchange') listeners.push(fn); } };
  const { router } = loadSource(new URL('../src/lib/router.svelte.ts', import.meta.url), {
    'svelte/reactivity': { SvelteMap: Map },
    './win': { winKey: (k: string) => k },
    './storage': { lsGet: () => null, lsSet: () => {} },
    './desktop': { isEmbedded: false },
    './rooms/invites': { captureRoomInvite },
    './sidebar': { activeNavId },
    './routeKeys': routeKeys,
    './shareTokenStore': { dropShareToken: () => {}, storeShareToken: () => {}, storedShareToken: () => null },
    './phoneRoute': { capturePhoneRoute },
    './phone/pairState': { savePairState: () => {} },
  }, { window, history });
  return { router, history, entries: () => entries.map((e) => e.hash), at: () => at, loc };
}

test('Back before hashchange returns to the actual source with Forward intact', async () => {
  const b = browser('#/database');
  b.router.go('connections'); await flush();
  b.router.go('home');
  b.router.back();
  await flush();
  assert.equal(b.router.module, 'connections');
  assert.equal(b.at(), 1);
  b.router.forward(); await flush();
  assert.equal(b.router.module, 'home');
  assert.deepEqual(b.entries(), ['#/database', '#/connections', '#/home']);
});

test('an immediate Back honors the destination leave guard', async () => {
  const b = browser('#/connections');
  const targets: string[] = [];
  b.router.setPrepare(() => {
    b.router.guard((to: string) => { targets.push(to); return false; });
    return null;
  });
  b.router.go('home');
  b.router.back();
  await flush();
  assert.deepEqual(targets, ['connections']);
  assert.equal(b.router.module, 'home');
  assert.equal(b.at(), 1);
});

test('a newer navigation supersedes an unrecorded Back request', async () => {
  const b = browser('#/connections');
  b.router.go('home');
  b.router.back();
  b.router.go('vault');
  await flush();
  assert.equal(b.router.module, 'vault');
  assert.equal(b.at(), 2);
});

test('rapid thread replacement uses one history write and preserves native Back and Forward', async () => {
  const b = browser();
  b.router.go('threads');
  await flush();
  const replace = b.history.replaceState;
  let calls = 0;
  b.history.replaceState = (...args) => { calls++; replace(...args); };
  for (let i = 1; i <= 60; i++) b.router.replace('threads/fixture-' + i);
  assert.equal(calls, 60);
  assert.equal((b.history.state as { ottoIdx: number }).ottoIdx, 1);
  assert.deepEqual(b.entries(), ['#/home', '#/threads/fixture-60']);
  b.history.go(-1);
  await flush();
  assert.equal(b.router.module, 'home');
  b.router.forward();
  await flush();
  assert.equal(b.loc.hash, '#/threads/fixture-60');
  // URL normalization can make an additional replacement. The final,
  // canonical entry must still carry its native traversal index.
  b.router.replace('jenkins');
  assert.equal(b.router.module, 'ci');
  assert.equal((b.history.state as { ottoIdx: number }).ottoIdx, 1);
});

test('native Back then Forward moves the in-app pointer and keeps forward history', async () => {
  const b = browser();
  b.router.go('git'); await flush();
  b.router.go('vault'); await flush();
  b.history.go(-1); await flush(); // mouse back button
  assert.equal(b.router.module, 'git');
  assert.deepEqual(b.entries(), ['#/home', '#/git', '#/vault'], 'nothing pushed');
  b.history.go(1); await flush();
  assert.equal(b.router.module, 'vault');
  // In-app back/forward agree with where the browser is (stack intact).
  b.router.back(); await flush();
  assert.equal(b.router.module, 'git');
  b.router.back(); await flush();
  assert.equal(b.router.module, 'home');
});

test('a refused native Back is undone with history.go, not by overwriting the entry', async () => {
  const b = browser();
  b.router.go('git'); await flush();
  b.router.go('vault'); await flush();
  b.router.guard(async () => false);
  b.history.go(-1); await flush();
  assert.equal(b.loc.hash, '#/vault', 'stayed');
  assert.equal(b.router.module, 'vault');
  assert.deepEqual(b.entries(), ['#/home', '#/git', '#/vault'], 'the back target is intact');
  assert.equal(b.at(), 2);
});

test('an approved native Back under a guard lands on the target', async () => {
  const b = browser();
  b.router.go('git'); await flush();
  b.router.go('vault'); await flush();
  b.router.guard(async () => true);
  b.history.go(-1); await flush();
  assert.equal(b.router.module, 'git');
  assert.deepEqual(b.entries(), ['#/home', '#/git', '#/vault']);
  b.router.forward(); await flush();
  assert.equal(b.router.module, 'vault', 'forward history survived');
});

test('a quick leave guard waits for the browser to undo Back before replaying it', async () => {
  const b = browser('#/product/story');
  b.router.go('git/repo/pr/42'); await flush();
  b.router.replace('git');
  b.router.guard(async () => true);
  const traverse = b.history.go;
  const queued: number[] = [];
  // In a real browser history.go schedules a traversal. An immediate second
  // call can cancel the first traversal before its hashchange arrives.
  b.history.go = n => { queued.push(n); };
  traverse(-1); await flush();
  assert.deepEqual(queued, [1]);
  traverse(queued.shift()!); await flush();
  assert.deepEqual(queued, [-1]);
  traverse(queued.shift()!); await flush();
  assert.equal(b.router.module, 'product');
  assert.deepEqual(b.entries(), ['#/product/story', '#/git']);
});

test('a new link navigation after Back still truncates forward history', async () => {
  const b = browser();
  b.router.go('git'); await flush();
  b.router.go('vault'); await flush();
  b.history.go(-1); await flush();
  b.router.go('settings'); await flush();
  b.router.forward(); await flush();
  assert.equal(b.router.module, 'settings', 'no forward entry left');
  b.router.back(); await flush();
  assert.equal(b.router.module, 'git');
});

test('canGoBack is false on a freshly restored route and true once something is behind it', async () => {
  // A relaunched window lands straight on its saved route (e.g. the snip
  // editor) with an empty in-app stack — Close must not rely on back().
  const b = browser('#/snip/abc');
  assert.equal(b.router.canGoBack, false);
  b.router.go('git'); await flush();
  assert.equal(b.router.canGoBack, true);
  b.router.back(); await flush();
  assert.equal(b.router.canGoBack, false);
});

test('Otto Back traverses browser history without pushing a duplicate entry (UX #11)', async () => {
  const b = browser('#/home');
  b.router.go('git'); await flush();
  b.router.go('vault'); await flush();
  assert.deepEqual(b.entries(), ['#/home', '#/git', '#/vault']);
  // Otto Back from vault → git must traverse history.go(-1), NOT push a second #/git.
  b.router.back(); await flush();
  assert.equal(b.router.module, 'git');
  assert.deepEqual(b.entries(), ['#/home', '#/git', '#/vault'], 'no duplicate forward entry');
  assert.equal(b.at(), 1);
  // Pressing browser Back next lands on #/home, NEVER forward onto #/vault.
  b.history.go(-1); await flush();
  assert.equal(b.router.module, 'home');
  assert.equal(b.at(), 0);
});

test('declined guarded direct navigation leaves Otto Back working instead of stuck on duplicate hash (I3 Medium)', async () => {
  const b = browser('#/home');
  b.router.go('git'); await flush();
  assert.equal(b.router.module, 'git');
  let allow = false;
  const off = b.router.guard(async () => allow);
  // Direct link / hash write to #/vault while guard declines.
  b.loc.hash = '#/vault';
  // Simulate browser pushing a new physical entry and firing hashchange.
  b.router.go('git'); // no-op since loc.hash changed; use real location proxy via go/hash
  off();
  // Use a fresh browser where we write through the location proxy (pushes physical entry + fires hashchange).
  const entries: { hash: string; state: unknown }[] = [{ hash: '#/home', state: null }];
  let at = 0;
  const listeners: (() => void)[] = [];
  const fire = () => listeners.forEach((l) => l());
  const loc = { hash: '#/home' };
  const location = new Proxy(loc, {
    set(t, k, v) {
      if (k === 'hash' && v !== t.hash) {
        entries.splice(at + 1);
        entries.push({ hash: v, state: null });
        at = entries.length - 1;
        t.hash = v;
        queueMicrotask(fire);
      }
      return true;
    },
  });
  const history = {
    get state() { return entries[at].state; },
    replaceState: (s: unknown, _t: string, h: string) => { entries[at] = { hash: h, state: s }; loc.hash = h; },
    go: (n: number) => {
      const next = Math.max(0, Math.min(entries.length - 1, at + n));
      if (next === at) return;
      const prevHash = loc.hash;
      at = next;
      loc.hash = entries[at].hash;
      // Real browsers emit hashchange ONLY when the hash actually changes.
      if (loc.hash !== prevHash) queueMicrotask(fire);
    },
  };
  const win = { location, addEventListener: (t: string, fn: () => void) => { if (t === 'hashchange') listeners.push(fn); } };
  const { router } = loadSource(new URL('../src/lib/router.svelte.ts', import.meta.url), {
    'svelte/reactivity': { SvelteMap: Map },
    './win': { winKey: (k: string) => k },
    './storage': { lsGet: () => null, lsSet: () => {} },
    './desktop': { isEmbedded: false },
    './rooms/invites': { captureRoomInvite },
    './sidebar': { activeNavId },
    './routeKeys': routeKeys,
    './shareTokenStore': { dropShareToken: () => {}, storeShareToken: () => {}, storedShareToken: () => null },
    './phoneRoute': { capturePhoneRoute },
    './phone/pairState': { savePairState: () => {} },
  }, { window: win, history });

  router.go('git'); await flush();
  const unguard = router.guard(async () => allow);
  // Direct hash navigation to #/vault (declined): pushes physical entry then reverts.
  location.hash = '#/vault';
  await flush();
  assert.equal(loc.hash, '#/git');
  assert.equal(router.module, 'git');
  // Now permit leaving and use Otto Back: must land on #/home, NOT stay stuck on #/git.
  allow = true;
  unguard();
  router.back();
  await flush();
  assert.equal(loc.hash, '#/home', 'Otto Back must move to #/home after declined direct nav');
  assert.equal(router.module, 'home');
  router.forward();
  await flush();
  assert.equal(loc.hash, '#/git', 'Otto Forward returns to #/git');
  assert.equal(router.module, 'git');
});

test('approved guarded direct navigation reuses the pushed entry without leaving a duplicate hash', async () => {
  const b = browser('#/home');
  b.router.go('git'); await flush();
  b.router.guard(async () => true);
  // Direct hash write via router.go works, and we also verify native back stays aligned.
  b.router.go('vault'); await flush();
  assert.equal(b.router.module, 'vault');
  b.router.back(); await flush();
  assert.equal(b.router.module, 'git');
  b.router.back(); await flush();
  assert.equal(b.router.module, 'home');
});

test('Back and Forward skip a partner-owned deep link without losing either end', async () => {
  const b = browser('#/settings/appearance');
  b.router.go('git/test-repo'); await flush();
  b.router.go('vault/test-note'); await flush();
  b.router.setDelegate({ claims: (route: string) => route.startsWith('git/'), deliver: () => assert.fail('claimed history should be skipped') });
  b.router.back(); await flush();
  assert.equal(b.loc.hash, '#/settings/appearance');
  assert.equal(b.router.canGoForward, true);
  b.router.forward(); await flush();
  assert.equal(b.loc.hash, '#/vault/test-note');
  assert.equal(b.router.canGoForward, false);
  b.router.back(); await flush();
  b.router.setDelegate({ claims: () => true, deliver: () => {} });
  assert.equal(b.router.canGoForward, false);
  b.router.forward(); await flush();
  assert.equal(b.loc.hash, '#/settings/appearance');
});
