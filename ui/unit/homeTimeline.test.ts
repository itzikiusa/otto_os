import { componentFunctions } from './componentFunctions.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildTimeline,
  defaultTimelineFilter,
  filterTimeline,
  formatTimelineTime,
  type TimelineInput,
} from '../src/modules/home/timeline/model.ts';
import type { Notice, Repo, Session } from '../src/lib/api/types.ts';
import type { WorkspaceTask } from '../src/lib/workspaceTasks.ts';

function baseInput(overrides: Partial<TimelineInput> = {}): TimelineInput {
  return {
    scope: { user: 'u1', workspace: 'ws-a' },
    nowMs: Date.parse('2026-12-14T10:00:00Z'),
    permissions: { agents: true, workflows: true, git: true, ci: true, product: true, database: true, api_client: true },
    sessions: [],
    activeWorkflowRuns: [],
    workflows: [],
    repos: [],
    commits: [],
    prs: [],
    reviews: [],
    tasks: [],
    receipts: [],
    notices: [],
    sources: [],
    ...overrides,
  };
}

test('X1: issue-to-merge sample has one event per action, traceable source, and zero cross-workspace leakage', () => {
  const repoA = { id: 'repo-a', workspace_id: 'ws-a', name: 'checkout' } as Repo;
  const repoB = { id: 'repo-b', workspace_id: 'ws-b', name: 'secret-repo' } as Repo;
  const tasks: WorkspaceTask[] = [{
    id: 'task-1',
    name: 'PROJ-42 checkout fix',
    links: [
      { kind: 'product', id: 'story-42', label: 'PROJ-42 Fix rounding', uid: 'u-story' },
      { kind: 'agents', id: 'sess-a', label: 'Claude fix', uid: 'u-sess' },
      { kind: 'git', repo: 'repo-a', path: '/tmp/checkout', tab: 'pr', ref: '17', label: 'PR #17', uid: 'u-pr' },
    ],
  }];
  const sessions = [
    { id: 'sess-a', workspace_id: 'ws-a', title: 'Claude fix', provider: 'claude', status: 'exited', last_active_at: '2026-12-14T08:00:00Z', created_at: '2026-12-14T07:00:00Z', cwd: '/tmp/checkout', meta: {} } as Session,
    { id: 'sess-b', workspace_id: 'ws-b', title: 'Foreign agent', provider: 'codex', status: 'idle', last_active_at: '2026-12-14T09:00:00Z', created_at: '2026-12-14T08:30:00Z', cwd: '/tmp/secret', meta: {} } as Session,
  ];
  const built = buildTimeline(baseInput({
    repos: [repoA, repoB],
    sessions,
    tasks,
    history: {
      since: 0,
      hidden: {},
      entries: [{ id: 'h1', at: Date.parse('2026-12-14T07:00:00Z'), visit: { kind: 'task', uid: 'u-story' } }],
    },
    commits: [
      { repo: repoA, commit: { sha: 'abc1234', short_sha: 'abc1234', author: 'Maya', date: '2026-12-14T08:30:00Z', subject: 'Round cents half-even', parents: [], refs: [] } },
      { repo: repoB, commit: { sha: 'fff9999', short_sha: 'fff9999', author: 'Other', date: '2026-12-14T09:30:00Z', subject: 'Foreign commit', parents: [], refs: [] } },
    ],
    prs: [
      { repo: repoA, pr: { number: 17, title: 'Fix rounding', state: 'merged', draft: false, author: 'Maya', updated_at: '2026-12-14T09:15:00Z', source_branch: 'fix/rounding' } as any },
      { repo: repoB, pr: { number: 99, title: 'Foreign PR', state: 'open', draft: false, author: 'Other', updated_at: '2026-12-14T09:45:00Z' } as any },
    ],
    notices: [
      { id: 'n1', created_at: '2026-12-14T09:10:00Z', read: false, kind: 'system', severity: 'info', title: 'PR #17 updated', body: 'Ready', source_key: 'review:pr:17', action: { type: 'open_route', route: 'git/repo-a/pr/17', workspace_id: 'ws-a' } },
      { id: 'n2', created_at: '2026-12-14T09:12:00Z', read: false, kind: 'system', severity: 'info', title: 'PR #17 updated again', body: 'Repeated notice', source_key: 'review:pr:17', action: { type: 'open_route', route: 'git/repo-a/pr/17', workspace_id: 'ws-a' } },
      { id: 'n-foreign', created_at: '2026-12-14T09:50:00Z', read: false, kind: 'system', severity: 'warn', title: 'Foreign notice', body: 'Leak', source_key: 'automation:wf_hold:run-b', action: { type: 'open_route', route: 'workflows/wf-b/runs/run-b', workspace_id: 'ws-b' } },
    ] as Notice[],
  }));

  // Chronological newest-first: PR #17 -> Commit -> Session -> Story link (4 distinct durable events; repeated PR notices folded!)
  assert.deepEqual(
    built.events.map((e) => e.id),
    ['pr:repo-a:17', 'commit:repo-a:abc1234', 'session:sess-a', 'task-link:["product","story-42"]'],
  );
  // Zero foreign leakage
  const allText = built.events.map((e) => e.title).join(' ');
  assert.equal(allText.includes('Foreign'), false);
  // Facets populated accurately
  assert.deepEqual(built.facets.tasks, ['PROJ-42 checkout fix']);
  assert.deepEqual(built.facets.repos, ['checkout']);
  assert.ok(built.facets.persons.includes('Maya'));
  assert.deepEqual(built.facets.agents, ['claude']);

  // Filtering by task, repo, person, agent
  const byTask = filterTimeline(built.events, { ...defaultTimelineFilter(), task: 'PROJ-42 checkout fix' }, Date.parse('2026-12-14T10:00:00Z'));
  assert.deepEqual(byTask.map((e) => e.id), ['pr:repo-a:17', 'session:sess-a', 'task-link:["product","story-42"]']);
  const byAgent = filterTimeline(built.events, { ...defaultTimelineFilter(), agent: 'claude' }, Date.parse('2026-12-14T10:00:00Z'));
  assert.deepEqual(byAgent.map((e) => e.id), ['session:sess-a']);
  const byPerson = filterTimeline(built.events, { ...defaultTimelineFilter(), person: 'Maya' }, Date.parse('2026-12-14T10:00:00Z'));
  assert.deepEqual(byPerson.map((e) => e.id), ['pr:repo-a:17', 'commit:repo-a:abc1234']);
});

test('X1 & X2: permissions, missing sources, late events, time windows and timezone formatting behave deterministically', () => {
  const repoA = { id: 'repo-a', workspace_id: 'ws-a', name: 'checkout' } as Repo;
  const nowMs = Date.parse('2026-12-14T10:00:00Z');
  const built = buildTimeline(baseInput({
    nowMs,
    repos: [repoA],
    sessions: [{ id: 'live-1', workspace_id: 'ws-a', title: 'Live', provider: 'claude', status: 'idle', last_active_at: '2026-12-14T09:00:00Z', created_at: '2026-12-14T09:00:00Z', cwd: '/tmp', meta: {} } as Session],
    commits: [
      // Late historical commit (10 days ago) arrives after newer ones
      { repo: repoA, commit: { sha: 'old1', short_sha: 'old1', author: 'Maya', date: '2026-12-04T10:00:00Z', subject: 'Older change', parents: [], refs: [] } },
      { repo: repoA, commit: { sha: 'mid1', short_sha: 'mid1', author: 'Maya', date: '2026-12-11T10:00:00Z', subject: 'Midweek change', parents: [], refs: [] } },
    ],
    tasks: [{
      id: 't-missing',
      name: 'Retired task',
      links: [{ kind: 'agents', id: 'deleted-sess', label: 'Deleted session', uid: 'u-del' }],
    }],
  }));

  const deleted = built.events.find((e) => e.id === 'task-link:["agents","deleted-sess"]');
  assert.ok(deleted?.missingSource, 'missing session must be explicitly marked');

  // Time windows filter cleanly
  const win24 = filterTimeline(built.events, { ...defaultTimelineFilter(), window: '24h' }, nowMs);
  assert.equal(win24.some((e) => e.id === 'commit:repo-a:mid1'), false);
  const win7d = filterTimeline(built.events, { ...defaultTimelineFilter(), window: '7d' }, nowMs);
  assert.equal(win7d.some((e) => e.id === 'commit:repo-a:mid1'), true);
  assert.equal(win7d.some((e) => e.id === 'commit:repo-a:old1'), false);
  const win30d = filterTimeline(built.events, { ...defaultTimelineFilter(), window: '30d' }, nowMs);
  assert.equal(win30d.some((e) => e.id === 'commit:repo-a:old1'), true);

  // Permission denial hides git events completely
  const noGit = buildTimeline(baseInput({
    nowMs,
    permissions: { agents: true, git: false },
    repos: [repoA],
    commits: [{ repo: repoA, commit: { sha: 'mid1', short_sha: 'mid1', author: 'Maya', date: '2026-12-14T08:00:00Z', subject: 'Hidden', parents: [], refs: [] } }],
  }));
  assert.equal(noGit.events.length, 0);

  // Timezone change alters formatted timestamp cleanly
  const utc = formatTimelineTime(Date.parse('2026-12-14T15:30:00Z'), 'UTC');
  const ny = formatTimelineTime(Date.parse('2026-12-14T15:30:00Z'), 'America/New_York');
  assert.notEqual(utc, ny);
});

test('no user, workspace or permission must never stand in for every workspace', () => {
  const sessions = [{ id: 'other', workspace_id: 'ws-b', title: 'Unrelated', provider: 'claude',
    status: 'working', last_active_at: '2026-12-14T09:00:00Z' } as Session];
  for (const missing of [
    { scope: { user: 'u1', workspace: '' } },
    { scope: { user: '', workspace: 'ws-b' } },
    { scope: { user: 'u1', workspace: 'ws-b' }, permissions: {} },
  ]) {
    const result = buildTimeline(baseInput({ sessions, ...missing }));
    assert.deepEqual(result.events, []);
    assert.deepEqual(result.facets.agents, []);
  }
});

test('off-workspace workflows and removed session links stay unavailable with empty indexes', () => {
  const result = buildTimeline(baseInput({
    activeWorkflowRuns: [{ workflow_id: 'elsewhere', run_id: 'w', workflow_name: 'Other work',
      workspace_id: 'ws-b', nodes_total: 2, nodes_done: 0, status: 'running', started_at: '2026-12-14T09:00:00Z' }],
    tasks: [{ id: 'task', name: 'Missing', links: [{ kind: 'agents', id: 'missing', label: 'Removed' }] }],
  }));
  assert.equal(result.events.length, 1);
  assert.ok(result.events[0].missingSource);
});

test('activity requires a matching workflow workspace and Git notices respect Git access', () => {
  const run = { workflow_id: 'flow', run_id: 'run', workspace_id: 'ws-a', workflow_name: 'Release',
    status: 'running', nodes_total: 2, nodes_done: 1, started_at: '2026-12-14T09:00:00Z' } as const;
  const data = baseInput({
    workflows: [{ id: 'flow', workspace_id: 'ws-a' } as TimelineInput['workflows'][number]],
    activeWorkflowRuns: [run, { ...run, run_id: 'other', workspace_id: 'ws-b' }],
    permissions: { agents: true, workflows: true, git: false },
    notices: [{ id: 'n', created_at: run.started_at, read: false, kind: 'system', severity: 'info', title: 'Review',
      body: 'A review is ready', source_key: 'review', action: { type: 'open_route', route: 'git/repo-a/review/rev', workspace_id: 'ws-a' } } as Notice],
  });
  assert.deepEqual(buildTimeline(data).events.map(e => e.id), ['workflow-run:run']);
});

test('workflow activity uses the run state and progress excluding skipped branches', () => {
  const run = { workflow_id: 'flow', workspace_id: 'ws-a', workflow_name: 'Release',
    nodes_total: 4, nodes_done: 2, started_at: '2026-12-14T09:00:00Z' };
  const { events } = buildTimeline(baseInput({
    workflows: [{ id: 'flow', workspace_id: 'ws-a' } as TimelineInput['workflows'][number]],
    activeWorkflowRuns: [
      { ...run, run_id: 'pending', status: 'pending', nodes_done: 0 },
      { ...run, run_id: 'paused', status: 'canceled', overview: {
        rev: 2, state: 'paused', headline: '', steps_done: 1, steps_total: 3,
        attention: [], deliverables: [], elapsed_ms: 100,
        usage: { input_tokens: 0, output_tokens: 0 },
        time: { queued_ms: 0, waiting_ms: 0, with_you_ms: 0, working_ms: 100 },
        hold: { kind: 'paused', since: run.started_at, reason: 'Paused by user', node_ids: [] },
      } },
    ],
  }));
  assert.deepEqual(Object.fromEntries(events.map(e => [e.id, [e.action, e.detail]])), {
    'workflow-run:pending': ['Queued', 'Workflow run'],
    'workflow-run:paused': ['Paused', '1/3 steps'],
  });
});

test('an unvisited task is undated while repeated refreshes keep it available', () => {
  const data = baseInput({ tasks: [{ id: 'saved', name: 'Saved', links: [{ kind: 'product', id: 't', label: 'Issue' }] }] });
  const events = buildTimeline(data).events;
  assert.equal(events[0].at, 0);
  assert.deepEqual(events, buildTimeline({ ...data, nowMs: data.nowMs + 60000 }).events);
  assert.deepEqual(filterTimeline(events, defaultTimelineFilter(), data.nowMs), events);
});

test('a saved PR traces the exact head, opening and current state without assigning merge time to late notices', () => {
  const sha = '12'.repeat(20);
  const repo = { id: 'repo', name: 'service', workspace_id: 'ws-a' } as Repo;
  const created_at = '2026-12-14T08:12:00Z';
  const updated_at = '2026-12-14T09:22:00Z';
  const pr = { number: 17, title: 'Fix checkout', state: 'merged', author: 'Pat', source_branch: 'work',
    target_branch: 'main', created_at, updated_at, url: '', head_sha: sha } as const;
  const commit = { sha, short_sha: sha.slice(0, 7), author: 'Maya', date: '2026-12-14T08:00:00Z', subject: 'Fix', parents: [], refs: [] };
  const data = baseInput({
    repos: [repo], commits: [{ repo, commit }], prs: [{ repo, pr }],
    tasks: [{ id: 'one', name: 'Checkout', links: [{ kind: 'git', tab: 'pr', ref: '17', repo: repo.id, path: '/tmp/service', label: 'PR' }] }],
    notices: [{ id: 'n', created_at: '2026-12-14T09:57:00Z', read: false, kind: 'system', severity: 'info',
      title: 'Repeated update', body: 'Notice', source_key: 'review', action: { type: 'open_route', route: 'git/repo/pr/17', workspace_id: 'ws-a' } } as Notice],
  });
  const built = buildTimeline(data);
  assert.deepEqual(built.events.map(e => e.at), [updated_at, created_at, commit.date].map(Date.parse));
  assert.deepEqual(built.events.map(e => e.action), ['Merged PR', 'Opened PR', 'Committed']);
  assert.ok(built.events.every(e => e.tasks.includes('Checkout')));
  assert.deepEqual(built.events[0].target, built.events[1].target);
  assert.deepEqual(buildTimeline({ ...data, permissions: { git: false } }).events, []);
  const unrelated = { ...repo, id: 'other' };
  const other = buildTimeline({ ...data, repos: [repo, unrelated], commits: [{ repo: unrelated, commit }] });
  assert.deepEqual(other.events.find(e => e.sourceKind === 'git')?.tasks, []);
  const short = buildTimeline({ ...data, prs: [{ repo, pr: { ...pr, head_sha: sha.slice(0, 12) } }] });
  assert.deepEqual(short.events.find(e => e.sourceKind === 'git')?.tasks, []);
  const initial = buildTimeline({ ...data, prs: [{ repo, pr: { ...pr, state: 'open', updated_at: created_at } }] });
  assert.deepEqual(initial.events.map(e => e.action), ['Opened PR', 'Committed']);
});

test('clearing Recent refreshes an already open Work timeline in the same window', async () => {
  const input = baseInput({
    tasks: [{ id: 't', name: 'Plan', links: [{ kind: 'product', id: 'story', label: 'Plan change', uid: 'link' }] }],
    history: { since: 0, hidden: {}, entries: [{ id: 'v', at: 100, visit: { kind: 'task', uid: 'link' } }] },
  });
  const window = new EventTarget();
  let shown = buildTimeline(input).events[0];
  assert.equal(shown.action, 'Visited saved link');
  window.addEventListener('otto:recent', () => { shown = buildTimeline(input).events[0]; });
  const home = componentFunctions(new URL('../src/modules/home/HomeRecent.svelte', import.meta.url), ['refresh', 'clear'], {
    window, Event, scope: input.scope, revision: 0, error: '', area: null, tick: async () => {},
    confirmer: { ask: async () => true }, toasts: { success() {} },
    clearRecent() { input.history!.entries = []; return true; },
  });
  await home.clear(false);
  assert.equal(shown.action, 'Linked to task');
  assert.equal(shown.at, 0);
});

test('timeline review links open the original findings even after a newer review', () => {
  const repo = { id: 'r', workspace_id: 'ws-a', name: 'Service' } as Repo;
  const { events } = buildTimeline(baseInput({ repos: [repo], reviews: ['older', 'newer'].map((id, i) => ({
    repo, review: { id, repo_id: 'r', status: 'done', created_at: `2026-12-14T09:0${i}:00Z` } as TimelineInput['reviews'][number]['review'],
  })) }));
  assert.deepEqual(events.map(e => e.target.kind === 'route' && e.target.route), ['git/r/review/newer', 'git/r/review/older']);
});

test('an incomplete review is never presented as a successful review', () => {
  const repo = { id: 'r', workspace_id: 'ws-a', name: 'Service' } as Repo;
  const { events } = buildTimeline(baseInput({ repos: [repo], reviews: [{ repo,
    review: { id: 'r1', repo_id: 'r', status: 'done', verdict: 'incomplete', created_at: '2026-12-14T09:00:00Z' } as TimelineInput['reviews'][number]['review'],
  }] }));
  assert.deepEqual([events[0].action, events[0].tone], ['Review incomplete', 'warn']);
});

test('paused sessions without a live PTY remain reconnectable on the timeline', () => {
  const session = { id: 's', workspace_id: 'ws-a', status: 'reconnectable', provider: 'codex',
    last_active_at: '2026-12-14T09:00:00Z', live: false } as Session;
  const { events } = buildTimeline(baseInput({ sessions: [session] }));
  assert.equal(events[0].action, 'Can reconnect');
});

test('an idle session reads the same on the timeline as in its row', () => {
  const action = (extra: Partial<Session>) => buildTimeline(baseInput({ sessions: [{ id: 's', workspace_id: 'ws-a', kind: 'agent',
    status: 'idle', provider: 'agy', last_active_at: '2026-12-14T09:00:00Z', live: true, meta: {}, ...extra } as Session] })).events[0].action;
  assert.equal(action({}), 'Idle');
  assert.equal(action({ status_source: 'turns' }), 'Idle');
  assert.equal(action({ status_source: 'screen' }), 'Quiet');
  assert.equal(action({ status_source: 'screen', waiting: { kind: 'question', text: 'Which port?' } }), 'Needs you');
});
