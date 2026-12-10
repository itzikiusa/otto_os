// IDE Services list: live services first then alphabetical (case-insensitive), runs and
// debug sessions matched to their configuration, the Running group and folders, the
// filter, and the view each project keeps when you leave and come back.
import assert from 'node:assert/strict';
import { test } from 'node:test';

/** The module runs in its own realm: compare plain copies. */
const eq = (actual: unknown, expected: unknown, msg?: string): void => {
  const plain: unknown = JSON.parse(JSON.stringify(actual));
  if (msg === undefined) assert.deepEqual(plain, expected);
  else assert.deepEqual(plain, expected, msg);
};
import { loadSource } from './sourceHarness.ts';

function memStorage(m = new Map<string, string>()) {
  return { m, lsGet: (k: string) => m.get(k) ?? null, lsSet: (k: string, v: string) => void m.set(k, v), lsRemove: (k: string) => void m.delete(k) };
}
function load(storage = memStorage()) {
  return loadSource(new URL('../src/modules/ide/services/ideServicesModel.ts', import.meta.url), { '../../../lib/storage': storage });
}

const cfg = (id: string, name: string, runner = 'go_run', cwd = '/w/shop') => ({ id, name, runner, cwd, args: [], env_overrides: {}, inherit_shell_env: true });
const run = (id: string, config_id: string | null, status: string, extra: Record<string, unknown> = {}) =>
  ({ id, title: String(extra.title ?? config_id), runner: 'go_run', status, config_id, output: [], tests: [], ...extra });
const groupOf = (c: { cwd: string }) => c.cwd;
const names = (rows: { cfg: { name: string } }[]) => rows.map((r) => r.cfg.name);

test('live services come first, then the rest alphabetically, case-insensitive', () => {
  const m = load();
  const configs = [cfg('a', 'zeta'), cfg('b', 'Alpha'), cfg('c', 'beta'), cfg('d', 'Gamma'), cfg('e', 'delta')];
  const runs = [run('r1', 'a', 'running'), run('r2', 'd', 'running', { stopping: true }), run('r3', 'c', 'failed', { exit_code: 2 })];
  const sorted = m.sortServices(m.serviceRows(configs, runs, [], groupOf));
  eq(names(sorted), ['Gamma', 'zeta', 'Alpha', 'beta', 'delta']);
  eq(sorted.map((r: { state: string }) => r.state), ['stopping', 'running', 'idle', 'exited', 'idle']);
  assert.equal(m.stateLabel(sorted[3]), 'Exited (2)');
  assert.equal(m.stateLabel(sorted[0]), 'Stopping…');
});

test('a debugging configuration is live; a debug session that is stopping says so', () => {
  const m = load();
  const configs = [cfg('a', 'api'), cfg('b', 'billing'), cfg('c', 'cart')];
  const debugs = [
    { id: 'd1', configId: 'c', state: 'paused', stopping: false },
    { id: 'd2', configId: 'b', state: 'running', stopping: true },
  ];
  const rows = m.sortServices(m.serviceRows(configs, [], debugs, groupOf));
  eq(names(rows), ['billing', 'cart', 'api']);
  eq(rows.map((r: { state: string }) => r.state), ['stopping', 'paused', 'idle']);
});

test('each configuration gets its newest run, a live one over a newer finished one', () => {
  const m = load();
  const configs = [cfg('a', 'api'), cfg('b', 'web')];
  // Newest first, as GET /ide/runs answers.
  const runs = [run('r3', 'a', 'stopped'), run('r2', 'a', 'running'), run('r1', 'b', 'passed'), run('r0', 'b', 'failed')];
  const rows = m.serviceRows(configs, runs, [], groupOf);
  assert.equal(rows[0].run.id, 'r2');
  assert.equal(rows[1].run.id, 'r1');
  assert.equal(m.stateLabel(rows[1]), 'Exited (0)');
});

test('a run of a configuration no longer listed (a detected one since saved) matches by name', () => {
  const m = load();
  const rows = m.serviceRows([cfg('rc_1', 'api')], [run('r1', 'auto:go:api', 'running', { title: 'api' }), run('r0', 'adhoc', 'running', { title: 'other' })], [], groupOf);
  assert.equal(rows[0].run.id, 'r1');
  assert.equal(rows[0].state, 'running');
});

test('the Running group holds every live service, then folders alphabetically; filter and folds apply', () => {
  const m = load();
  const configs = [cfg('a', 'api', 'go_run', '/w/shop'), cfg('b', 'worker', 'go_run', '/w/blog'), cfg('c', 'web', 'npm', '/w/shop'), cfg('d', 'cron', 'go_run', '/w/blog')];
  const rows = m.serviceRows(configs, [run('r1', 'c', 'running')], [], groupOf);
  const label = (g: string) => g.split('/').pop();
  const flat = (items: { kind: string; id?: string; row?: { cfg: { name: string } } }[]) =>
    items.map((i) => (i.kind === 'group' ? `[${i.id}]` : i.row!.cfg.name));
  eq(flat(m.serviceItems(rows, '', [], label)), ['[live]', 'web', '[/w/blog]', 'cron', 'worker', '[/w/shop]', 'api']);
  eq(flat(m.serviceItems(rows, 'WOR', [], label)), ['[/w/blog]', 'worker']);
  eq(flat(m.serviceItems(rows, 'npm', [], label)), ['[live]', 'web'], 'the filter matches the kind');
  eq(flat(m.serviceItems(rows, 'shop', [], label)), ['[live]', 'web', '[/w/shop]', 'api'], 'and the folder');
  const folded = m.serviceItems(rows, '', ['/w/blog'], label);
  eq(flat(folded), ['[live]', 'web', '[/w/blog]', '[/w/shop]', 'api']);
  assert.equal(folded[2].count, 2);
  assert.equal(folded[2].collapsed, true);
});

test('rows in their own folder drop the "[folder]" prefix; the Running group keeps it', () => {
  const m = load();
  const configs = [cfg('a', '[shop] Go Run shop', 'go_run', '/w/shop'), cfg('b', '[shop] Go Test shop', 'go_test', '/w/shop'), cfg('c', '[shopfront] web', 'npm', '/w/shop')];
  const rows = m.serviceRows(configs, [run('r1', 'a', 'running')], [], groupOf);
  const shown = m.serviceItems(rows, '', [], (g: string) => g.split('/').pop())
    .map((i: { kind: string; id?: string; name?: string }) => (i.kind === 'group' ? `[${i.id}]` : i.name));
  eq(shown, ['[live]', '[shop] Go Run shop', '[/w/shop]', 'Go Test shop', '[shopfront] web']);
});

test('stays cheap at 500 services', () => {
  const m = load();
  const configs = Array.from({ length: 500 }, (_, i) => cfg(`c${i}`, `svc-${(i * 7919) % 500}`, 'go_run', `/w/r${i % 9}`));
  const runs = Array.from({ length: 60 }, (_, i) => run(`r${i}`, `c${i * 8}`, 'running'));
  const t0 = performance.now();
  const items = m.serviceItems(m.serviceRows(configs, runs, [], groupOf), 'svc', [], (g: string) => g);
  assert.equal(items.filter((i: { kind: string }) => i.kind === 'row').length, 500);
  assert.equal(items[0].count, 60);
  assert.ok(performance.now() - t0 < 200, 'rows, sort and groups for 500 services in under 200 ms');
});

test('leave and return: filter, selection, scroll and folds come back per project, across a reload', () => {
  const storage = memStorage();
  const m = load(storage);
  eq(m.loadServicesView('local::/w/shop'), { filter: '', selected: null, scrollTop: 0, collapsed: [] });
  m.saveServicesView('local::/w/shop', { filter: 'api', selected: 'rc_1', scrollTop: 640, collapsed: ['/w/blog'] });
  m.saveServicesView('local::/w/blog', { filter: '', selected: 'rc_9', scrollTop: 0, collapsed: ['live'] });
  // Another project's view never leaks in; a fresh module (a reload) reads the same storage.
  const again = load(storage);
  eq(again.loadServicesView('local::/w/shop'), { filter: 'api', selected: 'rc_1', scrollTop: 640, collapsed: ['/w/blog'] });
  assert.equal(again.loadServicesView('local::/w/blog').selected, 'rc_9');
  storage.m.set(again.SERVICES_VIEW_KEY, '{not json');
  assert.equal(again.loadServicesView('local::/w/shop').filter, '', 'a broken entry falls back to the defaults');
});

test('the kept views are bounded to the 40 most recent projects', () => {
  const storage = memStorage();
  const m = load(storage);
  for (let i = 0; i < 45; i++) m.saveServicesView(`p${i}`, { filter: `f${i}`, selected: null, scrollTop: 0, collapsed: [] });
  m.saveServicesView('p5', { filter: 'again', selected: null, scrollTop: 0, collapsed: [] });
  const kept = Object.keys(JSON.parse(storage.m.get(m.SERVICES_VIEW_KEY)!));
  assert.equal(kept.length, 40);
  assert.equal(kept.at(-1), 'p5');
  assert.equal(m.loadServicesView('p0').filter, '');
  assert.equal(m.loadServicesView('p44').filter, 'f44');
});
