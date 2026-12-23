import { test, expect, type Page, type Route } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { isDesktopProject } from './perf';
import { expectNoHorizontalOverflow } from './helpers';
import type { TurnItem } from '../src/lib/api/types';

// A run's history in Factory (docs/features/thread-flows.md, "The history"):
// Steps › History on the run's page. The flow API and every thread are mocked
// at the route boundary: nothing launches. Screenshots go to OTTO_E2E_SHOTS when set.

const TS = '2026-12-08T08:00:00Z';
const t = (s: number) => new Date(Date.parse(TS) + s * 1000).toISOString();
const SHOTS = process.env.OTTO_E2E_SHOTS;
const role = { provider: null, model: null, effort: null };
const STEPS = [['plan', 'Plan'], ['implement', 'Build'], ['review', 'Review']] as const;

function agent(id: string, label: string, session: string, start: number, extra: Record<string, unknown> = {}) {
  return {
    id, run_id: 'run1', role: 'implementer', label, provider: 'claude', model: 'claude-opus-4-6', session_id: session, task_id: null, lens: null, worktree_path: null,
    status: 'done', activity: 'Turn settled', budget_secs: 0, active_secs: 42, lock_wait_secs: 0, tokens_in: 1000, tokens_out: 200, tokens_cached: 0,
    last_heartbeat_at: t(start), started_at: t(start), finished_at: t(start + 30), ...extra,
  };
}

async function setup(page: Page, extraWorkers = 0, scheme: 'light' | 'dark' = 'light') {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const prompts: { url: string; body: Record<string, unknown> }[] = [];
  const agents = [
    agent('a-plan', 'Plan · planner-1', 'w-plan', 1, { role: 'planner' }),
    agent('a-impl', 'Build · task-t1-0', 'w-impl', 40, { status: 'running', finished_at: null, task_id: 't1' }),
    ...Array.from({ length: extraWorkers }, (_, i) => agent(`a-x${i}`, `Build · task-x${i}-0`, `w-x${i}`, 41 + i)),
  ];
  const snapshot = {
    run: { id: 'run1', workspace_id: workspaceId, root_session_id: 'flow-root', preset_id: 'feature-implementation', preset_name: 'Feature Implementation', title: 'Ship the release notes',
      prompt: 'Write the release notes for 0.8 from the merged PRs', cwd: '/tmp/flows', status: 'running', current_step_id: 's2', current_iteration: 0,
      config: { steps: STEPS.map(([key, title]) => ({ key, title, kind: key, enabled: true, skippable: true, delegate_to_ai: false, multi_model: false, budget_secs: 0, description: title })),
        roles: Object.fromEntries(['planner', 'plan_reviewer', 'implementer', 'task_reviewer', 'lens_reviewer', 'skeptic', 'verifier', 'fixer', 'summarizer'].map((r) => [r, role])),
        review_lenses: ['correctness'], max_parallel_agents: 3, session_mode: 'new', read_only: false },
      external_links: [], skills: [], instructions: '', context_digest: null, metrics: {}, summary_markdown: null, comparison: null, error_message: null,
      created_by: 'root', created_at: TS, updated_at: TS, finished_at: null, goal: null, pull_requests: [], review_scores: [] },
    steps: STEPS.map(([key, title], i) => ({ id: `s${i + 1}`, run_id: 'run1', step_key: key, title, step_order: i, status: i === 0 ? 'completed' : i === 1 ? 'running' : 'pending',
      delegated_to_ai: false, iteration: 0, budget_secs: 0, active_secs: 30, lock_wait_secs: 0, output_summary: i === 0 ? 'One task: draft the notes.' : null,
      started_at: i < 2 ? t(i * 35) : null, finished_at: i === 0 ? t(35) : null })),
    tasks: [{ id: 't1', run_id: 'run1', seq: 1, title: 'Draft the changelog', description: '', owned_files: [], status: 'in_progress', assigned_provider: 'claude', assigned_model: null,
      assigned_session_id: 'w-impl', worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 0, created_at: TS, updated_at: TS, context: '', bet: null, group: '' }],
    questions: [{ id: 'q1', run_id: 'run1', task_id: null, step_key: 'plan', question: 'Include internal PRs?', context: '', options: [], status: 'answered_user', answer: 'No', answered_by: 'root', blocking: true, created_at: t(10), answered_at: t(12) }],
    findings: [], agents, checks: [],
  };
  const json = (r: Route, body: unknown, status = 200) => r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  await page.routeWebSocket('**/ws/events*', () => {});
  await page.route(/\/api\/v1\/thread-flows\/presets(\?.*)?$/, (r) => json(r, { presets: [] }));
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/thread-flows(\?.*)?$/, (r) => json(r, { runs: [snapshot.run] }));
  await page.route(/\/api\/v1\/thread-flows\/run1$/, (r) => json(r, snapshot));
  const thread = (id: string, title: string, meta: Record<string, unknown>) => ({ id, workspace_id: workspaceId, provider: 'claude', title, cwd: '/tmp/flows', status: 'idle',
    access_mode: 'approval-required', created_by: 'root', created_at: TS, last_active_at: TS, last_sequence: 2, parent_id: null, meta, model: null });
  const root = thread('flow-root', 'Ship the release notes', { flow_root: true, flow_preset: 'Feature Implementation', run_id: 'run1' });
  const workers = agents.map((a) => thread(a.session_id, a.label, { source: 'thread_flow', flow_root: false, root_session_id: 'flow-root', run_id: 'run1' }));
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, (r) => json(r, [root]));
  await page.route('**/api/v1/runtime-sessions', (r) => json(r, [root]));
  const item = (id: string, ordinal: number) => ({ id, turn_id: null, ordinal, status: 'completed' as const, title: null, started_at: TS, updated_at: TS, completed_at: TS });
  for (const row of [root, ...workers]) {
    const items: TurnItem[] = row.id === 'flow-root' ? [] : [
      { ...item(`${row.id}-u`, 1), type: 'user_message', text: `Otto Thread Flow | Ship the release notes | ${row.title}\nReturn one JSON object only.` },
      { ...item(`${row.id}-a`, 2), type: 'assistant_message', message_id: `${row.id}-a`, text: `Done: **${row.title}** reported.`, streaming: false },
    ];
    await page.route(`**/api/v1/runtime-sessions/${row.id}`, (r) => json(r, row));
    await page.route(`**/api/v1/runtime-sessions/${row.id}/events**`, (r) => json(r, { kind: 'snapshot', snapshot_sequence: 2, snapshot: {
      provider_session: { status: 'ready', cwd: row.cwd, model: null, updated_at: TS, last_error: null }, provider_thread: null, turns: [], turn_items: items, runtime_requests: [], plans: [] } }));
    await page.route(`**/api/v1/runtime-sessions/${row.id}/draft`, (r) => json(r, { revision: 0, draft: null }));
    await page.route(`**/api/v1/runtime-sessions/${row.id}/prompt`, (r) => {
      prompts.push({ url: r.request().url(), body: r.request().postDataJSON() });
      return json(r, { sequence: 3, queued_id: null });
    });
  }
  await page.addInitScript(([id, s]) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_scheme', s);
    localStorage.setItem('otto_theme', 'native');
    if (!sessionStorage.getItem('story-init')) {
      sessionStorage.setItem('story-init', '1');
      localStorage.setItem('otto_threads_v1', JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false }));
    }
  }, [workspaceId, scheme] as const);
  await page.emulateMedia({ colorScheme: scheme });
  return { prompts };
}

const story = (page: Page) => page.getByTestId('flow-story');
const mounted = (page: Page) => story(page).getByTestId('embedded-runtime-thread');
/** The run's page on Steps › History. */
async function openHistory(page: Page): Promise<void> {
  await page.goto('/#/factory/run/run1');
  await page.getByTestId('flow-tab-agents').click();
  await page.getByTestId('flow-view-agents-second').click();
}

test.beforeEach(async ({}, info) => {
  test.skip(!isDesktopProject(info.project.name), 'desktop fixture');
});

test('the history tells the whole run; an entry opens its thread, and its composer writes to that worker', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const { prompts } = await setup(page);
  await openHistory(page);
  await expect(story(page).getByTestId('flow-story-prompt')).toContainText('Write the release notes for 0.8');
  await expect(story(page).getByTestId('flow-story-stage-plan')).toContainText('One task: draft the notes.');
  await expect(story(page).getByTestId('flow-story-question-q1')).toContainText('Include internal PRs? — No');

  // Once the running worker is opened, and so is its composer: the run asks for the report after a person's message.
  const impl = story(page).getByTestId('flow-story-entry-a-impl');
  await expect(mounted(page)).toHaveCount(0);
  await impl.getByTestId('flow-story-toggle-a-impl').click();
  await expect(impl.getByTestId('flow-story-thread-a-impl')).toContainText('Return one JSON object only.');
  await expect(impl.getByTestId('flow-story-rule-a-impl')).toContainText('the run then asks the agent for its report');
  await expect(impl.getByTestId('runtime-composer')).toHaveCount(1);
  // Its worker threads are told here, not listed again as delegated work.
  await expect(page.getByTestId('thread-subagents-strip')).toHaveCount(0);

  // A finished worker is one line until opened — by keyboard.
  const plan = story(page).getByTestId('flow-story-entry-a-plan');
  await expect(plan.getByTestId('flow-story-thread-a-plan')).toHaveCount(0);
  await expect(mounted(page)).toHaveCount(1);
  const toggle = plan.getByTestId('flow-story-toggle-a-plan');
  await toggle.focus();
  await page.keyboard.press('Enter');
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  const conv = plan.getByTestId('flow-story-thread-a-plan');
  await expect(conv).toContainText('Otto Thread Flow | Ship the release notes | Plan · planner-1');
  await expect(conv).toContainText('Plan · planner-1 reported.');
  await expect(plan.getByTestId('flow-story-rule-a-plan')).toContainText('the run does not read it');
  await expect(mounted(page)).toHaveCount(2);

  // Its composer is the thread's own: the message goes to that worker thread.
  await conv.getByTestId('runtime-composer').fill('Why did you leave out internal PRs?');
  await conv.getByTestId('runtime-send').click();
  await expect.poll(() => prompts.length).toBe(1);
  expect(prompts[0].url).toContain('/runtime-sessions/w-plan/prompt');
  expect(prompts[0].body.text).toBe('Why did you leave out internal PRs?');

  // Collapsing unmounts it; Open thread is one click to the full view.
  await toggle.press('Space');
  await expect(mounted(page)).toHaveCount(1);
  await plan.getByTestId('flow-story-open-a-plan').click();
  await expect(page.getByTestId('runtime-thread-w-plan')).toBeVisible();
  await expect(page.getByTestId('thread-run-line')).toContainText('Ship the release notes');
  expect(errors).toEqual([]);
});

test('a run with 60 worker threads mounts conversations on demand and stays responsive', async ({ page }) => {
  await setup(page, 58);
  await page.goto('/#/factory/run/run1');
  await expect(page.getByTestId('factory-turns')).toContainText('Draft the changelog');
  await expect(story(page)).toHaveCount(0);
  await openHistory(page);
  await expect(story(page).locator('[data-testid^="flow-story-entry-"]')).toHaveCount(60);
  await expect(mounted(page)).toHaveCount(0);
  const toggle = story(page).getByTestId('flow-story-toggle-a-x57');
  await toggle.scrollIntoViewIfNeeded();
  const started = Date.now();
  await toggle.click();
  await expect(story(page).getByTestId('flow-story-thread-a-x57')).toContainText('reported.');
  expect(Date.now() - started, 'opening one entry of 60').toBeLessThan(3000);
  await expect(mounted(page)).toHaveCount(1);
  await toggle.click();
  await expect(mounted(page)).toHaveCount(0);
});

for (const [scheme, width] of [['light', 1280], ['dark', 1280], ['light', 390], ['dark', 390]] as const) {
  test(`story screenshot ${scheme} ${width}px`, async ({ page }) => {
    test.skip(!SHOTS, 'screenshots only when OTTO_E2E_SHOTS is set');
    await page.setViewportSize({ width, height: width < 500 ? 844 : 900 });
    await setup(page, 4, scheme);
    await openHistory(page);
    await page.getByTestId('flow-story-toggle-a-impl').click();
    await expect(story(page).getByTestId('flow-story-thread-a-impl')).toContainText('reported.');
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: `${SHOTS}/story-${scheme}-${width}.png` });
  });
}
