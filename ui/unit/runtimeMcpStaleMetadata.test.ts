// Offline unit regression for Codex Threads MCP status observation and stale
// client metadata after daemon return. Exercises the real projection, buffer,
// reload/row/summary helpers, LiveRegistry, RuntimeThreads, and RuntimeViews
// with synthetic local fixtures only — zero network, zero daemon, zero automatic
// POST /runtime-sessions/{id}/mcp/reload calls.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type {
  McpServerStatus,
  ProviderSessionStatus,
  RuntimeEvent,
  RuntimeProvider,
  RuntimeReplay,
  RuntimeSession,
  RuntimeSessionStatus,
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
  mcpServerRows,
  mcpSummary,
  type GovernedServer,
} from '../src/modules/threads/runtime/mcpServers.ts';
import * as projectionMod from '../src/modules/threads/runtime/projection.ts';
import {
  applyEvents,
  applyReplay,
  fromSnapshot,
} from '../src/modules/threads/runtime/projection.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const { LiveRegistry } = loadSource(
  new URL('../src/lib/live.ts', import.meta.url),
  { './poll': { pollWhileVisible: () => ({ stop() {}, now() {}, reschedule() {} }) } },
) as {
  LiveRegistry: new () => {
    on(types: readonly string[], fn: (ev: { type: string; [k: string]: unknown }) => void): () => void;
    onResync(fn: () => void): () => void;
    onConnection(fn: (connected: boolean) => void): () => void;
    connected(): boolean;
    dispatch(ev: { type: string; [k: string]: unknown }): void;
    resync(): void;
    setConnected(up: boolean): void;
  };
};

const runtimeBufferMod = loadSource(
  new URL('../src/modules/threads/runtime/runtimeBuffer.ts', import.meta.url),
  { './projection': projectionMod },
) as {
  ReplayBuffer: new () => {
    push(ev: RuntimeEvent): void;
    fold(base: ReturnType<typeof fromSnapshot>): { projection: ReturnType<typeof fromSnapshot>; gap: boolean };
    readonly length: number;
    latest: number;
  };
  estimateProjectionBytes: (p: ReturnType<typeof fromSnapshot>) => number;
};
const { ReplayBuffer } = runtimeBufferMod;

type ReloadThread = NonNullable<Parameters<typeof mcpReloadTarget>[0]>;
type ReloadView = NonNullable<Parameters<typeof mcpReloadTarget>[1]>;

const TS_BEFORE = '2026-12-14T19:00:00Z';
const TS_AFTER = '2026-12-14T19:05:00Z';
const flush = () => new Promise<void>((resolve) => setImmediate(resolve));

function makeRow(overrides: Partial<RuntimeSession> = {}): RuntimeSession {
  return {
    id: 'garden',
    workspace_id: 'ws-harbor',
    provider: 'codex',
    title: 'Harbor synthetic thread',
    cwd: '/synthetic/harbor',
    native_thread_id: 'native-before',
    status: 'idle',
    access_mode: 'auto-accept-edits',
    created_by: 'user-owner',
    created_at: TS_BEFORE,
    last_active_at: TS_BEFORE,
    last_sequence: 10,
    background_tasks: [],
    capabilities: { steer: false, images: true, files: true },
    ...overrides,
  };
}

function makeSnapshot(
  mcpServers: McpServerStatus[] | undefined,
  opts: {
    nativeThreadId?: string | null;
    sessionStatus?: ProviderSessionStatus;
    provider?: RuntimeProvider;
  } = {},
): RuntimeSnapshot {
  return {
    provider_session: {
      status: opts.sessionStatus ?? 'ready',
      provider: opts.provider ?? 'codex',
      model: null,
      cwd: '/synthetic/harbor',
      updated_at: TS_BEFORE,
      last_error: null,
      background_tasks: [],
    },
    provider_thread:
      opts.nativeThreadId === null
        ? null
        : {
            native_thread_id: opts.nativeThreadId ?? 'native-before',
            updated_at: TS_BEFORE,
          },
    turns: [],
    turn_items: [],
    runtime_requests: [],
    plans: [],
    queued_prompts: [],
    commands: [],
    ...(mcpServers !== undefined ? { mcp_servers: mcpServers } : {}),
  };
}

function makeView(
  mcpServers: McpServerStatus[],
  overrides: Partial<ReloadView> = {},
): ReloadView {
  return {
    session: { status: 'ready', provider: 'codex', background_tasks: [] },
    thread: { native_thread_id: 'native-before' },
    requests: [],
    turns: [],
    queued: [],
    mcpServers,
    ...overrides,
  };
}

function mcpUpdatedEvent(
  sequence: number,
  mcpServers: McpServerStatus[],
  sessionId = 'garden',
): RuntimeEvent {
  return {
    type: 'mcp_servers.updated',
    session_id: sessionId,
    sequence,
    ts: TS_AFTER,
    mcp_servers: mcpServers,
  };
}

/** Deterministic offline harness wiring the real production RuntimeThreads and
 *  RuntimeViews stores to a shared LiveRegistry and recorded API stub. */
function createRuntimeObserverHarness(
  onGet: (path: string) => Promise<unknown>,
) {
  const live = new LiveRegistry();
  const getPaths: string[] = [];
  const postPaths: string[] = [];

  const apiStub = {
    get: async (path: string) => {
      getPaths.push(path);
      return onGet(path);
    },
    post: async (path: string) => {
      postPaths.push(path);
      throw new Error(`Unexpected automatic POST: ${path}`);
    },
    patch: async (path: string) => {
      postPaths.push(`PATCH:${path}`);
      throw new Error(`Unexpected automatic PATCH: ${path}`);
    },
    del: async (path: string) => {
      postPaths.push(`DELETE:${path}`);
      throw new Error(`Unexpected automatic DELETE: ${path}`);
    },
  };

  const liveStub = {
    appLive: live,
    onLive: (types: readonly string[], fn: (ev: { type: string; [k: string]: unknown }) => void) =>
      live.on(types, fn),
  };

  const runtimeDraftsStub = {
    runtimeDrafts: {
      epoch: 0,
      hold: () => () => {},
      forget: () => () => {},
    },
  };

  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: apiStub },
      '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
      '../../../lib/stores/runtimeDrafts.svelte': runtimeDraftsStub,
      '../../../lib/live': liveStub,
      '../../../lib/router.svelte': { router: { module: 'threads', parts: ['threads', 'garden'] } },
      '../../../lib/stores/runtimeAttention.svelte': {
        noteRuntimeWaiting: () => {},
        syncRuntimeWaiting: () => {},
      },
      '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
      '../threadsStore.svelte': {
        threads: { paneIds: ['garden'], focusedSessionId: 'garden', closePane: () => {} },
      },
      './childThreads': { inWatchedFamily: () => false, isEngineThread: () => false },
      '../../../lib/providers': {
        isRuntimeProvider: (p: string) =>
          ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi'].includes(p),
        RUNTIME_PROVIDERS: ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'pi'],
        sessionProviderSlug: (r: { provider: string }) => r.provider,
      },
    },
  );

  const { runtimeViews } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeView.svelte.ts', import.meta.url),
    {
      '../../../lib/stores/loadedEdits.svelte': { loadedEdits: {} },
      '../../../lib/conversationPosition': { initialPosition: () => null },
      '../../../lib/api/client': { api: apiStub },
      '../../../lib/perfCount': { perfCount: () => {} },
      '../../../lib/api/lane': { inLane: (_lane: string, fn: () => unknown) => fn() },
      '../../../lib/live': liveStub,
      '../../../lib/poll': {
        pollWhileVisible: () => ({ stop() {}, now() {}, reschedule() {} }),
      },
      '../../../lib/telemetry': { startMeasurement: () => null },
      './projection': projectionMod,
      './runtimeBuffer': runtimeBufferMod,
      './agentTasks': { evictSharedAgentTasks: () => {} },
      './runtimeThreads.svelte': { runtimeThreads },
      '../../../lib/stores/runtimeDrafts.svelte': runtimeDraftsStub,
    },
  );

  return { live, runtimeThreads, runtimeViews, getPaths, postPaths };
}

/** Pure state model mirroring RuntimeMcpServers.svelte's Reconnect job,
 *  in-flight pending map, generation counter, and derived sheet UI state. */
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

  function derive(
    servers: McpServerStatus[],
    governed: readonly GovernedServer[],
    agent = 'Codex',
  ) {
    const report = mcpReloadReport(
      servers,
      action && !action.busy && !action.failed ? action.before : undefined,
    );
    const priorOtto = Boolean(action?.failed && servers === action.before);
    const rows = mcpServerRows(report.servers, governed, agent, priorOtto);
    const note =
      servers.length === 0
        ? `${agent} hasn’t started in this thread yet. Its servers show here once it does.`
        : priorOtto
          ? `This list shows the last report from ${agent} before the reconnect attempt.`
          : action?.failed
            ? `${agent} sent a new report. The error applies to the last reconnect attempt.`
            : `Servers last reported by ${agent} for this thread.`;
    const statusText = report.changed
      ? 'Codex reported a different Otto status. Check the server list below.'
      : (action?.message ?? '');
    const statusDanger = Boolean(action?.failed || report.changed);
    return { report, priorOtto, rows, note, statusText, statusDanger, busy: Boolean(action?.busy) };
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

  return { pending, selectTarget, close, derive, reconnect };
}

test('Daemon return preserves stale client mcpServers on replay failure or empty restart-floor replay with zero automatic reload calls', async () => {
  const preRestartServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Pre-restart bridge closed' },
    { name: 'local-cli', source: 'cli', state: 'connected' },
  ];
  let replayMode: 'initial' | 'outage' | 'empty-restart-floor' = 'initial';
  let rowForServer = makeRow({ last_sequence: 10 });

  const h = createRuntimeObserverHarness(async (path) => {
    if (path === '/workspaces/ws-harbor/runtime-sessions' || path === '/runtime-sessions') {
      return [rowForServer];
    }
    if (path.startsWith('/runtime-sessions/garden/events')) {
      if (replayMode === 'initial') {
        const snap: RuntimeReplay = {
          kind: 'snapshot',
          snapshot_sequence: 10,
          snapshot: makeSnapshot(preRestartServers),
        };
        return snap;
      }
      if (replayMode === 'outage') {
        throw { status: 503, message: 'Daemon restarting.' };
      }
      const eventsReplay: RuntimeReplay = {
        kind: 'events',
        events: [],
        last_sequence: 70_000,
      };
      return eventsReplay;
    }
    throw new Error(`Unexpected GET: ${path}`);
  });

  const unmountThreads = h.runtimeThreads.mount();
  await h.runtimeThreads.load('ws-harbor');
  const closeView = h.runtimeViews.open('garden');
  await flush();

  const initialProj = h.runtimeViews.projections['garden'];
  assert.ok(initialProj);
  assert.equal(initialProj.lastSequence, 10);
  assert.deepEqual(initialProj.mcpServers, preRestartServers);
  const preRestartRef = initialProj.mcpServers;

  // Simulate daemon disconnect -> return while events replay still returns 503.
  replayMode = 'outage';
  h.live.setConnected(false);
  h.live.setConnected(true);
  h.live.resync();
  await flush();

  assert.equal(h.postPaths.length, 0, 'zero automatic POST/reload calls during outage return');
  assert.ok(h.runtimeViews.staleError['garden'], 'failed post-return replay surfaces staleError');
  assert.equal(
    h.runtimeViews.projections['garden'].mcpServers,
    preRestartRef,
    'stale pre-restart mcpServers array stays intact while replay fails',
  );
  assert.equal(
    mcpSummary(mcpServerRows(h.runtimeViews.projections['garden'].mcpServers, [], 'The agent')),
    'MCP · 2 servers · 1 needs attention',
  );

  // Daemon finishes booting: replay succeeds across restart sequence floor with no mcp_servers.updated yet.
  replayMode = 'empty-restart-floor';
  rowForServer = makeRow({ last_sequence: 70_000 });
  h.live.resync();
  await flush();
  await flush();

  assert.equal(h.postPaths.length, 0, 'zero automatic POST/reload calls after daemon return');
  assert.equal(h.runtimeViews.staleError['garden'], undefined, 'staleError clears on replay success');
  assert.equal(h.runtimeViews.projections['garden'].lastSequence, 70_000);
  assert.equal(
    h.runtimeViews.projections['garden'].mcpServers,
    preRestartRef,
    'without a new mcp_servers.updated event, client retains last-reported stale metadata',
  );
  assert.ok(
    mcpReloadTarget(
      h.runtimeThreads.get('garden'),
      h.runtimeViews.projections['garden'],
      'user-owner',
      true,
      'editor',
    ),
    'eligible Codex thread remains manually reloadable while metadata is stale',
  );

  // Live mcp_servers.updated finally arrives on the reconnected stream -> replaces stale metadata.
  const freshServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'connected' },
    { name: 'local-cli', source: 'cli', state: 'connected' },
  ];
  h.live.dispatch({
    type: 'agent_runtime_event',
    event: mcpUpdatedEvent(70_001, freshServers),
  });
  await flush();

  assert.equal(h.postPaths.length, 0, 'still zero automatic reloads when live update lands');
  assert.equal(h.runtimeViews.projections['garden'].lastSequence, 70_001);
  assert.equal(h.runtimeViews.projections['garden'].mcpServers, freshServers);
  assert.equal(
    mcpSummary(mcpServerRows(h.runtimeViews.projections['garden'].mcpServers, [], 'The agent')),
    'MCP · 2 servers',
  );
  assert.ok(
    h.getPaths.some((p) => p.includes('/runtime-sessions/garden/events?after_sequence=10')),
    'post-return replay used applied sequence watermark',
  );

  closeView();
  unmountThreads();
});

test('Stale snapshots and older events cannot regress live mcpServers; held live events fold over slower post-return snapshot', async () => {
  const liveConnected: McpServerStatus[] = [{ name: 'otto', source: 'otto', state: 'connected' }];
  const staleFailed: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Stale pre-restart error' },
  ];

  // Projection already applied live Connected at seq 20.
  const proj20 = fromSnapshot(makeSnapshot(liveConnected), 20);

  // 1. Stale snapshot (snapshot_sequence < lastSequence) must be ignored completely.
  const afterStaleSnap = applyReplay(proj20, {
    kind: 'snapshot',
    snapshot_sequence: 15,
    snapshot: makeSnapshot(staleFailed),
  });
  assert.equal(afterStaleSnap, proj20);
  assert.equal(afterStaleSnap.mcpServers, liveConnected);

  // 2. Duplicate / older mcp_servers.updated event cannot overwrite seq 20.
  const afterOldEvent = applyEvents(proj20, [
    mcpUpdatedEvent(19, staleFailed),
    mcpUpdatedEvent(20, staleFailed),
  ]);
  assert.equal(afterOldEvent.gap, false);
  assert.equal(afterOldEvent.projection, proj20);
  assert.equal(afterOldEvent.projection.mcpServers, liveConnected);

  // 3. Sequence jump reports gap and refuses to fold out-of-order mcp_servers.updated.
  const gapped = applyEvents(proj20, [mcpUpdatedEvent(25, staleFailed)]);
  assert.equal(gapped.gap, true);
  assert.equal(gapped.projection.lastSequence, 20);
  assert.equal(gapped.projection.mcpServers, liveConnected);

  // 4. Held live mcp_servers.updated in ReplayBuffer folds on top of a slower post-return snapshot.
  const replayGate = deferred<RuntimeReplay>();
  let calls = 0;
  const h = createRuntimeObserverHarness(async (path) => {
    if (path.startsWith('/runtime-sessions/garden/events')) {
      calls += 1;
      if (calls === 1) {
        return {
          kind: 'snapshot',
          snapshot_sequence: 10,
          snapshot: makeSnapshot(staleFailed),
        } satisfies RuntimeReplay;
      }
      return replayGate.promise;
    }
    return [];
  });

  const closeView = h.runtimeViews.open('garden');
  await flush();
  assert.equal(h.runtimeViews.projections['garden'].lastSequence, 10);

  // Trigger post-return replay, then deliver live mcp_servers.updated (seq 70_001) before replay resolves.
  h.live.setConnected(true);
  h.live.resync();
  h.live.dispatch({
    type: 'agent_runtime_event',
    event: mcpUpdatedEvent(70_001, liveConnected),
  });

  // Replay resolves with seq 70_000 snapshot still showing staleFailed.
  replayGate.resolve({
    kind: 'snapshot',
    snapshot_sequence: 70_000,
    snapshot: makeSnapshot(staleFailed),
  });
  await flush();
  await flush();

  assert.equal(h.postPaths.length, 0);
  assert.equal(h.runtimeViews.projections['garden'].lastSequence, 70_001);
  assert.equal(
    h.runtimeViews.projections['garden'].mcpServers,
    liveConnected,
    'live mcp_servers.updated held during replay wins over stale snapshot',
  );

  // Also check ReplayBuffer directly + snapshot omitting mcp_servers resets to [].
  const buf = new ReplayBuffer();
  buf.push(mcpUpdatedEvent(70_002, staleFailed));
  const folded = buf.fold(fromSnapshot(makeSnapshot(liveConnected), 70_001));
  assert.equal(folded.gap, false);
  assert.equal(folded.projection.mcpServers, staleFailed);

  const cleared = applyReplay(folded.projection, {
    kind: 'snapshot',
    snapshot_sequence: 70_003,
    snapshot: makeSnapshot(undefined),
  });
  assert.deepEqual(cleared.mcpServers, []);
  assert.equal(
    mcpReloadTarget(makeRow(), cleared, 'user-owner', true, 'editor'),
    null,
    'snapshot with no mcp_servers disables reload target',
  );

  closeView();
});

test('Split-brain metadata after daemon return (mismatched native_thread_id or non-ready session/row status) blocks reload until converged', async () => {
  const staleServers: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Stale error' },
  ];
  const rowOld = makeRow({ native_thread_id: 'native-old', status: 'idle' });
  const rowNew = makeRow({ native_thread_id: 'native-new', status: 'idle' });
  const viewOld = makeView(staleServers, { thread: { native_thread_id: 'native-old' } });
  const viewNew = makeView(staleServers, { thread: { native_thread_id: 'native-new' } });

  const oldKey = mcpReloadTarget(rowOld, viewOld, 'user-owner', true, 'editor');
  const newKey = mcpReloadTarget(rowNew, viewNew, 'user-owner', true, 'editor');
  assert.ok(oldKey && newKey);
  assert.notEqual(oldKey, newKey, 'new native_thread_id yields a distinct reload target key');

  // Mismatch in either direction blocks reload while client row and projection disagree.
  assert.equal(mcpReloadTarget(rowOld, viewNew, 'user-owner', true, 'editor'), null);
  assert.equal(mcpReloadTarget(rowNew, viewOld, 'user-owner', true, 'editor'), null);

  // Stale idle row paired with post-restart non-ready provider_session blocks reload.
  for (const status of ['starting', 'running', 'waiting', 'stopped', 'error'] as const) {
    assert.equal(
      mcpReloadTarget(
        rowOld,
        makeView(staleServers, { session: { status, provider: 'codex', background_tasks: [] } }),
        'user-owner',
        true,
        'editor',
      ),
      null,
      `provider_session.status=${status} must block reload even on stale idle row`,
    );
  }

  // Stale ready provider_session paired with post-restart non-idle row blocks reload.
  for (const status of [
    'starting',
    'working',
    'awaiting_permission',
    'dormant',
    'closed',
  ] as RuntimeSessionStatus[]) {
    assert.equal(
      mcpReloadTarget(makeRow({ status }), viewOld, 'user-owner', true, 'editor'),
      null,
      `row.status=${status} must block reload even on stale ready projection`,
    );
  }

  // Verify live provider_thread.updated changing native_thread_id in RuntimeViews while RuntimeThreads
  // still holds stale row.native_thread_id blocks reload until RuntimeThreads resyncs the row.
  let serverRow = makeRow({ native_thread_id: 'native-old', last_sequence: 10 });
  const h = createRuntimeObserverHarness(async (path) => {
    if (path === '/workspaces/ws-harbor/runtime-sessions' || path === '/runtime-sessions') {
      return [serverRow];
    }
    if (path.startsWith('/runtime-sessions/garden/events')) {
      return {
        kind: 'snapshot',
        snapshot_sequence: 10,
        snapshot: makeSnapshot(staleServers, { nativeThreadId: 'native-old' }),
      } satisfies RuntimeReplay;
    }
    throw new Error(`Unexpected GET: ${path}`);
  });

  const unmountThreads = h.runtimeThreads.mount();
  await h.runtimeThreads.load('ws-harbor');
  const closeView = h.runtimeViews.open('garden');
  await flush();

  assert.equal(
    mcpReloadTarget(
      h.runtimeThreads.get('garden'),
      h.runtimeViews.projections['garden'],
      'user-owner',
      true,
      'editor',
    ),
    oldKey,
  );

  // Live provider_thread.updated moves projection to native-new, while row still has stale native-old.
  h.live.dispatch({
    type: 'agent_runtime_event',
    event: {
      type: 'provider_thread.updated',
      session_id: 'garden',
      sequence: 11,
      ts: TS_AFTER,
      provider_thread: { native_thread_id: 'native-new', updated_at: TS_AFTER },
    } satisfies RuntimeEvent,
  });
  await flush();

  assert.equal(h.runtimeThreads.get('garden')?.native_thread_id, 'native-old');
  assert.equal(h.runtimeViews.projections['garden']?.thread?.native_thread_id, 'native-new');
  assert.equal(
    mcpReloadTarget(
      h.runtimeThreads.get('garden'),
      h.runtimeViews.projections['garden'],
      'user-owner',
      true,
      'editor',
    ),
    null,
    'split-brain native_thread_id blocks reload until row refreshes',
  );

  // Stale HTTP list response with lower sequence (9 < 10) cannot overwrite row; newer sequence (11) converges it.
  serverRow = makeRow({ native_thread_id: 'native-stale-9', last_sequence: 9 });
  await h.runtimeThreads.load('ws-harbor');
  assert.equal(h.runtimeThreads.get('garden')?.native_thread_id, 'native-old');

  serverRow = makeRow({ native_thread_id: 'native-new', last_sequence: 11 });
  await h.runtimeThreads.load('ws-harbor');
  assert.equal(h.runtimeThreads.get('garden')?.native_thread_id, 'native-new');
  assert.equal(
    mcpReloadTarget(
      h.runtimeThreads.get('garden'),
      h.runtimeViews.projections['garden'],
      'user-owner',
      true,
      'editor',
    ),
    newKey,
    'converged row + projection re-enables reload under the new native target key',
  );
  assert.equal(h.postPaths.length, 0);

  closeView();
  unmountThreads();
});

test('Stale pre-restart Connected metadata qualifies prior Otto rows on failed manual reload and yields to live reports', async () => {
  const staleConnected: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'connected' },
    { name: 'local-cli', source: 'cli', state: 'connected' },
  ];
  const governed: GovernedServer[] = [
    { name: 'harbor-docs', health_status: 'healthy', health_error: null, tools: 2 },
  ];
  let proj = fromSnapshot(makeSnapshot(staleConnected), 10);
  const target = mcpReloadTarget(makeRow(), proj, 'user-owner', true, 'editor');
  assert.ok(target, 'stale Connected metadata is still eligible for explicit manual reload');

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  // Before manual reload: stale Connected report shows Connected with empty status.
  const beforeUi = sheet.derive(proj.mcpServers, governed);
  assert.equal(beforeUi.priorOtto, false);
  assert.equal(beforeUi.statusText, '');
  assert.equal(beforeUi.statusDanger, false);
  assert.equal(beforeUi.note, 'Servers last reported by Codex for this thread.');
  assert.deepEqual(
    beforeUi.rows.map((r) => [r.name, r.status, r.tone]),
    [
      ['otto', 'Connected', 'success'],
      ['harbor-docs', 'Connected', 'success'],
      ['local-cli', 'Connected', 'success'],
    ],
  );

  // Explicit manual reload fails with 502: pre-attempt Otto and governed rows are qualified as prior-report
  // ("Last reported connected", dim tone) while independent non-Otto servers keep Connected/success.
  await sheet.reconnect(
    proj.mcpServers,
    async () => true,
    async () => {
      throw { status: 502, message: 'upstream: Codex did not confirm the connection in time.' };
    },
  );
  const failedUi = sheet.derive(proj.mcpServers, governed);
  assert.equal(failedUi.priorOtto, true);
  assert.equal(failedUi.statusDanger, true);
  assert.equal(
    failedUi.statusText,
    'Couldn’t confirm the Otto connection. Codex did not confirm the connection in time.',
  );
  assert.equal(
    failedUi.note,
    'This list shows the last report from Codex before the reconnect attempt.',
  );
  assert.equal(failedUi.report.servers, proj.mcpServers);
  assert.equal(failedUi.report.changed, false);
  assert.deepEqual(
    failedUi.rows.map((r) => [r.name, r.status, r.tone]),
    [
      ['otto', 'Last reported connected', 'dim'],
      ['harbor-docs', 'Last reported connected', 'dim'],
      ['local-cli', 'Connected', 'success'],
    ],
  );

  // Live mcp_servers.updated then reveals Otto actually failed after daemon return.
  const liveFailed: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Otto helper exited on restart' },
  ];
  proj = applyEvents(proj, [mcpUpdatedEvent(11, liveFailed)]).projection;
  const reconciledUi = sheet.derive(proj.mcpServers, governed);
  assert.equal(reconciledUi.priorOtto, false);
  assert.equal(reconciledUi.statusDanger, true);
  assert.equal(
    reconciledUi.note,
    'Codex sent a new report. The error applies to the last reconnect attempt.',
  );
  assert.equal(reconciledUi.report.servers, liveFailed);
  assert.deepEqual(
    reconciledUi.rows.map((r) => [r.name, r.status, r.tone]),
    [
      ['otto', 'Failed', 'danger'],
      ['harbor-docs', 'Not available', 'warning'],
    ],
  );
  assert.equal(
    mcpSummary(mcpServerRows(proj.mcpServers, [], 'The agent')),
    'MCP · 1 server · 1 needs attention',
  );

  // A subsequent fresh live Connected report restores Connected/success while keeping the note scoped to the failed attempt
  // until the sheet is reopened.
  const liveRecovered: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'connected' },
  ];
  proj = applyEvents(proj, [mcpUpdatedEvent(12, liveRecovered)]).projection;
  const recoveredLiveUi = sheet.derive(proj.mcpServers, governed);
  assert.equal(recoveredLiveUi.priorOtto, false);
  assert.equal(
    recoveredLiveUi.note,
    'Codex sent a new report. The error applies to the last reconnect attempt.',
  );
  assert.deepEqual(
    recoveredLiveUi.rows.map((r) => [r.name, r.status, r.tone]),
    [
      ['otto', 'Connected', 'success'],
      ['harbor-docs', 'Connected', 'success'],
    ],
  );

  sheet.close();
  sheet.selectTarget(target);
  const reopenedUi = sheet.derive(proj.mcpServers, governed);
  assert.equal(reopenedUi.priorOtto, false);
  assert.equal(reopenedUi.statusDanger, false);
  assert.equal(reopenedUi.statusText, '');
  assert.equal(reopenedUi.note, 'Servers last reported by Codex for this thread.');
});

test('Manual reload on stale Failed metadata: verified 200 overlays sheet only, reopen drops overlay until live replay reconciles or diverges', async () => {
  const staleFailed: McpServerStatus[] = [
    { name: 'otto', source: 'otto', state: 'failed', reason: 'Helper stopped before restart' },
  ];
  const governed: GovernedServer[] = [
    { name: 'catalog-mcp', health_status: 'healthy', health_error: null, tools: 2 },
  ];
  let proj = fromSnapshot(makeSnapshot(staleFailed), 70_000);
  const target = mcpReloadTarget(makeRow({ last_sequence: 70_000 }), proj, 'user-owner', true, 'editor');
  assert.ok(target);

  const sheet = createSheetModel();
  sheet.selectTarget(target);

  // Attempt 1: malformed reply -> unconfirmed danger, pre-attempt Failed preserved.
  await sheet.reconnect(proj.mcpServers, async () => true, async () => ({}));
  const unconfirmed = sheet.derive(proj.mcpServers, governed);
  assert.equal(unconfirmed.priorOtto, true);
  assert.equal(unconfirmed.statusDanger, true);
  assert.equal(
    unconfirmed.note,
    'This list shows the last report from Codex before the reconnect attempt.',
  );
  assert.equal(
    unconfirmed.statusText,
    'Couldn’t confirm the Otto connection. Codex didn’t confirm the tool count.',
  );
  assert.equal(unconfirmed.rows.find((r) => r.name === 'otto')?.status, 'Failed');
  assert.equal(unconfirmed.rows.find((r) => r.name === 'catalog-mcp')?.status, 'Not available');

  // Attempt 2: verified 200 { tool_count: 2 } lands before any live mcp_servers.updated event.
  await sheet.reconnect(proj.mcpServers, async () => true, async () => ({ tool_count: 2 }));
  const localOverlay = sheet.derive(proj.mcpServers, governed);
  assert.equal(localOverlay.statusDanger, false);
  assert.equal(localOverlay.statusText, 'Otto reconnected. 2 tools are available.');
  assert.equal(localOverlay.note, 'Servers last reported by Codex for this thread.');
  assert.equal(localOverlay.report.changed, false);
  assert.deepEqual(
    localOverlay.rows.map((r) => [r.name, r.status, r.tone]),
    [
      ['otto', 'Connected', 'success'],
      ['catalog-mcp', 'Connected', 'success'],
    ],
  );

  // Underlying projection was NOT mutated: ThreadDetailsCard summary stays on last-reported Failed.
  assert.equal(proj.mcpServers[0].state, 'failed');
  assert.equal(
    mcpSummary(mcpServerRows(proj.mcpServers, [], 'The agent')),
    'MCP · 1 server · 1 needs attention',
  );

  // Closing and reopening the sheet before live mcp_servers.updated drops the finished local overlay
  // (pending map keeps in-flight jobs only), revealing the still-stale projection list.
  sheet.close();
  sheet.selectTarget(target);
  const reopenedBeforeEvent = sheet.derive(proj.mcpServers, governed);
  assert.equal(reopenedBeforeEvent.statusText, '');
  assert.equal(reopenedBeforeEvent.rows.find((r) => r.name === 'otto')?.status, 'Failed');

  // Re-run verified reload and reconcile with later replayed events (matching Connected, then divergent needs_auth).
  await sheet.reconnect(proj.mcpServers, async () => true, async () => ({ tool_count: 2 }));
  proj = applyReplay(proj, {
    kind: 'events',
    events: [mcpUpdatedEvent(70_001, [{ name: 'otto', source: 'otto', state: 'connected' }])],
    last_sequence: 70_001,
  });
  const matched = sheet.derive(proj.mcpServers, governed);
  assert.equal(matched.report.servers, proj.mcpServers);
  assert.equal(matched.report.changed, false);
  assert.equal(matched.statusDanger, false);
  assert.equal(matched.statusText, 'Otto reconnected. 2 tools are available.');
  assert.equal(mcpSummary(mcpServerRows(proj.mcpServers, [], 'The agent')), 'MCP · 1 server');

  // Later live event diverges to needs_auth -> live report wins and overrides status with danger copy.
  proj = applyEvents(proj, [
    mcpUpdatedEvent(70_002, [
      { name: 'otto', source: 'otto', state: 'needs_auth', reason: 'Token revoked after restart' },
    ]),
  ]).projection;
  const diverged = sheet.derive(proj.mcpServers, governed);
  assert.equal(diverged.report.servers, proj.mcpServers);
  assert.equal(diverged.report.changed, true);
  assert.equal(diverged.statusDanger, true);
  assert.equal(
    diverged.statusText,
    'Codex reported a different Otto status. Check the server list below.',
  );
  assert.equal(diverged.rows.find((r) => r.name === 'otto')?.status, 'Needs sign-in');
  assert.equal(diverged.rows.find((r) => r.name === 'catalog-mcp')?.status, 'Not available');
  assert.equal(
    mcpSummary(mcpServerRows(proj.mcpServers, [], 'The agent')),
    'MCP · 1 server · 1 needs attention',
  );
});

test('Ineligible threads cannot trigger reload even when client metadata is stale', () => {
  const stalePayloads: McpServerStatus[][] = [
    [{ name: 'otto', source: 'otto', state: 'failed', reason: 'Stale pre-restart failure' }],
    [{ name: 'otto', source: 'otto', state: 'connected' }],
  ];

  for (const servers of stalePayloads) {
    const baseRow: ReloadThread = makeRow();
    const baseView = makeView(servers);

    // Baseline is eligible.
    assert.ok(mcpReloadTarget(baseRow, baseView, 'user-owner', true, 'editor'));

    // Non-Codex providers.
    for (const provider of ['claude', 'gemini', 'agy', 'grok', 'opencode', 'pi'] as RuntimeProvider[]) {
      assert.equal(
        mcpReloadTarget({ ...baseRow, provider }, baseView, 'user-owner', true, 'editor'),
        null,
        `provider=${provider} must be ineligible`,
      );
      assert.equal(
        mcpReloadTarget(
          baseRow,
          { ...baseView, session: { status: 'ready', provider, background_tasks: [] } },
          'user-owner',
          true,
          'editor',
        ),
        null,
        `view.session.provider=${provider} must be ineligible`,
      );
    }

    // Non-owner, missing owner, or missing edit permission (impersonating / disabled / no agents:edit).
    assert.equal(mcpReloadTarget(baseRow, baseView, 'other-user', true, 'admin'), null);
    assert.equal(mcpReloadTarget(baseRow, baseView, undefined, true, 'admin'), null);
    assert.equal(mcpReloadTarget(baseRow, baseView, 'user-owner', false, 'admin'), null);

    // Read-only / missing role on non-scratch workspace (vs scratch workspace allowed).
    for (const role of ['viewer', undefined] as (WorkspaceRole | undefined)[]) {
      assert.equal(mcpReloadTarget(baseRow, baseView, 'user-owner', true, role), null);
    }
    assert.ok(
      mcpReloadTarget({ ...baseRow, workspace_id: 'scratch' }, baseView, 'user-owner', true, undefined),
    );

    // Busy / running / pending turn, pending request, queued prompt, or background tasks.
    assert.equal(
      mcpReloadTarget(baseRow, { ...baseView, turns: [{ status: 'running' }] }, 'user-owner', true, 'admin'),
      null,
    );
    assert.equal(
      mcpReloadTarget(baseRow, { ...baseView, turns: [{ status: 'pending' }] }, 'user-owner', true, 'admin'),
      null,
    );
    assert.equal(
      mcpReloadTarget(baseRow, { ...baseView, requests: [{ status: 'pending' }] }, 'user-owner', true, 'admin'),
      null,
    );
    assert.equal(
      mcpReloadTarget(baseRow, { ...baseView, queued: [{ id: 'q1' }] }, 'user-owner', true, 'admin'),
      null,
    );
    assert.equal(
      mcpReloadTarget(
        {
          ...baseRow,
          background_tasks: [{ id: 'bg-row', kind: 'command', label: 'cmd', started_at: TS_BEFORE }],
        },
        baseView,
        'user-owner',
        true,
        'admin',
      ),
      null,
    );
    assert.equal(
      mcpReloadTarget(
        baseRow,
        {
          ...baseView,
          session: {
            status: 'ready',
            provider: 'codex',
            background_tasks: [{ id: 'bg-sess', kind: 'agent', label: 'sub', started_at: TS_BEFORE }],
          },
        },
        'user-owner',
        true,
        'admin',
      ),
      null,
    );

    // Missing view or disabled/unsupported/non-otto entries.
    assert.equal(mcpReloadTarget(baseRow, undefined, 'user-owner', true, 'admin'), null);
    assert.equal(
      mcpReloadTarget(baseRow, makeView([{ name: 'otto', source: 'otto', state: 'disabled' }]), 'user-owner', true, 'admin'),
      null,
    );
    assert.equal(
      mcpReloadTarget(baseRow, makeView([{ name: 'otto', source: 'otto', state: 'unsupported' }]), 'user-owner', true, 'admin'),
      null,
    );
    assert.equal(
      mcpReloadTarget(baseRow, makeView([{ name: 'otto', source: 'cli', state: 'failed' }]), 'user-owner', true, 'admin'),
      null,
    );
  }
});
