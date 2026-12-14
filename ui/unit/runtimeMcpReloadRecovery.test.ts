// Offline recovery tests for Threads MCP reload failure → subsequent success
// journeys, synthetic catalog reconciliation, and cross-thread/reopen isolation.
// Local offline fixtures only — no daemon, network, real CLI, or real MCP tools.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type {
  McpServerStatus,
  RuntimeEvent,
  RuntimeSnapshot,
  WorkspaceRole,
} from '../src/lib/api/types.ts';
import { loadErrorText } from '../src/lib/loadError.ts';
import {
  mcpReloadMessage,
  mcpReloadReport,
  mcpReloadTarget,
} from '../src/modules/threads/runtime/mcpReload.ts';
import {
  mcpChanged,
  mcpServerRows,
  mcpSummary,
  type GovernedServer,
} from '../src/modules/threads/runtime/mcpServers.ts';
import { applyEvents, fromSnapshot } from '../src/modules/threads/runtime/projection.ts';

type ReloadThread = NonNullable<Parameters<typeof mcpReloadTarget>[0]>;
type ReloadView = NonNullable<Parameters<typeof mcpReloadTarget>[1]>;

const TS = '2026-12-14T20:00:00Z';

function makeThread(overrides: Partial<ReloadThread> = {}): ReloadThread {
  return {
    id: 'garden',
    workspace_id: 'ws-harbor',
    created_by: 'user-owner',
    provider: 'codex',
    status: 'idle',
    native_thread_id: 'native-garden',
    background_tasks: [],
    ...overrides,
  };
}

function makeSnapshot(
  mcpServers: McpServerStatus[],
  nativeThreadId = 'native-garden',
): RuntimeSnapshot {
  return {
    provider_session: {
      status: 'ready',
      provider: 'codex',
      model: null,
      cwd: '/synthetic/project',
      updated_at: TS,
      last_error: null,
      background_tasks: [],
    },
    provider_thread: {
      native_thread_id: nativeThreadId,
      updated_at: TS,
    },
    turns: [],
    turn_items: [],
    runtime_requests: [],
    plans: [],
    queued_prompts: [],
    commands: [],
    mcp_servers: mcpServers,
  };
}

function makeView(
  mcpServers: McpServerStatus[],
  overrides: Partial<ReloadView> = {},
): ReloadView {
  return {
    session: { status: 'ready', provider: 'codex', background_tasks: [] },
    thread: { native_thread_id: 'native-garden' },
    requests: [],
    turns: [],
    queued: [],
    mcpServers,
    ...overrides,
  };
}

/** Pure state model mirroring RuntimeMcpServers.svelte's Reconnect job,
 *  pending map, generation counter, and derived note/status/report wiring. */
interface ReconnectJob {
  before: McpServerStatus[];
  busy: boolean;
  failed: boolean;
  message: string;
}

function createSheetModel() {
  const pending = new Map<string, ReconnectJob>();
  let generation = 0;
  let currentTarget: string | null = null;
  let action: ReconnectJob | undefined = undefined;

  function selectTarget(nextTarget: string | null): void {
    generation += 1;
    currentTarget = nextTarget;
    action = nextTarget ? pending.get(nextTarget) : undefined;
  }

  function close(): void {
    selectTarget(null);
  }

  function derive(servers: McpServerStatus[], governed: readonly GovernedServer[], agent = 'Codex') {
    const report = mcpReloadReport(
      servers,
      action && !action.busy && !action.failed ? action.before : undefined,
    );
    const rows = mcpServerRows(report.servers, governed, agent);
    const note =
      servers.length === 0
        ? `${agent} hasn’t started in this thread yet. Its servers show here once it does.`
        : action?.failed && servers === action.before
          ? `This list shows the last report from ${agent} before the reconnect attempt.`
          : `Servers last reported by ${agent} for this thread.`;
    const statusText = report.changed
      ? 'Codex reported a different Otto status. Check the server list below.'
      : (action?.message ?? '');
    const statusDanger = Boolean(action?.failed || report.changed);
    const buttonLabel = action?.busy ? 'Reconnecting…' : 'Reconnect Otto…';
    const buttonDisabled = Boolean(action?.busy);
    return { report, rows, note, statusText, statusDanger, buttonLabel, buttonDisabled };
  }

  async function reconnect(
    servers: McpServerStatus[],
    confirm: () => Promise<boolean>,
    requestReload: () => Promise<{ tool_count: number } | Record<string, unknown>>,
  ): Promise<boolean> {
    const key = currentTarget;
    const startedGen = generation;
    if (!key || pending.has(key)) return false;
    const ok = await confirm();
    if (!ok || startedGen !== generation || key !== currentTarget || pending.has(key)) return false;
    const job: ReconnectJob = {
      before: servers,
      busy: true,
      failed: false,
      message: 'Checking Otto tools in Codex…',
    };
    action = job;
    pending.set(key, job);
    try {
      const result = await requestReload();
      job.message = mcpReloadMessage((result as { tool_count: number })?.tool_count);
    } catch (error) {
      job.failed = true;
      job.message = `Couldn’t confirm the Otto connection. ${loadErrorText(error)}`;
    } finally {
      job.busy = false;
      pending.delete(key);
    }
    return true;
  }

  return {
    pending,
    selectTarget,
    close,
    derive,
    reconnect,
    getAction: () => action,
  };
}

test('Reload failures (502 timeout, 503 unavailable, 409 conflict, unreachable) keep Failed report and surface unconfirmed danger copy', async () => {
  const before: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Helper unavailable for garden' },
  ];
  const governed: GovernedServer[] = [
    { name: 'synthetic-docs', health_status: 'healthy', health_error: null, tools: 2 },
  ];
  const target = mcpReloadTarget(makeThread(), makeView(before), 'user-owner', true, 'editor');
  assert.ok(target);

  const cases: { label: string; error: unknown; expectedStatus: string }[] = [
    {
      label: '502 upstream timeout',
      error: { status: 502, message: 'upstream: Codex did not confirm the connection in time.' },
      expectedStatus: 'Couldn’t confirm the Otto connection. Codex did not confirm the connection in time.',
    },
    {
      label: '503 service unavailable with message',
      error: { status: 503, message: 'Simulated service outage.' },
      expectedStatus: 'Couldn’t confirm the Otto connection. Simulated service outage.',
    },
    {
      label: '503 service unavailable without message',
      error: { status: 503 },
      expectedStatus: 'Couldn’t confirm the Otto connection. The daemon answered 503.',
    },
    {
      label: '409 active turn conflict',
      error: { status: 409, message: 'conflict: Wait for the active turn to finish.' },
      expectedStatus: 'Couldn’t confirm the Otto connection. Wait for the active turn to finish.',
    },
    {
      label: 'daemon unreachable TypeError',
      error: new TypeError('Failed to fetch'),
      expectedStatus: 'Couldn’t confirm the Otto connection. Otto can’t reach the daemon.',
    },
  ];

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  for (const tc of cases) {
    const dispatched = await sheet.reconnect(
      before,
      async () => true,
      async () => {
        throw tc.error;
      },
    );
    assert.equal(dispatched, true, tc.label);
    assert.equal(sheet.pending.has(target), false, `${tc.label}: pending cleared in finally`);
    const ui = sheet.derive(before, governed);
    assert.equal(ui.statusText, tc.expectedStatus, tc.label);
    assert.equal(ui.statusDanger, true, tc.label);
    assert.equal(
      ui.note,
      'This list shows the last report from Codex before the reconnect attempt.',
      tc.label,
    );
    assert.equal(ui.buttonLabel, 'Reconnect Otto…', tc.label);
    assert.equal(ui.buttonDisabled, false, tc.label);
    assert.equal(ui.report.servers, before, `${tc.label}: pre-attempt list reference preserved`);
    assert.equal(ui.report.changed, false, tc.label);
    assert.deepEqual(
      ui.rows.map((r) => [r.name, r.status, r.tone, r.reason]),
      [
        ['otto', 'Failed', 'danger', 'Helper unavailable for garden'],
        [
          'synthetic-docs',
          'Not available',
          'warning',
          'It reaches the agent through Otto’s tools, which this thread doesn’t have',
        ],
      ],
      `${tc.label}: never optimistically claims Connected`,
    );
  }
});

test('Malformed, missing, negative, non-integer, or unsafe tool_count fails safely without claiming Connected', async () => {
  const before: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Bridge exited' },
  ];
  const target = mcpReloadTarget(makeThread(), makeView(before), 'user-owner', true, 'admin');
  assert.ok(target);

  const malformedReplies: Record<string, unknown>[] = [
    {},
    { tool_count: undefined },
    { tool_count: null },
    { tool_count: -1 },
    { tool_count: 1.5 },
    { tool_count: Number.NaN },
    { tool_count: Number.POSITIVE_INFINITY },
    { tool_count: Number.NEGATIVE_INFINITY },
    { tool_count: Number.MAX_SAFE_INTEGER + 1 },
    { tool_count: '3' },
  ];

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  for (const payload of malformedReplies) {
    const dispatched = await sheet.reconnect(
      before,
      async () => true,
      async () => payload,
    );
    assert.equal(dispatched, true);
    const ui = sheet.derive(before, []);
    assert.equal(
      ui.statusText,
      'Couldn’t confirm the Otto connection. Codex didn’t confirm the tool count.',
    );
    assert.equal(ui.statusDanger, true);
    assert.equal(ui.note, 'This list shows the last report from Codex before the reconnect attempt.');
    assert.equal(ui.report.servers, before);
    assert.deepEqual(ui.rows, [
      { name: 'otto', from: 'Otto', status: 'Failed', tone: 'danger', reason: 'Bridge exited' },
    ]);
  }
});

test('Failure (502 timeout) followed by verified success with tool_count: 0 reconciles Otto and governed rows while preserving non-otto servers', async () => {
  const before: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Helper unavailable for garden' },
    { name: 'otto', source: 'cli', state: 'failed', reason: 'CLI helper stopped' },
    { name: 'workspace-docs', source: 'workspace', state: 'added' },
    { name: 'local-cli', source: 'cli', state: 'needs_auth', reason: 'Sign in required' },
  ];
  const governed: GovernedServer[] = [
    { name: 'catalog-alpha', health_status: 'healthy', health_error: null, tools: 0 },
    { name: 'catalog-beta', health_status: 'unhealthy', health_error: 'upstream refused', tools: 2 },
  ];
  const target = mcpReloadTarget(makeThread(), makeView(before), 'user-owner', true, 'editor');
  assert.ok(target);

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  // Attempt 1: 502 upstream timeout.
  await sheet.reconnect(
    before,
    async () => true,
    async () => {
      throw { status: 502, message: 'upstream: Codex did not confirm the connection in time.' };
    },
  );
  const failedUi = sheet.derive(before, governed);
  assert.equal(failedUi.statusDanger, true);
  assert.equal(
    failedUi.note,
    'This list shows the last report from Codex before the reconnect attempt.',
  );
  assert.equal(failedUi.rows.find((r) => r.from === 'Otto')?.status, 'Failed');
  assert.equal(failedUi.rows.find((r) => r.name === 'catalog-alpha')?.status, 'Not available');
  assert.equal(failedUi.rows.find((r) => r.name === 'catalog-beta')?.status, 'Not available');

  // Attempt 2: verified success with tool_count: 0.
  await sheet.reconnect(
    before,
    async () => true,
    async () => ({ tool_count: 0 }),
  );
  const recoveredUi = sheet.derive(before, governed);
  assert.equal(recoveredUi.statusText, 'Otto reconnected. No tools are available.');
  assert.equal(recoveredUi.statusDanger, false);
  assert.equal(recoveredUi.note, 'Servers last reported by Codex for this thread.');
  assert.equal(recoveredUi.report.changed, false);

  // Original pre-attempt fixture must not be mutated; non-otto entries preserved by reference.
  assert.equal(before[0].state, 'failed');
  assert.equal(before[0].reason, 'Helper unavailable for garden');
  assert.deepEqual(recoveredUi.report.servers[0], {
    name: 'otto',
    source: 'otto',
    state: 'connected',
  });
  assert.equal(recoveredUi.report.servers[1], before[1]);
  assert.equal(recoveredUi.report.servers[2], before[2]);
  assert.equal(recoveredUi.report.servers[3], before[3]);

  // Problems (danger/warning) sort first by rank then name; Otto moves to Connected; governed zero-tool & unhealthy reflect Otto being up.
  assert.deepEqual(
    recoveredUi.rows.map((r) => [r.name, r.from, r.status, r.tone, r.reason]),
    [
      [
        'catalog-alpha',
        'Through Otto · 0 tools',
        'No tools',
        'warning',
        'None of its tools is turned on (MCP → this server → Tools)',
      ],
      ['catalog-beta', 'Through Otto · 2 tools', 'Failed', 'danger', 'upstream refused'],
      ['local-cli', 'Codex’s own config', 'Needs sign-in', 'warning', 'Sign in required'],
      ['otto', 'Codex’s own config', 'Failed', 'danger', 'CLI helper stopped'],
      ['otto', 'Otto', 'Connected', 'success', null],
      [
        'workspace-docs',
        'This workspace',
        'Added',
        'dim',
        'Codex doesn’t report whether it connected',
      ],
    ],
  );
});

test('Failure (503) then malformed reply then success with tool_count: 1 and N > 1 promotes healthy synthetic catalog rows to Connected', async () => {
  const before: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Socket closed' },
  ];
  const governed: GovernedServer[] = [
    { name: 'catalog-one', health_status: 'healthy', health_error: null, tools: 1 },
    { name: 'catalog-many', health_status: 'healthy', health_error: null, tools: 3 },
  ];
  const target = mcpReloadTarget(makeThread(), makeView(before), 'user-owner', true, 'editor');
  assert.ok(target);

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  // Initial pre-reload summary: all 3 rows need attention.
  const initialUi = sheet.derive(before, governed);
  assert.equal(mcpSummary(initialUi.rows), 'MCP · 3 servers · 3 need attention');

  // Attempt 1: 503 outage.
  await sheet.reconnect(
    before,
    async () => true,
    async () => {
      throw { status: 503, message: 'Service temporarily unavailable.' };
    },
  );
  assert.equal(
    sheet.derive(before, governed).statusText,
    'Couldn’t confirm the Otto connection. Service temporarily unavailable.',
  );

  // Attempt 2: malformed 200 {} missing tool_count.
  await sheet.reconnect(
    before,
    async () => true,
    async () => ({}),
  );
  assert.equal(
    sheet.derive(before, governed).statusText,
    'Couldn’t confirm the Otto connection. Codex didn’t confirm the tool count.',
  );
  assert.equal(mcpSummary(sheet.derive(before, governed).rows), 'MCP · 3 servers · 3 need attention');

  // Attempt 3: verified success with tool_count: 1 (singular grammar).
  await sheet.reconnect(
    before,
    async () => true,
    async () => ({ tool_count: 1 }),
  );
  const oneUi = sheet.derive(before, governed);
  assert.equal(oneUi.statusText, 'Otto reconnected. 1 tool is available.');
  assert.equal(oneUi.statusDanger, false);
  assert.equal(mcpSummary(oneUi.rows), 'MCP · 3 servers');

  // Attempt 4: verified success with tool_count: 4 (plural grammar).
  await sheet.reconnect(
    before,
    async () => true,
    async () => ({ tool_count: 4 }),
  );
  const fourUi = sheet.derive(before, governed);
  assert.equal(fourUi.statusText, 'Otto reconnected. 4 tools are available.');
  assert.equal(fourUi.statusDanger, false);
  assert.deepEqual(
    fourUi.rows.map((r) => [r.name, r.from, r.status, r.tone]),
    [
      ['otto', 'Otto', 'Connected', 'success'],
      ['catalog-many', 'Through Otto · 3 tools', 'Connected', 'success'],
      ['catalog-one', 'Through Otto · 1 tool', 'Connected', 'success'],
    ],
  );
});

test('Live mcp_servers.updated snapshots after verified success always win, flagging divergent Otto states', async () => {
  const initialServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Initial outage' },
  ];
  let proj = fromSnapshot(makeSnapshot(initialServers), 3);
  const before = proj.mcpServers;
  const thread = makeThread();
  const target = mcpReloadTarget(thread, proj, 'user-owner', true, 'editor');
  assert.ok(target);

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  await sheet.reconnect(
    before,
    async () => true,
    async () => ({ tool_count: 2 }),
  );
  assert.equal(sheet.derive(proj.mcpServers, []).report.changed, false);
  assert.equal(sheet.derive(proj.mcpServers, []).rows[0].status, 'Connected');

  const pushServers = (sequence: number, mcp_servers: McpServerStatus[]) => {
    const ev: RuntimeEvent = {
      type: 'mcp_servers.updated',
      session_id: 'garden',
      sequence,
      ts: TS,
      mcp_servers,
    };
    const next = applyEvents(proj, [ev]);
    assert.equal(next.gap, false);
    proj = next.projection;
  };

  // Newer live event confirming Connected: takes precedence, changed remains false.
  pushServers(4, [{ name: 'otto', source: 'otto', state: 'connected' }]);
  const matchedUi = sheet.derive(proj.mcpServers, []);
  assert.equal(matchedUi.report.servers, proj.mcpServers);
  assert.equal(matchedUi.report.changed, false);
  assert.equal(matchedUi.statusDanger, false);
  assert.equal(matchedUi.statusText, 'Otto reconnected. 2 tools are available.');

  // Newer live event reporting Failed: wins and surfaces divergent danger warning.
  pushServers(5, [{ name: 'otto', source: 'otto', state: 'failed', reason: 'New report from Codex' }]);
  const failedLiveUi = sheet.derive(proj.mcpServers, []);
  assert.equal(failedLiveUi.report.servers, proj.mcpServers);
  assert.equal(failedLiveUi.report.changed, true);
  assert.equal(failedLiveUi.statusDanger, true);
  assert.equal(
    failedLiveUi.statusText,
    'Codex reported a different Otto status. Check the server list below.',
  );
  assert.equal(failedLiveUi.rows[0].status, 'Failed');
  assert.equal(failedLiveUi.rows[0].reason, 'New report from Codex');

  // Newer live event reporting needs_auth: also flags changed.
  pushServers(6, [{ name: 'otto', source: 'otto', state: 'needs_auth', reason: 'Token expired' }]);
  assert.equal(sheet.derive(proj.mcpServers, []).report.changed, true);

  // Newer live event omitting otto completely: flags changed.
  pushServers(7, [{ name: 'cli-only', source: 'cli', state: 'connected' }]);
  assert.equal(sheet.derive(proj.mcpServers, []).report.changed, true);

  // Newer live event disabling otto: flags changed AND removes reload target eligibility.
  pushServers(8, [{ name: 'otto', source: 'otto', state: 'disabled', reason: 'Disabled in workspace' }]);
  assert.equal(sheet.derive(proj.mcpServers, []).report.changed, true);
  assert.equal(mcpReloadTarget(thread, proj, 'user-owner', true, 'editor'), null);
});

test('Live mcp_servers.updated arriving while reload is in flight preserves live status and still requires verified reply for counts', async () => {
  const initialServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Stale failure' },
  ];
  let proj = fromSnapshot(makeSnapshot(initialServers), 3);
  const before = proj.mcpServers;
  const thread = makeThread();
  const target = mcpReloadTarget(thread, proj, 'user-owner', true, 'editor');
  assert.ok(target);

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  let releaseReply!: (resp: { tool_count: number }) => void;
  const inflight = sheet.reconnect(
    before,
    async () => true,
    () =>
      new Promise<{ tool_count: number }>((resolve) => {
        releaseReply = resolve;
      }),
  );

  // While busy: button disabled, status checking.
  await Promise.resolve();
  assert.equal(sheet.pending.has(target), true);
  let busyUi = sheet.derive(proj.mcpServers, []);
  assert.equal(busyUi.buttonDisabled, true);
  assert.equal(busyUi.buttonLabel, 'Reconnecting…');
  assert.equal(busyUi.statusText, 'Checking Otto tools in Codex…');

  // Live event arrives before HTTP reply settles.
  proj = applyEvents(proj, [
    {
      type: 'mcp_servers.updated',
      session_id: 'garden',
      sequence: 4,
      ts: TS,
      mcp_servers: [{ name: 'otto', source: 'otto', state: 'connected' }],
    },
  ]).projection;

  // Sheet shows live Connected row immediately, yet stays busy waiting for verified tool_count.
  busyUi = sheet.derive(proj.mcpServers, []);
  assert.equal(busyUi.rows[0].status, 'Connected');
  assert.equal(busyUi.buttonDisabled, true);
  assert.equal(busyUi.statusText, 'Checking Otto tools in Codex…');
  assert.equal(busyUi.report.changed, false);

  releaseReply({ tool_count: 3 });
  await inflight;

  const doneUi = sheet.derive(proj.mcpServers, []);
  assert.equal(doneUi.buttonDisabled, false);
  assert.equal(doneUi.statusDanger, false);
  assert.equal(doneUi.statusText, 'Otto reconnected. 3 tools are available.');
  assert.equal(doneUi.report.servers, proj.mcpServers);
  assert.equal(doneUi.report.changed, false);
});

test('Details card summary stays last-reported on projection.mcpServers until live mcp_servers.updated arrives, while sheet shows verified local report', async () => {
  const initialServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Helper unavailable' },
  ];
  let proj = fromSnapshot(makeSnapshot(initialServers), 1);
  const target = mcpReloadTarget(makeThread(), proj, 'user-owner', true, 'editor');
  assert.ok(target);

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  await sheet.reconnect(
    proj.mcpServers,
    async () => true,
    async () => ({ tool_count: 2 }),
  );

  // Sheet applies mcpReloadReport locally -> Connected.
  const sheetUi = sheet.derive(proj.mcpServers, []);
  assert.equal(mcpSummary(sheetUi.rows), 'MCP · 1 server');

  // ThreadDetailsCard reads projection.mcpServers directly without mcpReloadReport.
  const detailsSummaryBeforeEvent = mcpSummary(mcpServerRows(proj.mcpServers, [], 'The agent'));
  assert.equal(detailsSummaryBeforeEvent, 'MCP · 1 server · 1 needs attention');

  // Once Codex emits live mcp_servers.updated, both sheet and details card agree.
  proj = applyEvents(proj, [
    {
      type: 'mcp_servers.updated',
      session_id: 'garden',
      sequence: 2,
      ts: TS,
      mcp_servers: [{ name: 'otto', source: 'otto', state: 'connected' }],
    },
  ]).projection;
  const detailsSummaryAfterEvent = mcpSummary(mcpServerRows(proj.mcpServers, [], 'The agent'));
  assert.equal(detailsSummaryAfterEvent, 'MCP · 1 server');
  assert.equal(mcpSummary(sheet.derive(proj.mcpServers, []).rows), 'MCP · 1 server');
});

test('Reopening sheet reattaches only to in-flight reload, never to finished failure; switching thread or workspace isolates replies and aborts stale confirmation', async () => {
  const gardenServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Garden outage' },
  ];
  const orchardServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Orchard outage' },
  ];
  const summitServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Summit outage' },
  ];

  const gardenTarget = mcpReloadTarget(
    makeThread({ id: 'garden', workspace_id: 'ws-harbor', native_thread_id: 'native-garden' }),
    makeView(gardenServers, { thread: { native_thread_id: 'native-garden' } }),
    'user-owner',
    true,
    'editor',
  );
  const orchardTarget = mcpReloadTarget(
    makeThread({ id: 'orchard', workspace_id: 'ws-harbor', native_thread_id: 'native-orchard' }),
    makeView(orchardServers, { thread: { native_thread_id: 'native-orchard' } }),
    'user-owner',
    true,
    'editor',
  );
  const summitTarget = mcpReloadTarget(
    makeThread({ id: 'garden', workspace_id: 'ws-summit', native_thread_id: 'native-garden' }),
    makeView(summitServers, { thread: { native_thread_id: 'native-garden' } }),
    'user-owner',
    true,
    'editor',
  );

  assert.ok(gardenTarget && orchardTarget && summitTarget);
  assert.notEqual(gardenTarget, orchardTarget);
  assert.notEqual(gardenTarget, summitTarget);

  const sheet = createSheetModel();
  sheet.selectTarget(gardenTarget);

  let rejectGarden!: (err: unknown) => void;
  const gardenCall = sheet.reconnect(
    gardenServers,
    async () => true,
    () =>
      new Promise<{ tool_count: number }>((_resolve, reject) => {
        rejectGarden = reject;
      }),
  );
  await Promise.resolve();
  assert.equal(sheet.derive(gardenServers, []).buttonDisabled, true);

  // Close and reopen same target while in flight -> reattaches to pending job, blocks duplicate click.
  sheet.close();
  sheet.selectTarget(gardenTarget);
  assert.equal(sheet.derive(gardenServers, []).buttonDisabled, true);
  assert.equal(sheet.derive(gardenServers, []).buttonLabel, 'Reconnecting…');
  let duplicateCalls = 0;
  const duplicateDispatched = await sheet.reconnect(
    gardenServers,
    async () => true,
    async () => {
      duplicateCalls += 1;
      return { tool_count: 1 };
    },
  );
  assert.equal(duplicateDispatched, false);
  assert.equal(duplicateCalls, 0);

  // Switch to another thread while garden is still in flight -> orchard is clean and enabled.
  sheet.selectTarget(orchardTarget);
  const orchardBeforeFailure = sheet.derive(orchardServers, []);
  assert.equal(orchardBeforeFailure.buttonDisabled, false);
  assert.equal(orchardBeforeFailure.statusText, '');
  assert.equal(orchardBeforeFailure.statusDanger, false);

  // Garden's delayed 502 settles while user is viewing orchard -> zero bleed into orchard.
  rejectGarden({ status: 502, message: 'upstream: Codex did not confirm the connection in time.' });
  await gardenCall;
  const orchardAfterGardenFailure = sheet.derive(orchardServers, []);
  assert.equal(orchardAfterGardenFailure.statusText, '');
  assert.equal(orchardAfterGardenFailure.statusDanger, false);
  assert.equal(orchardAfterGardenFailure.rows[0].reason, 'Orchard outage');

  // Reopening garden after its failure finished starts clean (no persisted error history).
  sheet.selectTarget(gardenTarget);
  const gardenReopened = sheet.derive(gardenServers, []);
  assert.equal(gardenReopened.statusText, '');
  assert.equal(gardenReopened.statusDanger, false);
  assert.equal(gardenReopened.buttonDisabled, false);
  assert.equal(gardenReopened.note, 'Servers last reported by Codex for this thread.');

  // Stale confirmation aborted if target changes (e.g. thread switches or otto becomes disabled) mid-dialog.
  let resolveConfirm!: (ok: boolean) => void;
  let reloadCalls = 0;
  const confirmPromise = sheet.reconnect(
    gardenServers,
    () =>
      new Promise<boolean>((resolve) => {
        resolveConfirm = resolve;
      }),
    async () => {
      reloadCalls += 1;
      return { tool_count: 1 };
    },
  );
  sheet.selectTarget(null);
  resolveConfirm(true);
  assert.equal(await confirmPromise, false);
  assert.equal(reloadCalls, 0);
});

test('Target eligibility enforces row.background_tasks, all active Otto states, workspace roles, and scratch workspace', () => {
  const row = makeThread();
  const baseView = makeView([{ name: 'otto', source: 'otto', state: 'failed' }]);

  // Row-level background_tasks also block reload even if view.session.background_tasks is empty.
  assert.equal(
    mcpReloadTarget(
      makeThread({
        background_tasks: [{ id: 'bg-1', label: 'Running build', kind: 'command', started_at: TS }],
      }),
      baseView,
      'user-owner',
      true,
      'admin',
    ),
    null,
  );

  // Every non-disabled, non-unsupported Otto state is eligible for reload.
  for (const state of ['failed', 'connected', 'starting', 'added', 'needs_auth'] as const) {
    assert.ok(
      mcpReloadTarget(
        row,
        makeView([{ name: 'otto', source: 'otto', state }]),
        'user-owner',
        true,
        'editor',
      ),
      `state=${state} should be eligible`,
    );
  }
  for (const state of ['disabled', 'unsupported'] as const) {
    assert.equal(
      mcpReloadTarget(
        row,
        makeView([{ name: 'otto', source: 'otto', state }]),
        'user-owner',
        true,
        'editor',
      ),
      null,
      `state=${state} must not be eligible`,
    );
  }

  // Workspace roles vs scratch workspace.
  for (const role of ['editor', 'admin'] as WorkspaceRole[]) {
    assert.ok(mcpReloadTarget(row, baseView, 'user-owner', true, role));
  }
  for (const role of ['viewer', undefined] as (WorkspaceRole | undefined)[]) {
    assert.equal(mcpReloadTarget(row, baseView, 'user-owner', true, role), null);
  }
  assert.ok(
    mcpReloadTarget(makeThread({ workspace_id: 'scratch' }), baseView, 'user-owner', true, undefined),
  );
});

test('Native workspace server drift (mcpChanged) stays separate from Otto reload status', () => {
  const spawn: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Reload target only' },
    { name: 'Workspace servers', source: 'workspace', state: 'added' },
    { name: 'native-a', source: 'workspace', state: 'added' },
    { name: 'cli-tool', source: 'cli', state: 'connected' },
  ];
  assert.equal(mcpChanged(spawn, ['native-a']), false);
  const afterReload = mcpReloadReport(spawn, spawn).servers;
  assert.equal(mcpChanged(afterReload, ['native-a']), false);
  assert.equal(mcpChanged(afterReload, ['native-a', 'native-b']), true);
  assert.equal(mcpChanged(afterReload, []), true);
});
