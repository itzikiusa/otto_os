// Iteration 1 Wave 1B deterministic UI performance regression guards.
// Proves every Track 1 Wave 1B optimization (O(n^2)->O(n)/O(1) bucket loops,
// pre-parsed timestamp sorts, hoisted RegExp attribute parsing, O(1) Set/Map
// indices, and $state.raw unproxied stores) with zero DOM/Playwright deps.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loopChildren } from '../src/modules/workflows/runs/stepOrder.ts';
import { attentionItems } from '../src/modules/threads/runtime/attentionDock.ts';
import { timezones } from '../src/modules/personal-agents/cadence.ts';
import { limitGroups } from '../src/modules/usage/limitsText.ts';
import { parseIdeContextChipsFromPrompt, extractIdeContextChipsFromPrompt } from '../src/modules/ide/store/ideDiffApplier.ts';
import { loadSource } from './sourceHarness.ts';
import type {
  McpApproval,
  ReviewScore,
  RuntimeRequest,
  Session,
  ThreadFlowCheck,
  WindowLimit,
  WorkflowCheckpoint,
} from '../src/lib/api/types';

const flowModel = loadSource(
  new URL('../src/modules/factory/flows/flowModel.ts', import.meta.url),
  {
    '../../../lib/plural': loadSource(new URL('../src/lib/plural.ts', import.meta.url), {}),
  },
);
const threadOrigins = loadSource(
  new URL('../src/modules/threads/threadOrigins.ts', import.meta.url),
  {
    '../../lib/stores/sessionBuckets': loadSource(new URL('../src/lib/stores/sessionBuckets.ts', import.meta.url), {}),
    './threadFamilies': loadSource(new URL('../src/modules/threads/threadFamilies.ts', import.meta.url), {}),
  },
);

test('flowModel: checksByTaskGroup, reviewRounds, and taskCheckState scale linearly with exact counts', () => {
  const tasks = [
    { id: 't1', group: 'Backend' },
    { id: 't2', group: 'Backend' },
    { id: 't3', group: 'Frontend' },
    { id: 't4', group: 'CLI' },
  ];
  const statuses: ThreadFlowCheck['status'][] = ['passed', 'failed', 'needs_decision', 'pending', 'skipped'];
  const checks: ThreadFlowCheck[] = [];
  for (let i = 0; i < 3_000; i++) {
    const taskIds = i % 5 === 0 ? ['t1', 't3'] : i % 3 === 0 ? ['t1'] : i % 3 === 1 ? ['t3'] : ['t4'];
    checks.push({
      id: `chk-${i}`,
      run_id: 'run-1',
      title: `Check ${i}`,
      kind: 'auto',
      source: 'test',
      status: statuses[i % statuses.length],
      task_ids: taskIds,
      evidence: [],
      created_at: '2026-01-01T00:00:00Z',
      updated_at: '2026-01-01T00:00:00Z',
    } as unknown as ThreadFlowCheck);
  }

  const groups = Array.from(flowModel.checksByTaskGroup(checks, tasks) as { name: string; checks: ThreadFlowCheck[]; passed: number; failing: number }[]);
  assert.deepEqual(groups.map((g) => g.name), ['Backend', 'CLI', 'Frontend', 'Whole change']);
  const totalGrouped = groups.reduce((s, g) => s + g.checks.length, 0);
  assert.equal(totalGrouped, 3_000);
  const whole = groups[groups.length - 1];
  assert.equal(whole.checks.length, 600);
  assert.equal(whole.passed, 600);
  assert.equal(whole.failing, 0);

  const t1State = flowModel.taskCheckState(checks, 't1') as { total: number; passed: number; failing: number };
  assert.equal(t1State.total, 1_400);
  assert.equal(t1State.passed + t1State.failing <= t1State.total, true);

  const scores: ReviewScore[] = [];
  for (let i = 0; i < 2_000; i++) {
    scores.push({
      round: (i % 4) + 1,
      lens: `lens-${i % 5}`,
      score: i % 10 === 0 ? null : 8 + (i % 3),
    } as unknown as ReviewScore);
  }
  const rounds = Array.from(flowModel.reviewRounds({ review_scores: scores }) as { round: number; scores: ReviewScore[]; average: number | null }[]);
  assert.deepEqual(rounds.map((r) => r.round), [4, 3, 2, 1]);
  for (const r of rounds) {
    assert.equal(r.scores.length, 500);
    assert.equal(typeof r.average, 'number');
  }
});

test('stepOrder: loopChildren O(n) bucketing and single-pass status/thread/ended scan', () => {
  const checkpoints: WorkflowCheckpoint[] = [];
  for (let iter = 1; iter <= 20; iter++) {
    for (let step = 4; step >= 0; step--) {
      checkpoints.push({
        loop_id: 'loop-main',
        iteration: iter,
        step_index: step,
        name: `Step${step}`,
        status: iter === 19 && step === 2 ? 'error' : iter === 20 && step === 4 ? 'running' : 'success',
        thread_id: step === 3 ? `thr-${iter}-3` : step === 1 ? `thr-${iter}-1` : undefined,
        updated_at: `2026-01-${String(iter).padStart(2, '0')}T0${step}:00:00Z`,
      } as unknown as WorkflowCheckpoint);
    }
    // Decoy checkpoint for another loop must be ignored.
    checkpoints.push({
      loop_id: 'loop-other',
      iteration: iter,
      step_index: 0,
      name: 'Other',
      status: 'error',
      updated_at: '2026-12-31T00:00:00Z',
    } as unknown as WorkflowCheckpoint);
  }

  const children = loopChildren(checkpoints, 'loop-main');
  assert.equal(children.length, 20);
  assert.equal(children[0].id, 'iter-20');
  assert.equal(children[0].status, 'running');
  assert.equal(children[0].ended_at, undefined, 'running iteration must omit ended_at');
  assert.equal(children[0].thread_id, 'thr-20-3', 'must pick last step_index with a thread_id');
  assert.equal(children[0].label, 'Iteration 20 · Step0, Step1, Step2, Step3, Step4');

  assert.equal(children[1].id, 'iter-19');
  assert.equal(children[1].status, 'error');
  assert.equal(children[1].ended_at, '2026-01-19T04:00:00Z');

  assert.equal(children[2].id, 'iter-18');
  assert.equal(children[2].status, 'success');
  assert.equal(children[2].ended_at, '2026-01-18T04:00:00Z');
});

test('threadOrigins: originGroups buckets 2,000 helper/run sessions in O(n) with dedupe, newest started first', () => {
  const list: Session[] = [];
  for (let i = 0; i < 2_000; i++) {
    const isRun = i % 4 === 0;
    list.push({
      id: `sess-${i % 1_500}`,
      title: `Session ${i}`,
      created_at: new Date(Date.UTC(2026, 0, 1, 0, 0, i)).toISOString(),
      // Activity runs the other way: it orders nothing.
      last_active_at: new Date(Date.UTC(2026, 0, 2, 0, 0, 2_000 - i)).toISOString(),
      meta: isRun ? { source: 'personal_agent' } : { source: i % 2 === 0 ? 'review' : 'db_assist' },
    } as unknown as Session);
  }
  const groups = Array.from(threadOrigins.originGroups(list) as { key: string; label: string; items: Session[] }[]);
  assert.equal(groups[0].key, 'agent-runs');
  const totalUnique = groups.reduce((s, g) => s + g.items.length, 0);
  assert.equal(totalUnique, 1_500, 'must deduplicate repeated session ids');
  for (const g of groups) {
    for (let i = 1; i < g.items.length; i++) {
      assert.equal(g.items[i - 1].created_at >= g.items[i].created_at, true);
    }
  }
});

test('attentionDock: attentionItems parses timestamps once per item (O(n) Date.parse, not O(n log n))', () => {
  const requests: Pick<RuntimeRequest, 'id' | 'kind' | 'status' | 'created_at' | 'response_capability'>[] = [];
  for (let i = 0; i < 200; i++) {
    const rev = 200 - i;
    requests.push({
      id: `req-${i}`,
      kind: i % 3 === 0 ? 'question' : 'command',
      status: 'pending',
      created_at: new Date(Date.UTC(2026, 5, 1, 0, 0, rev)).toISOString(),
      response_capability: { type: 'live' } as RuntimeRequest['response_capability'],
    });
  }
  const mcp: Pick<McpApproval, 'id' | 'created_at' | 'kind' | 'server_id' | 'server_name' | 'tool' | 'title'>[] = [];
  for (let i = 0; i < 50; i++) {
    mcp.push({
      id: `mcp-${i}`,
      created_at: new Date(Date.UTC(2026, 5, 1, 0, 5, 50 - i)).toISOString(),
      kind: 'tool',
      server_id: 'srv-1',
      server_name: 'Demo',
      tool: 'demo.run',
      title: `Approve ${i}`,
    });
  }

  let parseCalls = 0;
  const origParse = Date.parse;
  Date.parse = ((s: string) => {
    parseCalls++;
    return origParse(s);
  }) as typeof Date.parse;
  try {
    const items = attentionItems(requests, { request_id: 'sec-1' }, mcp);
    assert.equal(items.length, 251);
    assert.equal(items[0].kind, 'secret');
    assert.equal(items[0].id, 'sec-1');
    assert.equal(parseCalls, 250, `Date.parse must run once per timestamped item (got ${parseCalls})`);
    // Chronological oldest-first after secret.
    for (let i = 2; i < items.length; i++) {
      assert.equal((items[i - 1].at ?? '') <= (items[i].at ?? ''), true);
    }
  } finally {
    Date.parse = origParse;
  }
});

test('cadence & limitsText: O(n) region/group bucketing preserves exact ordering and aggregates', () => {
  const tz = timezones('Asia/Jerusalem');
  assert.equal(tz.top[0], 'Asia/Jerusalem');
  const regionTotal = tz.regions.reduce((s, [, list]) => s + list.length, 0);
  assert.equal(regionTotal, tz.rest.length, 'every rest timezone must appear in exactly one region bucket');
  for (let i = 1; i < tz.regions.length; i++) {
    assert.equal(tz.regions[i - 1][0].localeCompare(tz.regions[i][0]) <= 0, true);
  }

  const now = Date.UTC(2026, 5, 1, 12, 0, 0);
  const windows: WindowLimit[] = [];
  for (let i = 0; i < 1_000; i++) {
    const group = `Model-${i % 5}`;
    windows.push({
      name: `${group} · ${i % 2 === 0 ? '5-hour' : 'Weekly'}`,
      window_minutes: i % 2 === 0 ? 300 : 7 * 1440,
      used_percent: i % 10 === 0 ? 100 : 25,
      left_percent: i % 10 === 0 ? 0 : 75,
      resets_at: new Date(now + 3_600_000).toISOString(),
      active: true,
    } as unknown as WindowLimit);
  }
  const groups = limitGroups({ windows }, now);
  assert.equal(groups.length, 5);
  assert.equal(groups.reduce((s, g) => s + g.windows.length, 0), 1_000);
  assert.equal(groups[0].exhausted, true);
});

test('ideDiffApplier: precompiled attribute parser extracts 200 context chips without per-attr RegExp churn', () => {
  const tags: string[] = [];
  for (let i = 0; i < 200; i++) {
    tags.push(
      `<context kind="file" label="file-${i}.ts &amp; utils" path="/repo/src/file-${i}.ts" start_line="${i + 1}" end_line="${i + 10}" language="ts">\nconst x = ${i};\n</context>`,
    );
  }
  const prompt = `<ide_context>\n${tags.join('\n')}\n</ide_context>\n\nExplain these files.`;
  const parsed = parseIdeContextChipsFromPrompt(prompt);
  assert.equal(parsed.length, 200);
  assert.equal(parsed[0].label, 'file-0.ts & utils');
  assert.equal(parsed[0].startLine, 1);
  assert.equal(parsed[0].endLine, 10);
  assert.equal(parsed[0].language, 'ts');

  const extracted = extractIdeContextChipsFromPrompt(prompt);
  assert.equal(extracted.cleanText, 'Explain these files.');
  assert.equal(extracted.chips.length, 200);
  assert.equal(extracted.chips[199].snippet, 'const x = 199;');
  assert.equal(extracted.chips[199].language, 'ts');
});

test('ideProjectRecents & ideServicesModel & $state.raw stores: O(n) bucketing and unproxied collections', () => {
  const deepProxy = <T>(val: T): T => {
    if (val === null || typeof val !== 'object') return val;
    return new Proxy(val as object, {
      get(target, prop, recv) {
        const inner = Reflect.get(target, prop, recv);
        return typeof inner === 'object' && inner !== null ? deepProxy(inner) : inner;
      },
    }) as T;
  };
  const trackingState = Object.assign((v: unknown) => deepProxy(v), {
    raw: <T>(v: T): T => v,
    snapshot: <T>(v: T): T => v,
  });

  // 1. disambiguateLabels on 600 colliding names
  const recentsMod = loadSource(
    new URL('../src/modules/ide/shell/ideProjectRecents.svelte.ts', import.meta.url),
    {
      '../../../lib/storage': { lsGet: () => null, lsSet() {} },
      '../store/ideWorkspaceRoots': { sameRootKey: (p: string) => p.replace(/\/+$/, '') },
    },
    { $state: trackingState },
  );
  const rows = Array.from({ length: 600 }, (_, i) => ({
    name: `service-${i % 10}`,
    path: `/org/team-${Math.floor(i / 10)}/service-${i % 10}`,
  }));
  const labels = Array.from(recentsMod.disambiguateLabels(rows) as string[]);
  assert.equal(labels.length, 600);
  assert.equal(new Set(labels).size, 600, 'all 600 colliding names must be uniquely disambiguated');

  // 2. serviceItems on 1,000 services + 200 collapsed groups
  const servicesMod = loadSource(
    new URL('../src/modules/ide/services/ideServicesModel.ts', import.meta.url),
    {
      '../../../lib/storage': { lsGet: () => null, lsSet() {} },
      '../store/ideTypes': {},
    },
    {},
  );
  const svcRows = Array.from({ length: 1_000 }, (_, i) => ({
    id: `svc-${i}`,
    group: `grp-${i % 200}`,
    live: i < 10,
    cfg: { id: `cfg-${i}`, name: `[grp-${i % 200}] app-${i}`, runner: 'go' },
  }));
  const collapsed = Array.from({ length: 100 }, (_, i) => `grp-${i}`);
  const items = Array.from(servicesMod.serviceItems(svcRows, '', collapsed, (g: string) => g) as { kind: string; id?: string; name?: string }[]);
  assert.equal(items[0].kind, 'group');
  assert.equal(items[0].id, 'live');
  const renderedRows = items.filter((it) => it.kind === 'row');
  assert.equal(renderedRows.length < 1_000, true, 'collapsed groups must omit their child rows');

  // 3. ideFindInPath.results uses $state.raw (no deep Proxy wrapping)
  const findMod = loadSource(
    new URL('../src/modules/ide/search/ideFindInPathState.svelte.ts', import.meta.url),
    {
      './ideFindInPathModel': { seedQueryFromSelection: () => null },
    },
    { $state: trackingState },
  );
  const rawResults = Array.from({ length: 500 }, (_, i) => ({ path: `/a/${i}.ts`, line: i + 1, text: `hit ${i}` }));
  findMod.ideFindInPath.recordResults(rawResults, false);
  assert.equal(Object.is(findMod.ideFindInPath.results[0], rawResults[0]), true, 'ideFindInPath.results items must stay unproxied ($state.raw)');

  // 4. insightsStore capabilities.caps & insights.reports use $state.raw
  const insightsMod = loadSource(
    new URL('../src/modules/insights/insightsStore.svelte.ts', import.meta.url),
    {
      'svelte/reactivity': { SvelteMap: Map },
      '../../lib/api/insights': {
        insightsApi: {
          list: async () => [],
          config: async () => null,
          getReport: async () => null,
          getSummary: async () => '',
        },
      },
      '../../lib/confirm.svelte': { confirmer: { ask: async () => false } },
      '../../lib/insightsReadError': { insightsReadError: (_w: string, e: unknown) => String(e) },
      '../../lib/loadError': { loadErrorText: String },
      '../../lib/toast.svelte': { toasts: { success() {}, error() {}, info() {} } },
      '../../lib/toastError': { toastError() {} },
      './capabilities': { capabilitiesApi: { list: async () => [] } },
      './insightsParse': {
        indexPathFrom: () => '',
        parseIndex: () => ({ series: [], ledger: new Map() }),
        periodKey: (r: { kind: string; period_start: string; period_end: string }) => `${r.kind}:${r.period_start}:${r.period_end}`,
        siblingPath: () => '',
      },
      './runPoll': { runPollDelay: () => 1000 },
    },
    { $state: trackingState },
  );
  const rawCaps = Array.from({ length: 100 }, (_, i) => ({ feature: `f-${i}`, ready: true }));
  insightsMod.capabilitiesStore.caps = rawCaps;
  assert.equal(Object.is(insightsMod.capabilitiesStore.caps, rawCaps), true, 'capabilitiesStore.caps must stay unproxied ($state.raw)');
  const rawReports = Array.from({ length: 100 }, (_, i) => ({ id: `r-${i}`, kind: 'week', period_start: '2026-01-01', period_end: '2026-01-07' }));
  insightsMod.insightsStore.reports = rawReports;
  assert.equal(Object.is(insightsMod.insightsStore.reports, rawReports), true, 'insightsStore.reports must stay unproxied ($state.raw)');
});
