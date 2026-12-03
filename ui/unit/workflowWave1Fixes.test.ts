import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { NodeRunState, WorkflowCheckpoint, WorkflowGraph } from '../src/lib/api/types';
import { GraphHistory } from '../src/modules/workflows/editor/graphHistory.ts';
import { panToRevealBox, worldViewportBounds, isNodeInBounds } from '../src/modules/workflows/editor/canvasViewport.ts';
import { formatWorkflowText } from '../src/modules/workflows/editor/versionCompare.ts';
import { isPreviewSynced } from '../src/modules/workflows/optimize/optimizeView.ts';
import { applyLiveNode } from '../src/modules/workflows/runProgress.ts';
import { mergeIncrementalCheckpointList, needsCheckpointDetail, normalizeCheckpointSummary } from '../src/modules/workflows/runCheckpoints.ts';
import { StepDetailCache } from '../src/modules/workflows/runs/stepDetailCache.ts';
import { matchesRunFilter } from '../src/modules/workflows/runs/inboxFilter.ts';
import type { InboxRun } from '../src/modules/workflows/runs/runWords.ts';
import { clearTriggerDraft, defaultTriggerForm, getTriggerDraft, setTriggerDraft, validateTriggerForm } from '../src/modules/workflows/triggerForm.ts';
import { deferred, loadSource } from './sourceHarness.ts';

test('GraphHistory uses compact structural patches and enforces byte budget', () => {
  const bigNodes = Array.from({ length: 120 }, (_, i) => ({
    id: `n${i}`,
    kind: 'agent_prompt',
    name: `Step ${i}`,
    x: 0,
    y: i * 80,
    params: { prompt: 'p'.repeat(400) },
  }));
  let cur: WorkflowGraph = { nodes: bigNodes, edges: [] };
  const singleGraphBytes = 2 * JSON.stringify(cur).length;
  const h = new GraphHistory(50, singleGraphBytes * 3);

  for (let i = 0; i < 40; i++) {
    h.push(cur);
    cur = {
      ...cur,
      nodes: cur.nodes.map((n, idx) => (idx === 0 ? { ...n, name: `Step 0 edit ${i}` } : n)),
    };
  }
  // 40 single-node edits retain ~1 full head + 39 small patches (< 2x single graph).
  assert.ok(h.retainedBytes < singleGraphBytes * 2, `expected compact patches, got ${h.retainedBytes} vs single ${singleGraphBytes}`);
  const back1 = h.undo(cur)!;
  assert.equal(back1.nodes[0].name, 'Step 0 edit 38');
  const fwd1 = h.redo(back1)!;
  assert.equal(fwd1.nodes[0].name, 'Step 0 edit 39');

  // Strict byte budget evicts oldest snapshots when full edits exceed cap.
  const tight = new GraphHistory(50, 2000);
  for (let i = 0; i < 10; i++) {
    tight.push({ nodes: [{ id: `x${i}`, kind: 'script', name: `Step ${i}`, x: 0, y: 0, params: { cmd: 'y'.repeat(200) } }], edges: [] });
  }
  assert.ok(tight.retainedBytes <= 2000);
  assert.ok(tight.undoDepth < 10);
});

test('StepDetailCache bounds retained bytes and pins active step body', () => {
  const cache = new StepDetailCache(8, 2000, 10);
  const mk = (id: string, pad: number): NodeRunState => ({
    node_id: id,
    status: 'success',
    attempts: 1,
    started_at: '2026-01-01T00:00:00Z',
    output: 'a'.repeat(pad),
    logs: [],
  });
  cache.pin('r1', 'active');
  cache.set('r1', mk('active', 400), 1);
  for (let i = 0; i < 6; i++) {
    cache.set('r1', mk(`other-${i}`, 300), 1);
  }
  assert.ok(cache.get('r1', { nodeId: 'active', attempts: 1, startedAt: '2026-01-01T00:00:00Z', threadId: null }), 'active pinned body never evicted');
  assert.ok(cache.retainedBytes <= 2000, `cache exceeded byte cap: ${cache.retainedBytes}`);
  // Once unpinned and replaced by another entry, active can be evicted.
  cache.pin('r1', 'other-5');
  cache.set('r1', mk('new-big', 400), 1);
  assert.equal(cache.get('r1', { nodeId: 'active', attempts: 1, startedAt: '2026-01-01T00:00:00Z', threadId: null }), null);
});

test('isPreviewSynced requires exact selected change match without pending recalc or preview error', () => {
  assert.equal(isPreviewSynced(['a', 'b'], 'a,b', false, null), true);
  assert.equal(isPreviewSynced(['b', 'a'], 'a,b', false, null), true);
  assert.equal(isPreviewSynced(['a', 'b'], 'a', false, null), false);
  assert.equal(isPreviewSynced(['a', 'b'], 'a,b', true, null), false);
  assert.equal(isPreviewSynced(['a', 'b'], 'a,b', false, 'network error'), false);
  assert.equal(isPreviewSynced([], '', false, null), false);
});

test('canvasViewport culls offscreen nodes and pans minimally to reveal focused boxes', () => {
  const bounds = worldViewportBounds(0, 0, 1, 800, 600, 100);
  assert.equal(isNodeInBounds({ x: 100, y: 100 }, bounds), true);
  assert.equal(isNodeInBounds({ x: 2000, y: 2000 }, bounds), false);
  assert.equal(panToRevealBox(0, 0, 1, 800, 600, { minX: 100, maxX: 300, minY: 100, maxY: 160 }), null);
  const panned = panToRevealBox(0, 0, 1, 800, 600, { minX: 1200, maxX: 1400, minY: 800, maxY: 860 }, 40);
  assert.ok(panned && panned.tx < 0 && panned.ty < 0);
});

test('versionCompare includes retry policy changes', () => {
  const g1: WorkflowGraph = {
    nodes: [{ id: 's1', kind: 'script', name: 'Test', x: 0, y: 0, params: { cmd: 'echo ok' }, retry: null }],
    edges: [],
  };
  const g2: WorkflowGraph = {
    nodes: [{ id: 's1', kind: 'script', name: 'Test', x: 0, y: 0, params: { cmd: 'echo ok' }, retry: { max_attempts: 3, backoff_ms: 2500, factor: 2 } }],
    edges: [],
  };
  const t1 = formatWorkflowText(g1, '');
  const t2 = formatWorkflowText(g2, '');
  assert.notEqual(t1, t2);
  assert.match(t2, /retry: 3 extra attempts, wait 2\.5s, factor 2×/);
});

test('matchesRunFilter supports multi-term queries across step and origin fields', () => {
  const run: InboxRun = {
    id: 'run-42',
    workflowId: 'wf-1',
    workflowName: 'Release Pipeline',
    status: 'running',
    startedAt: '2026-01-01T00:00:00Z',
    finishedAt: null,
    durationMs: null,
    overview: {
      rev: 1,
      state: 'running',
      headline: 'Running Deploy step',
      steps_done: 1,
      steps_total: 2,
      attention: [],
      usage: { input_tokens: 0, output_tokens: 0, cost_usd: 0 },
      time: { queued_ms: 0, waiting_ms: 0, with_you_ms: 0, working_ms: 0 },
      elapsed_ms: 1000,
      deliverables: [],
      now: { node_ids: ['deploy'], node_names: ['Deploy Production'], phase: 'working' },
      origin: { kind: 'chat', user_name: 'Alice', channel_name: 'eng-ops' },
    },
    state: 'running',
    message: null,
    repo: 'api-core',
    branch: 'main',
    pr: null,
    currentStep: 'Deploy Production',
    error: null,
    origin: { kind: 'chat', user_name: 'Alice', channel_name: 'eng-ops' },
  };
  assert.equal(matchesRunFilter(run, { q: 'alice deploy', statusFilter: 'running', workflowFilter: null }), true);
  assert.equal(matchesRunFilter(run, { q: 'alice missing', statusFilter: 'running', workflowFilter: null }), false);
});

test('validateTriggerForm catches invalid cron, timezone, time, and filter; draft store persists per workflow', () => {
  const badCron = { ...defaultTriggerForm(), kind: 'schedule' as const, cadence: 'cron', cron: '0 9 *', timezone: 'Mars/Olympus' };
  const errs = validateTriggerForm(badCron);
  assert.ok(errs.cron);
  assert.ok(errs.timezone);

  const badEvent = { ...defaultTriggerForm(), kind: 'event' as const, filter: '{bad' };
  assert.ok(validateTriggerForm(badEvent).filter);

  setTriggerDraft('wf-1', { adding: true, editingId: null, originalSpec: {}, form: badCron, baselineSig: '{}' });
  assert.equal(getTriggerDraft('wf-1')?.form.cron, '0 9 *');
  clearTriggerDraft('wf-1');
  assert.equal(getTriggerDraft('wf-1'), null);
});

test('applyLiveNode applies contiguous updates on checkpointed runs when checkpoint metadata is included', () => {
  const run: any = {
    id: 'r1',
    rev: 5,
    status: 'running',
    summary: true,
    checkpoint_rev: 3,
    checkpoint_generation: 0,
    waiting_approval: false,
    nodes: [{ node_id: 'a', status: 'running', detail_version: 'v1', logs: [] }],
    overview: { rev: 5, state: 'running', goal: { iteration: 1, max_iterations: 5, criteria_met: 0, criteria_total: 1, active_ms: 0 } },
  };
  const applied = applyLiveNode(run, {
    rev: 6,
    status: 'running',
    waitingApproval: false,
    node: { node_id: 'a', status: 'running', detail_version: 'v2', logs: [] },
    overview: { rev: 6, state: 'running', goal: { iteration: 1, max_iterations: 5, criteria_met: 0, criteria_total: 1, active_ms: 0 } } as any,
    checkpointRev: 3,
    checkpointGeneration: 0,
  });
  assert.equal(applied, true);
  assert.equal(run.rev, 6);
  assert.equal(run.nodes[0].detail_version, 'v2');
});

test('runCheckpoints consumes compact summary fields without detail GETs and merges incremental pages', () => {
  const checkSummaryCp = {
    node_id: 'lp#1.1',
    loop_id: 'lp',
    iteration: 1,
    step_index: 1,
    kind: 'check',
    name: 'check',
    status: 'success',
    attempts: 1,
    input: null,
    output: null,
    logs: [],
    updated_at: '2026-01-01T00:00:00Z',
    check_summary: { met: 2, total: 2, all_met: true, verdict: 'achieved', criteria: [] },
  } as unknown as WorkflowCheckpoint;

  const reviewSummaryCp = {
    node_id: 'lp#1.0',
    loop_id: 'lp',
    iteration: 1,
    step_index: 0,
    kind: 'review_run',
    name: 'review',
    status: 'success',
    attempts: 1,
    input: null,
    output: null,
    logs: [],
    updated_at: '2026-01-01T00:00:00Z',
    review_summary: { review_id: 'rev-1', score: 96, threshold: 95, open: 0, total: 3 },
  } as unknown as WorkflowCheckpoint;

  assert.equal(needsCheckpointDetail(checkSummaryCp), false);
  assert.equal(needsCheckpointDetail(reviewSummaryCp), false);
  const norm = normalizeCheckpointSummary(checkSummaryCp);
  assert.equal((norm.output as { all_met: boolean }).all_met, true);

  const { merged, toFetch } = mergeIncrementalCheckpointList([norm], [reviewSummaryCp], new Map());
  assert.equal(merged.length, 2);
  assert.equal(toFetch.length, 0);
});

test('RunSync aborts superseded checkpoint traversals and tracks finalOutput loading vs confirmed absence', async () => {
  const firstPage = deferred<any>();
  const secondPage = deferred<any>();
  let pageCalls = 0;
  let abortedCount = 0;
  const effects: (() => (() => void) | void)[] = [];
  class FakeApiError extends Error {
    status: number;
    constructor(status: number, msg: string) { super(msg); this.status = status; }
  }
  const mod = loadSource(new URL('../src/modules/workflows/runSync.svelte.ts', import.meta.url), {
    svelte: { untrack: (fn: () => unknown) => fn() },
    '../../lib/api/client': { api: { post: async () => ({}) }, ApiError: FakeApiError },
    '../../lib/api/workflows': {
      workflowProgress: async () => ({ changed: false, rev: 1 }),
      workflowNodeDetail: async () => ({ rev: 1, detail_version: 'v1', body: {} }),
      workflowCheckpointPage: (_id: string, _cursor?: string, signal?: AbortSignal) => {
        pageCalls++;
        signal?.addEventListener('abort', () => abortedCount++);
        return pageCalls === 1 ? firstPage.promise : secondPage.promise;
      },
      workflowCheckpointDetail: async () => ({ rev: 1, detail_version: 'v1', body: {} }),
      browseRunContext() {},
      readRunContext: async () => { throw new FakeApiError(404, 'not found'); },
    },
    '../../lib/events.svelte': { workflowRunBus: { tick: 0, runId: '', rev: 0, status: '', node: null, waitingApproval: false } },
    '../../lib/live': { liveQuery: () => ({ stop() {} }) },
    '../../lib/md': { renderMarkdownGfm: (s: string) => s },
    '../../lib/stores/ui.svelte': { ui: { theme: 'system', accent: 'blue', resolvedScheme: 'light' } },
    '../../lib/toast.svelte': { toasts: { success() {} } },
    '../../lib/toastError': { toastError() {} },
    './runContext': { runContextPath: (_d: string, p: string) => p },
    './runCheckpoints': await import('../src/modules/workflows/runCheckpoints.ts'),
    './runProgress': await import('../src/modules/workflows/runProgress.ts'),
  }, {
    $effect: (fn: () => (() => void) | void) => { effects.push(fn); },
    document: { hidden: false, addEventListener() {}, removeEventListener() {} },
  });

  const mon = new mod.RunSync();
  mon.track();
  const successRun: any = {
    id: 'run-cp',
    status: 'success',
    rev: 1,
    summary: true,
    checkpoint_rev: 1,
    checkpoint_generation: 0,
    context_dir: '/tmp/ctx',
    nodes: [{ node_id: 'lp', status: 'running', logs: [] }],
    overview: { goal: { iteration: 1, max_iterations: 5, criteria_met: 0, criteria_total: 1, active_ms: 0 } },
  };
  mon.run = successRun;
  // Final output is loading initially, NOT missing!
  assert.equal(mon.isFinalOutputLoading(successRun), true);
  assert.equal(mon.isFinalOutputMissing(successRun), false);

  effects.forEach((fn) => fn());
  assert.equal(pageCalls, 1);

  // Trigger a newer checkpoint_rev before page 1 resolves -> aborts traversal 1!
  mon.applyRunSnapshot({
    ...successRun,
    rev: 2,
    checkpoint_rev: 2,
  });
  effects.forEach((fn) => fn());
  assert.equal(abortedCount, 1);
  assert.equal(pageCalls, 2);

  firstPage.resolve({ checkpoint_rev: 1, generation: 0, items: [], next_cursor: 'p2' });
  secondPage.resolve({ checkpoint_rev: 2, generation: 0, items: [], next_cursor: null });
  await new Promise((r) => setImmediate(r));
  // After 404 from readRunContext settled, confirmed missing is true.
  assert.equal(mon.isFinalOutputLoading(successRun), false);
  assert.equal(mon.isFinalOutputMissing(successRun), true);
});

test('retryStep confirms step name and downstream scope before calling retryRunNode', async () => {
  const calls: unknown[][] = [];
  let choiceReturn = 'downstream';
  const mod = loadSource(new URL('../src/modules/workflows/runs/runActions.ts', import.meta.url), {
    '../../../lib/api/client': { api: {} },
    '../../../lib/api/mcp': { mcpCpApi: {} },
    '../../../lib/api/workflows': {
      rereviewWorkflowRun: async () => ({}),
      retryRunNode: async (runId: string, nodeId: string, downstream: boolean) => {
        calls.push(['retryRunNode', runId, nodeId, downstream]);
        return {};
      },
    },
    '../../../lib/confirm.svelte': {
      confirmer: {
        ask: async (msg: string, opts: unknown) => { calls.push(['ask', msg, opts]); return true; },
        choose: async (msg: string, opts: unknown) => { calls.push(['choose', msg, opts]); return { value: choiceReturn }; },
      },
    },
    '../../../lib/runtimeThreadPort': { loadIdeRuntimeSessionPort: async () => ({}) },
    '../../../lib/toast.svelte': { toasts: { success() {} } },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/router.svelte': { router: {} },
  });

  await mod.retryStep('r1', 'n2', true, { stepName: 'Post Comment', canRetryOnly: true });
  assert.match(String(calls[0][1]), /Post Comment/);
  assert.deepEqual(calls[1], ['retryRunNode', 'r1', 'n2', true]);

  calls.length = 0;
  choiceReturn = '';
  const cancelled = await mod.retryStep('r1', 'n2', true, { stepName: 'Post Comment', canRetryOnly: true });
  assert.equal(cancelled, false);
  assert.equal(calls.length, 1);
});
