import { test, expect, type Page } from '@playwright/test';
import { agentStep, createWorkflow, fork, wfApi, type WfApi } from './workflowsFixture';
import { headerMenu, stepPane } from './workflowsUi';
import { expectNoHorizontalOverflow } from './helpers';

// Reaching a running step from the run page: "Message this step" only for a
// step the daemon lists in `can_steer` (Delivered / Queued, then the message
// in the step's human log), a question answered in words through the run's
// answer route when its options cannot be read, Pause naming exactly the
// steps in `pause_restarts`, and a step's usual time beside its clock. Runs
// are route mocks; the workflow definition is real.

let api: WfApi;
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
const usage = { input_tokens: 1_000, output_tokens: 200 };
const graph = () => fork([agentStep('a', 'Build the change'), agentStep('b', 'Write the tests')], agentStep('c', 'Summarize'));
const thread = (id: string) => ({ thread_id: id, runner: 'threads', provider: 'claude', turns: 1, usage });
const emptyReplay = { kind: 'snapshot', snapshot_sequence: 1, snapshot: { provider_session: null, provider_thread: null, turns: [], turn_items: [], runtime_requests: [], plans: [] } };

const session = (id: string, workspace_id: string) => ({
  id, workspace_id, provider: 'claude', title: 'Step', cwd: '/tmp/reach', status: 'running', access_mode: 'approval-required', created_by: 'root',
  created_at: ago(5 * 60_000), last_active_at: ago(1_000), last_sequence: 1, parent_id: null, meta: {}, model: null, effort: null,
  capabilities: { steer: true, images: false, files: false },
});

function overview(state: string, extra: Record<string, unknown> = {}) {
  return { rev: 3, state, headline: '', steps_done: 1, steps_total: 4, attention: [], deliverables: [], usage, time: { queued_ms: 0, waiting_ms: 0, with_you_ms: 0, working_ms: 0 }, elapsed_ms: 0, ...extra };
}

/** Serve `run` (read live from the holder, so a test can change it). */
async function serve(page: Page, hold: { run: Record<string, unknown> }): Promise<void> {
  const id = hold.run.id as string;
  let rev = 3;
  await page.route(`**/api/v1/workflow-runs/${id}`, (r) => r.fulfill({ json: { ...hold.run, rev } }));
  await page.route(`**/api/v1/workflow-runs/${id}/progress**`, (r) => r.fulfill({ json: { changed: false, rev } }));
  await page.route(`**/api/v1/workflow-runs/${id}/nodes/*`, (r) => {
    const node = (hold.run.nodes as { node_id: string }[]).find((n) => r.request().url().split('?')[0].endsWith(`/nodes/${n.node_id}`)) ?? {};
    return r.fulfill({ json: { detail_version: `v${rev}`, body: node } });
  });
  // The steps' threads: a live row each and an empty replay.
  await page.route('**/api/v1/runtime-sessions/**', (r) => {
    const url = new URL(r.request().url());
    if (url.pathname.includes('/events')) return r.fulfill({ json: emptyReplay });
    const tid = url.pathname.split('/runtime-sessions/')[1]?.split('/')[0] ?? '';
    if (r.request().method() === 'GET' && !url.pathname.slice(url.pathname.indexOf(tid) + tid.length)) return r.fulfill({ json: session(tid, hold.run.workspace_id as string) });
    return r.continue();
  });
  (hold as { bump?: () => void }).bump = () => { rev += 1; };
}

test('Message this step: only where the daemon allows it, then Delivered / Queued and the log', async ({ page }) => {
  const wf = await createWorkflow(api, 'E2E Reach steer', graph());
  const nodes = [
    { node_id: 'start', status: 'success', started_at: ago(9 * 60_000), duration_ms: 5, logs: [] },
    { node_id: 'a', status: 'running', phase: 'working', started_at: ago(4 * 60_000), logs: [], thread: thread('mock-ta'), human_log: [] as unknown[] },
    { node_id: 'b', status: 'running', phase: 'working', started_at: ago(3 * 60_000), logs: [], thread: thread('mock-tb') },
    { node_id: 'c', status: 'pending', logs: [] },
  ];
  const hold = { run: { id: 'mock-reach-1', workflow_id: wf, workspace_id: api.ws, status: 'running', input: {}, started_at: ago(9 * 60_000), rev: 3,
    overview: overview('running', { can_steer: ['a'], pause_restarts: ['b'], steps_typical_ms: { a: 10 * 60_000 } }), nodes } as Record<string, unknown> };
  await serve(page, hold);
  const steers: unknown[] = [];
  let reply: 'now' | 'queued' = 'now';
  await page.route(`**/api/v1/workflow-runs/${hold.run.id}/nodes/a/steer`, (r) => { steers.push(r.request().postDataJSON()); return r.fulfill({ json: { delivered: reply } }); });
  const pauses: string[] = [];
  page.on('request', (r) => { if (r.method() === 'POST' && r.url().endsWith('/pause')) pauses.push(r.url()); });

  // Step b: running on a thread, but not in can_steer — no composer.
  await page.goto(`/#/workflows/${wf}/runs/${hold.run.id}/b`);
  await expect(stepPane(page)).toHaveAttribute('data-node-id', 'b', { timeout: 20_000 });
  await page.getByTestId('wf-step-tab-conversation').click();
  await expect(page.getByTestId('wf-step-steer')).toHaveCount(0);

  // Step a: in can_steer — the composer, and its usual time beside the clock.
  await page.goto(`/#/workflows/${wf}/runs/${hold.run.id}/a`);
  await expect(stepPane(page)).toHaveAttribute('data-node-id', 'a', { timeout: 20_000 });
  await expect(page.locator('[data-testid="wf-step"][data-node-id="a"]').locator('..').getByTestId('wf-step-time')).toContainText('of ~10m');
  await page.getByTestId('wf-step-tab-conversation').click();
  const steer = page.getByTestId('wf-step-steer');
  await expect(steer).toBeVisible();
  await steer.getByRole('textbox').fill('Use the v2 API');
  await steer.getByRole('button', { name: 'Send' }).click();
  await expect.poll(() => steers).toEqual([{ message: 'Use the v2 API' }]);
  await expect(page.getByTestId('wf-step-steer-result')).toHaveText('Delivered');
  reply = 'queued';
  await steer.getByRole('textbox').fill('And keep the old one');
  await steer.getByRole('textbox').press('Meta+Enter');
  await expect(page.getByTestId('wf-step-steer-result')).toHaveText('Queued for the step’s next turn');

  // The daemon records the message on the step: it shows in the human log.
  nodes[1].human_log = [{ kind: 'steer', text: 'Use the v2 API', by: 'Dana', at: ago(1_000), delivered: 'now' }];
  (hold as unknown as { bump: () => void }).bump();
  await page.getByTestId('wf-step-tab-output').click();
  await expect(page.getByTestId('wf-step-human-log')).toContainText('Dana messaged: “Use the v2 API”', { timeout: 10_000 });

  // Pause names exactly the steps the daemon says restart.
  await headerMenu(page, 'Pause…');
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('Write the tests');
  await expect(dialog).not.toContainText('Build the change');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(pauses).toEqual([]);
  await expectNoHorizontalOverflow(page);
});

test('a question whose options cannot be read is answered in words through the run', async ({ page }) => {
  const wf = await createWorkflow(api, 'E2E Reach answer', graph());
  const hold = { run: { id: 'mock-reach-2', workflow_id: wf, workspace_id: api.ws, status: 'running', input: {}, started_at: ago(6 * 60_000), rev: 3,
    overview: overview('needs_you', { attention: [{ kind: 'question', text: 'Which environment?', since: ago(60_000), thread_id: 'mock-tq', request_id: 'rq9', node_id: 'a', name: 'Build the change' }] }),
    nodes: [
      { node_id: 'start', status: 'success', started_at: ago(6 * 60_000), duration_ms: 5, logs: [] },
      { node_id: 'a', status: 'running', phase: 'needs_you', started_at: ago(5 * 60_000), logs: [], thread: thread('mock-tq'), attention: { kind: 'question', text: 'Which environment?', since: ago(60_000), thread_id: 'mock-tq', request_id: 'rq9' } },
      { node_id: 'b', status: 'pending', logs: [] },
      { node_id: 'c', status: 'pending', logs: [] },
    ] } as Record<string, unknown> };
  await serve(page, hold);
  let answered: unknown = null;
  let calls = 0;
  await page.route(`**/api/v1/workflow-runs/${hold.run.id}/attention/rq9/answer`, (r) => {
    answered = r.request().postDataJSON();
    calls += 1;
    // The daemon's answer to a question that is already closed: 409.
    if (calls > 1) return r.fulfill({ status: 409, json: { error: 'the question was already answered' } });
    return r.fulfill({ json: { node_id: 'a', already: false } });
  });
  await page.goto(`/#/workflows/${wf}/runs/${hold.run.id}`);
  const words = page.getByTestId('wf-needs-you').getByTestId('wf-question-words');
  await expect(words).toBeVisible({ timeout: 20_000 });
  await words.getByRole('textbox').fill('staging');
  await words.getByTestId('wf-question-send').click();
  await expect.poll(() => answered).toEqual({ answer: 'staging' });
  // Answering a closed question says so instead of "Answer sent".
  await words.getByRole('textbox').fill('production');
  await words.getByTestId('wf-question-send').click();
  await expect(words.getByText('Already answered: this question is closed.')).toBeVisible();
  // The step that waits on the person is in the stack, not in Now.
  await expect(page.getByTestId('wf-now').getByTestId('wf-now-agent')).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
});
