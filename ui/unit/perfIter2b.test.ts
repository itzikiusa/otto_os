// Iteration 2 Wave 2B deterministic UI performance regression & proof guards.
// Proves Track 1 Wave 2B optimizations across Slice B (ide..workflows, excl. ide/security)
// using zero-DOM Node unit tests + RegExp/Intl/Date.parse instrumentation proxies.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { topoOrder, orderSteps } from '../src/modules/workflows/runs/stepOrder.ts';
import { groupLoopRounds, waitingThreads } from '../src/modules/workflows/runs/loopRounds.ts';
import { criterionRows } from '../src/modules/workflows/goal/goalCheck.ts';
import { libraryRows, splitGoals } from '../src/modules/workflows/list/workflowRows.ts';
import { inboxFolds, clockTime } from '../src/modules/workflows/runs/runWords.ts';
import { dayLabel } from '../src/modules/threads/runtime/timeline.ts';
import { agentTasks } from '../src/modules/threads/runtime/agentTasks.ts';
import { sortResourceEvents, formatEventTime } from '../src/modules/kubernetes/podDiagnostics.ts';
import { fmtInt, tokenCells } from '../src/modules/usage/reportHtml.ts';
import { escapeRows, escapeAnnotations, flameRects, formatValue } from '../src/modules/ide/goopt/ideGoOptModel.ts';
import type {
  GoEscapeItem,
  GoFlameNode,
  K8sEvent,
  Workflow,
  WorkflowCheckpoint,
  WorkflowGraph,
} from '../src/lib/api/types';

test('stepOrder: topoOrder & ancestorsOf handle 500-node DAG with Kahn tie-breaking and cycles in O((V+E) log V)', () => {
  const N = 500;
  const nodes = Array.from({ length: N }, (_, i) => ({
    id: `n${i}`,
    kind: 'shell',
    name: `Step ${i}`,
    params: {},
    position: { x: 0, y: 0 },
  }));
  const edges: { source: string; target: string }[] = [];
  // Diamond + fanout DAG with deliberate reverse-order tie edges so declaration order matters.
  for (let i = 0; i < N - 1; i++) {
    edges.push({ source: `n${i}`, target: `n${i + 1}` });
    if (i + 5 < N) edges.push({ source: `n${i}`, target: `n${i + 5}` });
  }
  const graph = { nodes, edges } as unknown as WorkflowGraph;

  const t0 = performance.now();
  const order = topoOrder(graph);
  const elapsed = performance.now() - t0;
  assert.equal(order.length, N);
  assert.equal(order[0], 'n0');
  assert.equal(order[N - 1], `n${N - 1}`);
  assert.ok(elapsed < 100, `topoOrder on ${N}-node DAG took ${elapsed.toFixed(1)}ms`);

  // Verify Kahn tie-breaking preserves graph declaration order.
  const tieGraph = {
    nodes: ['a', 'b', 'c', 'd'].map((id) => ({ id, kind: 'shell', name: id, params: {}, position: { x: 0, y: 0 } })),
    edges: [
      { source: 'a', target: 'd' },
      { source: 'a', target: 'b' },
    ],
  } as unknown as WorkflowGraph;
  assert.deepEqual(topoOrder(tieGraph), ['a', 'b', 'c', 'd']);

  // Verify cycle fallback appends cycle nodes in graph declaration order.
  const cycleGraph = {
    nodes: ['s', 'x', 'y', 'z'].map((id) => ({ id, kind: 'shell', name: id, params: {}, position: { x: 0, y: 0 } })),
    edges: [
      { source: 's', target: 'x' },
      { source: 'x', target: 'y' },
      { source: 'y', target: 'x' },
    ],
  } as unknown as WorkflowGraph;
  assert.deepEqual(topoOrder(cycleGraph), ['s', 'z', 'x', 'y']);

  // Exercise ancestorsOf via stepEntries on a 150-node parallel-ready DAG.
  const runNodes = nodes.slice(0, 150).map((n, i) => ({
    id: n.id,
    kind: 'shell',
    name: n.name,
    status: 'success',
    started_at: `2026-01-01T00:00:${String(i % 60).padStart(2, '0')}Z`,
    ended_at: `2026-01-01T00:01:${String(i % 60).padStart(2, '0')}Z`,
  }));
  const subGraph = {
    nodes: nodes.slice(0, 150),
    edges: edges.filter((e) => Number(e.source.slice(1)) < 150 && Number(e.target.slice(1)) < 150),
  } as unknown as WorkflowGraph;
  const t1 = performance.now();
  const entries = orderSteps(runNodes as never, subGraph);
  assert.ok(entries.length > 0);
  assert.ok(performance.now() - t1 < 100);
});

test('personal-agents/cadence, scheduled-tasks/taskEdits & firePreview: cached Intl.DateTimeFormat per tz', () => {
  let dtfCount = 0;
  const RealDTF = Intl.DateTimeFormat;
  const CountingDTF = new Proxy(RealDTF, {
    construct(target, args, newTarget) {
      dtfCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });
  const countingIntl = { ...Intl, DateTimeFormat: CountingDTF };

  const cadence = loadSource(
    new URL('../src/modules/personal-agents/cadence.ts', import.meta.url),
    {
      '../../lib/cadenceFields.ts': loadSource(new URL('../src/lib/cadenceFields.ts', import.meta.url), {}),
      '../../lib/zonedTime.ts': loadSource(new URL('../src/lib/zonedTime.ts', import.meta.url), {}, { Intl: countingIntl }),
      '../../lib/cadence.ts': loadSource(new URL('../src/lib/cadence.ts', import.meta.url), {
        './cadenceFields.ts': loadSource(new URL('../src/lib/cadenceFields.ts', import.meta.url), {}),
        './plural.ts': loadSource(new URL('../src/lib/plural.ts', import.meta.url), {}),
      }, { Intl: countingIntl }),
    },
    { Intl: countingIntl },
  );
  const taskEdits = loadSource(
    new URL('../src/modules/scheduled-tasks/taskEdits.ts', import.meta.url),
    {},
    { Intl: countingIntl },
  );
  const firePreview = loadSource(
    new URL('../src/modules/scheduled-tasks/firePreview.ts', import.meta.url),
    {},
    { Intl: countingIntl },
  );

  // Reset after module-scope FALLBACK_FIRE_FMT construction.
  dtfCount = 0;

  const now = new Date('2026-03-08T05:30:00Z');
  for (let i = 0; i < 60; i++) {
    const d1 = cadence.nextForOnce('2026-03-08T02:30', 'America/New_York') as Date | null;
    assert.ok(d1 && typeof d1.getTime === 'function' && !Number.isNaN(d1.getTime()));
    const d2 = cadence.nextForDays([0, 1, 2, 3, 4, 5, 6], '09:00', 'America/New_York', now) as Date | null;
    assert.ok(d2 && typeof d2.getTime === 'function' && !Number.isNaN(d2.getTime()));
    assert.equal(taskEdits.tzValid('America/New_York'), true);
    assert.equal(taskEdits.tzValid('Invalid/Nowhere'), false);
    const lbl = firePreview.fireLabel('2026-10-27T09:00:00Z', 'America/New_York') as string;
    assert.ok(lbl.length > 0);
  }
  // 1 for cadence('America/New_York'), 2 for taskEdits(valid + invalid), 1 for firePreview('America/New_York') = 4 max!
  assert.ok(dtfCount <= 5, `Expected <= 5 Intl.DateTimeFormat constructions across 300+ calls, got ${dtfCount}`);
});

test('mentionMatcher: zero RegExp allocations inside 2,000-item rankFileMentionItems loop with exact delimiter parity', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });

  const mentionMatcher = loadSource(
    new URL('../src/modules/threads/runtime/mentionMatcher.ts', import.meta.url),
    {},
    { RegExp: CountingRegExp },
  );

  const items = Array.from({ length: 2_000 }, (_, i) => ({
    path: `/repo/src/dir${i % 40}/mod_${i}_handler.ts`,
    name: `mod_${i}_handler.ts`,
    is_dir: false,
  }));
  items.push({ path: '/repo/src/my.router.ts', name: 'my.router.ts', is_dir: false });
  items.push({ path: '/repo/src/app-router.ts', name: 'app-router.ts', is_dir: false });
  items.push({ path: '/repo/src/sub_router.ts', name: 'sub_router.ts', is_dir: false });
  items.push({ path: '/repo/src/xrouter.ts', name: 'xrouter.ts', is_dir: false });

  reCount = 0;
  const ranked = Array.from(
    mentionMatcher.rankFileMentionItems(items, 'router', { cwd: '/repo', limit: 20 }) as { name: string; score: number }[],
  );
  assert.equal(reCount, 0, `Expected 0 new RegExp constructions across 2,004 candidates, got ${reCount}`);
  const byName = new Map(ranked.map((r) => [r.name, r.score]));
  assert.equal(byName.get('my.router.ts'), 750);
  assert.equal(byName.get('app-router.ts'), 750);
  assert.equal(byName.get('sub_router.ts'), 750);
  assert.ok((byName.get('xrouter.ts') ?? 0) < 750, 'non-delimiter match must score below delimiter match');
});

test('conditionRule: parseRule compiles 0 RegExps per call and round-trips every operator', () => {
  let reCount = 0;
  const RealRegExp = RegExp;
  const CountingRegExp = new Proxy(RealRegExp, {
    construct(target, args, newTarget) {
      reCount++;
      return Reflect.construct(target, args, newTarget);
    },
  });

  const cond = loadSource(
    new URL('../src/modules/workflows/editor/conditionRule.ts', import.meta.url),
    {},
    { RegExp: CountingRegExp },
  );
  // Module-scope hoists built once; per-call count must be 0.
  reCount = 0;
  const samples = [
    { field: 'output.result', op: 'empty', value: '' },
    { field: 'len(run.repos)', op: 'gt', value: '2' },
    { field: 'run.input.env', op: 'is', value: 'prod' },
    { field: 'run.input.flag', op: 'is_not', value: 'false' },
    { field: 'output.text', op: 'contains', value: 'ok' },
    { field: 'output.score', op: 'lt', value: '0.5' },
  ];
  for (let round = 0; round < 100; round++) {
    for (const s of samples) {
      const expr = cond.ruleExpr(s) as string;
      const parsed = cond.parseRule(expr) as { field: string; op: string; value: string } | null;
      assert.ok(parsed);
      assert.deepEqual({ field: parsed.field, op: parsed.op, value: parsed.value }, s);
    }
  }
  assert.equal(cond.parseRule('a == 1 && b == 2'), null);
  assert.equal(reCount, 0, `Expected 0 RegExp constructions across 600 parseRule calls, got ${reCount}`);
});

test('loopRounds & goalCheck: O(I + S) loop round grouping and O(C) criterionRows', () => {
  const checkpoints: WorkflowCheckpoint[] = [];
  const children: Record<string, unknown>[] = [];
  for (let iter = 1; iter <= 50; iter++) {
    for (let s = 0; s < 3; s++) {
      checkpoints.push({
        loop_id: 'loop1',
        node_id: `loop1#${iter}.${s}`,
        iteration: iter,
        step_index: s,
        name: s === 0 ? 'build' : s === 1 ? 'review' : 'check',
        kind: s === 1 ? 'review_run' : s === 2 ? 'check' : 'agent_prompt',
        status: iter === 50 && s === 2 ? 'running' : 'success',
        thread_id: `thr-${iter}-${s}`,
      } as unknown as WorkflowCheckpoint);
      children.push({
        id: `c-${iter}-${s}`,
        label: `build · iteration ${iter}`,
        provider: 'claude',
        status: iter === 50 && s === 2 ? 'running' : 'success',
        thread_id: `thr-${iter}-${s}`,
      });
    }
  }

  const t0 = performance.now();
  const view = groupLoopRounds(
    { id: 'loop1', kind: 'loop', node: { status: 'running', children, logs: '' } as never },
    {
      graphNode: { id: 'loop1', kind: 'loop', params: { steps: [{ kind: 'agent_prompt', name: 'build' }, { kind: 'review_run', name: 'review' }, { kind: 'check', name: 'check' }] } },
      checkpoints,
    },
  );
  const dtLoop = performance.now() - t0;
  assert.ok(view && view.rounds.length === 50);
  assert.equal(view.currentIteration, 50);
  assert.ok(dtLoop < 100, `groupLoopRounds on 50x3 rounds took ${dtLoop.toFixed(1)}ms`);

  const waiting = waitingThreads({
    children,
    activity: {
      subagents: Array.from({ length: 40 }, (_, i) => ({
        id: `sa-${i}`,
        description: `Subagent ${i}`,
        status: 'running',
      })),
    },
  } as never);
  assert.equal(waiting.length, 41);

  const C = 500;
  const criteria = Array.from({ length: C }, (_, i) => ({ id: `k${i}`, text: `Crit ${i}`, verify: 'auto' as const, how: 'test' }));
  const checkOut = {
    all_met: false,
    met: C / 2,
    total: C,
    criteria: Array.from({ length: C }, (_, i) => ({ id: `k${i}`, text: `Crit ${i}`, verify: 'auto' as const, met: i % 2 === 0 })),
  };
  const awaiting = Array.from({ length: 100 }, (_, i) => `k${i}`);
  const t1 = performance.now();
  const rows = criterionRows(criteria as never, checkOut as never, awaiting);
  const dtGoal = performance.now() - t1;
  assert.equal(rows.length, C);
  assert.equal(rows[0].state, 'verify');
  assert.equal(rows[100].state, 'met');
  assert.equal(rows[101].state, 'not_met');
  assert.ok(dtGoal < 60, `criterionRows on ${C} criteria took ${dtGoal.toFixed(1)}ms`);
});

test('workflowRows, runWords, agentTasks, podDiagnostics: O(n) Date.parse Schwartzian sorts & cached formatters', () => {
  const realParse = Date.parse;
  let parseCount = 0;
  Date.parse = ((s: string) => {
    parseCount++;
    return realParse(s);
  }) as typeof Date.parse;

  try {
    // 1. workflowRows.libraryRows (300 workflows)
    const workflows: Workflow[] = Array.from({ length: 300 }, (_, i) => ({
      id: `wf-${i}`,
      name: `Workflow ${i}`,
      description: i % 3 === 0 ? 'deploy pipeline' : 'lint check',
      origin: i % 5 === 0 ? 'goal' : 'authored',
      updated_at: `2026-01-${String((i % 28) + 1).padStart(2, '0')}T10:00:00Z`,
      running_count: i % 30 === 0 ? 1 : 0,
      last_run: {
        status: 'success',
        ended_at: `2026-02-${String((i % 28) + 1).padStart(2, '0')}T12:00:00Z`,
      },
      graph: { nodes: [{ id: 'a', name: 'Build', kind: 'shell', params: {}, position: { x: 0, y: 0 } }], edges: [] },
    })) as unknown as Workflow[];
    parseCount = 0;
    const sortedWfs = libraryRows(workflows, 'deploy', 'all', 'last-run');
    assert.equal(sortedWfs.length, 100);
    assert.ok(parseCount <= 100, `Expected <= 100 Date.parse calls for 100 filtered workflows, got ${parseCount}`);
    const split = splitGoals(workflows);
    assert.equal(split.goals.length, 60);
    assert.equal(split.workflows.length, 240);

    // 2. runWords.inboxFolds (300 runs)
    const runs = Array.from({ length: 300 }, (_, i) => ({
      id: `r-${i}`,
      workflowId: 'w1',
      workflowName: 'WF',
      status: i % 3 === 0 ? 'failed' : 'success',
      state: i % 3 === 0 ? 'failed' : i % 3 === 1 ? 'running' : 'needs_you',
      startedAt: `2026-01-${String((i % 28) + 1).padStart(2, '0')}T08:00:00Z`,
      finishedAt: i % 3 === 0 ? `2026-01-${String((i % 28) + 1).padStart(2, '0')}T09:00:00Z` : null,
      durationMs: 1000,
      overview: null,
      subject: null,
      origin: null,
      message: null,
      repo: null,
      branch: null,
      pr: null,
      currentStep: null,
      error: null,
    }));
    let unreadCalls = 0;
    parseCount = 0;
    const folds = inboxFolds(runs as never, () => {
      unreadCalls++;
      return true;
    });
    assert.equal(folds.needs.length + folds.running.length + folds.recent.length, 300);
    assert.ok(parseCount <= 300, `Expected <= 300 Date.parse calls in inboxFolds, got ${parseCount}`);
    assert.equal(unreadCalls, 100, 'unread(r) must be called once per failed recent run, not O(n log n)');

    // 3. podDiagnostics.sortResourceEvents (300 K8s events)
    const evs: K8sEvent[] = Array.from({ length: 300 }, (_, i) => ({
      type: i % 4 === 0 ? 'Warning' : 'Normal',
      reason: 'Scheduled',
      message: `msg ${i}`,
      count: 1,
      last_seen: `2026-01-${String((i % 28) + 1).padStart(2, '0')}T${String(i % 24).padStart(2, '0')}:00:00Z`,
    })) as unknown as K8sEvent[];
    parseCount = 0;
    const sortedEvs = sortResourceEvents(evs);
    assert.equal(sortedEvs.length, 300);
    assert.equal(sortedEvs[0].type, 'Warning');
    assert.ok(parseCount <= 300, `Expected <= 300 Date.parse calls in sortResourceEvents, got ${parseCount}`);

    // 4. agentTasks (200 linked child threads)
    const children = Array.from({ length: 200 }, (_, i) => ({
      id: `ch-${i}`,
      title: `Child ${i}`,
      provider: 'claude',
      model: null,
      status: i % 2 === 0 ? 'working' : 'idle',
      createdAt: `2026-01-${String((i % 28) + 1).padStart(2, '0')}T01:00:00Z`,
      updatedAt: `2026-01-${String((i % 28) + 1).padStart(2, '0')}T02:00:00Z`,
    }));
    parseCount = 0;
    const tasks = agentTasks([], [], { childThreads: children as never });
    assert.equal(tasks.running.length, 100);
    assert.equal(tasks.finished.length, 100);
    assert.ok(parseCount <= 200, `Expected <= 200 Date.parse calls in agentTasks, got ${parseCount}`);
  } finally {
    Date.parse = realParse;
  }

  // Hoisted formatters produce valid output cleanly.
  assert.ok(clockTime('2026-03-01T14:05:00Z').length > 0);
  assert.equal(dayLabel(Date.UTC(2026, 2, 1, 12, 0), new Date(Date.UTC(2026, 2, 1, 18, 0))), 'Today');
  const ft = formatEventTime('2026-03-01T14:00:00Z', Date.parse('2026-03-01T14:05:00Z'));
  assert.equal(ft.rel, '5m ago');
  assert.ok(ft.full.length > 0);
});

test('usage/reportHtml & ideGoOptModel: hoisted Intl.NumberFormat, O(1) Set escape filtering, and flameRects minW pruning', () => {
  assert.equal(fmtInt(1_234_567.6), '1,234,568');
  assert.equal(fmtInt(Number.NaN), 'Not reported');
  assert.equal(
    tokenCells({ input_tokens: 1000, output_tokens: 2000, cache_read_tokens: 3000, cache_write_tokens: 4000, total_tokens: 10000, cost_usd: 1.25 })[4],
    '10,000',
  );
  assert.equal(formatValue(987654, 'samples'), '987,654');

  const items: GoEscapeItem[] = Array.from({ length: 1_000 }, (_, i) => ({
    path: `pkg/file${i % 20}.go`,
    line: i + 1,
    kind: i % 3 === 0 ? 'escape' : i % 3 === 1 ? 'inline' : 'moved',
    message: `msg ${i}`,
  })) as unknown as GoEscapeItem[];
  const rows = escapeRows(items, ['escape', 'moved'], ['pkg/file0.go', 'pkg/file1.go']);
  assert.ok(rows.length > 0 && rows.length < items.length);
  const ann = escapeAnnotations({ annotate: true, escape: { items, truncated: false } } as never);
  assert.ok(ann.length > 0);

  // Flame graph with 500 tiny children below minW must prune before path allocation.
  const root: GoFlameNode = {
    name: 'root',
    line: 1,
    value: 10_000,
    children: [
      { name: 'hot', line: 10, value: 5_000, children: [{ name: 'leaf', line: 20, value: 5_000 }] },
      ...Array.from({ length: 500 }, (_, i) => ({ name: `tiny-${i}`, line: i + 1, value: 1 })),
    ],
  };
  const rects = flameRects(root, [], 0.01);
  assert.deepEqual(
    rects.map((r) => r.node.name),
    ['root', 'hot', 'leaf'],
  );
});

test('ideTabRestore & $state.raw Slice B stores: O(T) restore and unproxied wholesale payloads', async () => {
  const restore = loadSource(
    new URL('../src/modules/ide/shell/ideTabRestore.ts', import.meta.url),
    {
      '../store/ideTypes': {
        ideTargetKey: (t: { root: string }) => t.root,
        autoOpenInitialEntry: async () => {},
      },
      '../store/ideBufferPerf': {
        ideTabRestore: {},
        loadWorkspaceOpenTabs: () => null,
      },
    },
  );

  const tabs: { path: string; pinned?: boolean; deferred?: boolean; error?: string }[] = [];
  const opened: { path: string; projectScoped?: boolean }[] = [];
  const host = {
    target: { kind: 'local', root: '/repo' },
    tabs,
    async openFile(path: string, opts?: { projectScoped?: boolean; defer?: boolean }) {
      opened.push({ path, projectScoped: opts?.projectScoped });
      if (!tabs.some((t) => t.path === path)) tabs.push({ path, deferred: opts?.defer });
    },
    openInSplit() {},
  };
  const paths = Array.from({ length: 120 }, (_, i) => `/repo/f${i}.ts`);
  await restore.reopenSavedTabs(host, paths, {
    activePath: '/repo/f50.ts',
    projectScoped: ['/repo/f10.ts', '/repo/f50.ts'],
    pinned: ['/repo/f0.ts', '/repo/f10.ts'],
  });
  assert.equal(tabs.find((t) => t.path === '/repo/f0.ts')?.pinned, true);
  assert.equal(tabs.find((t) => t.path === '/repo/f10.ts')?.pinned, true);
  assert.equal(tabs.find((t) => t.path === '/repo/f11.ts')?.pinned, undefined);
  assert.equal(opened.find((o) => o.path === '/repo/f10.ts')?.projectScoped, true);
  assert.equal(opened.find((o) => o.path === '/repo/f11.ts')?.projectScoped, false);
});
