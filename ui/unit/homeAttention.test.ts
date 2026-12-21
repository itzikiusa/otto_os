import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource, deferred } from './sourceHarness.ts';
import { abandonedTasks, deadline, impact, incidents, nextWorkday, outputSummary, pendingAdvance, rankRequests, ticketGroups } from '../src/modules/home/attention.ts';
import { activityTime, slotHolders, workerState } from '../src/modules/home/activity.ts';
import { proposalPath, proposalRows } from '../src/modules/home/proposals.ts';
import { refreshWidget, setRefreshLimit } from '../src/modules/home/boxes/widgetQueue.ts';
import { tomorrow, repoFor } from '../src/modules/home/preferences.ts';
import type { ActiveWorkflowRun, AgentTask, ImprovementEdit, MachineStatus, McpApproval, Repo, ScheduledTask, Session, Turn } from '../src/lib/api/types';
import type { TodayRow } from '../src/modules/home/today.svelte';
import type { WorkNotice } from '../src/lib/workAttention';

const now = new Date(2026, 11, 18, 16).getTime(); // Friday
const iso = (ms: number) => new Date(ms).toISOString();

test('twenty requests prioritize six waiting children, then deadline, and open only the exact request', () => {
  const opened: number[] = [];
  const requests = Array.from({ length: 20 }, (_, i) => ({
    id: 'approval:' + i, title: 'Review access', detail: 'Check this request', icon: 'shield', tone: 'warning',
    open: () => { opened.push(i); },
    approval: { id: String(i), requested_by_session_id: String(i), expires_at: iso(now + (i + 1) * 60000) } as McpApproval,
  } satisfies TodayRow));
  const children = Array.from({ length: 6 }, (_, i) => ({
    id: 'c' + i, workspace_id: 'w', kind: 'agent', provider: 'codex', title: 'Worker ' + i,
    status: 'idle', cwd: '/demo', provider_session_id: null, connection_id: null, created_by: 'operator',
    created_at: iso(now), last_active_at: iso(now), archived: false, meta: { parent_session_id: '19' },
  } satisfies Session));
  const count = impact(children, Object.fromEntries(children.map(c => [c.id, true])), []);
  const ordered = rankRequests(requests, count, now);
  assert.equal(ordered[0].workers, 6);
  ordered[0].open();
  assert.deepEqual(opened, [19]);
  const settled = ordered.filter(row => row.id !== 'approval:19');
  assert.equal(rankRequests(settled, count, now + 60000)[0].id, 'approval:1');
  assert.equal(deadline(undefined), Infinity);
  assert.equal(nextWorkday(now), new Date(2026, 11, 21, 9).getTime());
  assert.equal(tomorrow(now), new Date(2026, 11, 19).getTime());
});

test('two repositories share the linked ticket while unrelated work stays separate', () => {
  const rows = ['a', 'b', 'c'].map(id => ({ id: 'run:' + id } as TodayRow));
  const runs = ['a', 'b'].map(id => ({ run_id: id, overview: { subject: { ticket: { key: 'OPS-10' }, repo: id } } } as ActiveWorkflowRun));
  const { groups, other } = ticketGroups(rows, runs, []);
  assert.deepEqual(groups.get('OPS-10'), rows.slice(0, 2));
  assert.deepEqual(other, rows.slice(2));
  const repos = [{ path: '/app' }, { path: '/app/module' }] as Repo[];
  assert.equal(repoFor('/app/module/src', repos), repos[1]);
  assert.equal(repoFor('/apple', repos), undefined);
});

test('ten matching login failures form one incident without hiding an unrelated job', () => {
  const jobs = new Map<string, ScheduledTask>();
  const alerts = Array.from({ length: 11 }, (_, i) => {
    jobs.set(String(i), { id: String(i), workspace_id: 'w', provider: 'codex' } as ScheduledTask);
    return { label: 'Failed', workspace: 'w', revision: 'r' + i,
      notice: { body: i === 10 ? 'Compilation error' : 'Token expired', action: { type: 'open_route', route: 'scheduled-tasks/' + i + '/runs/a' } } } as WorkNotice;
  });
  assert.deepEqual(incidents(alerts, jobs).map(g => g.length), [10, 1]);
  jobs.get('1')!.provider = 'other';
  assert.deepEqual(incidents(alerts, jobs).map(g => g.length), [9, 1, 1]);
});

test('ignore thinking and empty updates, keep first failure', () => {
  const turns = [
    { role: 'assistant', ts: 'start', blocks: [{ kind: 'tool_call', name: 'read', id: 'first', result: { ok: false, text: 'missing' } },
      { kind: 'tasks', tasks: [{ status: 'in_progress' }] }] },
    { role: 'assistant', ts: 'middle', blocks: [{ kind: 'tool_call', name: 'write', id: 'second', result: { ok: false } },
      { kind: 'tasks', tasks: [{ status: 'completed' }] }] },
    { role: 'assistant', ts: 'end', blocks: [{ kind: 'thinking' }, { kind: 'text', md: ' ' }] },
  ] as Turn[];
  const summary = outputSummary(turns);
  assert.equal(summary.failure?.id, 'first');
  assert.equal(summary.latest?.at, 'middle');
});

test('a decision stays visible only while its session has not advanced', () => {
  const record = { status: 'approved', decided_at: iso(now) } as McpApproval;
  const s = { status: 'idle', last_active_at: iso(now - 10) } as Session;
  assert.ok(pendingAdvance(record, s, now));
  s.last_active_at = iso(now + 10);
  assert.equal(pendingAdvance(record, s, now), false);
  assert.equal(pendingAdvance({ ...record, consumed_at: iso(now) }, undefined, now), false);
});

test('widget refresh queue honors an adjusted cap and an abandoned view', async () => {
  setRefreshLimit(1);
  const blocked = deferred<void>();
  const calls: string[] = [];
  const run = (id: string) => async () => { calls.push(id); await blocked.promise; };
  const a = refreshWidget(run('a'));
  const b = refreshWidget(run('b'));
  const ctl = new AbortController();
  const c = refreshWidget(run('c'), ctl.signal);
  assert.deepEqual(calls, ['a']);
  ctl.abort();
  await assert.rejects(c);
  setRefreshLimit(2);
  assert.deepEqual(calls, ['a', 'b']);
  blocked.resolve();
  await Promise.all([a, b]);
  assert.deepEqual(calls, ['a', 'b']);
  setRefreshLimit(3);
});

test('restore filtered widget in place and load a saved screen layout without affecting another display', () => {
  const storage = new Map<string, string>();
  const spaces = { active: 0, setNames() {}, select(n: number) { this.active = n; } };
  const { home } = loadSource(new URL('../src/modules/home/home.svelte.ts', import.meta.url), {
    '../../lib/stores/spaces.svelte': { spaces }, '../../lib/uiCommands/homePort': { registerHomePort() {} },
    '../../lib/stores/workspace.svelte': {}, './seed': {},
  }, { localStorage: { getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => storage.set(k, v) } }, { relative: true });
  const view = home.addView();
  const a = home.addBox(view.id, 'usage', { days: 30 });
  home.addBox(view.id, 'k8s', { window: '1h' });
  assert.ok(home.bookmark('1440 × 900'));
  home.removeBox(view.id, a.id);
  home.restoreWidget();
  assert.equal(home.views[0].boxes[0].config.days, 30);
  home.compare(view.id, 7);
  assert.equal(home.views[0].boxes[0].config.days, 7);
  assert.equal(home.views[0].boxes[1].config.window, '7d');
  assert.equal(home.restoreBookmark('640 × 480'), false);
  assert.ok(home.restoreBookmark('1440 × 900'));
  assert.equal(home.views[0].boxes[1].config.window, '1h');
});

test('annotations only allow known labels and are isolated by receipt and scope', () => {
  const memory = new Map<string, string>();
  const { saveObservation, readObservations } = loadSource(new URL('../src/modules/home/preferences.ts', import.meta.url), {},
    { localStorage: { getItem: (k: string) => memory.get(k) ?? null, setItem: (k: string, v: string) => memory.set(k, v) } }, { relative: true });
  assert.equal(saveObservation('me', 'one', 'Failed', ['one', 'two']), true);
  assert.equal(saveObservation('me', 'two', 'A secret', ['one', 'two']), false);
  assert.equal(readObservations('me').one, 'Failed');
  assert.equal(readObservations('other').one, undefined);
  assert.equal(saveObservation('me', 'two', 'Succeeded', ['two']), true);
  assert.equal(readObservations('me').one, undefined);
  assert.equal(readObservations('me').two, 'Succeeded');
  memory.set('otto.receipts', 'delivered');
  assert.equal(saveObservation('me', 'two', '', ['two']), true);
  assert.equal(readObservations('me').two, undefined);
  assert.equal(memory.get('otto.receipts'), 'delivered');
});

test('build snooze stores pin identity, honors expiry and rejects an ambiguous pin', () => {
  let until = 0;
  const local = new Map<string, string>();
  let storageBlocked = false;
  const { watchBuild, matchPin, watches, reconcileBuild, buildScope } = loadSource(new URL('../src/modules/home/buildSnooze.svelte.ts', import.meta.url), {
    '../../lib/stores/auth.svelte': { auth: { can: () => true } },
    '../../lib/stores/workspace.svelte': { ws: { currentId: 'demo' } },
    '../../lib/stores/approvalFeed.svelte': { approvalFeed: { user: 'alex', until: () => until,
      setLater: (_id: string, defer: boolean, end: number) => { if (storageBlocked) return false; until = defer ? end : 0; return true; } } },
  }, { localStorage: { removeItem: (k: string) => local.delete(k), getItem: (k: string) => local.get(k) ?? null, setItem: (k: string, v: string) => local.set(k, v) } }, { relative: true });
  const pin = { controller_id: 'build', created_at: iso(now), job: 'private-job-name', last_build: { number: 20, building: true } };
  storageBlocked = true;
  assert.equal(watchBuild('approval:1', pin), false);
  assert.equal(local.size, 0);
  storageBlocked = false;
  assert.equal(watchBuild('approval:1', { ...pin, last_build: { number: 20, building: false } }), false);
  const before = Date.now();
  assert.equal(watchBuild('approval:1', pin, iso(before + 172800000)), true);
  assert.ok(until >= before + 86400000 && until <= Date.now() + 86400000);
  const expiry = Date.now() + 500000;
  assert.equal(watchBuild('approval:1', pin, iso(expiry)), true);
  assert.equal(until, expiry);
  const watch = watches()[0];
  assert.equal(matchPin(watch, [pin]), pin);
  assert.equal(matchPin(watch, [pin, { ...pin, job: 'other' }]), undefined);
  assert.equal(matchPin(watch, [{ ...pin, controller_id: 'unrelated' }]), undefined);
  assert.equal(watch.number, 20);
  assert.ok(![...local.values()].join('').includes(pin.job));
  assert.equal(matchPin(watch, [{ ...pin, created_at: iso(now + 1) }]), undefined);
  const owner = buildScope();
  assert.equal(reconcileBuild(watch, owner, { number: 21, building: false, result: 'SUCCESS' }), false);
  reconcileBuild(watch, owner, { number: 20, building: true });
  reconcileBuild(watch, 'stale', { number: 20, building: false, result: 'SUCCESS' });
  assert.equal(until, expiry);
  assert.equal(reconcileBuild(watch, owner, { number: 20, building: false, result: 'FAILURE' }), true);
  assert.equal(until, 0);
  assert.equal(watches().length, 0);
});

test('a stopped worker exposes unresolved board tasks and excludes cancelled or completed items', () => {
  const session = { id: 's', workspace_id: 'w', status: 'exited', live: false } as Session;
  const tasks = ['pending', 'in_progress', 'blocked', 'cancelled', 'completed'].map(status =>
    ({ id: status, session_id: 's', workspace_id: 'w', status } as AgentTask));
  tasks.push({ ...tasks[0], session_id: 'other' }, { ...tasks[1], workspace_id: 'other' });
  assert.deepEqual(abandonedTasks(session, tasks).map(t => t.id), ['pending', 'in_progress', 'blocked']);
  assert.deepEqual(abandonedTasks({ ...session, live: true }, tasks), []);
  assert.deepEqual(abandonedTasks({ ...session, status: 'working' }, tasks), []);
});

test('a persisted custom approval snooze uses the supplied deadline instead of fifteen minutes', () => {
  const memory = new Map<string,string>();
  const read = () => loadSource(new URL('../src/lib/stores/approvalFeed.svelte.ts', import.meta.url), {
    './auth.svelte': { auth: { me: { id: 'me' } } }, './now.svelte': { nowMinute: Date.now },
    '../storage': { lsGet: (key: string) => memory.get(key), lsSet: (k: string, v: string) => memory.set(k, v) },
  }).approvalFeed;
  const end = Date.now() + 7200000;
  assert.ok(read().setLater('approval:test', true, end));
  assert.equal(read().until('approval:test'), end);
});

test('empty successful reads come before old then new output and unreachable transcripts last', () => {
  const reads = [
    activityTime(iso(now), false), activityTime(undefined, true),
    activityTime(undefined, false), activityTime(iso(now - 60000), false),
  ];
  assert.deepEqual(reads.sort((a,b) => a-b), [-Infinity, now - 60000, now, Infinity]);
});

test('slot holders join queue and admission by id, obey workspace and use live status', () => {
  const holds = slotHolders({
    admission: { kind: 'live_ceiling', holders: [{ session_id: 'a' }, { session_id: null }] },
    queued: [{ wait: { kind: 'live_ceiling', holders: [{ session_id: 'b' }, { session_id: 'a' }] } }],
  } as MachineStatus);
  assert.deepEqual([...holds], ['a','b']);
  const session = { workspace_id: 'w', kind: 'agent', status: 'working', id: 'a' } as Session;
  assert.deepEqual(workerState(session, 'w', 'idle', holds), { idle: true, held: true, stopped: false });
  assert.deepEqual(workerState({ ...session, id: 'b' }, 'w', 'working', holds), { idle: false, held: true, stopped: false });
  assert.equal(workerState(session, 'foreign', 'idle', holds), undefined);
  assert.equal(workerState(session, 'w', 'exited', holds)?.stopped, true);
});

test('explicit sign-out records only the real user boundary, including while impersonating', async () => {
  const written = new Map<string,string>();
  const { auth } = loadSource(new URL('../src/lib/stores/auth.svelte.ts', import.meta.url), {
    '../api/client': { getImpersonationToken: () => 'test', setImpersonationToken() {}, setToken() {}, api: { post: async () => {} } },
    '../storage': { lsRemove() {}, ssRemove() {}, lsSet: (k: string, v: string) => written.set(k,v) },
  });
  auth.realUser = { id: 'admin' };
  auth.me = { id: 'impersonated' };
  const before = Date.now();
  await auth.logout();
  assert.deepEqual([...written.keys()], ['otto.home.signout.admin']);
  const time = Number(written.get('otto.home.signout.admin'));
  assert.ok(time >= before && time <= Date.now());
});

test('proposed edits require permission and scope, and Review opens the exact pending diff', () => {
  const owner = { user: 'me', workspace: 'w' };
  assert.equal(proposalPath(owner, false), '');
  assert.equal(proposalPath({ ...owner, workspace: '' }, true), '');
  assert.equal(proposalPath(owner, true), '/workspaces/w/improvement/edits?status=pending');
  const edit = { id: 'a', status: 'pending', workspace_id: 'w', target_ref: 'Build guide' } as ImprovementEdit;
  const opened: string[] = [];
  const rows = proposalRows([edit, { ...edit, id: 'b', status: 'applied' },
    { ...edit, id: 'c', workspace_id: 'elsewhere' }], 'w', id => opened.push(id));
  assert.deepEqual(rows.map(r => r.id), ['edit:a']);
  assert.equal(rows[0].kind, 'Self-improvement');
  rows[0].open();
  assert.deepEqual(opened, ['a']);
});
