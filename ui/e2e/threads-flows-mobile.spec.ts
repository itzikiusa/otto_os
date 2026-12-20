import { test, expect, type Page, type Route } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import type { FlowCheckKind, FlowCheckStatus, ThreadFlowAgent, ThreadFlowCheck, ThreadFlowFinding } from '../src/lib/api/types';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, showThreadList } from './helpers';

// Mobile Thread Flows & Threads list readability on phones (iPhone 14 Pro Max,
// iPhone SE, landscape, Android):
//   1. Threads list clearly distinguishes Flow threads (preset badge), wraps
//      long titles across two lines, and renders clear status pills.
//   2. New Thread stage + Flow Quick Config (even with Options expanded on
//      iPhone SE) keeps the composer textarea & Launch button inside the
//      viewport with >= 16px input font-size (preventing iOS auto-zoom).
//   3. Launching a flow on a phone lands on the conversation (not hijacked by
//      a full-screen inspector sheet), keeps the flow banner collapsed by
//      default, keeps the composer visible and on-top even with the virtual
//      keyboard up, and makes the Flow Monitor sheet (all six tabs) reachable
//      with zero horizontal overflow.

test.use({ serviceWorkers: 'block' });

const PHONES = /^(iphone-portrait|iphone-se|iphone-landscape|android-phone)$/;
const TS = '2026-12-04T09:00:00Z';
const role = { provider: null, model: null, effort: null };
// Performance Optimization's pipeline: Understand → Blueprint → Build → Verify → Review → Summary.
const STEPS: [string, string, string][] = [
  ['perf_scan', 'Baseline & Scope Scan', 'scan'],
  ['task_list', 'Blueprint', 'task_list'],
  ['implement', 'Build', 'implement'],
  ['verify', 'Verify', 'verify_gate'],
  ['review', 'Review', 'fix_loop'],
  ['final_summary', 'Summary', 'final_summary'],
];

function flowConfig() {
  return {
    steps: STEPS.map(([key, title, kind]) => ({ key, title, kind, enabled: true, skippable: kind !== 'final_summary', delegate_to_ai: false, multi_model: kind === 'scan', budget_secs: 0, description: title })),
    roles: Object.fromEntries(['planner', 'plan_reviewer', 'implementer', 'task_reviewer', 'lens_reviewer', 'skeptic', 'verifier', 'fixer', 'summarizer'].map((r) => [r, role])),
    extra_planners: [],
    review_lenses: ['correctness', 'performance'],
    max_parallel_agents: 2,
    max_worktrees: 2,
    session_mode: 'new',
    review_fix_iterations: 1,
    delegate_questions_to_ai: false,
    require_build_gate_before_review: true,
    delta_only_rereviews: true,
    shared_context_digest: true,
    enforce_skill_evals: true,
    use_heavy_lock: true,
    default_step_budget_secs: 600,
    max_total_tokens: null,
    min_free_disk_gb: 20,
    max_ram_percent: 92,
    read_only: false,
    capture_before_after: true,
    skills: [],
    instructions: '',
    verify_fix_rounds: 3,
    pause_after_planning: false,
    explore_on_miss: false,
    keep_only_measured_wins: false,
    min_gain_pct: 5,
    explore_rounds: 4,
    checks: [],
  };
}

function check(id: string, seq: number, title: string, kind: FlowCheckKind, status: FlowCheckStatus): ThreadFlowCheck {
  return {
    id, run_id: 'run-mob-1', seq, title, detail: '', kind, priority: 'high', command: null, how: '', expect: '', metric: null, requests: [], method: 'test', source: 'plan',
    task_ids: ['t1'], status, attempts: 1, rounds_allowed: 3, preexisting: false, evidence: [], triage: null, decision: null, created_at: TS, updated_at: TS,
  };
}

async function shot(page: Page, name: string): Promise<void> {
  const dir = process.env.OTTO_MOBILE_SHOTS;
  if (!dir) return;
  mkdirSync(dir, { recursive: true });
  await page.screenshot({ path: join(dir, `${test.info().project.name}-${name}.png`), animations: 'disabled' });
}

async function onTop(page: Page, locator: ReturnType<Page['locator']>): Promise<boolean> {
  const box = await locator.boundingBox();
  if (!box) return false;
  return locator.evaluate(
    (el, p) => {
      const hit = document.elementFromPoint(p.x, p.y);
      return !!hit && (hit === el || el.contains(hit));
    },
    { x: box.x + box.width / 2, y: box.y + box.height / 2 },
  );
}

interface Fixture {
  workspaceId: string;
  setStatus: (status: 'running' | 'failed') => void;
}

async function setupMobileFlows(page: Page): Promise<Fixture> {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();

  let runStatus: 'running' | 'failed' = 'running';
  let questionAnswered = false;

  const presets = [
    {
      id: 'performance-optimization',
      workspace_id: null,
      name: 'Performance Optimization',
      description: 'Measure, optimize, verify',
      category: 'performance',
      icon: 'zap',
      shortcut: '/perf',
      builtin: true,
      config: flowConfig(),
      created_at: TS,
      updated_at: TS,
    },
    {
      id: 'bug-hunt-fix',
      workspace_id: null,
      name: 'Bug Hunt & Fix',
      description: 'Repro, fix, test',
      category: 'bugfix',
      icon: 'bug',
      shortcut: '/bugfix',
      builtin: true,
      config: { ...flowConfig(), capture_before_after: false },
      created_at: TS,
      updated_at: TS,
    },
    ...Array.from({ length: 8 }, (_, idx) => ({
      id: `extra-preset-${idx + 1}`,
      workspace_id: null,
      name: `Preset ${idx + 1}`,
      description: 'Built-in preset',
      category: 'feature',
      icon: 'split',
      shortcut: `/p${idx + 1}`,
      builtin: true,
      config: { ...flowConfig(), capture_before_after: false },
      created_at: TS,
      updated_at: TS,
    })),
  ];

  const sessions = () => [
    {
      id: 'flow-perf-root',
      workspace_id: workspaceId,
      provider: 'claude',
      title: 'Analyze prod AWS Go services latency and memory bottlenecks across core APIs',
      cwd: '/tmp/flows-mobile',
      status: runStatus === 'failed' ? 'idle' : 'working',
      last_turn_status: runStatus === 'failed' ? 'failed' : undefined,
      access_mode: 'approval-required',
      created_by: 'root',
      created_at: TS,
      last_active_at: TS,
      last_sequence: 3,
      parent_id: null,
      meta: { source: 'thread_flow', flow_root: true, flow_preset: 'Performance Optimization', run_id: 'run-mob-1', working_since: TS },
      model: 'claude-opus-4-6',
    },
    {
      id: 'flow-perf-child',
      workspace_id: workspaceId,
      provider: 'claude',
      title: 'Baseline & Scope Scan',
      cwd: '/tmp/flows-mobile',
      status: 'idle',
      access_mode: 'approval-required',
      created_by: 'root',
      created_at: TS,
      last_active_at: TS,
      last_sequence: 1,
      parent_id: 'flow-perf-root',
      meta: { source: 'thread_flow', flow_root: false, root_session_id: 'flow-perf-root', run_id: 'run-mob-1' },
      model: 'claude-opus-4-6',
    },
    {
      id: 'plain-thread-1',
      workspace_id: workspaceId,
      provider: 'codex',
      title: 'Investigate checkout webhook retry backoff edge case in staging',
      cwd: '/tmp/flows-mobile',
      status: 'idle',
      access_mode: 'approval-required',
      created_by: 'root',
      created_at: TS,
      last_active_at: TS,
      last_sequence: 1,
      parent_id: null,
      meta: {},
      model: null,
    },
  ];

  const snapshot = () => ({
    run: {
      id: 'run-mob-1',
      workspace_id: workspaceId,
      root_session_id: 'flow-perf-root',
      preset_id: 'performance-optimization',
      preset_name: 'Performance Optimization',
      title: 'Analyze prod AWS Go services latency and memory bottlenecks across core APIs',
      prompt: 'Analyze prod AWS services and optimize hotspots',
      cwd: '/tmp/flows-mobile',
      status: runStatus,
      current_step_id: 's4',
      current_iteration: 0,
      config: flowConfig(),
      external_links: [],
      skills: [],
      instructions: '',
      metrics: {
        tokens_in: 18400,
        tokens_out: 3100,
        tokens_cached: 9200,
        tokens_saved_estimate: 4100,
        lock_wait_secs: 3,
        heavy_lock_holder: null,
        heavy_lock_queue_depth: 0,
        resources: { free_disk_gb: 112, cpu_load_pct: 38, ram_used_pct: 61, warning: null, sampled_at: TS },
      },
      summary_markdown: '### Summary\nBaseline captured and 2 hot paths optimized.',
      comparison: [
        { metric: 'p99 latency (ms)', baseline: 420, after: 190, delta: '-54.8%', improved: true, unit: 'ms' },
      ],
      error_message: runStatus === 'failed' ? 'build/test gate failed: `go test ./...` exited with status 1 in services/wallet' : null,
      created_by: 'root',
      created_at: TS,
      updated_at: TS,
      finished_at: null,
      goal: 'p99 of the wallet API at or under 200 ms',
      pull_requests: [],
    },
    // Understand, Blueprint and Build done; Verify is where the run stopped.
    steps: STEPS.map(([key, title], i) => ({
      id: `s${i + 1}`, run_id: 'run-mob-1', step_key: key, title, step_order: i + 1,
      status: i < 3 ? 'completed' : i === 3 ? (runStatus === 'failed' ? 'failed' : 'running') : 'pending',
      delegated_to_ai: false, iteration: i === 3 ? 1 : 0, budget_secs: 0, active_secs: i <= 3 ? 30 : 0, lock_wait_secs: 0,
      output_summary: ['Captured p99 metrics', '1 task, 2 checks', 'Applied fixes'][i] ?? null,
      started_at: i <= 3 ? TS : null, finished_at: i < 3 ? TS : null,
    })),
    tasks: [
      { id: 't1', run_id: 'run-mob-1', seq: 1, title: 'Pool HTTP transport connections in wallet client', description: 'Avoid per-call TLS handshakes', owned_files: ['internal/http/client.go'], status: 'done', assigned_provider: 'claude', assigned_model: 'opus', assigned_session_id: 'flow-perf-child', worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 4200, created_at: TS, updated_at: TS },
    ],
    questions: [
      { id: 'q1', run_id: 'run-mob-1', task_id: null, step_key: 'baseline', question: 'Should we include staging clusters or production only?', context: 'Found both prod and staging profiles', options: ['Production only (recommended for clean baseline)', 'Both prod and staging'], status: questionAnswered ? 'answered_user' : 'open', answer: questionAnswered ? 'Production only' : null, answered_by: questionAnswered ? 'You' : null, blocking: true, created_at: TS, answered_at: questionAnswered ? TS : null },
    ],
    findings: [
      {
        id: 'f1', run_id: 'run-mob-1', round: 1, lens: 'performance', severity: 'major',
        title: 'Unbounded slice allocation in hot parser loop', file_path: 'internal/parser.go', line_start: 88,
        symbol: 'parseEvent', claim: 'Re-allocates on every event', evidence: 'pprof alloc_space 34%',
        fingerprint: 'parser:88:allocation', duplicate_of: null, status: 'verified',
        verifier_note: 'Confirmed in benchmark', assigned_task_id: 't1', reviewer_session_id: null,
        fixer_session_id: null, created_at: TS, updated_at: TS,
      },
    ] satisfies ThreadFlowFinding[],
    agents: [
      {
        id: 'baseline-agent', run_id: 'run-mob-1', role: 'planner', label: 'Baseline scan', provider: 'claude',
        model: 'claude-opus-4-6', session_id: 'flow-perf-child', task_id: null, lens: null, worktree_path: null,
        status: 'done', activity: 'Captured p99 metrics', budget_secs: 600, active_secs: 45, lock_wait_secs: 0,
        tokens_in: 4000, tokens_out: 1200, tokens_cached: 2000, last_heartbeat_at: TS, started_at: TS, finished_at: TS,
      },
    ] satisfies ThreadFlowAgent[],
    checks: [
      check('c1', 1, 'p99 of GET /wallet/balance at or under 200 ms', 'metric', 'needs_decision'),
      check('c2', 2, 'go test ./... passes', 'command', 'passed'),
    ] satisfies ThreadFlowCheck[],
  });

  const json = (r: Route, body: unknown, status = 200) =>
    r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });

  await page.routeWebSocket('**/ws/events*', () => {});
  await page.route(/\/api\/v1\/thread-flows\/presets(\?.*)?$/, (r) => json(r, { presets }));
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/thread-flows\/start$/, (r) => json(r, snapshot(), 201));
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/thread-flows(\?.*)?$/, (r) => json(r, { runs: [snapshot().run] }));
  await page.route(/\/api\/v1\/thread-flows\/run-mob-1$/, (r) => json(r, snapshot()));
  await page.route(/\/api\/v1\/thread-flows\/run-mob-1\/questions\/q1\/answer$/, (r) => {
    questionAnswered = true;
    return json(r, snapshot().questions[0]);
  });
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, (r) => json(r, sessions()));
  await page.route('**/api/v1/runtime-sessions', (r) => json(r, sessions()));
  await page.route('**/api/v1/runtime-sessions/flow-perf-root', (r) => json(r, sessions()[0]));
  await page.route('**/api/v1/runtime-sessions/flow-perf-root/events**', (r) =>
    json(r, {
      kind: 'snapshot',
      snapshot_sequence: 3,
      snapshot: {
        provider_session: { status: 'ready', cwd: '/tmp/flows-mobile', model: 'claude-opus-4-6', updated_at: TS, last_error: null },
        provider_thread: null,
        turns: [
          {
            id: 'turn-1',
            sequence: 1,
            role: 'user',
            status: 'completed',
            text: 'Analyze prod AWS services and optimize latency bottlenecks',
            created_at: TS,
            updated_at: TS,
          },
          {
            id: 'turn-2',
            sequence: 2,
            role: 'assistant',
            status: 'completed',
            text: 'Baseline scan complete. Found two allocation and connection-pool bottlenecks across the wallet and provider services.',
            created_at: TS,
            updated_at: TS,
          },
        ],
        turn_items: [],
        runtime_requests: [],
        plans: [],
      },
    }),
  );
  await page.route('**/api/v1/runtime-sessions/flow-perf-root/draft', (r) => json(r, { revision: 0, draft: null }));
  for (const [index, id] of [[1, 'flow-perf-child'], [2, 'plain-thread-1']] as const) {
    await page.route(`**/api/v1/runtime-sessions/${id}`, (r) => json(r, sessions()[index]));
    await page.route(`**/api/v1/runtime-sessions/${id}/events**`, (r) =>
      json(r, {
        kind: 'snapshot',
        snapshot_sequence: 1,
        snapshot: { provider_session: { status: 'ready', cwd: '/tmp/flows-mobile', model: null, updated_at: TS, last_error: null }, provider_thread: null, turns: [], turn_items: [], runtime_requests: [], plans: [] },
      }),
    );
    await page.route(`**/api/v1/runtime-sessions/${id}/draft`, (r) => json(r, { revision: 0, draft: null }));
  }

  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    if (!sessionStorage.getItem('flows-mobile-init')) {
      sessionStorage.setItem('flows-mobile-init', '1');
      localStorage.setItem('otto_threads_v1', JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false }));
    }
  }, workspaceId);

  return {
    workspaceId,
    setStatus: (s) => {
      runStatus = s;
    },
  };
}

test('phone: threads list shows Flow badges, clear titles, and zero overflow', async ({ page }, info) => {
  test.skip(!PHONES.test(info.project.name), 'phones only');
  await setupMobileFlows(page);
  await page.goto('/#/threads/flow-perf-root');
  await expect(page.getByTestId('runtime-thread-flow-perf-root')).toBeVisible({ timeout: 20_000 });

  await showThreadList(page);
  const side = page.getByTestId('threads-sidebar');
  await expect(side).toBeVisible();
  await expect(side.getByTestId('thread-flow-badge-flow-perf-root')).toHaveText('Performance Optimization');
  await expect(side.getByTestId('thread-row-plain-thread-1')).toBeVisible();
  // Working flow thread stays at the top of the Threads list (above idle threads, never dropped to the bottom).
  const workingY = (await side.getByTestId('thread-row-flow-perf-root').boundingBox())!.y;
  const idleY = (await side.getByTestId('thread-row-plain-thread-1').boundingBox())!.y;
  expect(workingY, 'working threads must render above idle threads').toBeLessThan(idleY);
  await expectNoHorizontalOverflow(page);
  await shot(page, 'threads-list');
});

test('phone: New Thread stage + Flow Quick Config keeps composer visible & >=16px font', async ({ page }, info) => {
  test.skip(!PHONES.test(info.project.name), 'phones only');
  await setupMobileFlows(page);
  await page.goto('/#/threads/new');
  const stage = page.getByTestId('new-thread-stage');
  await expect(stage).toBeVisible({ timeout: 20_000 });

  const composer = stage.getByTestId('new-thread-input');
  await expect(composer).toBeVisible();
  await expectFullyInViewport(page, composer, 'new-thread composer');
  const fontSize = await composer.evaluate((el) => parseFloat(getComputedStyle(el).fontSize));
  expect(fontSize, 'composer font-size avoids iOS Safari auto-zoom').toBeGreaterThanOrEqual(16);

  // Pick Performance Optimization flow and expand Options
  await stage.getByTestId('flow-picker').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: /Performance Optimization/ }).click();
  await expect(stage.getByTestId('flow-quick-config')).toBeVisible();
  await stage.getByTestId('flow-quick-options-toggle').click();
  await expect(stage.getByTestId('flow-quick-skills')).toBeVisible();
  await stage.getByTestId('flow-perf-example').click();
  await expect(stage.getByTestId('flow-capacity')).toContainText('30 scan turns');
  await expect(stage.getByTestId('flow-verify-attempts')).toHaveValue('5');
  const trees = stage.getByTestId('flow-quick-worktrees');
  await trees.fill('2');
  await trees.blur();
  await expect(stage.getByTestId('flow-capacity')).toContainText('2 writing');
  await stage.getByTestId('flow-match-trees').click();
  await expect(trees).toHaveValue('6');
  await expect(stage.getByTestId('flow-capacity')).toContainText('6 writing');
  await expect(stage.getByRole('checkbox', { name: 'Let AI answer questions' })).toBeChecked();
  await expectNoHorizontalOverflow(page);
  await shot(page, 'new-thread-flow-config');

  // Scroll composer into view if needed (on short screens with Options open) and verify it is reachable and interactive
  await composer.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, composer, 'composer with flow options open');
  await composer.fill('Optimize wallet p99 latency');
  await expect(stage.getByTestId('flow-launch')).toBeVisible();

  // Launch flow on phone: must NOT open full-screen inspector over the conversation
  await stage.getByTestId('flow-launch').click();
  await expect(page.getByTestId('runtime-thread-flow-perf-root')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('thread-flow-monitor')).toBeHidden();
});

test('phone: active & failed Flow thread keeps composer visible (incl. keyboard up) and Monitor sheet works', async ({ page }, info) => {
  test.skip(!PHONES.test(info.project.name), 'phones only');
  const fx = await setupMobileFlows(page);
  fx.setStatus('failed');
  await page.goto('/#/threads/flow-perf-root');
  const thread = page.getByTestId('runtime-thread-flow-perf-root');
  await expect(thread).toBeVisible({ timeout: 20_000 });

  // Flow banner renders collapsed by default on phones, with error reason + Continue + Monitor
  const banner = page.getByTestId('thread-flow-banner');
  await expect(banner).toBeVisible();
  await expect(banner.getByTestId('thread-flow-error')).toContainText('go test');
  await expect(banner.getByTestId('thread-flow-retry')).toBeVisible();
  await expect(banner.getByTestId('thread-flow-open-monitor')).toBeVisible();
  const bannerBox = (await banner.boundingBox())!;
  expect(bannerBox.height, 'collapsed flow banner stays compact on phone').toBeLessThan(200);

  // Composer and Send button stay fully visible and clickable on top
  const composer = thread.getByTestId('runtime-composer');
  const send = thread.getByTestId('runtime-send');
  await expectFullyInViewport(page, composer, 'flow thread composer');
  await expectFullyInViewport(page, send, 'flow thread send');
  expect(await onTop(page, composer), 'composer is not covered by another layer').toBe(true);
  await expectNoHorizontalOverflow(page);
  await shot(page, 'failed-flow-thread');

  // Simulate virtual keyboard open (portrait phones shrink height to ~48%)
  const vp = page.viewportSize()!;
  if (vp.height > vp.width) {
    await composer.click();
    await page.setViewportSize({ width: vp.width, height: Math.round(vp.height * 0.48) });
    await expect(page.locator('html[data-kb="open"]')).toHaveCount(1);
    await page.waitForFunction(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r(true)))));
    await expectFullyInViewport(page, composer, 'composer with keyboard up');
    await expectFullyInViewport(page, send, 'send with keyboard up');
    expect(await onTop(page, composer), 'composer stays on top with keyboard up').toBe(true);
    await shot(page, 'failed-flow-keyboard');
    await page.setViewportSize(vp);
  }

  // Drive each tab by touch and check the sheet itself as well as the page.
  await banner.getByTestId('thread-flow-open-monitor').tap();
  const inspector = page.getByTestId('threads-inspector');
  const mon = inspector.getByTestId('thread-flow-monitor');
  await expect(mon).toBeVisible();
  const panel = mon.getByRole('tabpanel');

  const tabs = [
    ['checklist', 'p99 of GET /wallet/balance at or under 200 ms'],
    ['tasks', 'Pool HTTP transport connections in wallet client'],
    ['questions', 'Should we include staging clusters or production only?'],
    ['review', 'Unbounded slice allocation in hot parser loop'],
    ['summary', 'Baseline captured and 2 hot paths optimized.'],
    ['agents', 'Every agent’s thread is in the flow’s history.'],
  ] as const;
  for (const [tab, text] of tabs) {
    await mon.getByTestId(`flow-tab-${tab}`).tap();
    await expect(panel.getByText(text, { exact: true })).toBeVisible();
    await expectNoHorizontalOverflow(page);
    expect(await panel.evaluate((el) => el.scrollWidth - el.clientWidth), `${tab} panel overflow`).toBeLessThanOrEqual(1);
    if (tab === 'questions') {
      const qInput = panel.getByTestId('flow-question-input-q1');
      await expect(qInput).toBeVisible();
      const qFont = await qInput.evaluate((el) => parseFloat(getComputedStyle(el).fontSize));
      expect(qFont, 'question answer input avoids iOS Safari auto-zoom').toBeGreaterThanOrEqual(16);
      await panel.getByRole('button', { name: /Production only/ }).tap();
      await expect(qInput).toBeHidden();
      await expect(panel.locator('.fqv-answer')).toContainText('Production only');
    }
  }
  await shot(page, 'flow-monitor-agents');
  await panel.getByTestId('flow-open-story').tap();
  await expect(inspector).toBeHidden();
  await thread.getByTestId('flow-story-open-baseline-agent').tap();
  await expect(page.getByTestId('runtime-thread-flow-perf-child')).toBeVisible();
  const back = page.getByTestId('threads-back-to-parent');
  await expect(back).toBeVisible();
  await back.tap();
  await expect(thread).toBeVisible();
});

test('phone: tapping + from Threads with an open thread lets user tap Run a flow and composer (nt-back never intercepts)', async ({ page }, info) => {
  test.skip(!PHONES.test(info.project.name), 'phones only');
  await setupMobileFlows(page);
  // Open an existing thread first so threads.paneIds is non-empty and
  // NewThreadStage renders its `.nt-back` ("Back to thread") button.
  await page.goto('/#/threads/plain-thread-1');
  await expect(page.getByTestId('runtime-thread-plain-thread-1')).toBeVisible({ timeout: 20_000 });

  // Return to the Threads list and tap + ("New thread")
  await showThreadList(page);
  await page.getByTestId('threads-new-btn').tap();
  const stage = page.getByTestId('new-thread-stage');
  await expect(stage).toBeVisible({ timeout: 20_000 });
  await expect(stage.getByTestId('new-thread-back')).toBeVisible();

  // Verify `.nt-back`'s touch hit area stays strictly on itself and NEVER covers
  // the composer, Run a flow button, or Manage presets button.
  const composer = stage.getByTestId('new-thread-input');
  const flowPicker = stage.getByTestId('flow-picker');
  const managePresets = stage.getByTestId('flow-presets-all');
  await expect(flowPicker).toBeVisible();
  expect(await onTop(page, composer), 'composer must not be intercepted by nt-back').toBe(true);
  expect(await onTop(page, flowPicker), 'Run a flow button must not be intercepted by nt-back').toBe(true);
  expect(await onTop(page, managePresets), 'Manage presets button must not be intercepted by nt-back').toBe(true);
  await shot(page, 'new-thread-from-open-thread');

  // Real touch tap on Run a flow -> pick preset from 10-item filterable menu -> Launch
  await flowPicker.tap();
  const menu = page.locator('.ctx-menu');
  await expect(menu).toBeVisible();
  await menu.getByRole('menuitem', { name: /Performance Optimization/ }).tap();
  await expect(stage.getByTestId('flow-quick-config')).toBeVisible();
  await expect(stage, 'picking a flow must stay on NewThreadStage, never jump back to Threads').toBeVisible();

  await composer.fill('Profile slow endpoints');
  await stage.getByTestId('flow-launch').tap();
  await expect(page.getByTestId('runtime-thread-flow-perf-root')).toBeVisible({ timeout: 20_000 });
});

test('phone: tapping + on a history-only Threads list opens New Thread stage repeatedly', async ({ page }, info) => {
  test.skip(!PHONES.test(info.project.name), 'phones only');
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();

  const json = (r: Route, body: unknown, status = 200) =>
    r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  const closedSession = {
    id: 'closed-hist-1',
    workspace_id: workspaceId,
    provider: 'claude',
    title: 'Previously finished thread',
    cwd: '/tmp/flows-mobile',
    status: 'closed',
    closed: true,
    access_mode: 'approval-required',
    created_by: 'root',
    created_at: TS,
    last_active_at: TS,
    last_sequence: 1,
    parent_id: null,
    meta: {},
    model: null,
  };

  await page.routeWebSocket('**/ws/events*', () => {});
  await page.route(/\/api\/v1\/thread-flows\/presets(\?.*)?$/, (r) => json(r, { presets: [] }));
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, (r) => json(r, [closedSession]));
  await page.route('**/api/v1/runtime-sessions', (r) => json(r, [closedSession]));
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_threads_v1', JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false }));
  }, workspaceId);

  await page.goto('/#/threads');
  const side = page.getByTestId('threads-sidebar');
  await expect(side).toBeVisible({ timeout: 20_000 });

  // Tap + from history-only Threads list -> must open NewThreadStage
  await page.getByTestId('threads-new-btn').tap();
  await expect(page.getByTestId('new-thread-stage')).toBeVisible({ timeout: 10_000 });

  // Tap Back -> returns to list; tap + a second time -> opens NewThreadStage again
  await page.getByTestId('phone-back').tap();
  await expect(side).toBeVisible({ timeout: 10_000 });
  await page.getByTestId('threads-new-btn').tap();
  await expect(page.getByTestId('new-thread-stage')).toBeVisible({ timeout: 10_000 });
});
