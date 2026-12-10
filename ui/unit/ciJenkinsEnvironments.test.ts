// The Environments tab (modules/ci/jenkins/env, DESIGN §6 "Other tabs", §9):
// its kept state — the two rows compared, the releases filter and kind, the
// scroll — survives leaving and returning (memory), a reload / restart
// (disk), stays per window and per connection + job, and old entries drop by
// age; the last environments read kept on disk (bounded, dropped on a link
// change); plus the pure helpers the tab renders with.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { approvalFor, changeBy, diffLineKind, filterWords, locationText, runningIn, shortSha } from '../src/modules/ci/jenkins/env/envModel.ts';
import type { JenkinsEnvRow } from '../src/lib/api/types/jenkins-env.ts';

const STATE = new URL('../src/modules/ci/jenkins/env/envState.ts', import.meta.url);
const plain = <T>(x: T): T => JSON.parse(JSON.stringify(x));

function disk() {
  const m = new Map<string, string>();
  return { m, getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
}

/** One app start: the module fresh, on the given disk and window. */
function boot(ls: ReturnType<typeof disk>, win = 'main') {
  return loadSource(STATE, {
    '../../../../lib/storage': { lsGet: (k: string) => ls.getItem(k), lsSet: (k: string, v: string) => ls.setItem(k, v) },
    '../../../../lib/win': { winKey: (k: string) => (win === 'main' ? k : `otto_win_${win}::${k}`) },
  });
}

const place = { compare: ['Staging', 'Production'], filter: 'release, hf', kind: 'branch', scroll: 420 };

test('leaving the tab and returning keeps the compared rows, filter, kind and scroll (memory)', () => {
  const v = boot(disk());
  v.setEnvViewState('c1', 'shop/gateway', place);
  // The tab unmounts (another tab, page, session) and mounts again.
  const back = plain(v.getEnvViewState('c1', 'shop/gateway'));
  assert.deepEqual({ ...back, at: 0 }, { ...place, at: 0 });
  assert.ok(back.at > 0);
});

test('a reload or restart reads the same place back from disk', () => {
  const ls = disk();
  const v = boot(ls);
  v.setEnvViewState('c1', 'shop/gateway', place);
  v.flushEnvViewState();
  const after = boot(ls);
  const back = plain(after.getEnvViewState('c1', 'shop/gateway'));
  assert.deepEqual(back.compare, place.compare);
  assert.equal(back.filter, 'release, hf');
  assert.equal(back.kind, 'branch');
  assert.equal(back.scroll, 420);
  // The module's "forget memory" is a reload too.
  after.forgetEnvViewStateMemoryForTests();
  assert.deepEqual(plain(after.getEnvViewState('c1', 'shop/gateway')).compare, place.compare);
});

test('state is per connection + job and per window; a new job starts fresh', () => {
  const ls = disk();
  const main = boot(ls);
  main.setEnvViewState('c1', 'shop/gateway', place);
  main.flushEnvViewState();
  assert.deepEqual(plain(main.getEnvViewState('c1', 'shop/wallet')), { compare: [], filter: null, kind: 'all', scroll: 0, at: 0 });
  assert.deepEqual(plain(main.getEnvViewState('c2', 'shop/gateway')).compare, []);
  const other = boot(ls, 'w2');
  assert.deepEqual(plain(other.getEnvViewState('c1', 'shop/gateway')).compare, []);
});

test('entries untouched for 30 days are dropped at load; unreadable disk starts fresh', () => {
  const ls = disk();
  const old = Date.now() - 31 * 24 * 3600 * 1000;
  ls.setItem('otto.ci.jenkins.env.v1', JSON.stringify({ 'c1\nold': { ...place, at: old }, 'c1\nnew': { ...place, at: Date.now() } }));
  const v = boot(ls);
  assert.deepEqual(plain(v.getEnvViewState('c1', 'old')).compare, []);
  assert.deepEqual(plain(v.getEnvViewState('c1', 'new')).compare, place.compare);
  const bad = disk();
  bad.setItem('otto.ci.jenkins.env.v1', '{not json');
  assert.deepEqual(plain(boot(bad).getEnvViewState('c1', 'x')).compare, []);
});

test('picking rows to compare toggles and keeps the last two', () => {
  const v = boot(disk());
  let p: string[] = [];
  p = plain(v.togglePick(p, 'Dev'));
  p = plain(v.togglePick(p, 'Prod'));
  assert.deepEqual(p, ['Dev', 'Prod']);
  p = plain(v.togglePick(p, 'Staging'));
  assert.deepEqual(p, ['Prod', 'Staging'], 'a third pick drops the oldest');
  p = plain(v.togglePick(p, 'Prod'));
  assert.deepEqual(p, ['Staging']);
});

const read = (job: string, readAt: number) => ({
  job,
  link: { deploy_repo: 'git@example.com:acme/deploy.git', version_file: 'values.yml', version_key: '', environments: [], releases_filter: '' },
  rows: [{ name: 'Prod', branch: `eu/prod/${job}`, path: '', version_path: 'values.yml', version: '1.0.1-12-abc1234' }],
  read_at: new Date(readAt).toISOString(),
});

test('the last environments read survives a reload; a link change drops it', () => {
  const ls = disk();
  const v = boot(ls);
  assert.equal(v.lastEnvRead('c1', 'gateway'), null);
  v.keepEnvRead('c1', 'gateway', read('gateway', Date.now()));
  v.keepEnvRead('c2', 'gateway', read('gateway', Date.now()));
  // A restart, in another window too: the rows are there at once.
  const after = boot(ls, 'w2');
  assert.equal(plain(after.lastEnvRead('c1', 'gateway')).rows[0].version, '1.0.1-12-abc1234');
  // forget(c1) (a link or presets save): c1's reads go, c2's stay.
  after.dropEnvReads('c1');
  assert.equal(boot(ls).lastEnvRead('c1', 'gateway'), null);
  assert.ok(boot(ls).lastEnvRead('c2', 'gateway'));
});

test('kept reads are bounded: the newest MAX_READS, none older than 30 days, bad disk ignored', () => {
  const ls = disk();
  const v = boot(ls);
  v.keepEnvRead('c1', 'stale', read('stale', Date.now() - 31 * 24 * 3600 * 1000));
  assert.equal(v.lastEnvRead('c1', 'stale'), null, 'too old to show');
  for (let i = 0; i <= v.MAX_READS; i++) v.keepEnvRead('c1', `job${i}`, read(`job${i}`, Date.now() - (v.MAX_READS - i) * 1000));
  assert.equal(v.lastEnvRead('c1', 'job0'), null, 'the oldest went');
  assert.ok(v.lastEnvRead('c1', `job${v.MAX_READS}`));
  assert.equal(Object.keys(JSON.parse(ls.getItem('otto.ci.jenkins.env.reads.v1')!)).length, v.MAX_READS);
  const bad = disk();
  bad.setItem('otto.ci.jenkins.env.reads.v1', '{not json');
  assert.equal(boot(bad).lastEnvRead('c1', 'x'), null);
});

const row = (name: string, source_commit?: string): JenkinsEnvRow => ({
  name,
  branch: `eu/${name}/svc`,
  path: '',
  version_path: 'values.yml',
  source_commit,
});

test('a release row runs in the environments built from its commit', () => {
  const rows = [row('Dev', 'abc1234'), row('Staging', 'abc1234'), row('Prod', 'def5678'), row('Broken')];
  const ref = { name: 'release/1.2', kind: 'branch' as const, commit: 'ABC1234ffff' + '0'.repeat(29) };
  assert.deepEqual(runningIn(ref, rows), ['Dev', 'Staging']);
  assert.deepEqual(runningIn({ ...ref, commit: '9'.repeat(40) }, rows), []);
});

test('the small formatters', () => {
  assert.equal(shortSha('0123456789abcdef'), '0123456');
  assert.equal(shortSha(undefined), '');
  assert.deepEqual(filterWords(' Release, HF ,, '), ['release', 'hf']);
  assert.equal(locationText({ branch: 'main', path: 'apps/gw' }), 'main · apps/gw');
  assert.equal(locationText({ branch: 'eu/prod/gw', path: '' }), 'eu/prod/gw');
  assert.deepEqual(['+a', '-b', ' c', '@@ -1 +1 @@', '+++ b/x', '--- a/x', 'diff --git'].map(diffLineKind), ['add', 'del', 'ctx', 'meta', 'meta', 'meta', 'meta']);
});

test('whose change: the source commit author, else the deploy commit, and the tooltip says which', () => {
  const c = (sha: string, author: string) => ({ sha, subject: 'faster checkout', author, date: '2026-05-01T10:00:00Z' });
  const row = { name: 'Production', branch: 'b', path: '', version_path: 'v', commit: c('d1d1d1d1d1', 'Deploy Bot') } as JenkinsEnvRow;
  const dep = changeBy(row)!;
  assert.equal(dep.name, 'Deploy Bot');
  assert.match(dep.title, /^Deploy commit d1d1d1d · faster checkout\nDeploy Bot · /);
  const src = changeBy({ ...row, source: c('abcabcabca', 'Ada Lovelace') })!;
  assert.equal(src.name, 'Ada Lovelace');
  assert.match(src.title, /^Source commit abcabca /);
  assert.equal(changeBy({ ...row, commit: undefined }), null);
});

test('who approved: the step naming the environment, else the last before the change, else all', () => {
  const at = (iso: string) => Date.parse(iso);
  const steps = [
    { stage: 'Approve staging', outcome: 'approved' as const, by: 'Ada Admin', at_ms: at('2026-05-01T09:00:00Z') },
    { stage: 'Gate', message: 'Deploy 1.4.1 to production EU?', outcome: 'approved' as const, by: 'Grace Hopper', at_ms: at('2026-05-01T11:00:00Z') },
    { stage: 'Gate', outcome: 'rejected' as const, by: 'Linus Nobody', at_ms: at('2026-05-01T11:30:00Z') },
    { stage: 'Deploy prod-us', outcome: 'approved' as const, by: 'Alan Turing', at_ms: at('2026-05-01T12:00:00Z') },
  ];
  // Named: every word of the environment's name in the stage or message.
  assert.equal(approvalFor('Production EU', '2026-05-01T13:00:00Z', steps)?.by, 'Grace Hopper');
  assert.equal(approvalFor('prod-us', '2026-05-01T13:00:00Z', steps)?.by, 'Alan Turing');
  assert.match(approvalFor('prod-us', undefined, steps)!.title, /in “Deploy prod-us”/);
  // Not named: the last approval at or before the row's change.
  const before = approvalFor('Production APAC', '2026-05-01T11:45:00Z', steps)!;
  assert.equal(before.by, 'Grace Hopper');
  assert.match(before.title, /^Approved the build \(the last approval before this change\)/);
  // Deployed before any approval (staging of the same build): nothing.
  assert.equal(approvalFor('QA', '2026-05-01T08:00:00Z', steps), null);
  // No change time: every approver of the build; rejections never count.
  assert.equal(approvalFor('QA', undefined, steps)?.by, 'Ada Admin, Grace Hopper, Alan Turing');
  assert.equal(approvalFor('QA', undefined, [steps[2]]), null);
  assert.equal(approvalFor('Production', undefined, []), null);
});
