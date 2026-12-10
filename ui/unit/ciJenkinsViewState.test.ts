// CI/CD page kept state (modules/ci/jenkins/jenkinsViewState.ts, DESIGN §6):
// leave and return (memory), reload / restart (disk), per window, old
// entries dropped by age, recents, and the landing rule and groups it feeds.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { landingJob } from '../src/modules/ci/jenkins/jenkinsModel.ts';
import type { JenkinsJob } from '../src/lib/api/types/jenkins.ts';

const VIEW = new URL('../src/modules/ci/jenkins/jenkinsViewState.ts', import.meta.url);
const GROUPS = new URL('../src/modules/ci/jenkins/jobGroups.ts', import.meta.url);

/** Values from the module's realm, compared as plain data. */
const plain = <T>(x: T): T => JSON.parse(JSON.stringify(x));
const keys = (rows: { key: string }[]) => Array.from(rows, (r) => r.key);

function disk() {
  const m = new Map<string, string>();
  return { m, getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
}

/** One app start: the module fresh, on the given disk and window. */
function boot(ls: ReturnType<typeof disk>, win = 'main') {
  return loadSource(VIEW, {
    '../../../lib/storage.ts': { lsGet: (k: string) => ls.getItem(k), lsSet: (k: string, v: string) => ls.setItem(k, v), lsRemove: (k: string) => ls.removeItem(k) },
    '../../../lib/win.ts': { winKey: (k: string) => (win === 'main' ? k : `otto_win_${win}::${k}`) },
  });
}

const place = {
  job: 'team/app',
  number: 42,
  stageId: 'st-7',
  tab: 'history',
  filter: 'app',
  collapsed: ['recent'],
  open: ['team'],
  listScroll: 480,
  phoneBuild: true,
  history: { search: '1.02', result: 'failure', scroll: 300, selected: 41 },
  tabScroll: { tests: 120 },
  find: { q: '1.02.03', all: true },
};

test('leaving the page and returning keeps every part of the place (memory, no disk read)', () => {
  const ls = disk();
  const v = boot(ls);
  v.setJenkinsViewState('c1', place);
  // The console unmounts and mounts again: the module (memory) lives on.
  const back = v.getJenkinsViewState('c1');
  assert.deepEqual(plain({ ...back, at: 0, recents: [] }), { ...place, at: 0, recents: [] });
  assert.equal(v.getJenkinsViewState('c2'), null, 'per connection');
});

test('a reload or restart lands in the same place (disk), and a stage of "default" stays default', () => {
  const ls = disk();
  const a = boot(ls);
  a.setJenkinsViewState('c1', place);
  a.setJenkinsViewState('c2', { job: 'solo', number: null, stageId: undefined });
  a.flushJenkinsViewState();
  const b = boot(ls);
  const got = b.getJenkinsViewState('c1');
  assert.equal(got.job, 'team/app');
  assert.equal(got.number, 42);
  assert.equal(got.stageId, 'st-7');
  assert.equal(got.tab, 'history');
  assert.deepEqual(plain(got.history), place.history);
  assert.equal(got.listScroll, 480);
  assert.equal(got.phoneBuild, true);
  assert.deepEqual(plain(got.find), { q: '1.02.03', all: true });
  assert.equal(b.getJenkinsViewState('c2').stageId, undefined);
  assert.deepEqual(plain(b.getJenkinsViewState('c2').history), { search: '', result: 'all', scroll: 0, selected: null }, 'missing parts take defaults');
});

test('writes are debounced to disk and flushed on demand', async () => {
  const ls = disk();
  const v = boot(ls);
  v.setJenkinsViewState('c1', { filter: 'a' });
  v.setJenkinsViewState('c1', { filter: 'ab' });
  assert.equal(ls.m.size, 0, 'nothing written per keystroke');
  await new Promise((r) => setTimeout(r, 350));
  assert.equal(JSON.parse([...ls.m.values()][0]).c1.filter, 'ab');
});

test('each window keeps its own place', () => {
  const ls = disk();
  const main = boot(ls, 'main');
  const second = boot(ls, 'w2');
  main.setJenkinsViewState('c1', { job: 'a' });
  second.setJenkinsViewState('c1', { job: 'b' });
  main.flushJenkinsViewState();
  second.flushJenkinsViewState();
  assert.equal(boot(ls, 'main').getJenkinsViewState('c1').job, 'a');
  assert.equal(boot(ls, 'w2').getJenkinsViewState('c1').job, 'b');
});

test('entries untouched for 30 days are dropped on load', () => {
  const ls = disk();
  const old = Date.now() - 31 * 24 * 3600 * 1000;
  ls.setItem('otto.ci.jenkins.view.v1', JSON.stringify({ old: { job: 'x', at: old }, recent: { job: 'y', at: Date.now() } }));
  const v = boot(ls);
  assert.equal(v.getJenkinsViewState('old'), null);
  assert.equal(v.getJenkinsViewState('recent').job, 'y');
});

test('the hot landing setting does not restore the saved build after a reload (the rest is kept)', () => {
  const ls = disk();
  const a = boot(ls);
  a.setJenkinsViewState('c1', place);
  a.flushJenkinsViewState();
  a.setJenkinsLanding('hot');
  assert.equal(a.getJenkinsLanding(), 'hot');
  const b = boot(ls);
  const got = b.getJenkinsViewState('c1');
  assert.equal(got.job, null);
  assert.equal(got.number, null);
  assert.equal(got.filter, 'app');
  b.setJenkinsLanding('place');
  assert.equal(boot(ls).getJenkinsViewState('c1').job, 'team/app');
});

test('recents: newest first, one row per job, at most 8', () => {
  const v = boot(disk());
  for (let i = 0; i < 10; i++) v.touchRecent('c1', { job: `j${i}`, number: i, result: 'SUCCESS', building: false });
  v.touchRecent('c1', { job: 'j5', number: 99, result: null, building: true });
  const r = v.getJenkinsViewState('c1').recents;
  assert.equal(r.length, 8);
  assert.deepEqual(Array.from(r.slice(0, 3), (x: { job: string }) => x.job), ['j5', 'j9', 'j8']);
  assert.equal(r[0].number, 99);
  assert.equal(r.filter((x: { job: string }) => x.job === 'j5').length, 1);
});

test('signing out forgets memory and disk', () => {
  const ls = disk();
  const v = boot(ls);
  v.setJenkinsViewState('c1', place);
  v.flushJenkinsViewState();
  v.clearJenkinsViewState();
  assert.equal(v.getJenkinsViewState('c1'), null);
  assert.equal(ls.m.size, 0);
});

const job = (full: string, last?: Partial<JenkinsJob['last_build']>): JenkinsJob => ({
  name: full, full_name: full, kind: 'pipeline', class: '',
  last_build: last ? { number: 1, building: false, timestamp: 1, duration_ms: 1, result: 'SUCCESS', ...last } : undefined,
});

test('landing rule: first Waiting, else first Pinned, else the latest failed or running; hot skips to the latter', () => {
  const tree = [job('calm', { timestamp: 5 }), job('broke', { result: 'FAILURE', timestamp: 3 })];
  assert.equal(landingJob(tree, ['w1', 'w2'], ['p1'], null, 'place'), 'w1');
  assert.equal(landingJob(tree, [], ['p1', 'p2'], null, 'place'), 'p1');
  assert.equal(landingJob(tree, [], [], 'calm', 'place'), 'broke', 'nothing waiting or pinned: the old rule');
  assert.equal(landingJob(tree, ['w1'], ['p1'], null, 'hot'), 'broke');
  assert.equal(landingJob([], [], [], null, 'place'), null);
});

const groups = () => loadSource(GROUPS, { './jenkinsModel': { jobLabel: (s: string) => s } });
const e = (job: string, extra = {}) => ({ job, ...extra });

test('groups: Waiting, Pinned, Recent above All jobs; empty groups left out; recent skips pinned', () => {
  const { groupRows } = groups();
  const { head, allOpen } = groupRows({ waiting: [e('a', { number: 3 })], pinned: [e('b'), e('c')], recent: [e('c'), e('d')] }, new Set(), '', 12);
  assert.deepEqual(keys(head), ['g:waiting', 'waiting:a#3', 'g:pinned', 'pinned:b#', 'pinned:c#', 'g:recent', 'recent:d#', 'g:all']);
  assert.equal(head.at(-1).count, 12);
  assert.equal(allOpen, true);
  const none = groupRows({ waiting: [], pinned: [], recent: [] }, new Set(['all']), '', 3);
  assert.deepEqual(keys(none.head), [], 'nothing above: no All jobs header, the tree is the pane');
  assert.equal(none.allOpen, true);
});

test('groups: collapsed groups keep their header; a filter shows every match and hides groups without one', () => {
  const { groupRows } = groups();
  const data = { waiting: [e('svc-gateway', { number: 1 })], pinned: [e('shop'), e('svc-orders')], recent: [e('docs')] };
  const folded = groupRows(data, new Set(['pinned', 'all']), '', null);
  assert.deepEqual(keys(folded.head), ['g:waiting', 'waiting:svc-gateway#1', 'g:pinned', 'g:recent', 'recent:docs#', 'g:all']);
  assert.equal(folded.allOpen, false);
  const typed = groupRows(data, new Set(['pinned', 'all']), 'SVC', null);
  assert.deepEqual(keys(typed.head), ['g:waiting', 'waiting:svc-gateway#1', 'g:pinned', 'pinned:svc-orders#', 'g:all']);
  assert.equal(typed.allOpen, true);
});

test('groups: a keystroke over a few hundred jobs stays well under a frame', () => {
  const { groupRows } = groups();
  const many = Array.from({ length: 400 }, (_, i) => e(`job-${i}`));
  const t0 = performance.now();
  for (let i = 0; i < 20; i++) groupRows({ waiting: many.slice(0, 20), pinned: many.slice(0, 50), recent: many.slice(0, 8) }, new Set(), `job-${i}`, 400);
  assert.ok((performance.now() - t0) / 20 < 4, 'under 4 ms a keystroke');
});
