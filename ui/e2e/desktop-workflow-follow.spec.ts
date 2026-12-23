import { test, expect, type Page } from '@playwright/test';
import { agentStep, createWorkflow, fork, wfApi, type WfApi } from './workflowsFixture';
import { headerMenu, stepPane } from './workflowsUi';
import { expectNoHorizontalOverflow } from './helpers';

// Following a run (the run page redesign): two agents in parallel in the
// Now strip with Follow live, "Quiet for…", Pause asks first and names the
// steps it restarts, the Needs-you stack answers a question in place, and a
// finished run leads with its Result. Runs are replayed through route mocks
// (the daemon's newer activity fields are not on every build yet); the
// workflow definition is real.

let api: WfApi;
const SHOTS = process.env.OTTO_E2E_SHOTS;
test.beforeAll(async ({}, info) => {
  if (info.project.name !== 'desktop-browser') return;
  api = await wfApi();
});
test.afterAll(async () => {
  await api?.ctx.dispose();
});
test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'not this project');
  await page.addInitScript((ws) => {
    localStorage.setItem('otto_workspace', ws as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, api.ws);
});

const ago = (ms: number) => new Date(Date.now() - ms).toISOString();
const usage = { input_tokens: 150_000, output_tokens: 34_000 };
function overview(state: string, extra: Record<string, unknown> = {}) {
  return { rev: 3, state, headline: '', steps_done: 1, steps_total: 4, attention: [], deliverables: [], usage, time: { queued_ms: 0, waiting_ms: 0, with_you_ms: 0, working_ms: 0 }, elapsed_ms: 0, ...extra };
}
const thread = (provider: string) => ({ thread_id: `mock-${provider}`, runner: 'pty', provider, turns: 1, usage });

async function serve(page: Page, run: Record<string, unknown>): Promise<void> {
  const id = run.id as string;
  await page.route(`**/api/v1/workflow-runs/${id}`, (r) => r.fulfill({ json: run }));
  await page.route(`**/api/v1/workflow-runs/${id}/progress**`, (r) => r.fulfill({ json: { changed: false, rev: 3 } }));
  await page.route(`**/api/v1/workflow-runs/${id}/nodes/**`, (r) => r.fulfill({ json: { detail_version: 'v1', body: (run.nodes as { node_id: string }[]).find((n) => r.request().url().endsWith(`/nodes/${n.node_id}`)) ?? {} } }));
}
async function shots(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.screenshot({ animations: 'disabled', path: `${SHOTS}/${name}-${colorScheme}.png` });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}
const graph = () => fork([agentStep('a', 'Build the change'), agentStep('b', 'Write the tests')], agentStep('c', 'Summarize'));

test('two agents in parallel: the Now strip, Follow live, quiet-for, and Pause names what restarts', async ({ page }) => {
  const wf = await createWorkflow(api, 'E2E Follow', graph());
  const run = {
    id: 'mock-follow-1', workflow_id: wf, workspace_id: api.ws, status: 'running', input: { message: 'Ship the retry fix' }, started_at: ago(9 * 60_000), rev: 3,
    overview: overview('running', { steps_done: 1, steps_total: 4, subject: { branch: 'fix/retry' } }),
    nodes: [
      { node_id: 'start', status: 'success', started_at: ago(9 * 60_000), duration_ms: 5, logs: [] },
      { node_id: 'a', status: 'running', phase: 'working', started_at: ago(8 * 60_000), logs: [], thread: thread('claude'),
        activity: { phase: 'Working', updated_at: ago(5_000), last_progress_at: ago(20_000), pending_tasks: 0, subagents: [], live: { activity: 'Running cargo test -p otto-server', detail: null, last_message: null, last_activity_at: ago(20_000), tool_kind: 'shell' } } },
      { node_id: 'b', status: 'running', phase: 'working', started_at: ago(7 * 60_000), logs: [], thread: thread('codex'),
        activity: { phase: 'Working', updated_at: ago(5_000), last_progress_at: ago(5 * 60_000), pending_tasks: 0, subagents: [], live: { activity: '', detail: null, last_message: 'Waiting for the fixture database to come up', last_activity_at: ago(5 * 60_000), tool_kind: 'other' } } },
      { node_id: 'c', status: 'pending', logs: [] },
    ],
  };
  await serve(page, run);
  const pauses: string[] = [];
  page.on('request', (r) => { if (r.method() === 'POST' && r.url().endsWith('/pause')) pauses.push(r.url()); });
  await page.goto(`/#/workflows/${wf}/runs/${run.id}`);
  const now = page.getByTestId('wf-now');
  await expect(now.getByTestId('wf-now-agent')).toHaveCount(2, { timeout: 20_000 });
  await expect(now).toContainText('Running cargo test -p otto-server');
  await expect(now).toContainText('Waiting for the fixture database');
  // The header: the run's title, its short id, one progress figure with tokens.
  const header = page.getByTestId('page-header');
  await expect(header.getByTestId('wf-run-title')).toHaveText('fix/retry');
  await expect(header).toContainText('1/4 steps');
  await expect(header).toContainText('184k tokens');
  await expect(page.getByTestId('wf-run-orbit')).toHaveCount(0);
  // Quiet for 5m on the quiet agent, in the rail and the strip; the busy one is not quiet.
  await expect(page.locator('[data-testid="wf-step"][data-node-id="b"]').locator('..').getByTestId('wf-quiet')).toContainText('Quiet for 5 min');
  await expect(now.locator('[data-quiet="true"]')).toHaveCount(1);
  // The rail's activity line is the agent's words.
  await expect(page.locator('[data-testid="wf-step"][data-node-id="a"]').getByTestId('wf-step-line')).toHaveText('Running cargo test -p otto-server');
  // Follow live is on and follows the first live step.
  const follow = page.getByTestId('wf-follow-live');
  await expect(follow).toHaveAttribute('aria-pressed', 'true');
  await expect(stepPane(page)).toHaveAttribute('data-node-id', 'a');
  await shots(page, 'live-parallel');
  // Picking the other agent focuses it and turns following off …
  await now.getByTestId('wf-now-agent').filter({ hasText: 'Write the tests' }).click();
  await expect(page).toHaveURL(new RegExp(`/runs/${run.id}/b$`));
  await expect(stepPane(page)).toHaveAttribute('data-node-id', 'b');
  await expect(follow).toHaveAttribute('aria-pressed', 'false');
  // … and Follow live comes back to the live step.
  await follow.click();
  await expect(page).toHaveURL(new RegExp(`/runs/${run.id}$`));
  await expect(follow).toHaveAttribute('aria-pressed', 'true');
  // Pause asks first and names both steps that start over.
  await headerMenu(page, 'Pause…');
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('“Build the change” and “Write the tests”');
  await expect(dialog).toContainText('start over when you resume');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(pauses).toEqual([]);
  await expectNoHorizontalOverflow(page);
});

test('Needs you lists every wait and answers a question in place', async ({ page }) => {
  const wf = await createWorkflow(api, 'E2E Needs you stack', graph());
  const run = {
    id: 'mock-needs-1', workflow_id: wf, workspace_id: api.ws, status: 'running', input: {}, started_at: ago(6 * 60_000), rev: 3,
    overview: overview('needs_you', {
      attention: [
        { kind: 'question', text: 'Which environment?', since: ago(4 * 60_000), thread_id: 'mock-q', request_id: 'rq1', node_id: 'a', name: 'Build the change' },
        { kind: 'approval', via: 'provider', text: 'Run git push origin fix/retry', since: ago(2 * 60_000), thread_id: 'mock-p', request_id: 'rq2', node_id: 'b', name: 'Write the tests' },
      ],
    }),
    nodes: [
      { node_id: 'start', status: 'success', started_at: ago(6 * 60_000), duration_ms: 5, logs: [] },
      { node_id: 'a', status: 'running', phase: 'needs_you', started_at: ago(5 * 60_000), logs: [], attention: { kind: 'question', text: 'Which environment?', since: ago(4 * 60_000), thread_id: 'mock-q', request_id: 'rq1' } },
      { node_id: 'b', status: 'running', phase: 'needs_you', started_at: ago(5 * 60_000), logs: [], attention: { kind: 'approval', via: 'provider', text: 'Run git push origin fix/retry', since: ago(2 * 60_000), thread_id: 'mock-p', request_id: 'rq2' } },
      { node_id: 'c', status: 'pending', logs: [] },
    ],
  };
  await serve(page, run);
  const request = {
    id: 'rq1', turn_id: null, kind: 'question', status: 'pending', response_capability: { type: 'live' }, created_at: ago(4 * 60_000), resolved_at: null,
    questions: [{ id: 'env', header: 'Environment', prompt: 'Which environment?', kind: 'single', required: true, allow_free_text: false, options: [{ value: 'staging', label: 'Staging' }, { value: 'prod', label: 'Production' }] }],
  };
  await page.route('**/api/v1/runtime-sessions/mock-q/events**', (r) => r.fulfill({ json: { kind: 'snapshot', snapshot_sequence: 4, snapshot: { provider_session: null, provider_thread: null, turns: [], turn_items: [], runtime_requests: [request], plans: [] } } }));
  // One choice goes through the run's own answer route, by the wait's request id.
  let answered: unknown = null;
  await page.route(`**/api/v1/workflow-runs/${run.id}/attention/rq1/answer`, (r) => { answered = r.request().postDataJSON(); return r.fulfill({ json: { node_id: 'a', already: false } }); });
  await page.goto(`/#/workflows/${wf}/runs/${run.id}`);
  const stack = page.getByTestId('wf-needs-you');
  await expect(stack.getByTestId('wf-run-card')).toHaveCount(2, { timeout: 20_000 });
  // Oldest first: the question, then the approval (with its buttons in place).
  await expect(stack.getByTestId('wf-run-card').nth(0)).toHaveAttribute('data-kind', 'question');
  await expect(stack.getByTestId('wf-run-card').nth(1)).toHaveAttribute('data-kind', 'approval');
  await expect(stack.getByRole('button', { name: 'Approve' })).toBeVisible();
  await expect(stack).toContainText('Needs you · 2');
  const form = stack.getByTestId('wf-question-form');
  await expect(form).toBeVisible();
  await shots(page, 'needs-you');
  await form.getByText('Staging').click();
  await form.getByTestId('wf-question-send').click();
  await expect.poll(() => answered).toEqual({ answer: 'staging' });
  // Both steps wait on the person: the Now strip lists neither (they are in the stack).
  await expect(page.getByTestId('wf-now').getByTestId('wf-now-agent')).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
});

test('a finished run leads with its Result and what each step did', async ({ page }) => {
  const wf = await createWorkflow(api, 'E2E Finished', graph());
  const run = {
    id: 'mock-done-1', workflow_id: wf, workspace_id: api.ws, status: 'success', input: {}, started_at: ago(20 * 60_000), finished_at: ago(8 * 60_000), rev: 3,
    overview: overview('succeeded', { steps_done: 4, steps_total: 4, headline: 'Done in 12m', deliverables: [{ label: 'PR #42 comment', state: 'done', detail: 'Posted' }] }),
    nodes: [
      { node_id: 'start', status: 'success', started_at: ago(20 * 60_000), duration_ms: 5, logs: [] },
      { node_id: 'a', status: 'success', started_at: ago(19 * 60_000), duration_ms: 240_000, logs: [], brief: 'Changed the retry loop to back off exponentially', thread: thread('claude'),
        human_log: [{ kind: 'answer', ask: 'Which environment?', text: 'staging', by: 'Dana', at: ago(16 * 60_000) }] },
      { node_id: 'b', status: 'success', started_at: ago(19 * 60_000), duration_ms: 300_000, logs: [], brief: 'Added 6 tests; all pass', thread: thread('codex') },
      { node_id: 'c', status: 'success', started_at: ago(10 * 60_000), duration_ms: 120_000, logs: [], brief: 'Wrote the summary', thread: thread('claude') },
    ],
  };
  await serve(page, run);
  await page.goto(`/#/workflows/${wf}/runs/${run.id}`);
  await expect(page.getByTestId('wf-run-page')).toHaveAttribute('data-state', 'succeeded', { timeout: 20_000 });
  await expect(stepPane(page)).toHaveAttribute('data-node-id', '_result');
  await expect(page.locator('[data-testid="wf-run-card"][data-kind="delivered"]')).toContainText('PR #42 comment');
  const briefs = page.getByTestId('wf-result-briefs');
  await expect(briefs).toContainText('Changed the retry loop to back off exponentially');
  await expect(briefs).toContainText('Added 6 tests; all pass');
  await shots(page, 'finished');
  // A finished step opens on its output, its brief and what people told it on top.
  await briefs.getByRole('button', { name: 'Build the change' }).click();
  await expect(page.getByTestId('wf-step-tab-output')).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('wf-step-brief')).toHaveText('Changed the retry loop to back off exponentially');
  await expect(page.getByTestId('wf-step-human-log')).toContainText('Dana answered: “staging”');
  await expectNoHorizontalOverflow(page);
});
