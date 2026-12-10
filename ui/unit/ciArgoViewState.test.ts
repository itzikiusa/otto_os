// Kept state of the CI/CD page's Argo CD console (modules/ci/argocd/
// argoViewState.ts, DESIGN §6 row "Argo CD"): leave and return (memory),
// reload / restart (disk), per window and connection, old entries dropped,
// the tree's folded nodes per application.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const VIEW = new URL('../src/modules/ci/argocd/argoViewState.ts', import.meta.url);
const plain = <T>(x: T): T => JSON.parse(JSON.stringify(x));

function disk() {
  const m = new Map<string, string>();
  return { m, getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
}

/** One app start: the module fresh, on the given disk and window. */
function boot(ls: ReturnType<typeof disk>, win = 'main') {
  return loadSource(VIEW, {
    '../../../lib/storage': { lsGet: (k: string) => ls.getItem(k), lsSet: (k: string, v: string) => ls.setItem(k, v), lsRemove: (k: string) => ls.removeItem(k) },
    '../../../lib/win': { winKey: (k: string) => (win === 'main' ? k : `otto_win_${win}::${k}`) },
  });
}

const place = {
  app: 'team/shop-prod',
  tab: 'history',
  q: 'shop',
  chip: 'outofsync',
  folded: ['finance'],
  listScroll: 640,
  tabScroll: { history: 220 },
  logPod: 'shop/web-1',
  phoneApp: true,
};

test('leaving the page and returning keeps every part of the place (memory)', () => {
  const v = boot(disk());
  v.setArgoViewState('c1', place);
  v.toggleTreeNode('c1', 'team/shop-prod', 'rs-1');
  const back = v.getArgoViewState('c1');
  assert.deepEqual(plain({ ...back, at: 0 }), { ...place, closed: { 'team/shop-prod': ['rs-1'] }, at: 0 });
  assert.equal(v.getArgoViewState('c2').app, null, 'per connection: another one starts fresh');
});

test('a reload or restart lands in the same place (disk), defaults fill what is missing', async () => {
  const ls = disk();
  const a = boot(ls);
  a.setArgoViewState('c1', place);
  a.toggleTreeNode('c1', 'team/shop-prod', 'rs-1');
  a.setArgoViewState('c2', { app: 'solo' });
  assert.equal(ls.m.size, 0, 'nothing written per change');
  a.flushArgoViewState();
  const b = boot(ls);
  const got = b.getArgoViewState('c1');
  assert.equal(got.app, 'team/shop-prod');
  assert.equal(got.tab, 'history');
  assert.equal(got.q, 'shop');
  assert.equal(got.chip, 'outofsync');
  assert.deepEqual(plain(got.folded), ['finance']);
  assert.deepEqual(plain(got.closed), { 'team/shop-prod': ['rs-1'] });
  assert.equal(got.listScroll, 640);
  assert.deepEqual(plain(got.tabScroll), { history: 220 });
  assert.equal(got.logPod, 'shop/web-1');
  assert.equal(got.phoneApp, true);
  const two = b.getArgoViewState('c2');
  assert.equal(two.tab, 'resources');
  assert.equal(two.chip, 'all');
  // The debounce writes on its own too.
  const c = boot(ls);
  c.setArgoViewState('c3', { q: 'x' });
  await new Promise((r) => setTimeout(r, 350));
  assert.equal(JSON.parse([...ls.m.values()][0]).c3.q, 'x');
});

test('each window keeps its own place; entries older than 30 days are dropped', () => {
  const ls = disk();
  const main = boot(ls);
  const other = boot(ls, 'w2');
  main.setArgoViewState('c1', { app: 'a' });
  other.setArgoViewState('c1', { app: 'b' });
  main.flushArgoViewState();
  other.flushArgoViewState();
  assert.equal(boot(ls).getArgoViewState('c1').app, 'a');
  assert.equal(boot(ls, 'w2').getArgoViewState('c1').app, 'b');
  const old = Date.now() - 31 * 24 * 3600 * 1000;
  ls.setItem('otto.ci.argocd.view.v1', JSON.stringify({ c1: { app: 'stale', at: old }, c2: { app: 'fresh', at: Date.now() } }));
  const v = boot(ls);
  assert.equal(v.getArgoViewState('c1').app, null);
  assert.equal(v.getArgoViewState('c2').app, 'fresh');
  ls.setItem('otto.ci.argocd.view.v1', '{not json');
  assert.equal(boot(ls).getArgoViewState('c1').app, null, 'unreadable storage starts fresh');
});

test('tree folds are per application, toggle back, and only the recent applications are kept', () => {
  const v = boot(disk());
  assert.deepEqual(plain(v.toggleTreeNode('c1', 'a', 'n1')), ['n1']);
  assert.deepEqual(plain(v.toggleTreeNode('c1', 'a', 'n2')), ['n1', 'n2']);
  assert.deepEqual(plain(v.toggleTreeNode('c1', 'a', 'n1')), ['n2'], 'a second toggle opens it again');
  v.toggleTreeNode('c1', 'b', 'x');
  assert.deepEqual(plain(v.getArgoViewState('c1').closed), { a: ['n2'], b: ['x'] });
  for (let i = 0; i < v.CLOSED_APPS_MAX + 5; i++) v.toggleTreeNode('c1', `app${i}`, 'n');
  const closed = v.getArgoViewState('c1').closed;
  assert.equal(Object.keys(closed).length, v.CLOSED_APPS_MAX);
  assert.ok(closed[`app${v.CLOSED_APPS_MAX + 4}`], 'the newest is kept');
  assert.equal(closed.a, undefined, 'the oldest went first');
  // Touching an old one makes it recent again.
  v.toggleTreeNode('c1', 'app5', 'm');
  v.toggleTreeNode('c1', 'z', 'n');
  assert.ok(v.getArgoViewState('c1').closed.app5);
});

test('opening another application keeps the tab but starts its scroll and pod afresh', () => {
  const v = boot(disk());
  v.setArgoViewState('c1', { app: 'a', tab: 'logs', tabScroll: { logs: 300 }, logPod: 'ns/p' });
  v.selectArgoApp('c1', 'a');
  assert.equal(v.getArgoViewState('c1').logPod, 'ns/p', 'the same application keeps everything');
  const next = v.selectArgoApp('c1', 'b');
  assert.equal(next.app, 'b');
  assert.equal(next.tab, 'logs');
  assert.deepEqual(plain(next.tabScroll), {});
  assert.equal(next.logPod, null);
});

test('sign-out forgets memory and disk', () => {
  const ls = disk();
  const v = boot(ls);
  v.setArgoViewState('c1', { app: 'a' });
  v.flushArgoViewState();
  v.clearArgoViewState();
  assert.equal(v.getArgoViewState('c1').app, null);
  assert.equal(ls.m.size, 0);
});
