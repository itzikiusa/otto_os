import test from 'node:test';
import assert from 'node:assert/strict';
import {
  approvalAsk,
  buildTriageItems,
  canDecideTriageApproval,
  compactTriageSession,
  resolveTriageSelection,
  triageApprovalDetails,
  triageBlockedReason,
  triageKeyIntent,
} from '../src/shell/triageModel.ts';
import { latestOnly } from '../src/lib/latest.ts';
import { loadSource } from './sourceHarness.ts';

test('buildTriageItems aggregates approvals and waiting sessions across ALL workspaces, approvals first', () => {
  const items = buildTriageItems({
    approvals: [
      {
        id: 'a-old',
        title: 'Run SQL migration',
        server_id: 'srv-1',
        server_name: 'prod-db',
        tool: 'query',
        workspace_id: 'ws-b',
        created_at: '2026-11-19T10:00:00Z',
      } as any,
      {
        id: 'a-new',
        title: 'Deploy release',
        server_id: null,
        server_name: null,
        tool: 'otto.deploy',
        workspace_id: 'ws-a',
        created_at: '2026-11-19T12:00:00Z',
      } as any,
    ],
    sessions: [
      {
        id: 's-1',
        title: 'Fix auth',
        provider: 'claude',
        workspace_id: 'ws-a',
        archived: false,
        last_active_at: '2026-11-19T11:00:00Z',
        meta: {},
      } as any,
      {
        id: 's-idle',
        title: 'Idle session',
        provider: 'claude',
        workspace_id: 'ws-a',
        archived: false,
        last_active_at: '2026-11-19T11:30:00Z',
        meta: {},
      } as any,
    ],
    otherWsSessions: [
      {
        id: 's-2',
        title: 'Review PR #42',
        provider: 'codex',
        workspace_id: 'ws-b',
        archived: false,
        last_active_at: '2026-11-19T12:30:00Z',
        meta: { scope: 'threads' },
      } as any,
    ],
    needsYou: { 's-1': true, 's-2': true, 's-idle': false },
    runtimeWaiting: [
      { id: 's-2', title: 'Duplicate thread', at: Date.parse('2026-11-19T12:30:00Z') },
      { id: 'rt-1', title: 'Runtime approval thread', at: Date.parse('2026-11-19T12:45:00Z') },
    ],
    workspaces: [
      { id: 'ws-a', name: 'Alpha' },
      { id: 'ws-b', name: 'Beta' },
    ],
    currentWorkspaceId: 'ws-a',
  });

  assert.deepEqual(
    items.map((i) => ({ id: i.id, kind: i.kind, ws: i.workspaceName })),
    [
      { id: 'approval:a-new', kind: 'approval', ws: 'Alpha' },
      { id: 'approval:a-old', kind: 'approval', ws: 'Beta' },
      { id: 'thread:rt-1', kind: 'thread', ws: 'Alpha' },
      { id: 'thread:s-2', kind: 'thread', ws: 'Beta' },
      { id: 'session:s-1', kind: 'session', ws: 'Alpha' },
    ],
  );
  assert.equal(items[1].detail, 'MCP approval · prod-db → query');
  assert.equal(items[3].route, 'threads/s-2');
});

test('workflow runs that wait are in the list, running ones are not; an agent thread goes by the agent', () => {
  const run = (id: string, extra: object) => ({
    run_id: id, workflow_id: 'w/1', workspace_id: 'ws-a', workflow_name: 'Release check', status: 'running',
    nodes_total: 2, nodes_done: 1, started_at: '2026-11-19T10:00:00Z', ...extra,
  }) as any;
  const thread = (id: string, name: string, workspace_id: string, at: string) => ({
    id, title: `Agent: ${name}`, provider: 'claude', workspace_id, archived: false, last_active_at: at,
    meta: { surface: 'threads', source: 'personal_agent', personal_agent: `agent-${name}`, personal_agent_name: name },
  }) as any;
  const items = buildTriageItems({
    approvals: [],
    sessions: [thread('t-1', 'Scout', 'ws-a', '2026-11-19T12:00:00Z')],
    // Another workspace keeps only the slim copy of a row.
    otherWsSessions: [compactTriageSession(thread('t-2', 'Iris', 'ws-b', '2026-11-19T11:00:00Z'))],
    needsYou: { 't-1': true, 't-2': true },
    runtimeWaiting: [],
    runs: [run('r1', { waiting_approval: true, current_step: 'Publish' }), run('r2', { overview: { state: 'running', attention: [] } })],
    workspaces: [{ id: 'ws-a', name: 'Alpha' }] as any,
    currentWorkspaceId: 'ws-a',
  });
  assert.deepEqual(items.map((i) => [i.kind, i.title, i.route]), [
    ['thread', 'Scout', 'threads/t-1'],
    ['thread', 'Iris', 'threads/t-2'],
    ['workflow', 'Release check', 'workflows/w%2F1/runs/r1'],
  ]);
  assert.equal(items[2].detail, 'Workflow · waiting at Publish');
});

test('triageKeyIntent maps J/K/arrows/A/D/Enter/R and ignores modified or composing events', () => {
  assert.equal(triageKeyIntent({ key: 'j' }), 'next');
  assert.equal(triageKeyIntent({ key: 'ArrowDown' }), 'next');
  assert.equal(triageKeyIntent({ key: 'K' }), 'prev');
  assert.equal(triageKeyIntent({ key: 'ArrowUp' }), 'prev');
  assert.equal(triageKeyIntent({ key: 'a' }), 'approve');
  assert.equal(triageKeyIntent({ key: 'D' }), 'deny');
  assert.equal(triageKeyIntent({ key: 'Enter' }), 'open');
  assert.equal(triageKeyIntent({ key: 'r' }), 'refresh');
  assert.equal(triageKeyIntent({ key: 'a', metaKey: true }), null);
  assert.equal(triageKeyIntent({ key: 'j', ctrlKey: true }), null);
  assert.equal(triageKeyIntent({ key: 'Enter', isComposing: true }), null);
});

test('canDecideTriageApproval blocks direct self-requests while allowing agent-raised requests', () => {
  const selfDirect = { requested_by: 'u1', requested_by_kind: 'user', server_id: null, tool: null };
  assert.equal(canDecideTriageApproval(selfDirect, 'u1', () => true, () => true), false);
  assert.match(triageBlockedReason(selfDirect, 'u1'), /another admin/);

  const selfAgent = { requested_by: 'u1', requested_by_kind: 'agent', server_id: 'srv-1', tool: 'deploy' };
  assert.equal(canDecideTriageApproval(selfAgent, 'u1', () => true, () => false), true);
  assert.equal(canDecideTriageApproval(selfAgent, 'u1', () => false, () => true), false);
});

test('TriageStore decide & cross-workspace jumpTo work cleanly', async () => {
  const switched: string[] = [];
  const navSessions: string[] = [];
  const routes: string[] = [];
  const decided: Array<{ id: string; body: { approved: boolean; note?: string } }> = [];

  const mod = loadSource(
    new URL('../src/shell/triage.svelte.ts', import.meta.url),
    {
      '../lib/api/client': { api: { get: async () => [] } },
      '../lib/api/mcp': {
        mcpCpApi: {
          cpDecide: async (id: string, body: { approved: boolean; note?: string }) => {
            decided.push({ id, body: { ...body } });
            return {};
          },
        },
      },
      '../lib/latest': { latestOnly },
      '../lib/router.svelte': { router: { go: (r: string) => routes.push(r) } },
      '../lib/poll': { pollWhileVisible: () => ({ stop: () => {}, now: () => {} }) },
      '../lib/stores/auth.svelte': {
        auth: { me: { id: 'u1' }, can: () => true },
      },
      '../lib/stores/resource-access.svelte': {
        resourceAccess: { can: () => true, load: async () => {} },
      },
      '../lib/stores/runtimeAttention.svelte': { runtimeWaiting: () => [] },
      '../lib/stores/workspace.svelte': {
        ws: {
          currentId: 'ws-a',
          sessions: [],
          otherWsSessions: [],
          needsYou: {},
          workspaces: [{ id: 'ws-a', name: 'Alpha' }, { id: 'ws-b', name: 'Beta' }],
          loadOtherWorkspaces: async () => {},
          select: async function (this: { currentId: string }, id: string) {
            switched.push(id);
            this.currentId = id;
            return true;
          },
          navigateToSession: (id: string) => { navSessions.push(id); },
        },
      },
      '../lib/toast.svelte': { toasts: { success() {} } },
      './triageModel': { buildTriageItems, canDecideTriageApproval, compactTriageSession, triageBlockedReason },
    },
  );

  const appr = {
    id: 'appr-9',
    title: 'Approve tool',
    server_id: null,
    server_name: null,
    tool: null,
    requested_by: 'u2',
    requested_by_kind: 'agent',
    workspace_id: 'ws-b',
    created_at: '2026-11-19T12:00:00Z',
  };
  mod.triage.approvals = [appr];
  const ok = await mod.triage.decide(appr, true);
  assert.equal(ok, true);
  assert.deepEqual(decided, [{ id: 'appr-9', body: { approved: true } }]);
  assert.equal(mod.triage.approvals.length, 0);

  mod.triage.open = true;
  await mod.triage.jumpTo({
    id: 'session:s-2',
    kind: 'session',
    title: 'Fix',
    detail: 'Agent',
    workspaceId: 'ws-b',
    workspaceName: 'Beta',
    sessionId: 's-2',
  });
  assert.equal(mod.triage.open, false);
  assert.deepEqual(switched, ['ws-b']);
  assert.deepEqual(navSessions, ['s-2']);

  await mod.triage.jumpTo({
    id: 'thread:t-7',
    kind: 'thread',
    title: 'Thread',
    detail: 'Thread',
    workspaceId: 'ws-a',
    workspaceName: 'Alpha',
    route: 'threads/t-7',
  });
  assert.deepEqual(routes, ['threads/t-7']);

  // Scratch is always visible alongside the active workspace.
  const [scratch] = buildTriageItems({
    approvals: [], sessions: [{ id: 'loose', provider: 'codex', workspace_id: 'scratch' }],
    otherWsSessions: [], needsYou: { loose: true }, runtimeWaiting: [], workspaces: [], currentWorkspaceId: 'ws-a',
  });
  await mod.triage.jumpTo(scratch);
  assert.deepEqual(switched, ['ws-b', 'ws-a']);
  assert.deepEqual(navSessions, ['s-2', 'loose']);
});

test('approvalAsk leads with the tool and its target, so two asks from one server differ', () => {
  const a = (tool: string | null, args: unknown, kind = 'tool_call') =>
    approvalAsk({ kind, tool, title: 'otto MCP server → something', args_redacted_json: JSON.stringify(args) });
  assert.equal(a('db.write', { table: 'ledger', rows: 3 }), 'Approve db.write on ledger');
  assert.equal(a('fs.delete', { path: '/tmp/cache' }), 'Approve fs.delete on /tmp/cache');
  assert.equal(a('create_pr', { body: 'Line one\nLine two' }), 'Approve create_pr on Line one');
  assert.equal(a('list_tools', {}), 'Approve list_tools');
  assert.equal(a(null, {}), 'otto MCP server → something', 'no tool: its own title');
  assert.equal(a('ask', { q: 'x' }, 'human_ask'), 'otto MCP server → something', 'a human ask keeps its question');
  assert.equal(approvalAsk({ kind: 'tool_call', tool: 'x', title: 't', args_redacted_json: 'not json' }), 'Approve x');
});

test('resolveTriageSelection pins by item ID across insertions and requires reselection on disappearance', () => {
  const initial = [{ id: 'approval:a1' }, { id: 'approval:a2' }];
  const picked = resolveTriageSelection(initial, null, { allowAutoSelect: true });
  assert.deepEqual(picked, { selectedId: 'approval:a1', index: 0, lost: false });

  // A newer approval arrives at index 0 above a1: selection MUST stay on a1, not shift to a0!
  const inserted = [{ id: 'approval:a0' }, { id: 'approval:a1' }, { id: 'approval:a2' }];
  const afterInsert = resolveTriageSelection(inserted, picked.selectedId, { allowAutoSelect: false });
  assert.deepEqual(afterInsert, { selectedId: 'approval:a1', index: 1, lost: false });

  // Selected request disappears: clear selection and require reselection (`lost: true`).
  const removed = [{ id: 'approval:a0' }, { id: 'approval:a2' }];
  const afterRemove = resolveTriageSelection(removed, picked.selectedId, { allowAutoSelect: true });
  assert.deepEqual(afterRemove, { selectedId: null, index: -1, lost: true });
});

test('triageApprovalDetails exposes requester, reason, risk, concrete target, and redacted arguments', () => {
  const d = triageApprovalDetails({
    kind: 'tool_call',
    tool: 'db.write',
    title: 'Database write',
    detail: 'Backfill missing invoice timestamps',
    args_redacted_json: JSON.stringify({ table: 'invoices', limit: 25, token: '[REDACTED]' }),
    risk_label: 'high',
    requested_by: 'agent-42',
    requested_by_kind: 'agent',
    requested_by_session_id: null,
  });
  assert.equal(d.summary, 'Approve db.write on invoices');
  assert.equal(d.requester, 'agent · agent-42');
  assert.equal(d.reason, 'Backfill missing invoice timestamps');
  assert.equal(d.risk, 'high');
  assert.match(d.argsPreview, /table=invoices/);
  assert.match(d.argsPreview, /limit=25/);
  assert.match(d.argsPretty, /"table": "invoices"/);
});

test('TriageStore surfaces failed session reads, coalesces concurrent refreshes, drops snapshot on close, and aborts jumpTo on declined workspace switch', async () => {
  let sessionCalls = 0;
  let failSessions = true;
  const navSessions: string[] = [];
  const wsMock = {
    currentId: 'ws-a',
    sessions: [],
    otherWsSessions: [],
    needsYou: { 's-9': true },
    workspaces: [{ id: 'ws-a', name: 'Alpha' }, { id: 'ws-b', name: 'Beta' }],
    select: async (_id: string) => false,
    navigateToSession: (id: string) => { navSessions.push(id); },
  };

  const mod = loadSource(
    new URL('../src/shell/triage.svelte.ts', import.meta.url),
    {
      '../lib/api/client': {
        api: {
          get: async (url: string) => {
            if (url.startsWith('/sessions')) {
              sessionCalls++;
              if (failSessions) throw new Error('503 daemon busy');
              return [{ id: 's-9', title: 'Remote', provider: 'claude', workspace_id: 'ws-b', archived: false, meta: { scope: 'agents', hugeBlob: 'x'.repeat(5000) } }];
            }
            return [];
          },
        },
      },
      '../lib/api/mcp': { mcpCpApi: { cpPendingApprovals: async () => [] } },
      '../lib/latest': { latestOnly },
      '../lib/router.svelte': { router: { go: () => {} } },
      '../lib/poll': { pollWhileVisible: () => ({ stop: () => {}, now: () => {} }) },
      '../lib/stores/auth.svelte': { auth: { me: { id: 'u1' }, can: () => true } },
      '../lib/stores/resource-access.svelte': { resourceAccess: { can: () => true, load: async () => {} } },
      '../lib/stores/runtimeAttention.svelte': { runtimeWaiting: () => [] },
      '../lib/stores/workspace.svelte': { ws: wsMock },
      '../lib/toast.svelte': { toasts: { success() {} } },
      './triageModel': { buildTriageItems, canDecideTriageApproval, compactTriageSession, triageBlockedReason },
    },
  );

  // Failed session read sets sessionsError + error instead of silently claiming all clear.
  const ok1 = await mod.triage.refresh({ force: true });
  assert.equal(ok1, false);
  assert.ok(mod.triage.sessionsError.length > 0);
  assert.ok(mod.triage.error.includes('Sessions:'));

  // Concurrent refreshes coalesce into a single session request and project compact sessions.
  failSessions = false;
  sessionCalls = 0;
  await Promise.all([mod.triage.refresh(), mod.triage.refresh()]);
  assert.equal(sessionCalls, 1);
  assert.equal(mod.triage.sessionsError, '');
  assert.equal(mod.triage.fetchedSessions.length, 1);
  assert.equal('hugeBlob' in ((mod.triage.fetchedSessions[0].meta ?? {}) as Record<string, unknown>), false);

  // Declined workspace switch keeps triage open and does not navigate from the old workspace.
  mod.triage.open = true;
  const jumped = await mod.triage.jumpTo({
    id: 'session:s-9',
    kind: 'session',
    title: 'Remote',
    detail: 'Agent',
    workspaceId: 'ws-b',
    workspaceName: 'Beta',
    sessionId: 's-9',
  });
  assert.equal(jumped, false);
  assert.equal(mod.triage.open, true);
  assert.deepEqual(navSessions, []);

  // Closing releases fetchedSessions snapshot.
  mod.triage.close();
  assert.equal(mod.triage.fetchedSessions.length, 0);

  // Reopen during the old coalesce window. Both the store and the mounted
  // live query ask for a read, which must restore the dropped rows once.
  mod.triage.show();
  await mod.triage.refresh();
  assert.equal(mod.triage.fetchedSessions.length, 1);
  assert.equal(sessionCalls, 2);

  const late = mod.triage.refresh({ force: true });
  mod.triage.close();
  await late;
  assert.equal(mod.triage.fetchedSessions.length, 0);
  assert.equal(mod.triage.loading, false);
});

test('TriageStore runs one trailing refresh for an approval event inside the coalesce window / an in-flight read', async () => {
  let apprCalls = 0;
  let gate: Promise<unknown> | null = null;
  const mod = loadSource(
    new URL('../src/shell/triage.svelte.ts', import.meta.url),
    {
      '../lib/api/client': { api: { get: async () => [] } },
      '../lib/api/mcp': {
        mcpCpApi: {
          invalidatePendingApprovals: () => {},
          cpPendingApprovals: async () => { apprCalls++; await gate; return []; },
        },
      },
      '../lib/latest': { latestOnly },
      '../lib/router.svelte': { router: { go: () => {} } },
      '../lib/poll': { pollWhileVisible: () => ({ stop: () => {}, now: () => {} }) },
      '../lib/stores/auth.svelte': { auth: { me: { id: 'u1' }, can: () => true } },
      '../lib/stores/resource-access.svelte': { resourceAccess: { can: () => true, load: async () => {} } },
      '../lib/stores/runtimeAttention.svelte': { runtimeWaiting: () => [] },
      '../lib/stores/workspace.svelte': { ws: { currentId: 'ws-a', sessions: [], otherWsSessions: [], needsYou: {}, workspaces: [] } },
      '../lib/toast.svelte': { toasts: { success() {} } },
      './triageModel': { buildTriageItems, canDecideTriageApproval, compactTriageSession, triageBlockedReason },
    },
  );
  mod.triage.open = true;
  await mod.triage.refresh();
  assert.equal(apprCalls, 1);
  // Inside the coalesce window: a plain refresh is absorbed, an approval event is not.
  await mod.triage.refresh();
  assert.equal(apprCalls, 1);
  mod.triage.noteApprovalsChanged();
  await mod.triage.refresh(); // TriageBar's liveQuery for the same event: no second read
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(apprCalls, 2);
  // An event during an in-flight read trails it exactly once.
  let open!: (v?: unknown) => void;
  gate = new Promise((r) => (open = r));
  const first = mod.triage.refresh({ force: true });
  mod.triage.noteApprovalsChanged();
  const sibling = mod.triage.refresh();
  assert.equal(apprCalls, 3);
  gate = null;
  open();
  await Promise.all([first, sibling]);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(apprCalls, 4);
});

function projectedItems(...sessions: { id: string; meta: Record<string, unknown> }[]) {
  return buildTriageItems({
    approvals: [], sessions: [], runtimeWaiting: [], currentWorkspaceId: 'a', workspaces: [],
    otherWsSessions: sessions.map(s => compactTriageSession({ ...s, provider: 'codex', workspace_id: 'b' } as any)),
    needsYou: Object.fromEntries(sessions.map(s => [s.id, true])),
  });
}

test('cross-workspace triage keeps hidden IDE terminals out unless explicitly shown', () => {
  const items = projectedItems(
    { id: 'hidden', meta: { ide_terminal: true } },
    { id: 'visible', meta: { ide_terminal: true, show_in_agents: true } },
  );
  assert.deepEqual(items.map(i => i.sessionId), ['visible']);
});

test('triage uses the session surface and delegated parent, with terminal and explicit Agents exceptions', () => {
  const items = projectedItems(
    { id: 'parent', meta: { surface: 'threads' } },
    { id: 'child', meta: { delegated_by: 'parent' } },
    { id: 'terminal', meta: { surface: 'threads', threads_terminal: true } },
    { id: 'moved', meta: { surface: 'agents', scope: 'threads' } },
  );
  assert.deepEqual(items.map(i => i.kind), ['thread', 'thread', 'session', 'session']);
});

test('invalid persisted waiting timestamps cannot take down triage', () => {
  const items = buildTriageItems({
    approvals: [], sessions: [], otherWsSessions: [], needsYou: {}, workspaces: [],
    runtimeWaiting: [{ id: 'a', at: Number.MAX_VALUE }], currentWorkspaceId: 'a',
  });
  assert.equal(items[0].at, undefined);
});

test('IME candidate keys never activate triage commands in WebKit', () => {
  const composing = { key: 'a', keyCode: 229 };
  assert.equal(triageKeyIntent(composing), null);
});

test('closing triage while switching workspaces cancels navigation even after reopening', async () => {
  let release!: () => void;
  const waiting = new Promise<void>(resolve => { release = resolve; });
  const nav: string[] = [];
  const ws = {
    currentId: 'a', sessions: [], otherWsSessions: [], needsYou: {}, workspaces: [],
    select: async (id: string) => { ws.currentId = id; await waiting; return true; },
    navigateToSession: (id: string) => nav.push(id),
  };
  const { triage } = loadSource(new URL('../src/shell/triage.svelte.ts', import.meta.url), {
    '../lib/api/client': { api: { get: async () => [] } },
    '../lib/api/mcp': { mcpCpApi: {} }, '../lib/latest': { latestOnly }, '../lib/poll': {},
    '../lib/router.svelte': {}, '../lib/stores/auth.svelte': { auth: { can: () => false } },
    '../lib/stores/resource-access.svelte': {}, '../lib/stores/runtimeAttention.svelte': { runtimeWaiting: () => [] },
    '../lib/stores/workspace.svelte': { ws }, '../lib/toast.svelte': {}, './triageModel': { buildTriageItems },
  });
  triage.open = true;
  const jump = triage.jumpTo({ kind: 'session', sessionId: 'old', workspaceId: 'b' });
  triage.close();
  triage.show();
  release();
  await jump;
  assert.deepEqual(nav, []);
  assert.equal(triage.open, true);
  triage.close();
});
