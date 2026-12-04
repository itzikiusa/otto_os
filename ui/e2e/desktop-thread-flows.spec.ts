import { test, expect, type Page, type Route } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { isDesktopProject } from './perf';
import { shoot } from './threadsReviewNotesFixture';
import { expectNoHorizontalOverflow } from './helpers';

// Thread Flows (v0.7.7) + IDE GA. The last test runs against the REAL daemon
// (no mocks). The others mock the flow API at the route boundary and
// /ws/events with a mock socket, so nothing launches: the 10
// presets & shortcuts on the new-thread stage, creating and editing a custom
// preset + shortcut, launching a flow by typing its shortcut, and live task /
// question / finding updates arriving over the socket with no refetch.

const TS = '2026-12-04T08:00:00Z';
const BUILTINS: [string, string, string, string][] = [
  ['feature-implementation', 'Feature Implementation', '/feat', 'sparkle'],
  ['performance-optimization', 'Performance Optimization', '/perf', 'zap'],
  ['pr-review-readonly', 'PR Review (read-only)', '/review', 'pr'],
  ['test-coverage', 'Test Coverage', '/tests', 'check'],
  ['bug-hunt-fix', 'Bug Hunt & Fix', '/bugfix', 'bug'],
  ['refactor-migration', 'Refactor / Migration', '/refactor', 'split'],
  ['security-audit', 'Security Audit', '/security', 'shield'],
  ['review-fix-loop', 'Review + Fix Loop', '/fixloop', 'repeat'],
  ['architecture-docs', 'Architecture Docs', '/docs', 'book'],
  ['release-readiness', 'Release Readiness', '/release', 'rocket'],
];
const role = { provider: null, model: null, effort: null };
function config() {
  return {
    steps: [
      { key: 'plan', title: 'Plan & Architecture', kind: 'plan', enabled: true, skippable: true, delegate_to_ai: false, multi_model: true, budget_secs: 600, description: 'Plan' },
      { key: 'implement', title: 'Implement', kind: 'implement', enabled: true, skippable: false, delegate_to_ai: false, multi_model: false, budget_secs: 900, description: 'Build' },
      { key: 'full_review', title: 'Full Review', kind: 'full_review', enabled: true, skippable: true, delegate_to_ai: false, multi_model: false, budget_secs: 600, description: 'Review' },
    ],
    roles: Object.fromEntries(['planner', 'plan_reviewer', 'implementer', 'task_reviewer', 'lens_reviewer', 'skeptic', 'fixer', 'summarizer'].map((r) => [r, role])),
    extra_planners: [], review_lenses: ['correctness', 'security'], max_parallel_agents: 3, max_worktrees: 3, session_mode: 'new',
    review_fix_iterations: 2, delegate_questions_to_ai: false, require_build_gate_before_review: true, delta_only_rereviews: true,
    shared_context_digest: true, enforce_skill_evals: true, use_heavy_lock: true, default_step_budget_secs: 600, max_total_tokens: null,
    min_free_disk_gb: 20, max_ram_percent: 92, read_only: false, capture_before_after: false, skills: [], instructions: '',
  };
}

interface Mock {
  presets: Record<string, unknown>[];
  creates: Record<string, any>[];
  updates: Record<string, any>[];
  starts: Record<string, any>[];
  answers: Record<string, any>[];
  snapshotGets: number;
  send(ev: Record<string, unknown>): void;
  workspaceId: string;
}

async function setup(page: Page): Promise<Mock> {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const sockets: { send(d: string): void }[] = [];
  const m: Mock = {
    presets: BUILTINS.map(([id, name, shortcut, icon]) => ({ id, workspace_id: null, name, description: `${name} flow`, category: 'feature', icon, shortcut, builtin: true, config: config(), created_at: TS, updated_at: TS })),
    creates: [], updates: [], starts: [], answers: [], snapshotGets: 0, workspaceId,
    send: (ev) => sockets.forEach((s) => s.send(JSON.stringify({ type: 'thread_flow_updated', workspace_id: workspaceId, run_id: 'run1', root_session_id: 'flow-root', ...ev }))),
  };
  await page.routeWebSocket('**/ws/events*', (socket) => { sockets.push(socket); });
  let started = false;
  const session = { id: 'flow-root', workspace_id: workspaceId, provider: 'claude', title: 'Ship the release notes', cwd: '/tmp/flows', status: 'idle', access_mode: 'approval-required', created_by: 'root', created_at: TS, last_active_at: TS, last_sequence: 1, parent_id: null, meta: {}, model: null };
  const snapshot = () => ({
    run: { id: 'run1', workspace_id: workspaceId, root_session_id: 'flow-root', preset_id: 'custom-1', preset_name: 'Ship it', title: 'Ship the release notes', prompt: 'build the release notes', cwd: '/tmp/flows', status: 'running', current_step_id: 's2', current_iteration: 0, config: config(), external_links: [], skills: [], instructions: '', metrics: { tokens_in: 1200, tokens_out: 300, tokens_cached: 800, tokens_saved_estimate: 500, lock_wait_secs: 12, heavy_lock_holder: null, heavy_lock_queue_depth: 0, resources: { free_disk_gb: 140, cpu_load_pct: 40, ram_used_pct: 60, warning: null, sampled_at: TS } }, summary_markdown: null, comparison: null, error_message: null, created_by: 'root', created_at: TS, updated_at: TS, finished_at: null },
    steps: [
      { id: 's1', run_id: 'run1', step_key: 'plan', title: 'Plan & Architecture', step_order: 1, status: 'completed', delegated_to_ai: false, iteration: 0, budget_secs: 600, active_secs: 60, lock_wait_secs: 0, output_summary: null, started_at: TS, finished_at: TS },
      { id: 's2', run_id: 'run1', step_key: 'implement', title: 'Implement', step_order: 2, status: 'running', delegated_to_ai: false, iteration: 0, budget_secs: 900, active_secs: 30, lock_wait_secs: 12, output_summary: null, started_at: TS, finished_at: null },
    ],
    tasks: [{ id: 't1', run_id: 'run1', seq: 1, title: 'Draft the changelog', description: 'From merged PRs', owned_files: ['docs/CHANGELOG.md'], status: 'pending', assigned_provider: 'claude', assigned_model: 'opus', assigned_session_id: null, worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 0, created_at: TS, updated_at: TS }],
    questions: [], findings: [], agents: [],
  });
  const json = (r: Route, body: unknown, status = 200) => r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  await page.route(/\/api\/v1\/thread-flows\/presets(\?.*)?$/, (r) => {
    if (r.request().method() === 'POST') {
      const body = r.request().postDataJSON();
      m.creates.push(body);
      const p = { ...body, id: 'custom-1', builtin: false, created_at: TS, updated_at: TS };
      m.presets.push(p);
      return json(r, p, 201);
    }
    return json(r, { presets: m.presets });
  });
  await page.route(/\/api\/v1\/thread-flows\/presets\/[^/]+$/, (r) => {
    const body = r.request().postDataJSON();
    m.updates.push(body);
    const i = m.presets.findIndex((p) => p.id === 'custom-1');
    m.presets[i] = { ...m.presets[i], ...body };
    return json(r, m.presets[i]);
  });
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/thread-flows\/start$/, (r) => {
    m.starts.push(r.request().postDataJSON());
    started = true;
    return json(r, snapshot(), 201);
  });
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/thread-flows(\?.*)?$/, (r) => json(r, { runs: started ? [snapshot().run] : [] }));
  await page.route(/\/api\/v1\/thread-flows\/run1$/, (r) => { m.snapshotGets++; return json(r, snapshot()); });
  await page.route(/\/api\/v1\/thread-flows\/run1\/questions\/([^/]+)\/answer$/, (r) => {
    const body = r.request().postDataJSON();
    m.answers.push(body);
    const id = /questions\/([^/]+)\/answer/.exec(r.request().url())![1];
    return json(r, { id, run_id: 'run1', task_id: null, step_key: 'implement', question: 'Include internal PRs?', context: '', options: ['Yes', 'No'], status: 'answered_user', answer: body.answer, answered_by: 'You', blocking: true, created_at: TS, answered_at: TS });
  });
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, (r) => json(r, started ? [session] : []));
  await page.route('**/api/v1/runtime-sessions', (r) => json(r, started ? [session] : []));
  await page.route('**/api/v1/runtime-sessions/flow-root', (r) => json(r, session));
  await page.route('**/api/v1/runtime-sessions/flow-root/events**', (r) => json(r, { kind: 'snapshot', snapshot_sequence: 1, snapshot: { provider_session: { status: 'ready', cwd: '/tmp/flows', model: null, updated_at: TS, last_error: null }, provider_thread: null, turns: [], turn_items: [], runtime_requests: [], plans: [] } }));
  await page.route('**/api/v1/runtime-sessions/flow-root/draft', (r) => json(r, { revision: 0, draft: null }));
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    if (!sessionStorage.getItem('flows-init')) {
      sessionStorage.setItem('flows-init', '1');
      localStorage.setItem('otto_threads_v1', JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false }));
    }
  }, workspaceId);
  return m;
}

test.beforeEach(async ({}, info) => {
  test.skip(!isDesktopProject(info.project.name), 'desktop fixture');
});

test('IDE is GA: the sidebar says IDE, never IDE (Beta)', async ({ page }) => {
  await setup(page);
  await page.goto('/#/threads');
  await expect(page.getByTestId('new-thread-stage')).toBeVisible({ timeout: 45_000 });
  await expect(page.getByText('IDE (Beta)')).toHaveCount(0);
  await page.goto('/#/ide');
  await expect(page.getByText('IDE (Beta)')).toHaveCount(0);
});

test('presets & shortcuts: create + edit a custom preset, launch it by shortcut, and watch it live', async ({ page }) => {
  test.setTimeout(120_000);
  const m = await setup(page);
  await page.goto('/#/threads');
  const bar = page.getByTestId('flow-preset-bar');
  await expect(bar).toBeVisible({ timeout: 45_000 });
  await expect(bar.getByTestId('flow-picker')).toBeVisible();
  await bar.getByTestId('flow-picker').click();
  await expect(page.getByRole('menuitem', { name: /Feature Implementation/ })).toContainText('/feat');
  await page.keyboard.press('Escape');

  // All 10 presets & shortcuts.
  await bar.getByTestId('flow-presets-all').click();
  const modal = page.getByTestId('flow-preset-modal');
  await expect(modal).toBeVisible();
  for (const [id] of BUILTINS) await expect(modal.getByTestId(`flow-preset-row-${id}`)).toBeVisible();

  // Create a custom preset with its own shortcut.
  await modal.getByTestId('flow-preset-new').click();
  await page.getByTestId('flow-edit-name').fill('Ship it');
  await page.getByTestId('flow-edit-shortcut').fill('shipit');
  await page.getByTestId('flow-preset-save').click();
  await expect.poll(() => m.creates.length).toBe(1);
  expect(m.creates[0]).toMatchObject({ name: 'Ship it', shortcut: '/shipit', category: 'custom' });
  await expect(modal.getByTestId('flow-preset-row-custom-1')).toContainText('/shipit');
  await shoot(page, 'thread-flows-presets');

  // Edit it: more parallel agents (behind Advanced — closed by default), skip a step.
  await expect(page.getByTestId('flow-edit-parallel')).toBeHidden();
  await page.getByTestId('flow-edit-advanced').locator('summary').click();
  await page.getByTestId('flow-edit-parallel').fill('5');
  await page.getByTestId('flow-edit-parallel').blur();
  await page.getByTestId('flow-step-full_review').uncheck();
  await page.getByTestId('flow-preset-save').click();
  await expect.poll(() => m.updates.length).toBe(1);
  expect(m.updates[0].config.max_parallel_agents).toBe(5);
  expect(m.updates[0].config.steps.find((s: { key: string }) => s.key === 'full_review').enabled).toBe(false);
  // Saved (nothing left to discard) before closing.
  await expect(page.getByTestId('flow-preset-use')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(modal).toBeHidden();

  // Typing the shortcut picks the preset; Launch starts the flow.
  await page.getByTestId('new-thread-input').fill('/shipit build the release notes');
  const quick = page.getByTestId('flow-quick-config');
  await expect(quick).toContainText('Ship it');
  await expect(quick).toContainText('via /shipit');
  await expect(page.getByTestId('flow-quick-summary')).toContainText('5 parallel agents');
  await shoot(page, 'thread-flows-quick-config');
  await page.getByTestId('flow-launch').click();
  await expect.poll(() => m.starts.length).toBe(1);
  expect(m.starts[0]).toMatchObject({ preset_id: 'custom-1', prompt: 'build the release notes' });

  // The thread's live banner + the Flow Monitor open.
  const banner = page.getByTestId('thread-flow-banner');
  await expect(banner).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('thread-flow-counts')).toContainText('0/1 tasks done');
  const monitor = page.getByTestId('thread-flow-monitor');
  await expect(monitor).toBeVisible();
  await expect(monitor.getByTestId('flow-task-status-t1')).toHaveText('Not started');
  const getsBefore = m.snapshotGets;

  // Live: task, question and finding updates land without a refresh or refetch.
  m.send({ kind: 'task', payload: { id: 't1', status: 'in_progress' } });
  await expect(monitor.getByTestId('flow-task-status-t1')).toHaveText('Implementing');
  m.send({ kind: 'task', payload: { id: 't1', status: 'done' } });
  await expect(page.getByTestId('thread-flow-counts')).toContainText('1/1 tasks done');
  m.send({ kind: 'question', payload: { id: 'q1', run_id: 'run1', task_id: null, step_key: 'implement', question: 'Include internal PRs?', context: '', options: ['Yes', 'No'], status: 'open', answer: null, answered_by: null, blocking: true, created_at: TS, answered_at: null } });
  await expect(page.getByTestId('thread-flow-questions-alert')).toBeVisible();
  await page.getByTestId('thread-flow-questions-alert').click();
  await expect(monitor.getByTestId('flow-question-q1')).toContainText('Include internal PRs?');
  m.send({ kind: 'finding', payload: { id: 'f1', run_id: 'run1', round: 1, lens: 'correctness', severity: 'major', title: 'Changelog misses a breaking change', file_path: 'docs/CHANGELOG.md', line_start: 3, symbol: null, claim: 'The API rename is not listed', evidence: 'PR #12', fingerprint: 'x', duplicate_of: null, status: 'unverified', verifier_note: null, assigned_task_id: null, reviewer_session_id: null, fixer_session_id: null, created_at: TS, updated_at: TS } });
  await monitor.getByRole('tab', { name: /Findings/ }).click();
  await expect(monitor.getByTestId('flow-finding-status-f1')).toHaveText('Unverified');
  m.send({ kind: 'finding', payload: { id: 'f1', status: 'verified', verifier_note: 'Confirmed' } });
  await expect(monitor.getByTestId('flow-finding-status-f1')).toHaveText('Verified');
  await shoot(page, 'thread-flows-monitor');
  expect(m.snapshotGets, 'every update came over the socket — no refetch, no polling').toBe(getsBefore);
});

/** Element-level overflow (a clipped row inside overflow:hidden never shows on the document). */
async function expectNoInnerOverflow(page: Page, testid: string): Promise<void> {
  const over = await page.getByTestId(testid).evaluate((el) => {
    const bad: string[] = [];
    for (const n of [el, ...el.querySelectorAll('*')] as HTMLElement[]) {
      if (getComputedStyle(n).overflowX !== 'visible' && n.scrollWidth - n.clientWidth > 2 && n.tagName !== 'OL' && !n.classList.contains('ellipsis')) bad.push(`${n.tagName}.${n.className}`);
    }
    const r = el.getBoundingClientRect();
    if (r.right > window.innerWidth + 2) bad.push(`${testid} past the viewport`);
    return bad;
  });
  expect(over, `${testid} overflows horizontally`).toEqual([]);
}

test('/review via the slash popup, a key-combo preset, all four Flow Monitor tabs live, answering a question, narrow viewports, no errors', async ({ page }) => {
  test.setTimeout(150_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (msg) => {
    if (msg.type() === 'error' || /svelte|ownership_invalid|state_unsafe|effect_update_depth/i.test(msg.text())) {
      if (/svelte|uncaught|typeerror|referenceerror|effect_update_depth|state_unsafe/i.test(msg.text())) errors.push(msg.text());
    }
  });
  const m = await setup(page);
  // A key-combo shortcut on a preset that is not on the quick strip.
  m.presets.find((p) => p.id === 'test-coverage')!.shortcut = 'alt+shift+t';
  await page.goto('/#/threads');
  const bar = page.getByTestId('flow-preset-bar');
  await expect(bar).toBeVisible({ timeout: 45_000 });
  const input = page.getByTestId('new-thread-input');
  const quick = page.getByTestId('flow-quick-config');

  // ⌥⇧T picks Test Coverage from anywhere on the stage; again lets it go.
  await input.click();
  await page.keyboard.press('Alt+Shift+KeyT');
  await expect(quick).toContainText('Test Coverage');
  await page.getByTestId('flow-quick-options-toggle').click();
  await expect(page.getByTestId('flow-quick-models')).toContainText('(default)');
  await page.keyboard.press('Alt+Shift+KeyT');
  await expect(quick).toBeHidden();

  // Phone width: the picker + quick config wrap, nothing runs off the edge.
  await page.setViewportSize({ width: 390, height: 844 });
  await bar.getByTestId('flow-picker').click();
  await page.getByRole('menuitem', { name: /Performance Optimization/ }).click();
  await expect(quick).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await expectNoInnerOverflow(page, 'flow-preset-bar');
  await shoot(page, 'thread-flows-narrow-stage');
  await quick.getByRole('button', { name: 'Clear flow preset' }).click();
  await page.setViewportSize({ width: 1280, height: 800 });

  // /review: the flow leads the popup (the built-in "review changes" drops out), and Enter picks the preset — it never starts a plain review thread.
  await input.fill('/review');
  const pop = page.locator('[data-slash-pop]');
  await expect(pop.getByRole('option').first()).toContainText('PR Review (read-only) flow');
  await expect(pop.getByRole('option').filter({ hasText: 'Review uncommitted git changes' })).toHaveCount(0);
  await page.keyboard.press('Enter');
  await expect(input).toHaveValue('/review ');
  await expect(quick).toContainText('PR Review (read-only)');
  await expect(quick).toContainText('via /review');
  expect(m.starts).toHaveLength(0);
  await page.keyboard.type('the auth module');
  await page.keyboard.press('Enter');
  await expect.poll(() => m.starts.length).toBe(1);
  expect(m.starts[0]).toMatchObject({ preset_id: 'pr-review-readonly', prompt: 'the auth module' });

  const monitor = page.getByTestId('thread-flow-monitor');
  await expect(monitor).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('thread-flow-banner')).toBeVisible();
  const getsBefore = m.snapshotGets;
  await shoot(page, 'thread-flows-banner-expanded');
  await page.getByTestId('thread-flow-banner').getByRole('button', { name: 'Collapse flow' }).click();
  await expect(page.getByTestId('thread-flow-health')).toBeHidden();
  await shoot(page, 'thread-flows-banner-collapsed');
  await page.getByTestId('thread-flow-banner').getByRole('button', { name: 'Expand flow' }).click();

  // Tasks: live skill checks, model label, review notes.
  m.send({ kind: 'task', payload: { id: 't1', status: 'in_review', skill_checks: [{ skill: 'changelog', kind: 'skill', passed: true, detail: null }, { skill: 'links', kind: 'eval', passed: false, detail: 'two dead links' }], required_skills: ['changelog', 'links', 'tone'], review_notes: 'Tighten the summary' } });
  await expect(monitor.getByTestId('flow-task-status-t1')).toHaveText('Reviewing');
  const card = monitor.getByTestId('flow-task-t1');
  await expect(card.locator('[data-state="passed"]')).toContainText('changelog');
  await expect(card.locator('[data-state="failed"]')).toContainText('eval · links');
  await expect(card).toContainText('tone');
  await expect(card).toContainText('Tighten the summary');
  await shoot(page, 'thread-flows-tasks');

  // A question arriving while Tasks is open: the tab and the header flag it at once.
  m.send({ kind: 'question', payload: { id: 'q1', run_id: 'run1', task_id: null, step_key: 'implement', question: 'Include internal PRs?', context: 'Two PRs are internal-only', options: ['Yes', 'No'], status: 'open', answer: null, answered_by: null, blocking: true, created_at: TS, answered_at: null } });
  await expect(monitor.getByTestId('flow-tab-questions')).toContainText('1 open');
  await monitor.getByTestId('flow-monitor-questions-alert').click();
  await expect(monitor.getByTestId('flow-question-q1')).toContainText('Two PRs are internal-only');
  await shoot(page, 'thread-flows-questions');
  await monitor.getByTestId('flow-question-input-q1').fill('No, public only');
  await monitor.getByTestId('flow-question-send-q1').click();
  await expect.poll(() => m.answers.length).toBe(1);
  expect(m.answers[0]).toMatchObject({ answer: 'No, public only' });
  await expect(monitor.getByTestId('flow-question-q1')).toContainText('Answered');
  await expect(monitor.getByTestId('flow-tab-questions')).not.toContainText('open');
  await expect(page.getByTestId('thread-flow-questions-alert')).toBeHidden();

  // Review & findings: agents (running / waiting for the lock / stalled) and a finding flagged "new" until the tab is seen.
  const agent = (id: string, label: string, role: string, status: string, extra: Record<string, unknown> = {}) => ({ id, run_id: 'run1', role, label, provider: 'claude', model: null, session_id: null, task_id: null, lens: 'correctness', worktree_path: null, status, activity: `${label} is busy`, budget_secs: 600, active_secs: 75, lock_wait_secs: 0, tokens_in: 0, tokens_out: 0, tokens_cached: 0, last_heartbeat_at: TS, started_at: TS, finished_at: null, ...extra });
  m.send({ kind: 'agent', payload: agent('a1', 'Correctness reviewer', 'lens_reviewer', 'running') });
  m.send({ kind: 'agent', payload: agent('a2', 'Skeptic', 'skeptic', 'waiting_lock', { lock_wait_secs: 40 }) });
  m.send({ kind: 'agent', payload: agent('a3', 'Fixer 1', 'fixer', 'stalled') });
  m.send({ kind: 'finding', payload: { id: 'f1', run_id: 'run1', round: 1, lens: 'correctness', severity: 'major', title: 'Changelog misses a breaking change', file_path: 'docs/CHANGELOG.md', line_start: 3, symbol: null, claim: 'The API rename is not listed', evidence: 'PR #12', fingerprint: 'x', duplicate_of: null, status: 'verified', verifier_note: 'Confirmed by diff', assigned_task_id: null, reviewer_session_id: null, fixer_session_id: null, created_at: TS, updated_at: TS } });
  await expect(monitor.getByTestId('flow-tab-review')).toContainText('1 new');
  await monitor.getByTestId('flow-tab-review').click();
  await expect(monitor.getByTestId('flow-agent-status-a2')).toHaveText('Waiting for lock');
  await expect(monitor.getByTestId('flow-review-agents')).toContainText('40s lock wait');
  await expect(monitor.getByTestId('flow-agent-status-a3')).toHaveText('Stalled');
  await monitor.getByTestId('flow-finding-f1').locator('summary').click();
  await expect(monitor.getByTestId('flow-finding-f1')).toContainText('Confirmed by diff');
  await expect(monitor.getByTestId('flow-tab-review')).not.toContainText('new');
  await monitor.getByTestId('flow-findings-status').selectOption('refuted');
  await expect(monitor.getByTestId('flow-finding-f1')).toHaveCount(0);
  await monitor.getByTestId('flow-findings-status').selectOption('');
  await shoot(page, 'thread-flows-review');

  // The run finishes: Summary is flagged ready; before/after verdicts + token efficiency.
  m.send({ kind: 'metrics', payload: { tokens_saved_estimate: 1500, heavy_lock_holder: 'agent-impl-1', heavy_lock_queue_depth: 2 } });
  m.send({ kind: 'summary', payload: { summary_markdown: '## Done\n\nRelease notes drafted.', comparison: [
    { metric: 'p99 latency', baseline: 120, after: 80, delta: '-33%', improved: true, unit: 'ms' },
    { metric: 'Bundle', baseline: 420, after: 420, delta: '0%', improved: false, unit: 'KB' },
    { metric: 'Cold start', baseline: 1.1, after: 1.4, delta: '+27%', improved: false, unit: 's' },
  ] } });
  m.send({ kind: 'run', payload: { status: 'completed' } });
  await expect(monitor.getByTestId('flow-monitor-status')).toHaveText('Completed');
  await expect(monitor.getByTestId('flow-tab-summary')).toContainText('ready');
  await monitor.getByTestId('flow-tab-summary').click();
  await expect(monitor.getByTestId('flow-comparison-trend')).toHaveText('1 improved · 1 unchanged · 1 regressed');
  await expect(monitor.getByTestId('flow-trend-Bundle')).toHaveText('Unchanged');
  await expect(monitor.getByTestId('flow-trend-Cold start')).toHaveText('Regressed');
  await expect(monitor.getByTestId('flow-token-efficiency')).toContainText('% saved by the shared digest');
  await expect(monitor.getByTestId('flow-heavy-lock')).toContainText('Held by agent-impl-1 · 2 waiting');
  await expect(monitor).toContainText('Release notes drafted.');
  await shoot(page, 'thread-flows-summary');
  expect(m.snapshotGets, 'all of it arrived over the socket').toBe(getsBefore);

  // Tablet and phone widths: the banner and monitor wrap instead of clipping.
  for (const width of [820, 390]) {
    await page.setViewportSize({ width, height: 900 });
    await expectNoHorizontalOverflow(page);
    if (await page.getByTestId('thread-flow-banner').isVisible()) await expectNoInnerOverflow(page, 'thread-flow-banner');
    await shoot(page, `thread-flows-${width}`);
  }
  expect(errors, 'no page errors or Svelte warnings').toEqual([]);
});

// REAL daemon end-to-end (no route mocks, a real /ws/events): ottod + SQLite +
// REST. Run with a daemon built from this tree (OTTO_E2E_BIN=<repo>/target/debug/ottod).
test('real daemon: 10 built-in presets, a custom preset + shortcut and a built-in override persist across reloads, reset and delete', async ({ page }) => {
  test.setTimeout(180_000);
  const { ctx, base } = await apiCtx();
  // A git repo, like a real project (a plain folder fails the stage's repo detection).
  const root = tempDir('otto-e2e-flows-');
  execFileSync('git', ['init', '-q', root]);
  const wsResp = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Flows real daemon', root_path: root } });
  expect(wsResp.ok()).toBe(true);
  const workspaceId = (await wsResp.json()).id as string;
  const presetsUrl = (ws?: string) => `${base}/api/v1/thread-flows/presets${ws ? `?workspace_id=${ws}` : ''}`;
  const listed = async (ws?: string): Promise<any[]> => {
    const r = await ctx.get(presetsUrl(ws));
    expect(r.status(), `GET /thread-flows/presets → ${r.status()} (a daemon without otto-flows? set OTTO_E2E_BIN)`).toBe(200);
    return (await r.json()).presets;
  };
  const factory = await listed(workspaceId);
  expect(factory.filter((p) => p.builtin).map((p) => p.id).sort()).toEqual(BUILTINS.map(([id]) => id).sort());
  expect((await ctx.get(`${base}/api/v1/thread-flows/heavy-lock/status`)).status()).toBe(200);
  // A built-in with a step that may be skipped, and its factory values.
  const target = factory.find((p) => p.builtin && p.config.steps.some((s: any) => s.skippable && s.enabled))!;
  const step = target.config.steps.find((s: any) => s.skippable && s.enabled).key as string;
  const parallel = target.config.max_parallel_agents as number;
  const edited = parallel >= 12 ? parallel - 1 : parallel + 1;

  const errors: string[] = [];
  const bad: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (msg) => {
    if (msg.type() === 'error' || /svelte|ownership_invalid|state_unsafe|derived_inert|effect_update_depth/i.test(msg.text())) errors.push(`${msg.type()}: ${msg.text()}`);
  });
  page.on('response', (r) => { if (r.status() >= 400) bad.push(`${r.request().method()} ${r.url()} → ${r.status()}`); });
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    if (!sessionStorage.getItem('flows-real-init')) {
      sessionStorage.setItem('flows-real-init', '1');
      localStorage.setItem('otto_threads_v1', JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false }));
    }
  }, workspaceId);

  const bar = page.getByTestId('flow-preset-bar');
  const modal = page.getByTestId('flow-preset-modal');
  const openModal = async () => {
    await expect(bar).toBeVisible({ timeout: 45_000 });
    await bar.getByTestId('flow-presets-all').click();
    await expect(modal).toBeVisible();
  };
  const closeModal = async () => {
    await page.keyboard.press('Escape');
    await expect(modal).toBeHidden();
  };
  const advanced = async () => {
    const adv = page.getByTestId('flow-edit-advanced');
    if (!(await adv.evaluate((d) => (d as HTMLDetailsElement).open))) await adv.locator('summary').click();
  };
  const confirm = async (title: string, button: string) => {
    await page.getByRole('dialog').filter({ hasText: title }).getByRole('button', { name: button, exact: true }).click();
  };
  const reload = async () => {
    await page.reload();
    await expect(page.getByTestId('new-thread-stage')).toBeVisible({ timeout: 45_000 });
  };

  // The daemon's presets reach the strip and the modal; IDE is GA.
  const firstLoad = page.waitForResponse((r) => r.url().includes('/api/v1/thread-flows/presets') && r.request().method() === 'GET');
  await page.goto('/#/threads');
  expect((await firstLoad).status()).toBe(200);
  await expect(page.getByTestId('new-thread-stage')).toBeVisible({ timeout: 45_000 });
  await expect(page.getByText('IDE (Beta)')).toHaveCount(0);
  await bar.getByTestId('flow-picker').click();
  await expect(page.getByRole('menuitem', { name: /Feature Implementation/ })).toContainText(factory.find((p) => p.id === 'feature-implementation')!.shortcut);
  await page.keyboard.press('Escape');
  await openModal();
  for (const p of factory) {
    const row = modal.getByTestId(`flow-preset-row-${p.id}`);
    await expect(row).toContainText(p.name);
    if (p.shortcut?.startsWith('/')) await expect(row).toContainText(p.shortcut);
  }

  // 1. A custom preset with its own shortcut, saved to SQLite.
  await modal.getByTestId('flow-preset-new').click();
  await page.getByTestId('flow-edit-name').fill('Real ship');
  await page.getByTestId('flow-edit-shortcut').fill('realship');
  const created = page.waitForResponse((r) => r.url().includes('/api/v1/thread-flows/presets') && r.request().method() === 'POST');
  await page.getByTestId('flow-preset-save').click();
  const createdResp = await created;
  expect(createdResp.status()).toBe(201);
  const customId = (await createdResp.json()).id as string;
  await expect(modal.getByTestId(`flow-preset-row-${customId}`)).toContainText('/realship');
  await expect(page.getByTestId('flow-preset-use')).toBeVisible();
  await closeModal();
  await reload();
  // It survived the reload: its shortcut picks it on the stage, and it is listed.
  await page.getByTestId('new-thread-input').fill('/realship ship it');
  await expect(page.getByTestId('flow-quick-config')).toContainText('Real ship');
  await expect(page.getByTestId('flow-quick-config')).toContainText('via /realship');
  await page.getByTestId('new-thread-input').fill('');
  await openModal();
  await expect(modal.getByTestId(`flow-preset-row-${customId}`)).toContainText('/realship');

  // 2. Override a built-in (parallel agents + a skipped step) in this workspace.
  await modal.getByTestId(`flow-preset-row-${target.id}`).click();
  await advanced();
  await page.getByTestId('flow-edit-parallel').fill(String(edited));
  await page.getByTestId('flow-edit-parallel').blur();
  await page.getByTestId(`flow-step-${step}`).uncheck();
  const put = page.waitForResponse((r) => r.url().includes(`/thread-flows/presets/${target.id}`) && r.request().method() === 'PUT');
  await page.getByTestId('flow-preset-save').click();
  expect((await put).status()).toBe(200);
  await expect(page.getByTestId('flow-preset-use')).toBeVisible();
  await closeModal();
  await reload();
  await openModal();
  await modal.getByTestId(`flow-preset-row-${target.id}`).click();
  await advanced();
  await expect(page.getByTestId('flow-edit-parallel')).toHaveValue(String(edited));
  await expect(page.getByTestId(`flow-step-${step}`)).not.toBeChecked();
  // Scoped to this workspace: the global (and every other workspace's) copy is untouched.
  const global = (await listed()).find((p) => p.id === target.id)!;
  expect(global.config.max_parallel_agents).toBe(parallel);
  expect((await listed(workspaceId)).find((p) => p.id === target.id)!.config.max_parallel_agents).toBe(edited);

  // 3. Reset to default (shared confirmer): the factory values return, and stay after a reload.
  const reset = page.waitForResponse((r) => r.url().includes(`/thread-flows/presets/${target.id}`) && r.request().method() === 'DELETE');
  await page.getByTestId('flow-preset-remove').click();
  await confirm('Reset built-in preset?', 'Reset');
  expect((await reset).status()).toBe(200);
  await advanced();
  await expect(page.getByTestId('flow-edit-parallel')).toHaveValue(String(parallel));
  await expect(page.getByTestId(`flow-step-${step}`)).toBeChecked();
  await closeModal();
  await reload();
  await openModal();
  await modal.getByTestId(`flow-preset-row-${target.id}`).click();
  await advanced();
  await expect(page.getByTestId('flow-edit-parallel')).toHaveValue(String(parallel));
  await expect(page.getByTestId(`flow-step-${step}`)).toBeChecked();

  // 4. Delete the custom preset (shared confirmer): gone, and still gone after a reload.
  await modal.getByTestId(`flow-preset-row-${customId}`).click();
  const del = page.waitForResponse((r) => r.url().includes(`/thread-flows/presets/${customId}`) && r.request().method() === 'DELETE');
  await page.getByTestId('flow-preset-remove').click();
  await confirm('Delete preset?', 'Delete');
  expect((await del).status()).toBe(200);
  await expect(modal.getByTestId(`flow-preset-row-${customId}`)).toHaveCount(0);
  await closeModal();
  await reload();
  await openModal();
  await expect(modal.getByTestId(`flow-preset-row-feature-implementation`)).toBeVisible();
  await expect(modal.getByTestId(`flow-preset-row-${customId}`)).toHaveCount(0);
  expect((await listed(workspaceId)).some((p) => p.id === customId)).toBe(false);
  await closeModal();

  await ctx.dispose();
  expect(bad, 'no 4xx/5xx responses').toEqual([]);
  expect(errors, 'no console errors or Svelte warnings').toEqual([]);
});
