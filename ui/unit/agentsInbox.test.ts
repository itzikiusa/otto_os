import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  agentsInboxPrefsKey, byCreated, byRecent, filterInboxGroups, groupAgentSessions, sessionMatcher, nextNeedsYouSession, sessionOverview,
  parseAgentsInboxPreferences, sessionListStatus, visibleInboxThreads, type SessionListStatus,
} from '../src/modules/agents/agentsInbox.ts';
import type { Session } from '../src/lib/api/types';
import { SCRATCH_ID } from '../src/lib/stores/sessionBuckets.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

const s = (id: string, at = '2026-11-24T00:00:00Z', extra: Partial<Session> = {}): Session =>
  ({ id, title: id, provider: 'claude', cwd: '/w/' + id, created_at: at, last_active_at: at, ...extra }) as unknown as Session;

const inWorkspace = (workspace_id: string) => ({ workspace_id });
const old = '2026-11-01T00:00:00Z';
const recent = '2026-11-02T00:00:00Z';
const latest = '2026-11-03T00:00:00Z';

test('single workspace: needs you, working, idle, then done; newest first within each status', () => {
  const status: Record<string, SessionListStatus> = { a: 'idle', b: 'working', c: 'done', d: 'needs', e: 'idle', f: 'done', g: 'working' };
  const list = [s('a', old), s('b', old), s('c', old), s('d', old), s('e', latest), s('f', latest), s('g', recent)];
  const [group] = groupAgentSessions(list, (x) => status[x.id], 'single', 'w1');
  assert.equal(group.kind, 'flat');
  assert.deepEqual(group.sessions.map((x) => x.id), ['d', 'g', 'b', 'e', 'a', 'f', 'c']);
});

test('six working sessions are the flat list itself', () => {
  const list = ['a', 'b', 'c', 'd', 'e', 'f'].map((id) => s(id));
  const groups = groupAgentSessions(list, () => 'working', 'single', 'w1');
  assert.equal(groups.length, 1);
  assert.equal(groups[0].kind, 'flat');
  assert.deepEqual(groups[0].sessions, list);
});

test('an explicit manual or token sort keeps its input order within a status in single-workspace scope', () => {
  const [group] = groupAgentSessions([s('z', old), s('y', latest), s('x', recent)], () => 'idle', 'single', 'w1', true);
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
  const list = [s('a', latest), s('b', old, inWorkspace('a')), s('c', recent, inWorkspace('b')), s('d', old)];
  const groups = groupAgentSessions(list, (x) => status[x.id], 'status', 'b');
  assert.deepEqual(groups.map(({ kind, key, sessions }) => [kind, key, sessions.map((x) => x.id)]), [
    ['status', 'needs', ['d']],
    ['status', 'working', ['c', 'b']],
    ['status', 'done', ['a']],
  ]);
});

test('no grouping puts the newest session first across workspaces regardless of status', () => {
  const list = [s('a', old, inWorkspace('a')), s('b', latest, inWorkspace('b')), s('c', recent, inWorkspace('a'))];
  const [group] = groupAgentSessions(list, () => { throw new Error('No status lookup needed'); }, 'none', 'a');
  assert.equal(group.kind, 'flat');
  assert.deepEqual(group.sessions.map((x) => x.id), ['b', 'c', 'a']);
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

for (const [name, query, needsYouFilter] of [
  ['search', '  Beta  ', false],
  ['the attention filter', '', true],
] as const) {
  test(`${name} reveals matching sessions in a saved collapsed workspace`, () => {
    const ws = { needsYouFilter };
    const collapsed = new Set(['beta']);
    const state = componentFunctions(new URL('../src/modules/agents/AgentsInbox.svelte', import.meta.url),
      ['isFiltering', 'isCollapsed'], { query, ws, collapsed });
    const group = { kind: 'workspace', key: 'beta' };
    assert.equal(state.isCollapsed(group), false);

    state.query = '  ';
    ws.needsYouFilter = false;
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
    new URL('../src/modules/agents/agentsInboxState.svelte.ts', import.meta.url),
    {
      '../../lib/storage': { lsGet: (k: string) => { reads++; return store.get(k) ?? null; }, lsSet: (k: string, v: string) => void store.set(k, v) },
      '../../lib/stores/auth.svelte': { auth: { me: { id: 'user-a' } } },
    },
    {},
    { relative: true },
  ).agentsInboxState;
  for (let i = 0; i < 5; i++) assert.equal(inbox.hideThreads, true);
  assert.equal(reads, 1);
});

test('parseAgentsInboxPreferences defaults hideThreads to false and preserves legacy preferences', () => {
  assert.deepEqual(parseAgentsInboxPreferences(null), { groupBy: 'workspace', collapsed: [], hideThreads: false });
  assert.deepEqual(parseAgentsInboxPreferences('{not-json'), { groupBy: 'workspace', collapsed: [], hideThreads: false });
  assert.deepEqual(
    parseAgentsInboxPreferences(JSON.stringify({ groupBy: 'status', collapsed: ['ws-1', 42] })),
    { groupBy: 'status', collapsed: ['ws-1'], hideThreads: false },
    'legacy saved JSON without hideThreads defaults hideThreads to false',
  );
  assert.deepEqual(
    parseAgentsInboxPreferences(JSON.stringify({ groupBy: 'none', collapsed: ['ws-a'], hideThreads: true })),
    { groupBy: 'none', collapsed: ['ws-a'], hideThreads: true },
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
      new URL('../src/modules/agents/agentsInboxState.svelte.ts', import.meta.url),
      {
        '../../lib/storage': {
          lsGet: (k: string) => store.get(k) ?? null,
          lsSet: (k: string, v: string) => { store.set(k, v); },
        },
        '../../lib/stores/auth.svelte': { auth },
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

test('AgentsInbox sortMenu exposes Hide threads toggle and AgentsPage openNextNeedsYou skips hidden threads', async () => {
  let shownItems: Array<{ label?: string; checked?: boolean; action?: () => void }> = [];
  let hideThreads = false;
  const setCalls: boolean[] = [];
  const sortCtx = componentFunctions(new URL('../src/modules/agents/AgentsInbox.svelte', import.meta.url), ['sortMenu'], {
    multiWorkspace: true,
    SESSION_GROUPING_LABELS: { workspace: 'Workspace', status: 'Status', none: 'None' },
    grouping: 'workspace',
    sessionOrder: { mode: 'recent', setMode() {}, reset() {} },
    manualSort: false,
    canUsage: false,
    byRecent: (x: unknown[]) => x,
    ws: { allWorkspaces: true, needsYouFilter: false, plainAgentSessions: [], setAllWorkspaces() {} },
    hideThreads,
    agentsInboxState: {
      patchPreferences() {},
      setHideThreads(next: boolean) {
        setCalls.push(next);
        hideThreads = next;
      },
    },
    ctxMenu: {
      showAt(_el: unknown, items: typeof shownItems) {
        shownItems = items;
      },
    },
  });
  sortCtx.sortMenu({ currentTarget: {} });
  const item = shownItems.find((i) => i.label === 'Hide threads');
  assert.ok(item, 'sortMenu includes Hide threads checkbox item');
  assert.equal(item.checked, false);
  item.action?.();
  assert.deepEqual(setCalls, [true]);

  // AgentsPage openNextNeedsYou skips thread feeds and runtime threads when hideThreads is on.
  const pty1 = s('pty-1', recent, { workspace_id: 'ws-a' });
  const thread1 = s('thr-1', latest, { workspace_id: 'ws-a' });
  const navigated: string[] = [];
  const toastsInfo: string[] = [];
  let ensuredFeeds = 0;
  const pageCtx = componentFunctions(new URL('../src/modules/agents/AgentsPage.svelte', import.meta.url), ['openNextNeedsYou'], {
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
