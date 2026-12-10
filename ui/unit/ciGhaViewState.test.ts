// Kept state of the CI/CD page's GitHub Actions console (modules/ci/github/
// ghaViewState.ts, DESIGN §6): leave and return (memory), reload / restart
// (disk), per window and connection, old entries dropped, the Recent list.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const VIEW = new URL('../src/modules/ci/github/ghaViewState.ts', import.meta.url);
const plain = <T>(x: T): T => JSON.parse(JSON.stringify(x));

function disk() {
  const m = new Map<string, string>();
  return { m, getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
}

function boot(ls: ReturnType<typeof disk>, win = 'main') {
  return loadSource(VIEW, {
    '../../../lib/storage': { lsGet: (k: string) => ls.getItem(k), lsSet: (k: string, v: string) => ls.setItem(k, v), lsRemove: (k: string) => ls.removeItem(k) },
    '../../../lib/win': { winKey: (k: string) => (win === 'main' ? k : `otto_win_${win}::${k}`) },
  });
}

const place = {
  sel: { repo: 'acme/shop', workflow: 11, run: 901, attempt: 2, job: 5001 },
  tab: 'summary',
  q: 'deploy',
  folded: ['recent'],
  repos: ['acme/shop', 'acme/gateway'],
  open: ['build', 'deploy'],
  history: { status: 'failure', branch: 'main', actor: 'dev-a', event: 'push', q: 'fix' },
  listScroll: 480,
  tabScroll: { summary: 120, history: 300 },
  phoneRun: true,
};

test('leaving the page and returning keeps every part of the place (memory)', () => {
  const v = boot(disk());
  v.setGhaViewState('c1', place);
  assert.deepEqual(plain({ ...v.getGhaViewState('c1'), at: 0, recent: [] }), { ...place, recent: [], at: 0 });
  assert.equal(v.getGhaViewState('c2').sel, null, 'per connection: another one starts fresh');
});

test('a reload or restart lands in the same place (disk); unflushed changes are written on flush only', () => {
  const ls = disk();
  const a = boot(ls);
  a.setGhaViewState('c1', place);
  assert.equal(ls.m.size, 0, 'nothing written per change');
  a.flushGhaViewState();
  const b = boot(ls);
  const got = b.getGhaViewState('c1');
  assert.deepEqual(plain(got.sel), place.sel);
  assert.equal(got.tab, 'summary');
  assert.deepEqual(plain(got.history), place.history);
  assert.deepEqual(plain(got.open), ['build', 'deploy']);
  assert.equal(got.listScroll, 480);
  assert.equal(got.phoneRun, true);
});

test('each window keeps its own place', () => {
  const ls = disk();
  const main = boot(ls);
  main.setGhaViewState('c1', { tab: 'history' });
  main.flushGhaViewState();
  const other = boot(ls, 'w2');
  assert.equal(other.getGhaViewState('c1').tab, 'log');
});

test('entries untouched for 30 days are dropped; an unreadable store starts fresh', () => {
  const ls = disk();
  const a = boot(ls);
  ls.setItem('otto.ci.gha.view.v1', JSON.stringify({ old: { tab: 'history', at: Date.now() - a.MAX_AGE_MS - 1000 }, new: { tab: 'changes', at: Date.now() } }));
  const b = boot(ls);
  assert.equal(b.getGhaViewState('old').tab, 'log');
  assert.equal(b.getGhaViewState('new').tab, 'changes');
  ls.setItem('otto.ci.gha.view.v1', '{not json');
  assert.equal(boot(ls).getGhaViewState('new').tab, 'log');
});

test('opening a workflow puts it first in Recent (no duplicates, capped); another run starts its tabs at the top', () => {
  const v = boot(disk());
  v.setGhaViewState('c1', { tabScroll: { summary: 99 }, open: ['build'] });
  for (let i = 1; i <= v.RECENT_MAX + 3; i++) v.selectGha('c1', { repo: 'acme/shop', workflow: i, run: null, attempt: null, job: null });
  v.selectGha('c1', { repo: 'acme/shop', workflow: 5, run: null, attempt: null, job: null });
  const s = v.getGhaViewState('c1');
  assert.equal(s.recent.length, v.RECENT_MAX);
  assert.deepEqual(plain(s.recent[0]), { repo: 'acme/shop', workflow: 5 });
  assert.equal(new Set(s.recent.map((r: { workflow: number }) => r.workflow)).size, s.recent.length);
  assert.deepEqual(plain(s.tabScroll), {});
  assert.deepEqual(plain(s.open), []);
  // The same run again (a job picked): its scroll and open nodes stay.
  v.setGhaViewState('c1', { tabScroll: { log: 7 }, open: ['test'] });
  v.selectGha('c1', { repo: 'acme/shop', workflow: 5, run: null, attempt: null, job: 77 });
  assert.deepEqual(plain(v.getGhaViewState('c1').tabScroll), { log: 7 });
  assert.deepEqual(plain(v.getGhaViewState('c1').open), ['test']);
});

test('sign-out forgets memory and disk', () => {
  const ls = disk();
  const v = boot(ls);
  v.setGhaViewState('c1', place);
  v.flushGhaViewState();
  v.clearGhaViewState();
  assert.equal(ls.m.size, 0);
  assert.equal(v.getGhaViewState('c1').sel, null);
});
