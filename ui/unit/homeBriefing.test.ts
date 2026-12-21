import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  briefingStorageKey,
  compactBriefing,
  composeBriefing,
  defaultBriefingPrefs,
  isInQuietHours,
  readBriefingPrefs,
  writeBriefingPrefs,
  type BriefingInput,
} from '../src/modules/home/briefingModel.ts';
import type {
  JenkinsController,
  JenkinsPin,
  McpApproval,
  Notice,
  PersonalAgentListItem,
  Repo,
  ScheduledTask,
  Session,
} from '../src/lib/api/types.ts';
import type { UsageStatus } from '../src/lib/api/types/usage.ts';

function memoryStorage() {
  const map = new Map<string, string>();
  const store = {
    get length() { return map.size; },
    clear: () => map.clear(),
    getItem: (k: string) => map.get(k) ?? null,
    key: (i: number) => [...map.keys()][i] ?? null,
    removeItem: (k: string) => { map.delete(k); },
    setItem: (k: string, v: string) => { map.set(k, String(v)); },
  };
  Object.defineProperty(globalThis, 'localStorage', { value: store, configurable: true, writable: true });
  return map;
}

function baseInput(overrides: Partial<BriefingInput> = {}): BriefingInput {
  const nowMs = Date.parse('2026-12-14T09:00:00Z');
  const sinceAt = Date.parse('2026-12-13T18:00:00Z');
  return {
    scope: { user: 'u1', workspace: 'ws-a' },
    nowMs,
    sinceAt,
    prefs: defaultBriefingPrefs('UTC'),
    approvals: { status: 'ok', data: [] },
    waitingSessions: [],
    waitingThreads: [],
    runtimeWaiting: [],
    exitedSessions: [],
    activeWorkflowRuns: [],
    notices: { status: 'ok', data: [] },
    scheduled: { status: 'ok', data: [] },
    personalAgents: { status: 'ok', data: [] },
    reviews: { status: 'ok', data: { repos: [], prs: [], localReviews: [] } },
    builds: { status: 'ok', data: { controllers: [], pins: [] } },
    receipts: [],
    incidents: { status: 'ok', data: [] },
    insights: { status: 'ok', data: [] },
    usage: {
      status: 'ok',
      data: {
        status: {
          available: true, enabled: true, binary: '/bin/ch', version: '1', data_dir: '/tmp',
          retention_days: 30, metrics_interval_secs: 60, usage_rows: 10, metric_rows: 10, disk_bytes: 100,
        },
        limits: {
          generated_at: '2026-12-14T08:55:00Z',
          stale_after_secs: 3600,
          accounts: [{
            key: 'claude:default',
            provider: 'claude',
            account_id: null,
            label: 'Claude',
            source: 'default',
            status: 'ok',
            reason: null,
            plan: 'Pro',
            taken_at: '2026-12-14T08:50:00Z',
            windows: [{
              id: 'primary', name: '5-hour', window_minutes: 300,
              used_percent: 25, left_percent: 75, resets_at: '2026-12-14T12:00:00Z', reset_since_snapshot: false,
            }],
            credits: null,
            limit_reached: null,
          }],
        },
      },
    },
    ...overrides,
  };
}

test('X9: strict workspace isolation filters foreign approvals, sessions, notices, routines, repos and builds', () => {
  const foreignApproval = {
    id: 'a-other', title: 'Foreign deploy', workspace_id: 'ws-b', status: 'pending',
    created_at: '2026-12-14T07:00:00Z', server_name: 'Prod',
  } as McpApproval;
  const localApproval = {
    id: 'a-local', title: 'Local approval', workspace_id: 'ws-a', status: 'pending',
    created_at: '2026-12-14T07:30:00Z', server_name: 'Staging',
  } as McpApproval;
  const foreignSession = {
    id: 's-other', workspace_id: 'ws-b', title: 'Foreign agent', provider: 'claude',
    last_active_at: '2026-12-14T08:00:00Z', status: 'idle',
  } as Session;
  const foreignNotice = {
    id: 'n-other', created_at: '2026-12-14T08:00:00Z', read: false, kind: 'system', severity: 'error',
    title: 'Foreign task failed', body: 'Error', source_key: 'automation:scheduled_task:t-other',
    action: { type: 'open_route', route: 'scheduled-tasks/t-other/runs/r-other', workspace_id: 'ws-b' },
  } as Notice;
  const foreignTask = {
    id: 't-other', workspace_id: 'ws-b', name: 'Foreign nightly', last_status: 'error',
    last_run_at: '2026-12-14T06:00:00Z', updated_at: '2026-12-14T06:00:00Z',
  } as ScheduledTask;
  const foreignAgent = {
    id: 'pa-other', workspace_id: 'ws-b', name: 'Foreign PA', enabled: true,
    schedules: [{ id: 'sc1', enabled: true, directive: 'Check', last_run_at: '2026-12-14T07:00:00Z' }],
  } as unknown as PersonalAgentListItem;
  const localRepo = { id: 'repo-a', workspace_id: 'ws-a', name: 'alpha' } as Repo;
  const foreignRepo = { id: 'repo-b', workspace_id: 'ws-b', name: 'beta' } as Repo;
  const localCtrl = { id: 'c-a', workspace_id: 'ws-a', name: 'CI-A' } as JenkinsController;
  const foreignCtrl = { id: 'c-b', workspace_id: 'ws-b', name: 'CI-B' } as JenkinsController;
  const pins: JenkinsPin[] = [
    { controller_id: 'c-a', controller_name: 'CI-A', job: 'app/main', created_at: '2026-12-14T00:00:00Z',
      last_build: { controller_id: 'c-a', job: 'app/main', number: 12, result: 'FAILURE', building: false, timestamp: Date.parse('2026-12-14T08:10:00Z'), duration_ms: 1000, display_name: '#12', parameters: [] } },
    { controller_id: 'c-b', controller_name: 'CI-B', job: 'secret/main', created_at: '2026-12-14T00:00:00Z',
      last_build: { controller_id: 'c-b', job: 'secret/main', number: 99, result: 'FAILURE', building: false, timestamp: Date.parse('2026-12-14T08:10:00Z'), duration_ms: 1000, display_name: '#99', parameters: [] } },
  ];

  const res = composeBriefing(baseInput({
    approvals: { status: 'ok', data: [foreignApproval, localApproval] },
    waitingSessions: [foreignSession],
    notices: { status: 'ok', data: [foreignNotice] },
    scheduled: { status: 'ok', data: [foreignTask] },
    personalAgents: { status: 'ok', data: [foreignAgent] },
    reviews: {
      status: 'ok',
      data: {
        repos: [localRepo, foreignRepo],
        prs: [
          { repo: localRepo, pr: { number: 7, title: 'Local PR', state: 'open', draft: false, updated_at: '2026-12-14T08:00:00Z' } as any },
          { repo: foreignRepo, pr: { number: 8, title: 'Foreign PR', state: 'open', draft: false, updated_at: '2026-12-14T08:00:00Z' } as any },
        ],
        localReviews: [],
      },
    },
    builds: { status: 'ok', data: { controllers: [localCtrl, foreignCtrl], pins } },
  }));

  const titles = [...res.actionable, ...res.completed].map((i) => i.title);
  assert.deepEqual(
    res.actionable.map((i) => i.id).sort(),
    ['approval:a-local', 'build:c-a:app/main', 'pr:repo-a:7'],
  );
  for (const forbidden of ['Foreign deploy', 'Foreign agent', 'Foreign task failed', 'Foreign nightly', 'Foreign PA routine', 'Foreign PR', 'secret/main #99']) {
    assert.equal(titles.includes(forbidden), false, `should not leak ${forbidden}`);
  }
});

test('X9 & X10: overnight fixture deduplicates overlapping PR, approval and scheduled task notices into one line each', () => {
  const repo = { id: 'r1', workspace_id: 'ws-a', name: 'payments' } as Repo;
  const input = baseInput({
    approvals: {
      status: 'ok',
      data: [
        { id: 'ap1', title: 'Approve migration', workspace_id: 'ws-a', status: 'pending', created_at: '2026-12-14T07:00:00Z', server_name: 'DB' } as McpApproval,
        { id: 'ap1', title: 'Approve migration', workspace_id: 'ws-a', status: 'pending', created_at: '2026-12-14T07:00:00Z', server_name: 'DB' } as McpApproval,
      ],
    },
    notices: {
      status: 'ok',
      data: [
        {
          id: 'n-ap', created_at: '2026-12-14T07:00:00Z', read: false, kind: 'system', severity: 'warn',
          title: 'Approve migration', body: 'Pending', source_key: 'mcp_approval:ap1',
          action: { type: 'open_route', route: 'mcp/activity', workspace_id: 'ws-a' },
        },
        {
          id: 'n-pr', created_at: '2026-12-14T08:15:00Z', read: false, kind: 'system', severity: 'warn',
          title: 'Fix rounding PR #42', body: 'Ready for review', source_key: 'review:pr:42',
          action: { type: 'open_route', route: 'git/r1/pr/42', workspace_id: 'ws-a' },
        },
        {
          id: 'n-sched', created_at: '2026-12-14T06:05:00Z', read: false, kind: 'system', severity: 'error',
          title: 'Nightly report failed', body: 'Exit 1', source_key: 'automation:scheduled_task:task1',
          action: { type: 'open_route', route: 'scheduled-tasks/task1/runs/run9', workspace_id: 'ws-a' },
        },
      ],
    },
    scheduled: {
      status: 'ok',
      data: [{
        id: 'task1', workspace_id: 'ws-a', name: 'Nightly report', last_status: 'error',
        last_run_at: '2026-12-14T06:05:00Z', updated_at: '2026-12-14T06:05:00Z',
      } as ScheduledTask],
    },
    reviews: {
      status: 'ok',
      data: {
        repos: [repo],
        prs: [{ repo, pr: { number: 42, title: 'Fix rounding', state: 'open', draft: false, updated_at: '2026-12-14T08:15:00Z' } as any }],
        localReviews: [],
      },
    },
  });

  const first = composeBriefing(input);
  const second = composeBriefing(input);
  assert.deepEqual(first.actionable.map((i) => i.id), ['approval:ap1', 'scheduled:task1', 'pr:r1:42']);
  assert.deepEqual(first.actionable.map((i) => i.id), second.actionable.map((i) => i.id));
});

test('X9: missing usage quota, stale readings, or failed sources never produce a clean slate', () => {
  const missingUsage = composeBriefing(baseInput({
    usage: { status: 'ok', data: { status: { available: false, enabled: false } as UsageStatus, limits: { generated_at: '2026-12-14T09:00:00Z', stale_after_secs: 3600, accounts: [] } } },
  }));
  assert.equal(missingUsage.cleanSlate, false);
  assert.equal(missingUsage.hasDegradedSource, true);
  assert.equal(missingUsage.sources.find((s) => s.id === 'usage')?.status, 'unavailable');
  assert.equal(missingUsage.usage[0]?.badge, 'Unavailable');

  const staleQuota = composeBriefing(baseInput({
    usage: {
      status: 'ok',
      data: {
        status: { available: true, enabled: true } as UsageStatus,
        limits: {
          generated_at: '2026-12-14T09:00:00Z',
          stale_after_secs: 3600,
          accounts: [{
            key: 'codex:default', provider: 'codex', account_id: null, label: 'Codex', source: 'default',
            status: 'stale', reason: 'Snapshot is 6 hours old', plan: null, taken_at: '2026-12-14T03:00:00Z',
            windows: [{ id: 'primary', name: '5-hour', window_minutes: 300, used_percent: 40, left_percent: 60, resets_at: null, reset_since_snapshot: false }],
            credits: null, limit_reached: null,
          }],
        },
      },
    },
  }));
  assert.equal(staleQuota.cleanSlate, false);
  assert.equal(staleQuota.sources.find((s) => s.id === 'usage')?.status, 'stale');
  assert.equal(staleQuota.usage[0]?.badge, 'Stale');

  const failedReviews = composeBriefing(baseInput({
    reviews: { status: 'error', detail: 'HTTP 503', data: { repos: [], prs: [], localReviews: [] } },
  }));
  assert.equal(failedReviews.cleanSlate, false);
  assert.equal(failedReviews.hasDegradedSource, true);

  const healthyEmpty = composeBriefing(baseInput());
  assert.equal(healthyEmpty.cleanSlate, true);
  assert.equal(healthyEmpty.hasDegradedSource, false);
});

test('X10: snooze and dismiss are revision-scoped and a completed review clears after refresh', () => {
  const repo = { id: 'r1', workspace_id: 'ws-a', name: 'core' } as Repo;
  const openPr = { repo, pr: { number: 10, title: 'Add health check', state: 'open', draft: false, updated_at: '2026-12-14T08:00:00Z' } as any };
  const initial = composeBriefing(baseInput({
    reviews: { status: 'ok', data: { repos: [repo], prs: [openPr], localReviews: [] } },
  }));
  assert.equal(initial.actionable.length, 1);
  const prItem = initial.actionable[0];

  // Snooze hides this revision until expiry
  const snoozedPrefs = {
    ...defaultBriefingPrefs('UTC'),
    snoozed: { [prItem.id]: { revision: prItem.revision, until: Date.parse('2026-12-14T09:15:00Z') } },
  };
  const whileSnoozed = composeBriefing(baseInput({
    prefs: snoozedPrefs,
    reviews: { status: 'ok', data: { repos: [repo], prs: [openPr], localReviews: [] } },
  }));
  assert.equal(whileSnoozed.actionable.length, 0);
  assert.equal(whileSnoozed.snoozed.length, 1);

  // Dismiss hides this revision, but a newer PR revision resurfaces it
  const dismissedPrefs = {
    ...defaultBriefingPrefs('UTC'),
    dismissed: { [prItem.id]: prItem.revision },
  };
  const whileDismissed = composeBriefing(baseInput({
    prefs: dismissedPrefs,
    reviews: { status: 'ok', data: { repos: [repo], prs: [openPr], localReviews: [] } },
  }));
  assert.equal(whileDismissed.actionable.length, 0);
  assert.equal(whileDismissed.dismissed.length, 1);

  const updatedPr = { repo, pr: { ...openPr.pr, updated_at: '2026-12-14T08:45:00Z' } };
  const resurfaced = composeBriefing(baseInput({
    prefs: dismissedPrefs,
    reviews: { status: 'ok', data: { repos: [repo], prs: [updatedPr], localReviews: [] } },
  }));
  assert.equal(resurfaced.actionable.length, 1);

  // Completed / approved review clears from actionable after refresh
  const approvedPr = { repo, pr: { ...updatedPr.pr, review: { status: 'approved' } } };
  const afterRefresh = composeBriefing(baseInput({
    reviews: { status: 'ok', data: { repos: [repo], prs: [approvedPr], localReviews: [] } },
  }));
  assert.equal(afterRefresh.actionable.length, 0);
  assert.deepEqual(afterRefresh.completed.map((i) => i.id), ['pr:r1:10']);
});

test('X10: quiet hours honor IANA timezone and prefs persist per user+workspace without private payloads', () => {
  const store = memoryStorage();
  const scopeA = { user: 'u1', workspace: 'ws-a' };
  const scopeB = { user: 'u1', workspace: 'ws-b' };
  const prefs = {
    lastOpenedAt: Date.parse('2026-12-14T07:00:00Z'),
    dismissed: { 'pr:r1:10': 'pr:r1:10:rev1' },
    snoozed: { 'build:c1:job': { revision: 'rev2', until: Date.parse('2026-12-14T10:00:00Z') } },
    timezone: 'America/New_York',
    quietHours: { enabled: true, start: '22:00', end: '08:00' },
  };
  assert.equal(writeBriefingPrefs(scopeA, prefs, Date.parse('2026-12-14T09:00:00Z')), true);
  assert.deepEqual(readBriefingPrefs(scopeA, Date.parse('2026-12-14T09:00:00Z')), prefs);
  // Workspace B stays completely isolated
  assert.equal(readBriefingPrefs(scopeB, Date.parse('2026-12-14T09:00:00Z')).lastOpenedAt, null);
  assert.deepEqual(readBriefingPrefs(scopeB, Date.parse('2026-12-14T09:00:00Z')).dismissed, {});

  // 04:00 UTC in December = 23:00 EST (inside 22:00..08:00 quiet hours)
  assert.equal(isInQuietHours(Date.parse('2026-12-14T04:00:00Z'), prefs), true);
  // 15:00 UTC in December = 10:00 EST (outside 22:00..08:00 quiet hours)
  assert.equal(isInQuietHours(Date.parse('2026-12-14T15:00:00Z'), prefs), false);

  const raw = store.get(briefingStorageKey(scopeA)) ?? '';
  assert.ok(raw.includes('pr:r1:10'));
  assert.equal(raw.includes('secret'), false);
});

test('X9: 7+ sampled repositories or 10-PR truncation marks reviews partial and prevents a false clean slate', () => {
  const repos = Array.from({ length: 7 }, (_, i) => ({ id: `repo-${i + 1}`, workspace_id: 'ws-a', name: `svc-${i + 1}` } as Repo));
  const sampled = composeBriefing(baseInput({
    reviews: {
      status: 'ok',
      data: {
        repos,
        prs: [],
        localReviews: [],
        scope: { checkedPrRepos: 6, totalPrRepos: 7, checkedLocalRepos: 6, totalLocalRepos: 7, truncatedPrRepos: 0, prPageSize: 10 },
      },
    },
  }));
  const src = sampled.sources.find((s) => s.id === 'reviews');
  assert.equal(src?.status, 'partial');
  assert.match(src?.detail ?? '', /Checked 6 of 7 repositories/);
  assert.equal(sampled.hasDegradedSource, true);
  assert.equal(sampled.cleanSlate, false);

  const truncated = composeBriefing(baseInput({
    reviews: {
      status: 'ok',
      data: {
        repos: repos.slice(0, 2),
        prs: [],
        localReviews: [],
        scope: { checkedPrRepos: 2, totalPrRepos: 2, checkedLocalRepos: 2, totalLocalRepos: 2, truncatedPrRepos: 1, prPageSize: 10 },
      },
    },
  }));
  const truncSrc = truncated.sources.find((s) => s.id === 'reviews');
  assert.equal(truncSrc?.status, 'partial');
  assert.match(truncSrc?.detail ?? '', /hit the 10-PR limit/);
  assert.equal(truncated.cleanSlate, false);
});

test('compact sign-out digest excludes old changes but never hides failed source coverage', () => {
  const sinceAt = Date.parse('2026-12-14T06:00:00Z');
  const approvals = ['05', '07'].map(hour => ({
    id: hour, title: 'Review ' + hour, workspace_id: 'ws-a', status: 'pending',
    created_at: '2026-12-14T' + hour + ':00:00Z',
  } as McpApproval));
  const input = baseInput({ sinceAt, approvals: { status: 'ok', data: approvals } });
  const digest = compactBriefing(composeBriefing(input));
  assert.equal(digest.hideSources, true);
  assert.deepEqual(digest.changes.filter(i => i.category === 'approval').map(i => i.title), ['Review 07']);
  input.reviews.status = 'error';
  assert.equal(compactBriefing(composeBriefing(input)).hideSources, false);
});
