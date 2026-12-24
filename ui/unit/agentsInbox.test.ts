import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  agentsInboxPrefsKey, byCreated, byRecent, familyRows, familyScore, keptOrder, filterInboxGroups, groupAgentSessions, sessionMatcher, nextNeedsYouSession, sessionOverview,
  sessionWorkspaceName, statusCounts, parseAgentsInboxPreferences, sessionListStatus, visibleInboxThreads, type SessionListStatus,
} from '../src/modules/agents/agentsInbox.ts';
import type { Session } from '../src/lib/api/types';
import { sortLabel, sortMenuItems, type AgentsSort } from '../src/modules/agents/agentsSort.ts';
import { SCRATCH_ID, delegatedParentId } from '../src/lib/stores/sessionBuckets.ts';
import { inboxOrder } from '../src/modules/threads/threadFamilies.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

const s = (id: string, at = '2026-11-24T00:00:00Z', extra: Partial<Session> = {}): Session =>
  ({ id, title: id, provider: 'claude', cwd: '/w/' + id, created_at: at, last_active_at: at, ...extra }) as unknown as Session;

const inWorkspace = (workspace_id: string) => ({ workspace_id });
const old = '2026-11-01T00:00:00Z';
const recent = '2026-11-02T00:00:00Z';
const latest = '2026-11-03T00:00:00Z';

test('the default order never moves a row: not on status, not on activity, and the same in both scopes', () => {
  const list = [s('a', old, inWorkspace('w1')), s('b', latest, inWorkspace('w1')), s('c', recent, inWorkspace('w1'))];
  const listWithNewActivity = list.map((x) => (x.id === 'a' ? { ...x, last_active_at: '2026-12-01T00:00:00Z' } : x));
  const ids = (status: (s: Session) => SessionListStatus) => groupAgentSessions(list, status, 'single', 'w1')[0].sessions.map((s) => s.id);
  assert.deepEqual(ids(() => 'idle'), ['b', 'c', 'a'], 'newest created first');
  assert.deepEqual(ids(() => 'idle'), ids((s) => (s.id === 'a' ? 'needs' : 'working')), 'status never moves a row');
  assert.deepEqual(ids(() => 'idle'), groupAgentSessions(listWithNewActivity, () => 'idle', 'single', 'w1')[0].sessions.map((s) => s.id));
  assert.deepEqual(ids(() => 'idle'), groupAgentSessions(list, () => 'idle', 'workspace', 'w1').find((g) => g.key === 'w1')!.sessions.map((s) => s.id));
  // Without groups, and inside each status group, new activity moves nothing either.
  for (const mode of ['none', 'status'] as const) {
    assert.deepEqual(groupAgentSessions(listWithNewActivity, () => 'idle', mode, 'w1')[0].sessions.map((s) => s.id), ['b', 'c', 'a']);
  }
});

test('a family keeps its parent’s place when a worker starts, in the default order', () => {
  const parent = s('parent', old, inWorkspace('w1'));
  const list = [parent, s('newer', recent, inWorkspace('w1'))];
  const worker = s('worker', latest, { workspace_id: 'w1', meta: { parent_session_id: 'parent' } } as Partial<Session>);
  const shown = (rows: Session[], hold = true) => {
    const sorted = groupAgentSessions(rows, () => 'idle', 'single', 'w1')[0].sessions;
    return inboxOrder(sorted, familyScore(sorted, delegatedParentId, hold), delegatedParentId).map((r) => [r.session.id, r.child]);
  };
  assert.deepEqual(shown(list), [['newer', false], ['parent', false]]);
  assert.deepEqual(shown([...list, worker]), [['newer', false], ['parent', false], ['worker', true]]);
  assert.deepEqual(shown([list[1], worker]), [['worker', false], ['newer', false]], 'a worker without its parent has its own place');
  assert.deepEqual(shown([...list, worker], false), [['parent', false], ['worker', true], ['newer', false]], 'by activity the family rises with its worker');
});

test('a nested worker is marked when its workspace is not its parent’s', () => {
  const under = (id: string, parent: string, workspace: string) => s(id, old, { workspace_id: workspace, meta: { parent_session_id: parent } } as Partial<Session>);
  const list = [s('parent', latest, inWorkspace('w1')), under('same', 'parent', 'w1'), under('away', 'parent', 'w2'), under('below', 'away', 'w2'), under('orphan', 'gone', 'w2')];
  const shown = (family: 'flat' | 'hold') => familyRows(list, family).map((r) => [r.session.id, r.child, r.away]);
  assert.deepEqual(shown('hold').sort(), [['away', true, true], ['below', true, false], ['orphan', false, false], ['parent', false, false], ['same', true, false]]);
  assert.deepEqual(shown('flat'), list.map((x) => [x.id, false, false]), 'manual order nests nothing');
});

test('a kept order holds its own rows as given and the others by creation, whatever their activity', () => {
  const own = [s('z', old), s('y', latest)];
  const older = s('older', old, { created_at: old, last_active_at: latest }), newer = s('newer', old, { created_at: recent, last_active_at: old });
  assert.deepEqual(keptOrder(own, [older, newer]).map((x) => x.id), ['z', 'y', 'newer', 'older']);
});

test('the counts cover every listed session once, and stay at zero when nothing waits or works', () => {
  const [a, b, c] = [s('a', old, inWorkspace('w1')), s('b', old, inWorkspace('w2')), s('c', old, inWorkspace('w2'))];
  const cls: Record<string, 'needs' | 'working' | 'failed'> = { a: 'needs', b: 'working', c: 'failed' };
  assert.deepEqual(statusCounts([a, b, c], (x) => cls[x.id]), { needs: 1, working: 1 });
  assert.deepEqual(statusCounts([], () => 'needs'), { needs: 0, working: 0 });
});

test('a session is named by its workspace, and a scratch session by "No workspace"', () => {
  const byId = new Map([['w1', { name: 'otto_os' }]]);
  assert.equal(sessionWorkspaceName('w1', byId), 'otto_os');
  assert.equal(sessionWorkspaceName(SCRATCH_ID, byId), 'No workspace');
  assert.equal(sessionWorkspaceName(null, byId), 'No workspace');
  assert.equal(sessionWorkspaceName('gone', byId), 'Workspace');
});

test('recent activity: needs you, working, idle, then done; newest first within each status', () => {
  const status: Record<string, SessionListStatus> = { a: 'idle', b: 'working', c: 'done', d: 'needs', e: 'idle', f: 'done', g: 'working' };
  const list = [s('a', old), s('b', old), s('c', old), s('d', old), s('e', latest), s('f', latest), s('g', recent)].map((x) => ({ ...x, workspace_id: 'w1' }));
  const [group] = groupAgentSessions(list, (x) => status[x.id], 'single', 'w1', false, undefined, 'recent');
  assert.deepEqual([group.kind, group.key], ['workspace', 'w1']);
  assert.deepEqual(group.sessions.map((x) => x.id), ['d', 'g', 'b', 'e', 'a', 'f', 'c']);
});

test('six working sessions are one list, in order, under their workspace', () => {
  const list = ['a', 'b', 'c', 'd', 'e', 'f'].map((id) => s(id, undefined, inWorkspace('w1')));
  const groups = groupAgentSessions(list, () => 'working', 'single', 'w1');
  assert.equal(groups.length, 1);
  assert.deepEqual([groups[0].kind, groups[0].key], ['workspace', 'w1']);
  assert.deepEqual(groups[0].sessions, list);
});

test('one workspace shown: its heading stays above its rows in every order, "No workspace" last', () => {
  const list = [s('x', latest, inWorkspace(SCRATCH_ID)), s('a', old, inWorkspace('w1')), s('b', recent, inWorkspace('w1'))];
  const name = (id: string) => (id === SCRATCH_ID ? 'No workspace' : 'otto_os');
  const shown = (keep: boolean, order: 'fixed' | 'recent') => groupAgentSessions(list, (x) => (x.id === 'a' ? 'needs' : 'idle'), 'single', 'w1', keep, name, order)
    .map((g) => [g.kind, g.key, g.sessions.map((x) => x.id)]);
  const under = (rows: string[]) => [['workspace', 'w1', rows], ['workspace', SCRATCH_ID, ['x']]];
  assert.deepEqual(shown(false, 'fixed'), under(['b', 'a']));
  assert.deepEqual(shown(false, 'recent'), under(['a', 'b']), 'the person asked for activity: what needs them leads');
  assert.deepEqual(shown(true, 'fixed'), under(['a', 'b']), 'a manual or token order is kept as given');
});

test('an explicit manual or token sort keeps its input order whatever the status in single-workspace scope', () => {
  const [group] = groupAgentSessions([s('z', old), s('y', latest), s('x', recent)], (x) => (x.id === 'x' ? 'needs' : 'idle'), 'single', 'w1', true);
  assert.deepEqual(group.sessions.map((x) => x.id), ['z', 'y', 'x']);
});

test('workspace mode: stable alphabetical workspace order (no current-workspace hoisting) and stable created_at desc within each group', () => {
  const list = [
    s('a-old', latest, { workspace_id: 'ws-z', created_at: old }),
    s('b-mid', old, { workspace_id: 'ws-a', created_at: recent }),
    s('a-new', old, { workspace_id: 'ws-z', created_at: latest }),
    s('a-mid', latest, { workspace_id: 'ws-z', created_at: recent }),
    s('scratch', old, { workspace_id: SCRATCH_ID, created_at: old }),
  ];
  const labels: Record<string, string> = { 'ws-a': 'Beta', 'ws-z': 'Alpha', [SCRATCH_ID]: 'No workspace' };
  const labelOf = (id: string) => labels[id] ?? id;
  const statusA: Record<string, SessionListStatus> = { 'a-old': 'needs', 'a-mid': 'working', 'a-new': 'idle', 'b-mid': 'done' };
  const statusB: Record<string, SessionListStatus> = { 'a-old': 'idle', 'a-mid': 'done', 'a-new': 'needs', 'b-mid': 'working' };

  const g1 = groupAgentSessions(list, (x) => statusA[x.id] ?? 'idle', 'workspace', 'ws-a', false, labelOf);
  const g2 = groupAgentSessions(list, (x) => statusB[x.id] ?? 'idle', 'workspace', 'ws-z', false, labelOf);
  const expected = [
    ['workspace', 'ws-z', ['a-new', 'a-mid', 'a-old']],
    ['workspace', 'ws-a', ['b-mid']],
    ['workspace', SCRATCH_ID, ['scratch']],
  ];
  assert.deepEqual(g1.map(({ kind, key, sessions }) => [kind, key, sessions.map((x) => x.id)]), expected);
  assert.deepEqual(g2.map(({ kind, key, sessions }) => [kind, key, sessions.map((x) => x.id)]), expected, 'switching active workspace or status never reshuffles groups or rows');

  // Falls back to workspace id when workspaceLabel is omitted, and tie-breaks equal labels by id.
  const byId = groupAgentSessions(
    [s('s1', old, { workspace_id: 'w2' }), s('s2', old, { workspace_id: 'w1' })],
    () => 'idle', 'workspace', 'w2',
  );
  assert.deepEqual(byId.map((g) => g.key), ['w1', 'w2']);
  const tie = groupAgentSessions(
    [s('s1', old, { workspace_id: 'w2' }), s('s2', old, { workspace_id: 'w1' })],
    () => 'idle', 'workspace', 'w2', false, () => 'Same',
  );
  assert.deepEqual(tie.map((g) => g.key), ['w1', 'w2']);
});

test('byCreated sorts newest created_at first and breaks ties by id regardless of last_active_at', () => {
  const out = byCreated([
    s('b', latest, { created_at: '2026-11-24T00:00:00Z' }),
    s('a', old, { created_at: '2026-11-24T00:00:00Z' }),
    s('newest', old, { created_at: '2026-11-25T00:00:00Z' }),
  ]);
  assert.deepEqual(out.map((x) => x.id), ['newest', 'a', 'b']);
});

test('status groups span workspaces in priority order and omit empty groups', () => {
  const status: Record<string, SessionListStatus> = { a: 'done', b: 'working', c: 'working', d: 'needs' };
  // Created in the opposite order to their activity: only `recent` follows activity.
  const list = [s('a', latest), s('b', old, { workspace_id: 'a', created_at: latest }), s('c', recent, inWorkspace('b')), s('d', old)];
  assert.deepEqual(groupAgentSessions(list, (x) => status[x.id], 'status', 'b')[1].sessions.map((x) => x.id), ['b', 'c']);
  const groups = groupAgentSessions(list, (x) => status[x.id], 'status', 'b', false, undefined, 'recent');
  assert.deepEqual(groups.map(({ kind, key, sessions }) => [kind, key, sessions.map((x) => x.id)]), [
    ['status', 'needs', ['d']],
    ['status', 'working', ['c', 'b']],
    ['status', 'done', ['a']],
  ]);
});

test('no grouping puts the newest session first across workspaces regardless of status', () => {
  const list = [s('a', old, { workspace_id: 'a', created_at: latest }), s('b', latest, { workspace_id: 'b', created_at: old }), s('c', recent, inWorkspace('a'))];
  const noStatus = () => { throw new Error('No status lookup needed'); };
  const [group] = groupAgentSessions(list, noStatus, 'none', 'a');
  assert.equal(group.kind, 'flat');
  assert.deepEqual(group.sessions.map((x) => x.id), ['a', 'c', 'b'], 'newest created');
  const [recentGroup] = groupAgentSessions(list, noStatus, 'none', 'a', false, undefined, 'recent');
  assert.deepEqual(recentGroup.sessions.map((x) => x.id), ['b', 'c', 'a'], 'newest activity');
});

test('status groups follow the row status, with ended, stopped and failed sessions under Done', () => {
  assert.equal(sessionListStatus('running', 'needs'), 'needs', 'a pending input outranks the provider status');
  assert.equal(sessionListStatus('working', 'working'), 'working');
  assert.equal(sessionListStatus('running', 'rest'), 'idle', 'a live but calm provider is idle');
  assert.equal(sessionListStatus('suspended', 'rest'), 'idle');
  assert.equal(sessionListStatus('idle', 'done'), 'done', 'unread completion');
  assert.equal(sessionListStatus('ended', 'rest'), 'done');
  assert.equal(sessionListStatus('stopped', 'rest'), 'done');
  assert.equal(sessionListStatus('failed', 'failed'), 'done');
});

test('byRecent puts the newest activity first', () => {
  const out = byRecent([
    s('same-b', '2026-11-24T00:00:00Z'),
    s('new', '2026-11-24T00:00:00.123Z'),
    s('same-a', '2026-11-24T02:00:00+02:00'),
    s('old', '2026-11-01T00:00:00Z'),
  ]);
  assert.deepEqual(out.map((x) => x.id), ['new', 'same-a', 'same-b', 'old']);
});

test('byRecent keeps sub-millisecond daemon timestamps in order', () => {
  const out = byRecent([
    s('a-first', '2026-11-24T00:00:00.123000012Z'),
    s('z-last', '2026-11-24T00:00:00.123987Z'),
  ]);
  assert.deepEqual(out.map((x) => x.id), ['z-last', 'a-first']);
});

test('search matches title, provider, folder, workspace and branch, resolving branches only as needed', () => {
  const row = s('fix-bug', undefined, { provider: 'codex', cwd: '/repos/otto' } as Partial<Session>);
  let lookups = 0;
  const matches = (query: string) => sessionMatcher(query, () => 'Product', () => { lookups++; return 'main'; })(row);
  for (const query of ['  FIX ', 'codex', 'otto', 'PRODUCT', '  ']) assert.ok(matches(query));
  assert.equal(lookups, 0);
  assert.ok(matches('main'));
  assert.ok(!matches('nope'));
  assert.equal(lookups, 2);
});

test('filtering reuses the sorted groups with the same order as grouping only the matches', () => {
  const rows = Array.from({ length: 10_000 }, (_, i) => s(`session-${i}`, i % 2 ? old : recent, {
    workspace_id: `workspace-${i % 8}`,
  }));
  const status = (row: Session): SessionListStatus => row.id.endsWith('1') ? 'needs' : 'idle';
  for (const mode of ['workspace', 'status', 'none', 'single'] as const) {
    let calls = 0;
    const groups = groupAgentSessions(rows, (r) => { calls++; return status(r); }, mode, null);
    const initial = calls;
    for (const query of ['99', 'session-9991', 'missing']) {
      const matches = sessionMatcher(query, (id) => id, () => null);
      assert.deepEqual(filterInboxGroups(groups, matches), groupAgentSessions(rows.filter(matches), status, mode, null));
    }
    assert.equal(calls, initial, 'typing never re-buckets sessions');
    assert.equal(filterInboxGroups(groups, () => true)[0], groups[0]);
  }
});

test('bulk confirmation looks up titles in one pass and keeps selection order and working count', async () => {
  let reads = 0;
  const selectable = Array.from({ length: 1000 }, (_, i) => ({
    get id() { reads++; return String(i); },
    title: `Agent ${i}`,
  }));
  const ids = Array.from({ length: 1000 }, (_, i) => String(999 - i));
  const { askClose } = componentFunctions(new URL('../src/modules/agents/AgentsInbox.svelte', import.meta.url), ['askClose'], {
    selectable,
    ws: { isAgentMidTurn: (id: string) => id === '3' },
    closeConfirm: ({ titles, working, permanent }: { titles: string[]; working: number; permanent: boolean }) => {
      assert.deepEqual(titles, [...ids.map((id) => `Agent ${id}`), 'missing']);
      assert.equal(working, 1);
      assert.equal(permanent, true);
      return { message: 'Delete?' };
    },
    confirmer: { ask: async () => false },
  });
  assert.equal(await askClose([...ids, 'missing'], true), false);
  assert.equal(reads, selectable.length);
});

test('the status filter is one value: the IDE strip replaces "working", and Clear in the tiles leaves nothing behind', () => {
  const ws: { statusFilter: string | null } = { statusFilter: 'working' };
  const strip = componentFunctions(new URL('../src/modules/ide/editor/IdeStatusStrip.svelte', import.meta.url), ['showNeedsYou'], { ws, router: { go() {} } });
  strip.showNeedsYou();
  assert.equal(ws.statusFilter, 'needs');
  const tiles = componentFunctions(new URL('../src/modules/agents/TiledView.svelte', import.meta.url), ['clearFilters'], { ws, agentsInboxState: { query: 'x' }, focusAppContent() {} });
  tiles.clearFilters();
  assert.equal(ws.statusFilter, null);
});

for (const [name, query, statusFilter] of [
  ['search', '  Beta  ', null],
  ['the attention filter', '', 'needs'],
  ['the working filter', '', 'working'],
] as const) {
  test(`${name} reveals matching sessions in a saved collapsed workspace`, () => {
    const ws: { statusFilter: string | null } = { statusFilter };
    const collapsed = new Set(['beta']);
    const state = componentFunctions(new URL('../src/modules/agents/AgentsInbox.svelte', import.meta.url),
      ['isFiltering', 'isCollapsed'], { query, ws, collapsed });
    const group = { kind: 'workspace', key: 'beta' };
    assert.equal(state.isCollapsed(group), false);

    state.query = '  ';
    ws.statusFilter = null;
    assert.equal(state.isCollapsed(group), true, 'clearing filters restores the saved fold');
  });
}

test('visibleInboxThreads returns the same array when not hiding (no per-render copy)', () => {
  const list = [{ id: 'a' }, { id: 'b' }];
  assert.equal(visibleInboxThreads(list, false), list);
  assert.deepEqual(visibleInboxThreads(list, true), []);
});

test('agentsInboxState reads localStorage once per key, not on every preferences read', () => {
  let reads = 0;
  const store = new Map<string, string>([['otto_agents_inbox:user-a', JSON.stringify({ hideThreads: true })]]);
  const inbox = loadSource(
    new URL('../src/lib/stores/agentsInboxState.svelte.ts', import.meta.url),
    {
      '../storage': { lsGet: (k: string) => { reads++; return store.get(k) ?? null; }, lsSet: (k: string, v: string) => void store.set(k, v) },
      './auth.svelte': { auth: { me: { id: 'user-a' } } },
    },
    {},
    { relative: true },
  ).agentsInboxState;
  for (let i = 0; i < 5; i++) assert.equal(inbox.hideThreads, true);
  assert.equal(reads, 1);
});

test('parseAgentsInboxPreferences defaults hideThreads to false and preserves legacy preferences', () => {
  assert.deepEqual(parseAgentsInboxPreferences(null), { groupBy: 'workspace', collapsed: [], hideThreads: false, tileAllWorkspaces: false });
  assert.deepEqual(parseAgentsInboxPreferences('{not-json'), { groupBy: 'workspace', collapsed: [], hideThreads: false, tileAllWorkspaces: false });
  assert.deepEqual(
    parseAgentsInboxPreferences(JSON.stringify({ groupBy: 'status', collapsed: ['ws-1', 42] })),
    { groupBy: 'status', collapsed: ['ws-1'], hideThreads: false, tileAllWorkspaces: false },
    'legacy saved JSON without hideThreads defaults hideThreads to false',
  );
  assert.deepEqual(
    parseAgentsInboxPreferences(JSON.stringify({ groupBy: 'none', collapsed: ['ws-a'], hideThreads: true, tileAllWorkspaces: false })),
    { groupBy: 'none', collapsed: ['ws-a'], hideThreads: true, tileAllWorkspaces: false },
  );
  assert.equal(parseAgentsInboxPreferences(JSON.stringify({ hideThreads: 'yes' })).hideThreads, false);
  assert.equal(agentsInboxPrefsKey('u-42'), 'otto_agents_inbox:u-42');
  assert.equal(agentsInboxPrefsKey(null), 'otto_agents_inbox:anonymous');
  assert.equal(agentsInboxPrefsKey(undefined), 'otto_agents_inbox:anonymous');
});

test('agentsInboxState persists hideThreads per signed-in user alongside groupBy and collapsed', () => {
  const store = new Map<string, string>();
  store.set('otto_agents_inbox:user-a', JSON.stringify({ groupBy: 'status', collapsed: ['ws-old'] }));
  const auth = { me: { id: 'user-a' } as { id: string } | null };
  const loadInboxState = () =>
    loadSource(
      new URL('../src/lib/stores/agentsInboxState.svelte.ts', import.meta.url),
      {
        '../storage': {
          lsGet: (k: string) => store.get(k) ?? null,
          lsSet: (k: string, v: string) => { store.set(k, v); },
        },
        './auth.svelte': { auth },
      },
      {},
      { relative: true },
    ).agentsInboxState;

  const inbox = loadInboxState();
  assert.equal(inbox.hideThreads, false, 'default is false so threads remain visible until opted in');
  assert.equal(inbox.preferences.groupBy, 'status');
  assert.deepEqual([...inbox.preferences.collapsed], ['ws-old']);

  inbox.setHideThreads(true);
  assert.equal(inbox.hideThreads, true);
  assert.deepEqual(JSON.parse(store.get('otto_agents_inbox:user-a')!), {
    groupBy: 'status',
    collapsed: ['ws-old'],
    hideThreads: true,
    tileAllWorkspaces: false,
  });

  // Switching signed-in users isolates preferences per user.
  auth.me = { id: 'user-b' };
  assert.equal(inbox.hideThreads, false);
  assert.equal(inbox.preferences.groupBy, 'workspace');

  // Returning to user-a (and even after a full reload) restores hideThreads: true.
  auth.me = { id: 'user-a' };
  assert.equal(inbox.hideThreads, true);
  const reloaded = loadInboxState();
  assert.equal(reloaded.hideThreads, true);
  assert.equal(reloaded.preferences.groupBy, 'status');

  // Turning Hide threads off persists false immediately without losing grouping or folds.
  reloaded.setHideThreads(false);
  assert.equal(reloaded.hideThreads, false);
  assert.deepEqual(JSON.parse(store.get('otto_agents_inbox:user-a')!), {
    groupBy: 'status',
    collapsed: ['ws-old'],
    hideThreads: false,
    tileAllWorkspaces: false,
  });
});

test('hideThreads excludes runtime threads from live list, workspace counts, History, and ⌥⌘N attention order', () => {
  const pty1 = s('pty-1', recent, { workspace_id: 'ws-a', created_at: recent });
  const pty2 = s('pty-2', old, { workspace_id: 'ws-a', created_at: old });
  const threadA = s('thr-a', latest, { workspace_id: 'ws-a', created_at: latest });
  const threadB = s('thr-b', latest, { workspace_id: 'ws-b', created_at: latest });
  const archivedPty = s('arch-pty', old, { workspace_id: 'ws-a', archived: true });
  const archivedThread = s('arch-thr', latest, { workspace_id: 'ws-b', archived: true });

  const labels: Record<string, string> = { 'ws-a': 'Alpha', 'ws-b': 'Beta' };
  const live = (hideThreads: boolean) => {
    const visibleThreads = visibleInboxThreads([threadA, threadB], hideThreads);
    const all = [pty1, pty2, ...visibleThreads];
    const groups = groupAgentSessions(all, () => 'idle', 'workspace', 'ws-a', false, (id) => labels[id] ?? id);
    return { total: all.length, groups };
  };

  const shown = live(false);
  assert.equal(shown.total, 4);
  assert.deepEqual(
    shown.groups.map((g) => [g.key, g.sessions.length, g.sessions.map((x) => x.id)]),
    [
      ['ws-a', 3, ['thr-a', 'pty-1', 'pty-2']],
      ['ws-b', 1, ['thr-b']],
    ],
  );

  const hidden = live(true);
  assert.equal(hidden.total, 2, 'total Sessions count excludes hidden threads');
  assert.deepEqual(
    hidden.groups.map((g) => [g.key, g.sessions.length, g.sessions.map((x) => x.id)]),
    [['ws-a', 2, ['pty-1', 'pty-2']]],
    'workspace counts exclude threads and omit thread-only workspaces',
  );

  // History excludes archived threads when hideThreads is enabled and restores them when off.
  assert.deepEqual([archivedPty, ...visibleInboxThreads([archivedThread], true)].map((x) => x.id), ['arch-pty']);
  assert.deepEqual([archivedPty, ...visibleInboxThreads([archivedThread], false)].map((x) => x.id), ['arch-pty', 'arch-thr']);

  // ⌥⌘N skips waiting runtime threads when hideThreads is enabled.
  const waiting = new Set(['thr-a', 'pty-2']);
  const poolHidden = [pty1, pty2, ...visibleInboxThreads([threadA, threadB], true)];
  const poolShown = [pty1, pty2, ...visibleInboxThreads([threadA, threadB], false)];
  assert.equal(nextNeedsYouSession(poolHidden, null, (id) => waiting.has(id))?.id, 'pty-2');
  assert.equal(nextNeedsYouSession(poolHidden, 'pty-2', (id) => waiting.has(id)), null);
  assert.equal(nextNeedsYouSession(poolShown, 'pty-2', (id) => waiting.has(id))?.id, 'thr-a');
});

test('the filter menu offers the sorts its grouping allows, and Hide threads', () => {
  const calls: unknown[] = [];
  const state: AgentsSort = { grouping: 'workspace', mode: 'fixed', hideThreads: false };
  const items = (patch: Partial<AgentsSort> = {}, canUsage = false, selecting: boolean | null = false) => sortMenuItems({ ...state, ...patch, needsOnly: false, canUsage, selecting }, {
    setMode: (mode) => calls.push(mode), reset: () => calls.push('reset'), groupBy: (by) => calls.push(['group', by]),
    needsOnly: (on) => calls.push(['needs', on]), hideThreads: (on) => calls.push(['hide', on]),
    select: (on) => calls.push(['select', on]),
  });
  const hide = items().find((i) => i.label === 'Hide threads');
  assert.equal(hide?.checked, false);
  hide?.action?.();
  items().find((i) => i.label === 'Only what needs you')?.action?.();
  assert.deepEqual(calls, [['hide', true], ['needs', true]]);
  // Select mode is here in every grouping; it says how to leave while it is on.
  for (const grouping of ['workspace', 'status', 'none', 'single'] as const) {
    calls.length = 0;
    items({ grouping }).find((i) => i.label === 'Select sessions')?.action?.();
    items({ grouping }, false, true).find((i) => i.label === 'Done selecting')?.action?.();
    assert.deepEqual(calls, [['select', true], ['select', false]], grouping);
  }
  assert.ok(!items({}, false, null).some((i) => /select/i.test(i.label ?? '')), 'nothing to select, no row for it');
  assert.ok(!items().some((i) => /workspaces?$/i.test(i.label ?? '') && !i.label?.startsWith('Group by')), 'the workspace scope is a switch above the list, not a menu item');
  // Rows under workspace headings have one order. Without them, it is a choice.
  const sorts = (list: ReturnType<typeof items>) => list.map((i) => i.label).filter((l) => l?.startsWith('Sort: '));
  assert.deepEqual(sorts(items()), []);
  assert.deepEqual(sorts(items({ grouping: 'none' })), ['Sort: Newest first', 'Sort: Recent activity']);
  const single = items({ grouping: 'single' }, true);
  assert.deepEqual(sorts(single), ['Sort: Newest first', 'Sort: Recent activity', 'Sort: Manual order (drag rows)', 'Sort: Tokens (most first, 30 days)']);
  assert.equal(single.find((i) => i.label === 'Sort: Newest first')?.checked, true);
  assert.equal(single.find((i) => i.label === 'Reset to newest first')?.disabled, true);

  assert.equal(sortLabel(state), 'Grouped by workspace');
  assert.equal(sortLabel({ grouping: 'none', mode: 'recent', hideThreads: true }), 'threads hidden · Recent activity');
  assert.equal(sortLabel({ grouping: 'single', mode: 'manual', hideThreads: false }), 'Manual order');
});

test('AgentsPage openNextNeedsYou skips hidden threads', async () => {
  // AgentsPage openNextNeedsYou skips thread feeds and runtime threads when hideThreads is on.
  const pty1 = s('pty-1', recent, { workspace_id: 'ws-a' });
  const thread1 = s('thr-1', latest, { workspace_id: 'ws-a' });
  const navigated: string[] = [];
  const toastsInfo: string[] = [];
  let ensuredFeeds = 0;
  const pageCtx = componentFunctions(new URL('../src/modules/agents/AgentsPage.svelte', import.meta.url), ['attentionPool', 'openNextNeedsYou'], {
    agentsInboxState: { hideThreads: true },
    rt: { rows: () => [thread1] },
    nav: { threadClass: () => 'needs', threadLastKnownState: () => ({ key: 'needs' }) },
    ensureThreadFeeds: async () => { ensuredFeeds++; },
    isForeground: () => true,
    SCRATCH_WORKSPACE_ID: SCRATCH_ID,
    visibleInboxThreads,
    nextNeedsYouSession,
    ws: {
      multiWorkspaceScope: false,
      currentId: 'ws-a',
      plainAgentSessions: [pty1],
      scratchSessions: [],
      otherAgentSessions: [],
      activeSessionId: null,
      unread: {},
      needsYou: {},
      openInWorkspace() {},
      openSession() {},
      navigateToSession(id: string) { navigated.push(id); },
    },
    toasts: { info(title: string) { toastsInfo.push(title); } },
  });

  const jumpedWhenHidden = await pageCtx.openNextNeedsYou();
  assert.equal(jumpedWhenHidden, false, 'does not jump to a waiting thread when Hide threads is enabled');
  assert.equal(ensuredFeeds, 0);
  assert.deepEqual(navigated, []);
  assert.deepEqual(toastsInfo, ['All caught up']);

  pageCtx.agentsInboxState.hideThreads = false;
  const jumpedWhenShown = await pageCtx.openNextNeedsYou();
  assert.equal(jumpedWhenShown, true, 'jumps to the waiting thread once Hide threads is turned off');
  assert.deepEqual(navigated, ['thr-1']);
});

test('session overview groups decisions first across 20 tasks, keeps child context and never counts a session twice', () => {
  const sessions = Array.from({ length: 20 }, (_, i) => s(String(i), old, inWorkspace(i === 8 ? 'other' : 'sample')));
  const all = sessionOverview([...sessions, sessions[12]], row => ({
    status: 'Test',
    kind: ['8', '12', '19'].includes(row.id) ? 'needs' : row.id === '4' ? 'failed' : 'working',
    parentId: row.id === '19' ? 'missing' : '0',
    stale: row.id === '8', workspace: row.workspace_id,
  }));
  assert.equal(all.length, 20);
  assert.deepEqual(all.slice(0, 4).map(r => r.session.id), ['8', '12', '19', '4']);
  assert.equal(all[0].stale, true);
  assert.equal(all[0].parentTitle, null);
  assert.equal(all[1].parentTitle, '0');
  assert.equal(all[2].parentTitle, null);
  assert.equal(all.find(r => r.session.id === '0')?.parentTitle, null);
});
