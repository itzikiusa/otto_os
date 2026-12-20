import { test, expect, type Page, type Route } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { copyFileSync } from 'node:fs';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { isDesktopProject } from './perf';
import { shoot } from './threadsReviewNotesFixture';
import { expectNoHorizontalOverflow } from './helpers';
import type { RuntimeEvent, TurnItem } from '../src/lib/api/types';

// Thread Flows (v0.7.7) + IDE GA. The last test runs against the REAL daemon
// (no mocks). The others mock the flow API at the route boundary and
// /ws/events with a mock socket, so nothing launches: the 12
// presets & shortcuts on the new-thread stage, creating and editing a custom
// preset + shortcut, launching a flow by typing its shortcut, and live task /
// question / finding updates arriving over the socket with no refetch, a
// checklist run (a stuck check, decisions, evidence) and the pull request.

const TS = '2026-12-04T08:00:00Z';
const BUILTINS: [string, string, string, string][] = [
  ['feature-implementation', 'Feature Implementation', '/feat', 'sparkle'],
  ['performance-optimization', 'Performance Optimization', '/perf', 'zap'],
  ['pr-review-readonly', 'PR Review (read-only)', '/review', 'pr'],
  ['test-coverage', 'Test Coverage', '/tests', 'check'],
  ['bug-hunt-fix', 'Bug Hunt & Fix', '/bugfix', 'bug'],
  ['refactor-migration', 'Refactor / Migration', '/refactor', 'split'],
  ['port-language', 'Port to Another Language', '/port', 'swap'],
  ['security-audit', 'Security Review', '/security', 'shield'],
  ['review-fix-loop', 'Review + Fix Loop', '/fixloop', 'repeat'],
  ['architecture-docs', 'Architecture Docs', '/docs', 'book'],
  ['release-readiness', 'Release Readiness', '/release', 'rocket'],
  ['moonshot', 'Moonshot', '/moonshot', 'target'],
];
const role = { provider: null, model: null, effort: null };
// The built-in pipeline: Understand → Blueprint → Build → Verify → Review → Summary.
const STEPS: [string, string, string][] = [
  ['plan', 'Plan & Architecture', 'plan'],
  ['task_list', 'Blueprint', 'task_list'],
  ['implement', 'Build', 'implement'],
  ['verify', 'Verify', 'verify_gate'],
  ['review', 'Review', 'fix_loop'],
  ['final_summary', 'Summary', 'final_summary'],
];
function config() {
  return {
    steps: STEPS.map(([key, title, kind]) => ({ key, title, kind, enabled: true, skippable: kind !== 'final_summary', delegate_to_ai: false, multi_model: kind === 'plan', budget_secs: 0, description: title })),
    roles: Object.fromEntries(['planner', 'plan_reviewer', 'implementer', 'task_reviewer', 'lens_reviewer', 'skeptic', 'verifier', 'fixer', 'summarizer'].map((r) => [r, role])),
    extra_planners: [], review_lenses: ['correctness', 'security'], max_parallel_agents: 3, max_worktrees: 3, session_mode: 'new',
    review_fix_iterations: 2, delegate_questions_to_ai: false, require_build_gate_before_review: true, delta_only_rereviews: true,
    shared_context_digest: true, enforce_skill_evals: true, use_heavy_lock: true, default_step_budget_secs: 600, max_total_tokens: null,
    min_free_disk_gb: 20, max_ram_percent: 92, read_only: false, capture_before_after: false, skills: [], instructions: '',
    verify_fix_rounds: 3, pause_after_planning: false, explore_on_miss: false, keep_only_measured_wins: false, min_gain_pct: 5, explore_rounds: 4,
    checks: [],
  };
}

const RAW_REPLY = JSON.stringify({ tasks: [{ title: 'Verify the rollout', description: 'Check readiness' }] });
const REFS = 'Steps #1 and #2. See PR #265, issue #42, and owner/repo#99.';

function itemBase(id: string, ordinal: number) {
  return { id, turn_id: null, ordinal, status: 'completed' as const, title: null, started_at: TS, updated_at: TS, completed_at: TS };
}

interface Mock {
  presets: Record<string, unknown>[];
  creates: Record<string, any>[];
  updates: Record<string, any>[];
  starts: Record<string, any>[];
  answers: Record<string, any>[];
  snapshotGets: number;
  /** Fields laid over the mocked run (a finished run, its report). */
  runPatch: Record<string, unknown>;
  /** The run's checklist (empty: an older run, or one still planning). */
  checks: Record<string, unknown>[];
  /** The run's tasks, when not the one default task. */
  tasks?: Record<string, unknown>[];
  send(ev: Record<string, unknown>): void;
  workspaceId: string;
}

async function setup(page: Page, fixture?: 'inbox' | 'replies', title = 'Ship the release notes'): Promise<Mock> {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const sockets: { send(d: string): void }[] = [];
  const m: Mock = {
    presets: BUILTINS.map(([id, name, shortcut, icon]) => ({ id, workspace_id: null, name, description: `${name} flow`, category: 'feature', icon, shortcut, builtin: true, config: config(), created_at: TS, updated_at: TS })),
    creates: [], updates: [], starts: [], answers: [], snapshotGets: 0, runPatch: {}, checks: [], workspaceId,
    send: (ev) => sockets.forEach((s) => s.send(JSON.stringify({ type: 'thread_flow_updated', workspace_id: workspaceId, run_id: 'run1', root_session_id: 'flow-root', ...ev }))),
  };
  await page.routeWebSocket('**/ws/events*', (socket) => { sockets.push(socket); });
  let started = Boolean(fixture);
  const session = { id: 'flow-root', workspace_id: workspaceId, provider: fixture === 'replies' ? 'codex' : 'claude', title, cwd: '/tmp/flows', status: 'idle', access_mode: 'approval-required', created_by: 'root', created_at: TS, last_active_at: TS, last_sequence: 1, parent_id: null, meta: fixture ? { flow_root: true, flow_preset: 'Ship it', run_id: 'run1' } : {}, model: null };
  const snapshot = () => ({
    run: { id: 'run1', workspace_id: workspaceId, root_session_id: 'flow-root', preset_id: 'custom-1', preset_name: 'Ship it', title: 'Ship the release notes', prompt: 'build the release notes', cwd: '/tmp/flows', status: fixture === 'inbox' ? 'paused' : 'running', current_step_id: 's3', current_iteration: 0, config: config(), external_links: [], skills: [], instructions: '', metrics: { tokens_in: 1200, tokens_out: 300, tokens_cached: 800, tokens_saved_estimate: 500, lock_wait_secs: 12, heavy_lock_holder: null, heavy_lock_queue_depth: 0, resources: { free_disk_gb: 140, cpu_load_pct: 40, ram_used_pct: 60, warning: null, sampled_at: TS } }, summary_markdown: null, comparison: null, error_message: null, created_by: 'root', created_at: TS, updated_at: TS, finished_at: null, goal: null, pull_requests: [], ...m.runPatch },
    // Understand and Blueprint done, Build running, the rest still to come.
    steps: STEPS.map(([key, title], i) => ({ id: `s${i + 1}`, run_id: 'run1', step_key: key, title, step_order: i + 1, status: i < 2 ? 'completed' : i === 2 ? 'running' : 'pending', delegated_to_ai: false, iteration: 0, budget_secs: 0, active_secs: i <= 2 ? 30 : 0, lock_wait_secs: 0, output_summary: null, started_at: i <= 2 ? TS : null, finished_at: i < 2 ? TS : null })),
    tasks: m.tasks ?? [{ id: 't1', run_id: 'run1', seq: 1, title: 'Draft the changelog', description: 'From merged PRs', owned_files: ['docs/CHANGELOG.md'], status: 'pending', assigned_provider: 'claude', assigned_model: 'opus', assigned_session_id: null, worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 0, created_at: TS, updated_at: TS }],
    questions: [], findings: [], agents: [], checks: m.checks,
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
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/thread-flows(\?.*)?$/, (r) => {
    const sessionId = new URL(r.request().url()).searchParams.get('session_id');
    const runs = [snapshot().run];
    if (fixture === 'inbox') runs.push({ ...runs[0], id: 'attached-run', root_session_id: 'attached-flow', status: 'waiting_input' });
    return json(r, { runs: started ? runs.filter((run) => !sessionId || run.root_session_id === sessionId) : [] });
  });
  await page.route(/\/api\/v1\/thread-flows\/run1$/, (r) => { m.snapshotGets++; return json(r, snapshot()); });
  await page.route(/\/api\/v1\/thread-flows\/run1\/questions\/([^/]+)\/answer$/, (r) => {
    const body = r.request().postDataJSON();
    m.answers.push(body);
    const id = /questions\/([^/]+)\/answer/.exec(r.request().url())![1];
    return json(r, { id, run_id: 'run1', task_id: null, step_key: 'implement', question: 'Include internal PRs?', context: '', options: ['Yes', 'No'], status: 'answered_user', answer: body.answer, answered_by: 'You', blocking: true, created_at: TS, answered_at: TS });
  });
  const plain = { ...session, id: 'plain-root', title: 'Ordinary thread', provider: 'codex', meta: {} };
  const worker = {
    ...session, id: 'flow-worker', title: 'Running Flow worker', status: 'working',
    meta: { source: 'thread_flow', flow_root: false, root_session_id: session.id, run_id: 'run1' },
  };
  const waiting = { ...worker, id: 'waiting-worker', title: 'Waiting Flow worker', status: 'awaiting_permission' };
  const archived = { ...worker, id: 'archived-worker', title: 'Closed Flow worker', status: 'closed' };
  const history = { ...plain, id: 'closed-plain', title: 'Closed ordinary thread', status: 'closed' };
  const pinned = { ...plain, id: 'pinned-plain', title: 'Pinned ordinary thread', meta: { thread_pinned: true } };
  const attached = { ...plain, id: 'attached-flow', title: 'Existing thread with an attached flow' };
  const rows = fixture === 'inbox' ? [session, plain, worker, waiting, archived, history, pinned, attached] :
    fixture === 'replies' ? [session, plain] : [session];
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, (r) => json(r, started ? rows : []));
  await page.route('**/api/v1/runtime-sessions', (r) => json(r, started ? rows : []));
  for (const row of rows) {
    const items: TurnItem[] = [];
    if (fixture === 'inbox' && row.id === session.id) {
      items.push({ ...itemBase('flow-started', 1), type: 'system_notice', message: 'Thread Flow started' });
    }
    if (fixture === 'replies') {
      items.push({ ...itemBase('json-reply', 1), type: 'assistant_message', message_id: 'json-reply', text: RAW_REPLY, streaming: false });
      items.push({ ...itemBase('references', 2), type: 'assistant_message', message_id: 'references', text: REFS, streaming: false });
    }
    await page.route(`**/api/v1/runtime-sessions/${row.id}`, (r) => json(r, row));
    await page.route(`**/api/v1/runtime-sessions/${row.id}/events**`, (r) => json(r, {
      kind: 'snapshot', snapshot_sequence: row.last_sequence, snapshot: {
        provider_session: { status: 'ready', cwd: row.cwd, model: null, updated_at: TS, last_error: null },
        provider_thread: null, turns: [], turn_items: items, runtime_requests: [], plans: [],
      },
    }));
    await page.route(`**/api/v1/runtime-sessions/${row.id}/draft`, (r) => json(r, { revision: 0, draft: null }));
  }
  if (fixture === 'replies') {
    const repo = {
      id: 'flow-repo', workspace_id: workspaceId, path: session.cwd, name: 'flow-fixture',
      remote_url: 'https://github.com/otto-fixture/flow-fixture.git', provider: 'github',
      git_account_id: null, created_at: TS,
    };
    await page.route(`**/api/v1/workspaces/${workspaceId}/repos/detect`, (r) => json(r, repo));
  }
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

  // All 12 presets & shortcuts.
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
  await page.getByTestId('flow-step-review').uncheck();
  await page.getByTestId('flow-preset-save').click();
  await expect.poll(() => m.updates.length).toBe(1);
  expect(m.updates[0].config.max_parallel_agents).toBe(5);
  expect(m.updates[0].config.steps.find((s: { key: string }) => s.key === 'review').enabled).toBe(false);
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

  // The overview owns the workspace. Open the inspector deliberately.
  const banner = page.getByTestId('thread-flow-banner');
  await expect(banner).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('thread-flow-counts')).toContainText('0/1 tasks done');
  const monitor = page.getByTestId('thread-flow-monitor');
  await expect(page.getByTestId('factory-overview')).toBeVisible();
  await expect(monitor).toBeHidden();
  await page.getByTestId('factory-tasks').click();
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

  await page.getByTestId('thread-flow-open-monitor').click();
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
test('a working Flow family rises above Pinned, then a Flow question stays visible in Needs you', async ({ page }) => {
  const m = await setup(page, 'inbox');
  await page.goto('/#/threads/plain-root');
  const working = page.getByTestId('threads-working-list');
  const pinned = page.getByTestId('threads-pinned-list');
  const active = page.getByTestId('threads-active-list');
  const root = page.getByTestId('thread-row-flow-root');
  await expect(working.getByTestId('thread-row-flow-root')).toBeVisible();
  await expect(pinned.getByTestId('thread-pinned-pinned-plain')).toBeVisible();
  await expect(active.getByTestId('thread-row-plain-root')).toBeVisible();
  // This existing thread has no flow metadata. The workspace run list has to seed it.
  await expect(active.getByTestId('thread-status-attached-flow')).toHaveText('Question');
  expect((await working.boundingBox())!.y).toBeLessThan((await pinned.boundingBox())!.y);
  expect((await pinned.boundingBox())!.y).toBeLessThan((await active.boundingBox())!.y);
  await page.getByTestId('thread-family-fold-flow-root').click();
  await expect(working.getByTestId('thread-status-flow-worker')).toHaveText('Working');
  await expect(working.getByTestId('thread-status-waiting-worker')).toHaveText('Needs you');

  await root.click();
  const thread = page.getByTestId('runtime-thread-flow-root');
  // The lifecycle notice must leave the operator on the run overview.
  await expect(thread.getByTestId('factory-overview')).toBeVisible();
  await thread.getByTestId('factory-history').click();
  await expect(thread.getByTestId('flow-story')).toBeVisible();
  await expect(page.getByTestId('thread-flow-banner').getByTestId('thread-flow-status')).toHaveText('Paused');
  const ts = '2026-12-04T08:01:00Z';
  for (const id of ['flow-worker', 'waiting-worker']) {
    const event: RuntimeEvent = {
      type: 'provider_session.updated', session_id: id, sequence: 2, ts,
      provider_session: { status: 'ready', cwd: '/tmp/flows', model: null, updated_at: ts, last_error: null },
    };
    m.send({ type: 'agent_runtime_event', event });
  }
  m.send({ kind: 'run', payload: { status: 'waiting_input', updated_at: ts } });
  await expect(active.getByTestId('thread-status-flow-root')).toHaveText('Question');
  await expect(working.getByTestId('thread-row-flow-root')).toHaveCount(0);

  const needs = page.getByTestId('threads-needs-filter');
  await needs.click();
  await expect(needs).toHaveAttribute('aria-pressed', 'true');
  await expect(root).toBeVisible();
  await expect(page.getByTestId('thread-row-plain-root')).toHaveCount(0);
  await needs.click();

  const history = page.getByTestId('threads-history-list');
  await page.getByTestId('threads-history-toggle').click();
  await expect(history.getByTestId('thread-history-closed-plain')).toBeVisible();
  await expect(history.getByTestId('thread-history-archived-worker')).toHaveCount(0);
});

test('Flow replies show Markdown with raw JSON and copy, and only qualified references link', async ({ page, context, browserName }) => {
  if (browserName === 'webkit') {
    // WebKit does not expose clipboard permission grants to Playwright.
    // Capture the exact payload in this page, including context-menu copies.
    await page.addInitScript(() => {
      let text = '';
      Object.defineProperty(navigator, 'clipboard', { value: {
        writeText: async (input: string) => { text = input; },
        readText: async () => text,
      } });
    });
  } else {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  }
  await setup(page, 'replies');
  await page.goto('/#/threads/flow-root');
  const flow = page.getByTestId('runtime-thread-flow-root');
  const reply = flow.locator('[data-rt-msg="json-reply"]');
  await expect(page.getByTestId('factory-overview')).toBeVisible();
  await expect(reply).toBeHidden();
  await page.getByTestId('factory-chat').click();
  await expect(reply.getByRole('heading', { name: 'Tasks' })).toBeVisible();
  await expect(reply.locator('li')).toHaveText('Verify the rollout — Check readiness');
  await reply.getByText('Raw JSON', { exact: true }).click();
  await expect(reply.locator('details pre')).toHaveText(RAW_REPLY);
  await reply.getByTestId('runtime-copy-reply').click();
  const clipboard = () => page.evaluate(() => navigator.clipboard.readText());
  await expect.poll(clipboard).toBe(RAW_REPLY);

  const references = flow.locator('[data-rt-msg="references"]');
  await expect(references).toContainText('Steps #1 and #2.');
  await expect(references.getByRole('link')).toHaveCount(3);
  await expect(references.getByRole('link', { name: 'owner/repo#99' })).toHaveAttribute('href', 'https://github.com/owner/repo/issues/99');
  for (const [label, path] of [['#265', 'pull/265'], ['#42', 'issues/42']]) {
    const chip = references.getByRole('link', { name: label, exact: true });
    // The chip's destination is resolved against the thread's repo at click time.
    await chip.click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Copy link', exact: true }).click();
    await expect.poll(clipboard).toBe(`https://github.com/otto-fixture/flow-fixture/${path}`);
  }

  await page.getByTestId('thread-flow-back').click();
  await expect(page.getByTestId('factory-run')).toBeFocused();
  await expect(page.getByTestId('factory-overview')).toBeInViewport();
  await expect(reply).toBeHidden();
  await page.getByTestId('thread-row-plain-root').click();
  const plain = page.getByTestId('runtime-thread-plain-root').locator('[data-rt-msg="json-reply"]');
  await expect(plain).toContainText(RAW_REPLY);
  await expect(plain.getByText('Raw JSON', { exact: true })).toHaveCount(0);
  await expect(plain.getByRole('heading', { name: 'Tasks' })).toHaveCount(0);
});

test('Summary: Create pull request previews the PR, refuses a file you had edited, then links the PR', async ({ page }) => {
  const m = await setup(page, 'replies');
  m.runPatch = { status: 'completed', current_step_id: null, finished_at: TS, goal: 'Release notes for 0.8', summary_markdown: '## Goal\nRelease notes for 0.8.\n\n## What changed\nThe changelog lists every merged PR.' };
  const preview = {
    repo_id: 'flow-repo', repository: 'flow-fixture', target_branch: 'main', branch: 'flow/ship-the-release-notes-a1b2c3',
    commit_message: 'Ship the release notes', title: 'Ship the release notes', description: 'Release notes for 0.8\n\n## What changed\nThe changelog lists every merged PR.',
    draft: false, files: ['docs/CHANGELOG.md', 'docs/release/0.8.md'], commits_ahead: ['3f2a9c1 Bump version to 0.8'], blocked_files: [] as string[],
    head: '3f2a9c1e0b7d4a5c6f8e9d0a1b2c3d4e5f6a7b8c', target_missing: false,
  };
  const posts: Record<string, any>[] = [];
  await page.route(/\/api\/v1\/thread-flows\/run1\/pull-request$/, (r) => {
    const body = r.request().postDataJSON();
    posts.push(body);
    if (body.dry_run) {
      // First a file you had edited, then an unregistered repository, then the real preview.
      const n = posts.filter((p) => p.dry_run).length;
      const body = n === 1 ? { ...preview, blocked_files: ['docs/CHANGELOG.md'] } : n === 2 ? { ...preview, repo_id: null, repository: null } : preview;
      return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
    }
    return r.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify({ repo_id: 'flow-repo', number: 42, url: 'https://github.com/otto-fixture/flow-fixture/pull/42', branch: preview.branch, title: body.title, created_at: TS }) });
  });
  await page.goto('/#/threads/flow-root');
  await expect(page.getByTestId('thread-flow-banner')).toBeVisible({ timeout: 45_000 });
  await page.getByTestId('thread-flow-banner').getByRole('button', { name: 'Monitor' }).click();
  const monitor = page.getByTestId('thread-flow-monitor');
  await expect(monitor.getByTestId('flow-monitor-status')).toHaveText('Completed');
  await monitor.getByTestId('flow-tab-summary').click();
  const action = monitor.getByTestId('flow-create-pr');
  await expect(action).toBeVisible();
  await shoot(page, 'flow-summary-pr-action');

  // A file you had edited before the run refuses the PR, with the file named.
  await action.click();
  const sheet = page.getByTestId('flow-pr-sheet');
  await expect(sheet.getByTestId('flow-pr-blocked')).toContainText('docs/CHANGELOG.md');
  await expect(page.getByTestId('flow-pr-create')).toHaveCount(0);
  await shoot(page, 'flow-pr-blocked');
  await page.getByText('Close', { exact: true }).click();
  await expect(sheet).toBeHidden();

  // A repository Otto does not know: a plain line and the changed files.
  await action.click();
  await expect(sheet.getByTestId('flow-pr-unregistered')).toContainText('not registered in Otto');
  await expect(sheet.getByTestId('flow-pr-files')).toContainText('docs/CHANGELOG.md');
  await expect(page.getByTestId('flow-pr-create')).toHaveCount(0);
  await shoot(page, 'flow-pr-unregistered');
  await page.keyboard.press('Escape');
  await expect(sheet).toBeHidden();

  // The preview: destination, files, the commit that rides along; then create.
  await action.click();
  await expect(sheet.getByTestId('flow-pr-destination')).toContainText('flow/ship-the-release-notes-a1b2c3');
  await expect(sheet.getByTestId('flow-pr-destination')).toContainText('flow-fixture');
  await expect(sheet.getByTestId('flow-pr-files')).toContainText('docs/release/0.8.md');
  await expect(sheet.getByTestId('flow-pr-ahead')).toContainText('Bump version to 0.8');
  await shoot(page, 'flow-pr-preview');
  await page.getByLabel('Title').fill('Release notes for 0.8');
  await page.getByTestId('flow-pr-create').click();
  await expect(sheet).toBeHidden();
  expect(posts.at(-1)).toMatchObject({ dry_run: false, title: 'Release notes for 0.8', draft: false, head: preview.head });
  const link = monitor.getByTestId('flow-pr-link');
  await expect(link).toContainText('#42 Release notes for 0.8');
  await expect(link).toContainText('flow/ship-the-release-notes-a1b2c3');
  await expect(action).toHaveCount(0);
  await shoot(page, 'flow-summary-pr-linked');
  await page.setViewportSize({ width: 390, height: 900 });
  await expectNoHorizontalOverflow(page);
});

test('Summary: a run over two repositories offers one pull request each; one failing leaves the other', async ({ page }) => {
  const m = await setup(page, 'replies');
  const repos = ['svc-ledger', 'svc-wallet'];
  m.runPatch = { status: 'completed', current_step_id: null, finished_at: TS, goal: 'Payouts settle across services', summary_markdown: '## Goal\nPayouts settle across services.', context_digest: { repos: repos.map((folder) => ({ folder, branch: 'main' })) } };
  m.tasks = repos.map((group, i) => ({
    id: `t${i + 1}`, run_id: 'run1', seq: i + 1, title: `${group}: settle payouts`, description: '', owned_files: [`${group}/src`], status: 'done',
    assigned_provider: 'claude', assigned_model: 'opus', assigned_session_id: null, worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 0, created_at: TS, updated_at: TS, group,
  }));
  const posts: Record<string, any>[] = [];
  let failOnce = true;
  await page.route(/\/api\/v1\/thread-flows\/run1\/pull-request$/, (r) => {
    const body = r.request().postDataJSON();
    posts.push(body);
    const repo = body.repo as string;
    if (body.dry_run) {
      return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({
        repo, repos, repo_id: `id-${repo}`, repository: repo, target_branch: 'main', branch: 'flow/payouts-settle-a1b2c3', commit_message: 'Payouts settle',
        title: 'Payouts settle', description: 'Payouts settle across services', draft: false, files: [`src/${repo}.rs`], commits_ahead: [], blocked_files: [], head: 'abc', target_missing: false,
      }) });
    }
    if (repo === 'svc-ledger' && failOnce) {
      failOnce = false;
      return r.fulfill({ status: 502, contentType: 'application/json', body: JSON.stringify({ error: 'the forge is down' }) });
    }
    return r.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify({ repo, repo_id: `id-${repo}`, number: repo === 'svc-ledger' ? 12 : 7, url: `https://forge.invalid/${repo}/pull/1`, branch: 'flow/payouts-settle-a1b2c3', title: body.title, created_at: TS }) });
  });
  await page.goto('/#/threads/flow-root');
  await expect(page.getByTestId('thread-flow-banner')).toBeVisible({ timeout: 45_000 });
  await page.getByTestId('thread-flow-banner').getByRole('button', { name: 'Monitor' }).click();
  const monitor = page.getByTestId('thread-flow-monitor');
  await monitor.getByTestId('flow-tab-summary').click();
  const rows = monitor.getByTestId('flow-pr-repo');
  await expect(rows).toHaveText([/^svc-ledger\s*Create pull request/, /^svc-wallet\s*Create pull request/]);
  await shoot(page, 'flow-summary-prs-by-repo');

  // The ledger's pull request fails to open; its row still offers it.
  await rows.nth(0).getByTestId('flow-create-pr').click();
  const sheet = page.getByTestId('flow-pr-sheet');
  await expect(sheet.getByTestId('flow-pr-files')).toContainText('src/svc-ledger.rs');
  await expect(page.getByText('Create pull request · svc-ledger')).toBeVisible();
  await shoot(page, 'flow-pr-preview-repo');
  await page.getByTestId('flow-pr-create').click();
  await expect(sheet).toBeVisible();
  await page.getByRole('button', { name: 'Cancel' }).click();
  await expect(sheet).toBeHidden();
  await expect(rows.nth(0).getByTestId('flow-create-pr')).toBeVisible();

  // The wallet's opens; then the ledger's retry does.
  await rows.nth(1).getByTestId('flow-create-pr').click();
  await expect(sheet.getByTestId('flow-pr-files')).toContainText('src/svc-wallet.rs');
  await page.getByTestId('flow-pr-create').click();
  await expect(sheet).toBeHidden();
  await expect(rows.nth(1)).toContainText('#7 Payouts settle');
  await expect(rows.nth(0).getByTestId('flow-create-pr')).toBeVisible();
  await rows.nth(0).getByTestId('flow-create-pr').click();
  await page.getByTestId('flow-pr-create').click();
  await expect(sheet).toBeHidden();
  await expect(rows.nth(0)).toContainText('#12 Payouts settle');
  expect(posts.filter((p) => !p.dry_run).map((p) => p.repo)).toEqual(['svc-ledger', 'svc-wallet', 'svc-ledger']);
  await shoot(page, 'flow-summary-prs-linked');
  await page.setViewportSize({ width: 390, height: 900 });
  await expectNoHorizontalOverflow(page);
  await shoot(page, 'flow-summary-prs-390');
});

test('Summary: a page open since before the repositories were found refetches and offers one pull request each', async ({ page }) => {
  const m = await setup(page, 'replies');
  const repos = ['svc-ledger', 'svc-wallet'];
  m.tasks = repos.map((group, i) => ({
    id: `t${i + 1}`, run_id: 'run1', seq: i + 1, title: `${group}: settle payouts`, description: '', owned_files: [`${group}/src`], status: 'done',
    assigned_provider: 'claude', assigned_model: 'opus', assigned_session_id: null, worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 0, created_at: TS, updated_at: TS, group,
  }));
  await page.goto('/#/threads/flow-root');
  await expect(page.getByTestId('thread-flow-banner')).toBeVisible({ timeout: 45_000 });
  await page.getByTestId('thread-flow-banner').getByRole('button', { name: 'Monitor' }).click();
  const monitor = page.getByTestId('thread-flow-monitor');
  await monitor.getByTestId('flow-tab-summary').click();
  await expect(monitor.getByTestId('flow-summary')).toBeVisible();
  const rows = monitor.getByTestId('flow-pr-repo');
  await expect(rows).toHaveCount(0);
  const gets = m.snapshotGets;

  // The digest lands: its run event leaves the digest out and asks for a refetch.
  m.runPatch = { context_digest: { repos: repos.map((folder) => ({ folder, branch: 'main' })) } };
  m.send({ kind: 'run', payload: { id: 'run1', status: 'running', updated_at: '2026-12-04T08:01:00Z', _clipped: true } });
  await expect(rows).toHaveText([/^svc-ledger\s*Pull request once the flow finishes/, /^svc-wallet\s*Pull request once the flow finishes/]);
  expect(m.snapshotGets).toBe(gets + 1);

  // The run finishes: a plain header, and each repository offers its own pull request.
  m.send({ kind: 'run', payload: { id: 'run1', status: 'completed', current_step_id: null, finished_at: TS, updated_at: '2026-12-04T08:02:00Z' } });
  await expect(rows).toHaveText([/^svc-ledger\s*Create pull request/, /^svc-wallet\s*Create pull request/]);
  await expect(monitor.getByTestId('flow-create-pr')).toHaveCount(2);
  expect(m.snapshotGets).toBe(gets + 1);
});

/** A check row as the daemon sends it. */
function check(id: string, seq: number, fields: Record<string, unknown>): Record<string, unknown> {
  return {
    id, run_id: 'run1', seq, title: id, detail: '', kind: 'command', priority: 'medium', command: null, how: '', expect: '', metric: null,
    source: 'plan', task_ids: ['t1'], status: 'pending', attempts: 0, rounds_allowed: 3, preexisting: false, evidence: [], triage: null, decision: null,
    created_at: TS, updated_at: TS, ...fields,
  };
}
const evidence = (fields: Record<string, unknown>) => ({ round: 1, kind: 'command', passed: false, summary: '', command: null, exit_code: null, output_tail: '', value: null, files: [], session_id: null, at: TS, ...fields });
// A 4×3 red PNG: the screenshot a ui check's verifier captured.
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAQAAAADCAIAAAA7ljmRAAAAEElEQVR4nGO4YGAARww4OQAdlg5BDW5a6gAAAABJRU5ErkJggg==', 'base64');

test('Checklist: a stuck check waits for a decision, evidence opens, checks change live, then the PR preview', async ({ page }) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const m = await setup(page, 'replies');
  m.runPatch = { status: 'waiting_input', current_step_id: 's4', goal: 'Release notes for 0.8 render on the release page' };
  m.checks = [
    check('c1', 1, {
      title: 'p95 of GET /notes at or under 40 ms', kind: 'metric', priority: 'high', command: 'npm run bench', status: 'needs_decision', attempts: 3,
      metric: { name: 'p95_ms', baseline: 90, target: 40, unit: 'ms', direction: 'lower', best: 61 },
      evidence: [evidence({ round: 3, kind: 'metric', summary: 'p95_ms=61', command: 'npm run bench', exit_code: 0, output_tail: 'OTTO_METRIC p95_ms=61', value: 61 })],
      triage: { why: 'The remaining time is one synchronous ledger read.', to_fix: 'Move the read behind the cache', effort: 'large', risk: 'medium' },
    }),
    check('c2', 2, {
      title: 'The release page shows the 0.8 notes', kind: 'ui', status: 'failed', attempts: 1, how: 'npm run e2e -- release-page',
      evidence: [evidence({ kind: 'image', summary: 'The 0.8 heading is missing', files: ['release-page.png', 'evidence.log'] })],
    }),
    check('c3', 3, { title: 'npm test passes', priority: 'high', command: 'npm test', status: 'passed', attempts: 1, evidence: [evidence({ passed: true, summary: 'exit 0', command: 'npm test', exit_code: 0, output_tail: '42 passing' })] }),
    check('c4', 4, { title: 'The notes read well', kind: 'human', priority: 'low', how: 'Read docs/release/0.8.md' }),
    check('c5', 5, { title: 'Bundle stays under 400 KB', kind: 'inspect', priority: 'low', status: 'not_relevant' }),
  ];
  const patches: Record<string, any>[] = [];
  const posts: Record<string, any>[] = [];
  const files: string[] = [];
  await page.route(/\/api\/v1\/thread-flows\/run1\/checks(\/[^/]+)?$/, (r) => {
    const body = r.request().postDataJSON();
    const id = /checks\/([^/]+)$/.exec(r.request().url())?.[1];
    if (!id) {
      posts.push(body);
      return r.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify(check('c6', 6, { ...body, source: 'user', task_ids: [] })) });
    }
    patches.push({ id, ...body });
    const row = m.checks.find((c) => c.id === id)!;
    const next = body.decision === 'fix' ? { status: 'failed', rounds_allowed: 6 } : body.decision === 'passed' ? { status: 'passed' } : {};
    return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ ...row, ...next, decision: { decision: body.decision, note: '', by: 'root', at: TS } }) });
  });
  await page.route(/\/api\/v1\/thread-flows\/run1\/checks\/[^/]+\/evidence\//, (r) => {
    files.push(new URL(r.request().url()).pathname);
    if (r.request().url().endsWith('/evidence.log')) {
      return r.fulfill({ status: 200, contentType: 'text/html', body: '<b>plain text in the log</b>' });
    }
    return r.fulfill({ status: 200, contentType: 'image/png', body: PNG });
  });

  await page.goto('/#/threads/flow-root');
  const banner = page.getByTestId('thread-flow-banner');
  await expect(banner).toBeVisible({ timeout: 45_000 });
  await expect(page.getByTestId('thread-flow-counts')).toHaveText(/1\/5 checks passed · \d+\/\d+ tasks done/);
  // One alert for the stuck check and the unanswered human check; it lands on the checklist.
  await expect(page.getByTestId('thread-flow-questions-alert')).toContainText('2');
  // A live run with checks opens on its Checklist.
  await banner.getByRole('button', { name: 'Monitor' }).click();
  const monitor = page.getByTestId('thread-flow-monitor');
  const list = monitor.getByTestId('flow-checklist');
  await expect(list).toContainText('Release notes for 0.8 render on the release page');
  await expect(monitor.getByTestId('flow-tab-checklist')).toContainText('2 need you');
  await expect(list.getByTestId('flow-checklist-counts')).toContainText('1 of 5 passed · 1 failing');

  // The stuck check: its measurement, why it is stuck and what fixing it costs.
  const stuck = list.getByTestId('flow-check-c1');
  await expect(stuck).toHaveAttribute('data-status', 'needs_decision');
  await expect(list.getByTestId('flow-check-line-c1')).toContainText('61ms after 3 rounds');
  await expect(stuck).toContainText('one synchronous ledger read');
  await expect(stuck).toContainText('effort large · risk medium');
  await expect(list.getByTestId('flow-check-c2')).toContainText('Round 1 of 3');
  await shoot(page, 'flow-checklist-needs-you');

  // Decide: Fix it grants another set of rounds; the human check is passed by you.
  await list.getByTestId('flow-check-fix-c1').click();
  await expect(stuck).toHaveAttribute('data-status', 'failed');
  await expect(stuck).toContainText('Round 3 of 6');
  await expect(list.getByTestId('flow-checklist-counts')).toContainText('1 of 5 passed · 2 failing');
  await list.getByTestId('flow-check-pass-c4').click();
  await expect(list.getByTestId('flow-check-c4')).toHaveAttribute('data-status', 'passed');
  expect(patches).toEqual([{ id: 'c1', decision: 'fix' }, { id: 'c4', decision: 'passed' }]);
  await expect(page.getByTestId('thread-flow-questions-alert')).toBeHidden();
  await expect(monitor.getByTestId('flow-tab-checklist')).toContainText('2/5');

  // Evidence: the screenshot the verifier captured, fetched with auth, opens large.
  await list.getByTestId('flow-check-c2').locator('.fcl-toggle').click();
  const thumb = list.getByTestId('flow-check-c2').getByRole('img', { name: 'release-page.png' });
  await expect.poll(() => thumb.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(4);
  expect(files).toEqual(['/api/v1/thread-flows/run1/checks/c2/evidence/1/release-page.png']);
  await shoot(page, 'flow-checklist-evidence');
  await thumb.click();
  await expect(page.getByTestId('image-lightbox')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('image-lightbox')).toBeHidden();
  await list.getByRole('button', { name: 'evidence.log' }).click();
  const preview = page.getByRole('dialog', { name: 'evidence.log' });
  await expect(preview.locator('pre')).toHaveText('<b>plain text in the log</b>');
  await expect(preview.locator('b')).toHaveCount(0);
  const downloaded = page.waitForEvent('download');
  await preview.getByRole('button', { name: 'Download' }).click();
  expect((await downloaded).suggestedFilename()).toBe('evidence.log');
  await preview.getByRole('button', { name: 'Close', exact: true }).last().click();
  await expect(preview).toBeHidden();

  // Add a check of your own.
  await list.getByTestId('flow-check-add').click();
  await page.getByTestId('flow-check-form-title').fill('The changelog links every PR');
  await page.getByTestId('flow-check-form-save').click();
  await expect(list.getByTestId('flow-check-c6')).toContainText('The changelog links every PR');
  expect(posts[0]).toMatchObject({ title: 'The changelog links every PR', kind: 'command', priority: 'medium' });

  // A verification round lands over the socket: the failing ui check passes.
  m.send({ kind: 'check', payload: { ...m.checks[1], status: 'passed', attempts: 2, evidence: [evidence({ round: 2, kind: 'image', passed: true, summary: '2 images', files: ['release-page.png'] })] } });
  await expect(list.getByTestId('flow-check-c2')).toHaveAttribute('data-status', 'passed');
  await expect(list.getByTestId('flow-checklist-counts')).toContainText('3 of 6 passed · 1 failing');

  // Long lists scroll inside the tab; a narrow inspector wraps instead of clipping.
  await page.setViewportSize({ width: 820, height: 900 });
  await expectNoHorizontalOverflow(page);
  await shoot(page, 'flow-checklist-820');
  await page.setViewportSize({ width: 1280, height: 800 });

  // The run finishes: Summary offers the pull request, previewed before anything is sent.
  await page.route(/\/api\/v1\/thread-flows\/run1\/pull-request$/, (r) => r.fulfill({
    status: 200, contentType: 'application/json',
    body: JSON.stringify({ repo_id: 'flow-repo', repository: 'flow-fixture', target_branch: 'main', branch: 'flow/ship-the-release-notes-a1b2c3', commit_message: 'Ship the release notes', title: 'Ship the release notes', description: 'Release notes for 0.8', draft: false, files: ['docs/CHANGELOG.md'], commits_ahead: [], blocked_files: [] }),
  }));
  m.send({ kind: 'summary', payload: { summary_markdown: '## Checklist\n5 of 6 passed.', comparison: null } });
  m.send({ kind: 'run', payload: { status: 'completed', current_step_id: null, finished_at: TS } });
  await expect(monitor.getByTestId('flow-monitor-status')).toHaveText('Completed');
  await expect(list.getByTestId('flow-check-add')).toHaveCount(0);
  await monitor.getByTestId('flow-tab-summary').click();
  await monitor.getByTestId('flow-create-pr').click();
  const sheet = page.getByTestId('flow-pr-sheet');
  await expect(sheet.getByTestId('flow-pr-destination')).toContainText('flow/ship-the-release-notes-a1b2c3');
  await expect(sheet.getByTestId('flow-pr-files')).toContainText('docs/CHANGELOG.md');
  await shoot(page, 'flow-checklist-pr-preview');
  await page.keyboard.press('Escape');
  await expect(sheet).toBeHidden();
  expect(errors, 'no page errors').toEqual([]);
});

test('Checklist: 64 checks by task group with the ladder mix and one filter; Tasks by group', async ({ page }) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const m = await setup(page, 'replies');
  m.runPatch = { status: 'running', current_step_id: 's4', goal: 'Payouts settle across four services' };
  const services = ['api', 'ledger', 'notifier', 'wallet'];
  m.tasks = services.flatMap((group, g) => [0, 1].map((k) => ({
    id: `t${g * 2 + k + 1}`, run_id: 'run1', seq: g * 2 + k + 1, title: `${group}: part ${k + 1}`, description: '', owned_files: [`${group}/${k}`], status: g === 1 ? 'done' : 'in_progress',
    assigned_provider: 'claude', assigned_model: 'opus', assigned_session_id: null, worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 0, created_at: TS, updated_at: TS, group,
  })));
  const methods = ['test', 'test', 'test', 'static', 'test', 'runtime', 'judgment', 'test'];
  m.checks = Array.from({ length: 64 }, (_, i) => {
    const task = i < 56 ? `t${(i % 8) + 1}` : null;
    const ledger = task === 't3' || task === 't4';
    const status = ledger ? 'passed' : i % 9 === 0 ? 'failed' : i % 4 === 0 ? 'passed' : 'pending';
    return check(`c${i + 1}`, i + 1, {
      title: `Check ${i + 1}: ${i % 5 === 0 ? 'the settlement batch stays idempotent when the same payout arrives twice' : 'behaves'}`,
      command: 'npm test', method: methods[i % 8], priority: i % 7 === 0 ? 'high' : 'medium', status,
      task_ids: task ? [task] : i < 60 ? ['t1', 't7'] : [],
      evidence: status === 'pending' ? [] : [evidence({ round: 0, passed: status === 'passed', summary: status === 'passed' ? 'The command passed.' : 'The command failed with exit 1.', command: 'npm test', exit_code: status === 'passed' ? 0 : 1 })],
    });
  });
  await page.goto('/#/threads/flow-root');
  const banner = page.getByTestId('thread-flow-banner');
  await expect(banner).toBeVisible({ timeout: 45_000 });
  await banner.getByRole('button', { name: 'Monitor' }).click();
  const monitor = page.getByTestId('thread-flow-monitor');
  const list = monitor.getByTestId('flow-checklist');
  await expect(list.getByTestId('flow-checklist-mix')).toHaveText('64 checks · 8 static · 40 tests · 8 runtime · 8 judgment');
  const groups = list.getByTestId('flow-check-group');
  await expect(groups).toHaveCount(5);
  await expect(groups.locator('summary')).toHaveText([/^api/, /^ledger 14 verified of 14/, /^notifier/, /^wallet/, /^Whole change/]);
  // Every check of ledger passed: the group starts collapsed; Enter opens it.
  await expect(groups.nth(1)).not.toHaveAttribute('open', '');
  await expect(groups.nth(0)).toHaveAttribute('open', '');
  await groups.nth(1).locator('summary').focus();
  await page.keyboard.press('Enter');
  await expect(groups.nth(1)).toHaveAttribute('open', '');
  // Each row leads with its lifecycle stage: its task's own check failed, so it went back.
  await expect(list.getByTestId('flow-check-stage-c3')).toHaveText('Verified');
  await expect(list.getByTestId('flow-check-stage-c1')).toHaveText('Back to implementation · attempt 2');
  await expect(list.getByTestId('flow-check-stage-c2')).toHaveText('Implementing');
  // The ladder rung on each row; a task's own verification is labelled as such.
  await expect(list.getByTestId('flow-check-c4').locator('.fcl-rung')).toHaveText('Static');
  await list.getByTestId('flow-check-c10').locator('.fcl-toggle').click();
  await expect(list.getByTestId('flow-check-c10')).toContainText('Task check · The command failed with exit 1.');
  await shoot(page, 'flow-checklist-groups');
  // One filter: failing only.
  await list.getByTestId('flow-check-filter').selectOption('failing');
  await expect(list.locator('.fcl-row')).toHaveCount(m.checks.filter((c) => c.status === 'failed').length);
  await shoot(page, 'flow-checklist-groups-failing');
  await list.getByTestId('flow-check-filter').selectOption('');
  // Tasks: by group, each with its checks' state.
  await monitor.getByTestId('flow-tab-tasks').click();
  const taskGroups = monitor.getByTestId('flow-task-group');
  await expect(taskGroups).toHaveCount(4);
  await expect(taskGroups.nth(1).locator('h4')).toHaveText(/ledger\s+2/);
  await expect(monitor.getByTestId('flow-task-checks-t3')).toHaveText('7 of 7 checks passed');
  await expect(monitor.getByTestId('flow-task-checks-t1')).toContainText('failing');
  await shoot(page, 'flow-tasks-groups');
  // 390 px: nothing spills sideways.
  await page.setViewportSize({ width: 390, height: 844 });
  // Narrowing the open inspector keeps the flow visible in a drawer.
  // The banner is behind the modal and must not take the next click.
  await expect(page.getByRole('dialog', { name: 'Thread details' })).toBeVisible();
  await expect(page.getByTestId('flow-task-group')).toHaveCount(4);
  await expectNoHorizontalOverflow(page);
  await shoot(page, 'flow-tasks-groups-390');
  await page.getByTestId('flow-tab-checklist').click();
  await expect(page.getByTestId('flow-checklist').getByTestId('flow-check-group')).toHaveCount(5);
  await expectNoHorizontalOverflow(page);
  await shoot(page, 'flow-checklist-groups-390');
  expect(errors).toEqual([]);
});

test('Checklist: an api check shows the daemon\'s API client run, step by step, and opens its automation', async ({ page }) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const m = await setup(page, 'replies');
  m.runPatch = { status: 'running', current_step_id: 's4', goal: 'The notes API serves the 0.8 notes' };
  const steps = [
    { name: 'health', method: 'GET', url: 'http://127.0.0.1:8080/health', status: 200, duration_ms: 4, ok: true, assertions: [{ desc: 'status eq 200', passed: true }], response_excerpt: '{"ok":true}', error: null },
    { name: 'notes', method: 'GET', url: 'http://127.0.0.1:8080/notes/0.8', status: 200, duration_ms: 31, ok: false,
      assertions: [{ desc: 'status eq 200', passed: true }, { desc: '$.title eq "0.8"', passed: false }], response_excerpt: '{"title":"0.7","items":[]}', error: null },
  ];
  m.checks = [
    check('c1', 1, {
      title: 'GET /notes/0.8 returns the 0.8 notes', kind: 'api', priority: 'high', status: 'failed', attempts: 1, how: 'npm start, port 8080',
      requests: [{ name: 'health', url: '{{base_url}}/health' }, { name: 'notes', method: 'GET', url: '{{base_url}}/notes/0.8' }],
      evidence: [evidence({ kind: 'http', summary: 'Failed: notes.', session_id: null, api: { automation_id: 'auto1', run_id: 'run9', passed: false, session_id: 's1', at: TS, steps } })],
    }),
  ];
  await page.goto('/#/threads/flow-root');
  const banner = page.getByTestId('thread-flow-banner');
  await expect(banner).toBeVisible({ timeout: 45_000 });
  await banner.getByRole('button', { name: 'Monitor' }).click();
  const list = page.getByTestId('thread-flow-monitor').getByTestId('flow-checklist');
  const row = list.getByTestId('flow-check-c1');
  await row.locator('.fcl-toggle').click();
  await expect(row).toContainText('Requests GET {{base_url}}/health · GET {{base_url}}/notes/0.8');
  const run = row.getByTestId('flow-api-steps');
  await expect(run.locator('li')).toHaveCount(2);
  await expect(run.locator('li').nth(1)).toContainText('GET http://127.0.0.1:8080/notes/0.8 · 200 · 31 ms');
  await expect(run.locator('li').nth(1)).toContainText('$.title eq "0.8"');
  await expect(run.locator('li').nth(1)).toContainText('{"title":"0.7","items":[]}');
  await shoot(page, 'flow-checklist-api-run');
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByRole('dialog', { name: 'Thread details' })).toBeVisible();
  const narrow = page.getByTestId('flow-checklist').getByTestId('flow-check-c1');
  if (!(await narrow.getByTestId('flow-api-steps').isVisible())) await narrow.locator('.fcl-toggle').click();
  await narrow.getByTestId('flow-api-steps').scrollIntoViewIfNeeded();
  await expect(narrow.getByTestId('flow-api-steps')).toBeVisible();
  expect(await narrow.getByTestId('flow-api-steps').evaluate((el) => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await shoot(page, 'flow-checklist-api-run-narrow');
  // Keyboard: the link is reachable and opens the automation in the API client.
  const open = narrow.getByTestId('flow-api-open');
  await open.focus();
  await expect(open).toBeFocused();
  await expect(open).toHaveAttribute('href', '#/api/automation/auto1');
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/api\/automation\/auto1/);
  expect(errors).toEqual([]);
});

test('real daemon: 12 built-in presets, a custom preset + shortcut and a built-in override persist across reloads, reset and delete', async ({ page }) => {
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
  await page.goto('/#/threads/new');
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

test('ten planners can be launched with independent parallelism and a separate synthesis', async ({ page }) => {
  const m = await setup(page);
  await page.goto('/#/threads/new');
  await page.getByTestId('new-thread-input').fill('/feat Compare release plans');
  await page.getByTestId('flow-quick-options-toggle').click();
  const planners = page.getByTestId('flow-quick-planners');
  await planners.fill('10');
  const parallel = page.getByTestId('flow-quick-parallel');
  await parallel.fill('10');
  await parallel.blur();
  await expect(page.getByTestId('flow-quick-config')).toContainText('10 planners, then one synthesis.');
  await page.getByTestId('flow-launch').click();
  await expect.poll(() => m.starts.length).toBe(1);
  const config = m.starts[0].config_override;
  expect(config.max_parallel_agents).toBe(10);
  expect(config.extra_planners).toHaveLength(9);
  expect(config.max_worktrees).toBeUndefined();
});

for (const [width, scheme, rtl] of [[1440, 'light', false], [1280, 'dark', false], [820, 'light', true], [390, 'dark', false]] as const) {
  test(`factory workspace · ${width} ${scheme} · live updates, graph, delegated decisions and offline proof`, async ({ page }, info) => {
    test.setTimeout(65_000);
    await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
    const m = await setup(page, 'replies', 'Faster cold startup');
    await page.addInitScript((style) => {
      localStorage.setItem('otto_scheme', style);
      localStorage.setItem('otto_theme', 'native');
    }, scheme);
    await page.emulateMedia({ colorScheme: scheme });
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    const names = ['Index workspace files', 'Cache thread previews', 'Batch database reads', 'Defer syntax parsing', 'Verify search results', 'Verify cold startup', 'Compare replay output', 'Review visible changes'];
    m.runPatch = {
      title: 'Faster cold startup', preset_name: 'Performance Optimization', goal: 'Reduce cold start time by 10× with identical output.',
      summary_markdown: '## Measurement\n\n**Observed** 8× in the integrated run.\n\n- Work remaining includes `cold startup`.\n\n```text\n<sample data-sample>log</sample>\n```',
      config: { ...config(), capture_before_after: true, max_parallel_agents: 6, max_worktrees: 6, finding_target: 100, speedup_target: 10, discovery_passes: 5, delegate_questions_to_ai: true },
      metrics: { active_secs: 6315, tokens_in: 134200, tokens_out: 16432, lock_wait_secs: 102 },
      created_at: new Date(Date.parse(TS) - 1800_000).toISOString(),
    };
    m.tasks = Array.from({ length: 16 }, (_, i) => ({
      id: 't' + i, run_id: 'run1', seq: i, title: names[i] ?? 'Profile path ' + i, description: 'Measure the cost at 20,000 files, then check output parity.',
      owned_files: ['src/module-' + i + '.rs'], status: i < 6 ? 'in_progress' : i < 8 ? 'pending' : 'done',
      assigned_provider: 'claude', assigned_model: 'opus', assigned_session_id: null, worktree_path: null, required_skills: [], skill_checks: [],
      review_notes: null, fix_attempts: 0, tokens_used: 1000, created_at: TS, updated_at: TS, group: 'Startup',
    }));
    m.checks = [
      ...Array.from({ length: 67 }, (_, i) => check('c' + i, i, {
        title: i === 1 ? 'Cross-module search parity' : 'Parity case ' + i, status: i < 38 ? 'passed' : 'pending',
        task_ids: i === 1 ? ['t0', 't1', 't2', 't3', 't4', 't5'] : ['t' + (i % 16)],
      })),
      check('speed', 67, {
        title: 'Cold startup replay', kind: 'metric', source: 'record', task_ids: ['t0', 't1'], status: 'failed',
        metric: { name: 'speedup', baseline: 1, target: 10, unit: 'x', direction: 'higher', best: 14 },
        evidence: [
          evidence({ round: 0, kind: 'metric', value: 14, passed: true, summary: 'Task only' }),
          evidence({ round: 2, kind: 'metric', value: 8, summary: 'Five cold runs, median 600 ms', output_tail: 'EXCLUDED-LOG' }),
        ],
      }),
    ];
    const shot = async (view: string) => {
      await expectNoHorizontalOverflow(page);
      expect(await page.getByTestId('flow-factory').evaluate((el) => el.scrollWidth - el.clientWidth), view).toBeLessThanOrEqual(1);
      if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/factory-' + view + '-' + width + '.png' });
    };
    await page.goto('/#/threads/flow-root');
    await expect(page.getByTestId('factory-tasks')).toContainText('8 / 16');
    if (rtl) await page.evaluate(() => document.documentElement.dir = 'rtl');
    const initialGets = m.snapshotGets;
    const sendAgent = (i: number) => m.send({ kind: 'agent', payload: {
      id: 'a' + i, run_id: 'run1', role: i < 4 ? 'implementer' : 'skeptic', label: 'Build · verifier-task-t' + i + '-0-checks-0',
      provider: 'claude', model: 'claude-opus-4-6', session_id: null, task_id: i < 4 ? 't' + i : null, lens: null, worktree_path: null,
      status: 'running', activity: i < 4 ? 'Editing src/module-' + i + '.rs' : 'Comparing output', budget_secs: 2400, active_secs: i === 6 ? 10 : 1000 - i * 140,
      lock_wait_secs: 0, tokens_in: 2200, tokens_out: 530, tokens_cached: 0, last_heartbeat_at: TS,
      started_at: new Date(Date.parse(TS) - (i === 6 ? 10 : 1000 - i * 140) * 1000).toISOString(), finished_at: null,
    } });
    for (let i = 0; i < 6; i++) sendAgent(i);
    await expect(page.getByTestId('factory-active')).toContainText('6 / 6');
    await expect(page.getByTestId('factory-turn-a5')).toContainText('Verify cold startup');
    await expect(page.getByTestId('embedded-runtime-thread')).toHaveCount(0);
    const question = { id: 'q1', run_id: 'run1', task_id: null, step_key: 'implement', question: 'Which local interpreter?', context: '', options: [], status: 'open', answer: null, answered_by: null, blocking: false, created_at: TS, answered_at: null };
    m.send({ kind: 'question', payload: question });
    await expect(page.getByTestId('factory-overview')).toContainText('1 delegated to AI');
    await expect(page.getByTestId('thread-flow-questions-alert')).toHaveCount(0);
    m.send({ kind: 'question', payload: { ...question, status: 'answered_ai', answer: 'Use the project interpreter', answered_at: TS } });
    const reference = page.getByTestId('factory-turn-a3');
    const before = await reference.boundingBox();
    for (let i = 0; i < 100; i++) {
      m.send({ kind: 'finding', payload: {
        id: 'f' + i, run_id: 'run1', round: 1, lens: 'performance-discovery', severity: 'major',
        title: i === 0 ? 'Example <b data-sample>literal</b>' : 'Avoid repeated read ' + i, file_path: 'src/query.rs', line_start: 10 + i, symbol: null,
        claim: 'Repeated disk access', evidence: 'Two reads in one pass', fingerprint: 'fp' + i, duplicate_of: null, status: i === 20 ? 'reverified' : i < 32 ? 'verified' : 'unverified',
        verifier_note: i === 0 ? 'The cold path loads this table twice.' : null, assigned_task_id: null, reviewer_session_id: null, fixer_session_id: null, created_at: TS, updated_at: TS,
      } });
    }
    await expect(page.getByTestId('factory-candidates')).toContainText('100 / 100');
    await expect(page.getByTestId('factory-questions')).toContainText('1');
    await shot('overview');
    m.send({ kind: 'agent', payload: { id: 'a0', status: 'done', finished_at: new Date(Date.parse(TS) - 30_000).toISOString() } });
    await expect(page.getByTestId('factory-active')).toContainText('5 / 6');
    expect((await reference.boundingBox())!.y, 'the fourth worker holds its row').toBeCloseTo(before!.y, 0);
    sendAgent(6);
    m.send({ kind: 'agent', payload: { id: 'a2', status: 'waiting_lock', active_secs: 642, lock_wait_secs: 78, activity: 'Waiting for the integrated build' } });
    await expect(page.getByTestId('factory-limits')).toContainText('Shared verification');
    await expect(page.getByTestId('factory-active')).toContainText('5 / 6');
    const row = reference.locator('button[aria-expanded]');
    await row.click();
    await expect(reference.getByText('Owns', { exact: false })).toBeVisible();
    const readingPosition = await reference.boundingBox();
    m.send({ kind: 'agent', payload: { id: 'a3', status: 'done', finished_at: TS, activity: 'Finished' } });
    await expect(row).toHaveAttribute('aria-expanded', 'true');
    await expect(reference).toContainText('Finished');
    expect((await reference.boundingBox())!.y, 'an open row stays in place after finishing').toBeCloseTo(readingPosition!.y, 0);
    await reference.getByRole('button', { name: 'Task graph' }).click();
    await expect(page.getByTestId('factory-node-t3')).toHaveAttribute('aria-pressed', 'true');
    await page.getByTestId('factory-run').click();
    await page.getByTestId('factory-next-t7').click();
    await expect(page.getByTestId('factory-node-t7')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByTestId('factory-edges')).toContainText('Review visible changes');
    await page.getByTestId('factory-run').click();
    await page.getByTestId('factory-graph').click();
    await shot('stages');
    const stage = page.getByRole('list', { name: 'Stage order' }).getByRole('button').first();
    await stage.click();
    await expect(stage).toHaveAttribute('aria-expanded', 'true');
    await stage.click();
    await page.getByLabel('Shared check', { exact: true }).selectOption('c1');
    await expect(page.getByTestId('factory-branch-t5')).toBeVisible();
    await shot('branches');
    await page.getByTestId('factory-branch-t3').click();
    await expect(page.getByTestId('factory-node-t3')).toHaveAttribute('aria-pressed', 'true');
    await page.getByTestId('factory-gate').click();
    await expect(page.getByTestId('factory-edges').getByText('Cross-module search parity', { exact: true })).toBeInViewport();
    await page.getByTestId('factory-node-t1').click();
    await page.getByTestId('factory-edges').getByText('Cold startup replay').click();
    await expect(page.getByTestId('factory-edges')).toContainText('Shared by 2 tasks');
    await expect(page.getByText(/Five cold runs/).first()).toBeVisible();
    await shot('graph');
    await page.getByTestId('factory-edges').getByRole('button', { name: 'Index workspace files' }).click();
    await expect(page.getByTestId('factory-node-t0')).toHaveAttribute('aria-pressed', 'true');
    await page.getByLabel('Find a task, file or check').fill('module-5.rs');
    await expect(page.getByTestId('factory-edges')).toContainText('Verify cold startup');
    await page.getByTestId('factory-report').click();
    await expect(page.getByTestId('factory-outcome')).toContainText('8× measured · 10× target · Below goal');
    await expect(page.getByTestId('factory-outcome')).toContainText('32 confirmed');
    await expect(page.getByTestId('factory-confirmed')).toContainText('68 more confirmations needed');
    await expect(page.getByTestId('factory-fixes')).toHaveText('1 of 32 fixes verified');
    await expect(page.getByTestId('factory-result')).toContainText('31 confirmed findings without a verified fix');
    await expect(page.getByRole('progressbar', { name: 'Confirmed performance findings' })).toHaveAttribute('value', '32');
    await expect(page.getByTestId('factory-result')).toContainText('30m 00s elapsed · 1h 45m worker time');
    await shot('report');
    await page.getByTestId('factory-report-timeline').click();
    await expect(page.getByTestId('factory-timeline')).toContainText('6 peak overlap');
    await page.getByTestId('factory-span-a2').locator('summary').click();
    await expect(page.getByTestId('factory-span-a2')).toContainText('1m 18s shared wait');
    await shot('timeline');
    await page.getByLabel('Filter worker timeline').selectOption('shared');
    await expect(page.getByTestId('factory-timeline').locator('details')).toHaveCount(1);
    await page.getByTestId('factory-switch-map').click();
    await expect(page.getByRole('list', { name: 'Stage order' })).toBeVisible();
    await page.getByTestId('factory-report').click();
    expect(m.snapshotGets).toBe(initialGets);
    if (width === 1440) {
      const download = page.waitForEvent('download');
      await page.getByTestId('factory-export').click();
      const file = info.outputPath('report.html');
      await (await download).saveAs(file);
      const report = await page.context().newPage();
      const urls: string[] = [];
      report.on('request', (r) => { if (/^https?:/.test(r.url())) urls.push(r.url()); });
      await report.goto('file://' + file);
      await expect(report.locator('body')).toContainText('Below goal');
      await expect(report.locator('body')).toContainText('68 more confirmations needed');
      await expect(report.locator('body')).toContainText('1 of 32 fixes verified');
      await expect(report.locator('body')).toContainText('31 confirmed findings without a verified fix');
      await expect(report.locator('body')).toContainText('Example <b data-sample>literal</b>');
      await expect(report.locator('[data-sample], script')).toHaveCount(0);
      await expect(report.locator('#Summary h3')).toHaveText('Measurement');
      await expect(report.locator('#Summary strong')).toHaveText('Observed');
      await expect(report.locator('#Summary pre')).toContainText('<sample data-sample>log</sample>');
      await expect(report.locator('#Workers [role=img]')).toHaveCount(7);
      await expect(report.locator('body')).not.toContainText('EXCLUDED-LOG');
      for (const [size, theme] of [[1440, 'light'], [1210, 'dark'], [375, 'light'], [320, 'dark']] as const) {
        await report.setViewportSize({ width: size, height: 920 });
        await report.emulateMedia({ colorScheme: theme });
        await expectNoHorizontalOverflow(report);
        if (process.env.OTTO_E2E_SHOTS) await report.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/export-' + size + '.png' });
      }
      if (process.env.OTTO_E2E_SHOTS) copyFileSync(file, process.env.OTTO_E2E_SHOTS + '/example-report.html');
      await report.getByLabel('Only unresolved checks').check();
      await expect(report.locator('#check-0')).toBeHidden();
      await expect(report.locator('#check-67')).toBeVisible();
      await report.getByRole('link', { name: /Tasks/ }).click();
      await report.locator('#Tasks details').first().locator('summary').click();
      await report.locator('#Tasks').getByRole('link', { name: /Cold startup/ }).click();
      await expect(report.locator('#check-67')).toBeInViewport();
      await report.locator('#check-67 summary').click();
      await expect(report.locator('#check-67')).toContainText('Integrated round 2');
      await expect(report.locator('#check-67')).toContainText('Five cold runs');
      await report.locator('#check-67').getByRole('link', { name: 'Index workspace files' }).click();
      await expect(report.locator('#task-0')).toBeInViewport();
      await report.getByLabel('Only confirmed findings').check();
      await expect(report.locator('#Findings details:visible')).toHaveCount(32);
      expect(urls).toEqual([]);
      await report.close();
    }
    const examples = page.getByTestId('factory-examples');
    await examples.locator('summary').click();
    await expect(examples).toContainText('src/query.rs:10');
    await expect(examples).toContainText('loads this table twice');
    await examples.getByRole('button', { name: 'All findings' }).click();
    const searchFindings = page.getByLabel('Search findings');
    await searchFindings.fill('src/query.rs:99');
    await expect(page.getByTestId('flow-findings').locator('details')).toHaveCount(1);
    await expect(page.getByTestId('flow-finding-f89')).toContainText('Avoid repeated read 89');
    await searchFindings.fill('loads this table twice');
    await page.getByTestId('flow-finding-f0').locator('summary').click();
    await expect(page.getByTestId('flow-finding-f0')).toContainText('Two reads in one pass');
    await expectNoHorizontalOverflow(page);
    if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/factory-evidence-' + width + '.png' });
    expect(errors).toEqual([]);
  });
}
