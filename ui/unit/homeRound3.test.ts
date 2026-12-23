// Home, round 3: threads reach Home (Today's "Needs you" / "Working" and the
// Agents widget), the first-visit seed only places widgets that have data,
// and the ⌘K snip entry is offered only where it can work. Zoom-in-place (no
// second mount, no re-fetch) is proven in e2e/desktop-home.spec.ts.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { loadSource } from './sourceHarness.ts';
import * as workflowRun from '../src/modules/home/homeWorkflowRun.ts';

const src = (p: string) => new URL(`../src/${p}`, import.meta.url);
const read = (p: string) => readFileSync(src(p), 'utf8');
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));

const buckets = loadSource(src('lib/stores/sessionBuckets.ts'), {});
const threads = loadSource(src('modules/home/homeThreads.ts'), { '../../lib/stores/sessionBuckets': buckets });

const s = (id: string, meta: Record<string, unknown> = {}, extra: Record<string, unknown> = {}) =>
  ({ id, kind: 'agent', archived: false, workspace_id: 'w', title: id, meta, ...extra }) as never;

test('threadSessions lists Threads-scope sessions once — delegated children included, background/archived/connections not', () => {
  const list = [
    s('agent'),
    s('t1', { surface: 'threads' }),
    s('child', { delegated_by: 't1' }),
    s('bg', { surface: 'threads', source: 'workflow' }),
    s('gone', { surface: 'threads' }, { archived: true }),
    s('conn', { surface: 'threads' }, { kind: 'connection' }),
    s('back', { surface: 'agents', delegated_by: 't1' }),
    s('dock', { surface: 'threads', threads_terminal: true }), // a terminal-dock shell opens on Agents
  ];
  const pool = new Map(list.map((x: { id: string }) => [x.id, x]));
  assert.deepEqual(plain(threads.threadSessions(list, pool).map((x: { id: string }) => x.id)), ['t1', 'child']);
  assert.deepEqual(plain(threads.threadSessions(undefined, undefined)), []);
});

test('a thread opens on #/threads/<id>; unlisted runtime waits never go negative', () => {
  assert.equal(threads.threadRoute('a b'), 'threads/a%20b');
  assert.equal(threads.unlistedWaiting(3, 1), 2);
  assert.equal(threads.unlistedWaiting(1, 2), 0);
  assert.equal(threads.unlistedWaiting(undefined, 0), 0);
});

test('Today lists a waiting thread (labelled, opening Threads) and counts the unlisted ones', () => {
  const routes: string[] = [];
  const t1 = s('t1', { surface: 'threads' }, { provider: 'codex', cwd: '/p/app', last_active_at: '2026-11-20T10:00:00Z' });
  const ws = {
    currentId: 'w', listSettled: true, foregroundActive: [], activeSessions: [t1], sessionById: new Map([['t1', t1]]),
    needsYou: { t1: true }, statusMap: {}, activeWorkflowRuns: [{
      workflow_id: 'w/1', run_id: 'r 1', workflow_name: 'Build', current_step: 'Release',
      status: 'running', nodes_total: 4, nodes_done: 2, waiting_approval: true,
      overview: { state: 'needs_you', attention: [], steps_done: 1, steps_total: 3 },
    }, {
      run_id: 'queued', status: 'pending',
    }, {
      run_id: 'paused', status: 'canceled', overview: { state: 'paused', attention: [] },
    }], threadsNeedsYouCount: 3,
  };
  const { today, filterWork } = loadSource(src('modules/home/today.svelte.ts'), {
    '../../lib/api/client': { api: {} }, '../../lib/api/design': {}, '../../lib/api/mcp': { mcpCpApi: {} }, '../../lib/api/scheduledTasks': {},
    svelte: { untrack: <T>(fn: () => T) => fn() },
    '../../lib/router.svelte': { router: { go: (r: string) => routes.push(r) } },
    '../../lib/stores/auth.svelte': { auth: {} },
    '../../lib/stores/notifications.svelte': { notifications: { notices: [] } },
    '../../lib/stores/resource-access.svelte': { resourceAccess: {} },
    '../../lib/stores/workspace.svelte': { ws },
    '../../lib/toast.svelte': { toasts: {} },
    '../../lib/plural': { plural: (n: number, w: string) => `${n} ${w}s` },
    '../../lib/stores/runtimeAttention.svelte': { runtimeWaiting: () => [] },
    './homeWorkflowRun': workflowRun,
    './homeThreads': threads,
    './boxes/poll': { livePoll: () => ({}) },
  });
  const rows = today.needs.filter((r: { id: string }) => r.id.startsWith('thread'));
  assert.deepEqual(plain(rows.map((r: { id: string; detail: string; title: string }) => [r.id, r.detail, r.title])), [
    ['thread:t1', 'Thread · waiting for your input', 't1'],
    ['threads:waiting', 'Threads', '2 threads waiting on you'],
  ]);
  assert.equal(filterWork(today.needs, 'APP   codex Thread')[0].id, 'thread:t1');
  assert.equal(filterWork(today.needs, 'APP Claude').length, 0);
  assert.equal(filterWork(today.needs, 'workflow release')[0].id, 'run:r 1');
  rows[0].open();
  assert.deepEqual(routes, ['threads/t1']);
  // A run that waits for an approval is listed with what needs you, not as work.
  const run = today.needs.find((r: { id: string }) => r.id === 'run:r 1');
  assert.equal(today.running.length, 0, 'queued and paused workflows do not count as working');
  assert.equal(today.needsCount, 4, 'the headline counts the threads behind "2 threads waiting on you"');
  assert.equal(run.step, 'Step 2 of 3');
  assert.equal(run.word, 'Approval');
  assert.equal(run.detail, 'Awaiting approval · 1/3 steps · Release');
  run.open();
  assert.equal(routes.at(-1), 'workflows/w%2F1/runs/r%201');
});

test('a large Agents widget computes state once per unique row, then puts needs-you first, working second and recent first within each', () => {
  const sessions = Array.from({ length: 2000 }, (_, i) => s(String(i), {}, { last_active_at: new Date(i * 1000).toISOString() }));
  let reads = 0;
  const rows = threads.sessionRoster(sessions.slice(0, 1200), sessions.slice(1000), ({ id }: { id: string }) => {
    reads++;
    return { key: id === '1' ? 'needs-you' : id === '2' || id === '1500' ? 'working' : 'idle' };
  });
  assert.equal(reads, sessions.length);
  assert.equal(rows.length, sessions.length);
  assert.deepEqual(plain(rows.slice(0, 4).map(({ session }: { session: { id: string } }) => session.id)), ['1', '1500', '2', '1999']);
});

function seedModule(fail = '') {
  const calls: string[] = [];
  const mod = loadSource(src('modules/home/seed.ts'), {
    '../../lib/api/client': { api: { get: async (path: string) => {
      calls.push(path);
      if (fail && path.startsWith(fail)) throw new Error('offline');
      return path === '/k8s/clusters' ? [] : [{ id: 'd1' }, { id: 'd2' }];
    } } },
  });
  return { mod, calls };
}

test('first-visit seed: no Agents widget (the inbox lists them); Kubernetes / DB dashboard only with data', async () => {
  const { mod, calls } = seedModule();
  const all = () => true;
  const kinds = (d: unknown) => plain(mod.seedBoxes(all, d)).map((b: { kind: string }) => b.kind);
  assert.deepEqual(kinds({ clusters: false, dashboardId: null }), []);
  assert.deepEqual(kinds({ clusters: true, dashboardId: null }), ['k8s']);
  assert.deepEqual(plain(mod.seedBoxes(all, { clusters: false, dashboardId: 'd1' }))[0], { kind: 'db-dashboard', config: { dashboardId: 'd1' } });
  // RBAC still gates every kind.
  assert.deepEqual(plain(mod.seedBoxes((f: string) => f === 'database', { clusters: true, dashboardId: 'd1' })).map((b: { kind: string }) => b.kind), ['db-dashboard']);
  // The probe asks only for what the role can see, and picks the first dashboard.
  assert.deepEqual(plain(await mod.probeSeedData('w 1', all)), { clusters: false, dashboardId: 'd1' });
  assert.deepEqual(calls.sort(), ['/k8s/clusters', '/workspaces/w%201/db/dashboards']);
  calls.length = 0;
  assert.deepEqual(plain(await mod.probeSeedData(null, (f: string) => f === 'agents')), { clusters: false, dashboardId: null });
  assert.deepEqual(calls, []);
});

test('first-visit suggestions distinguish a failed read from empty results and preserve partial success', async () => {
  const all = () => true;
  assert.equal(await seedModule('/').mod.probeSeedData('w', all), null);
  assert.equal(await seedModule('/workspaces').mod.probeSeedData('w', all), null);
  assert.deepEqual(plain(await seedModule('/k8s').mod.probeSeedData('w', all)), { clusters: false, dashboardId: 'd1' });
  assert.deepEqual(plain(await seedModule().mod.probeSeedData('w', (f: string) => f === 'kubernetes')), { clusters: false, dashboardId: null });
});

test('the seed never touches a Home the person already arranged', () => {
  const home = read('modules/home/home.svelte.ts');
  assert.doesNotMatch(home, /import\(['"]\.\/seed['"]\)/);
  const body = home.slice(home.indexOf('ensureDefault(can'), home.indexOf('// ── Views'));
  assert.match(body, /if \(this\.views\.length > 0\) return;/);
  assert.match(body, /JSON\.stringify\(cur\[0\]\.boxes\) !== seeded\) return;/);
});

test('⌘K snip is registered only in the desktop app and for Agents:edit', () => {
  const sources = read('shell/paletteSources.svelte.ts');
  assert.match(sources, /\.\.\.\(isDesktopApp && auth\.can\('agents', 'edit'\) \? \[\{ id: 'core\.snip'/);
});
