// Workflow recording (X3) and its editable draft (X4), on the isolated daemon
// with a mocked Jenkins controller: nothing is recorded before opt-in, pause
// stops capture, Stop gives a local draft that performs nothing, a second
// build id replaces the recorded one in review, Close/Discard create nothing,
// Create saves an unscheduled workflow whose replay stops at the approval
// placed before the recorded outward action.
import { expect, test, type Page, type Request } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';
import { agentStep, cancelStarted, chain, createWorkflow, waitRun, wfApi, type WfApi } from './workflowsFixture';
import type { Workflow, WorkflowRun } from '../src/lib/api/types';

test.use({ serviceWorkers: 'block' });
test.setTimeout(90_000);

let api: WfApi | undefined;
let pageErrors: string[] = [];
test.afterEach(async () => {
  await cancelStarted(api);
  await api?.ctx.dispose();
  api = undefined;
  const mine = pageErrors.filter(e => !/sandboxed|operation is insecure/.test(e));
  pageErrors = [];
  expect(mine).toEqual([]);
});

async function setup(page: Page) {
  api = await wfApi('Recording ' + test.info().title.slice(0, 20));
  const ws = api.ws;
  await taskTheme(page);
  await page.addInitScript(w => {
    try {
      localStorage.setItem('otto_workspace', w);
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    } catch { /* a sandboxed frame (the run's output viewer) has no storage */ }
  }, ws);
  // The run page's output viewer is a sandboxed frame without storage; its
  // SecurityError is not this feature's. Anything else fails the test.
  const errors: string[] = [];
  page.on('pageerror', error => { errors.push(String(error.stack ?? error)); });
  pageErrors = errors;
  const controller = { id: 'kitchen-' + ws, workspace_id: ws, name: 'Kitchen CI', url: 'https://ci.example.invalid/',
    environment: 'dev', allow_private: false, created_at: '2026-12-01T00:00:00Z', updated_at: '2026-12-01T00:00:00Z' };
  const builds = [5, 4].map(n => ({ number: n, result: 'FAILURE', building: false, timestamp: Date.now() - (6 - n) * 10000, duration_ms: 7000 }));
  const jenkinsWrites: string[] = [];
  await page.route('**/api/v1/jenkins/**', route => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname.split('/controllers')[1]?.replace('/' + controller.id, '');
    const n = Number(url.searchParams.get('number'));
    const answer = (json: unknown, status = 200) => route.fulfill({ json, status });
    if (req.method() !== 'GET') { jenkinsWrites.push(req.method() + ' ' + p); return answer({}, 405); }
    if (url.pathname.endsWith('/controllers')) return answer([controller]);
    if (url.pathname.endsWith('/pins')) return answer([]);
    if (p === '') return answer(controller);
    if (p === '/jobs') return answer([{ name: 'Menu', full_name: 'Menu', kind: 'pipeline', class: 'pipeline', last_build: builds[0] }]);
    if (p === '/job') return answer({ builds, parameters: [], can_build: true });
    if (p === '/status') return answer({ queue: [], agents: { busy_executors: 0, total_executors: 2, agents: [] } });
    if (p === '/build') {
      return answer({
        detail: { ...builds.find(b => b.number === n), display_name: '#' + n, estimated_duration_ms: 30000, parameters: [], causes: [],
          branch: 'refs/remotes/origin/main', revision: null, changes: [], artifacts: [] },
        stages: { source: 'graph_view', stages: [{ id: String(n), name: 'Compile', status: 'failed', start_ms: 0, duration_ms: 800, children: [] }] },
      });
    }
    return answer({ message: 'No fixture' }, 404);
  });
  // Every write the UI sends to the daemon about workflows, runs, triggers or tasks.
  const writes: string[] = [];
  page.on('request', (req: Request) => {
    const u = new URL(req.url());
    if (req.method() !== 'GET' && /\/(workflows|workflow-runs|scheduled-tasks|triggers)\b/.test(u.pathname)) writes.push(req.method() + ' ' + u.pathname);
  });
  return { ws, controller, writes, jenkinsWrites };
}

const bar = (page: Page) => page.getByTestId('wf-rec-bar');
const hash = (page: Page, h: string) => page.evaluate(x => { window.location.hash = x; }, h);

async function openNew(page: Page) {
  await hash(page, '#/workflows/all');
  const modal = page.getByTestId('wf-new-workflow');
  // The route is still settling right after the hash moves: retry the click.
  await expect(async () => {
    if (!await modal.isVisible()) await page.getByRole('button', { name: 'New workflow', exact: true }).first().click({ timeout: 2000 });
    await expect(modal).toBeVisible({ timeout: 2000 });
  }).toPass({ timeout: 20_000 });
  return modal;
}

async function startRecording(page: Page) {
  await openNew(page);
  await page.getByTestId('wf-rec-start').click();
  const ask = page.getByRole('dialog', { name: 'Record a workflow?' });
  await expect(ask).toContainText('Never keystrokes, typed text, secrets');
  await expect(ask).toContainText('Opening a Jenkins build');
  await taskEvidence(page, 'opt-in');
  await ask.getByRole('button', { name: 'Start recording' }).click();
  await expect(bar(page)).toBeVisible();
  await expect(bar(page)).toContainText('Recording');
}

async function openBuild(page: Page, n: number) {
  const build = page.getByTestId('jk-build');
  if (await build.count() && await build.getAttribute('data-number') !== String(n)) {
    await page.getByTestId('jk-build-pick').click();
    await page.getByRole('menuitemcheckbox', { name: new RegExp('#' + n) }).click();
  }
  await expect(build).toHaveAttribute('data-number', String(n), { timeout: 20_000 });
}

test('failed build → draft; second build id on review; Close and Discard create nothing', async ({ page }) => {
  const { ws, writes, jenkinsWrites } = await setup(page);
  // Looked at before opting in: never recorded.
  await page.goto('/#/ci');
  await openBuild(page, 5);
  await hash(page, '#/workflows');
  await expect(page.getByTestId('page-header')).toContainText('Workflows');
  expect(await page.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith('otto.workflowRecording')))).toEqual([]);

  // Opt-in, then nothing is recorded until something happens.
  await startRecording(page);
  await expect(page.getByTestId('wf-rec-count')).toHaveText('0 actions');
  await taskEvidence(page, 'recording-empty', true);

  await hash(page, '#/ci');
  await openBuild(page, 5);
  await expect(bar(page)).toContainText('Opened build #5 of Menu');
  await taskEvidence(page, 'recording-build', true);

  // Pause: a different build opened now is not recorded — and resuming on it
  // does not record it either (the state on screen is not an action).
  await bar(page).getByRole('button', { name: 'Pause' }).click();
  await expect(bar(page)).toHaveAttribute('data-state', 'paused');
  await expect(bar(page)).toContainText('Recording paused');
  const before = await page.getByTestId('wf-rec-count').textContent();
  await openBuild(page, 4);
  await taskEvidence(page, 'recording-paused');
  await bar(page).getByRole('button', { name: 'Resume' }).click();
  await expect(bar(page)).toHaveAttribute('data-state', 'recording');
  await expect(page.getByTestId('wf-rec-count')).toHaveText(before!);
  await expect(bar(page)).toContainText('Opened build #5 of Menu');
  await openBuild(page, 5);
  await expect(page.getByTestId('wf-rec-count')).toHaveText(before!);

  // Stop → a local, reviewable draft. Nothing was written anywhere.
  await bar(page).getByRole('button', { name: 'Stop' }).click();
  await expect(bar(page)).toHaveCount(0);
  const review = page.getByTestId('wf-rec-review');
  await expect(review).toBeVisible();
  await expect(review).toContainText('nothing has been sent, saved or run');
  const param = page.getByTestId('wf-rec-param-build');
  await expect(param).toHaveValue('5');
  await expect(page.getByTestId('wf-rec-step-s1')).toContainText('Investigate build of Menu');
  await expect(page.getByTestId('wf-rec-preview')).toContainText('Investigate build #5 of Menu');
  await expect(page.getByTestId('wf-rec-permissions')).toContainText('Read Jenkins builds on controller');
  await expect(review).toContainText(/Removed \d+ incidental step/);
  const stored = await page.evaluate(() => Object.entries(localStorage).filter(([k]) => k.startsWith('otto.workflowRecording')).map(([, v]) => v).join(''));
  expect(stored).toContain('"build.open"');
  expect(stored).not.toContain('"number":4');
  await taskEvidence(page, 'review', true);

  // A second build id replaces the first.
  await param.fill('4');
  await expect(page.getByTestId('wf-rec-preview')).toContainText('Investigate build #4 of Menu');
  await expect(page.getByTestId('wf-rec-preview')).not.toContainText('#5');
  await param.fill('4x');
  await page.getByTestId('wf-rec-create').click();
  await expect(page.getByTestId('wf-rec-error')).toContainText('Use a build number like 42');
  await param.fill('4');
  await taskEvidence(page, 'review-build-4', true);

  // Close: no workflow, no run, no trigger, no task. The draft stays.
  await page.getByRole('dialog', { name: 'Review recorded workflow' }).locator('button.btn', { hasText: /^Close$/ }).click();
  await expect(review).toHaveCount(0);
  expect(writes).toEqual([]);
  expect(jenkinsWrites).toEqual([]);
  expect(await api!.get<Workflow[]>('/workspaces/' + ws + '/workflows')).toEqual([]);
  expect(await api!.get<unknown[]>('/workspaces/' + ws + '/scheduled-tasks')).toEqual([]);

  // Reopen from New workflow, then Discard: gone, still nothing created.
  await hash(page, '#/workflows');
  await openNew(page);
  await page.getByTestId('wf-rec-open-draft').click();
  await expect(page.getByTestId('wf-rec-param-build')).toHaveValue('5');
  await page.getByRole('button', { name: 'Discard draft…' }).click();
  await expect(page.getByTestId('wf-rec-discard-ask')).toContainText('Nothing was sent, saved or run');
  await page.getByTestId('wf-rec-discard-yes').click();
  await expect(page.getByTestId('wf-rec-review')).toHaveCount(0);
  await openNew(page);
  await expect(page.getByTestId('wf-rec-start')).toBeVisible();
  await expect(page.getByTestId('wf-rec-open-draft')).toHaveCount(0);
  expect(writes).toEqual([]);
  expect(await api!.get<Workflow[]>('/workspaces/' + ws + '/workflows')).toEqual([]);
});

test('a blocked draft write pauses without losing the last build and Stop can retry', async ({ page }) => {
  const { writes } = await setup(page);
  await page.goto('/#/workflows');
  await startRecording(page);
  await hash(page, '#/ci');
  await openBuild(page, 5);
  await page.evaluate(() => {
    const save = Storage.prototype.setItem;
    Storage.prototype.setItem = function (key, value) {
      if (key.startsWith('otto.workflowRecording')) {
        Storage.prototype.setItem = save;
        throw new DOMException('Fixture full', 'QuotaExceededError');
      }
      return save.call(this, key, value);
    };
  });
  await openBuild(page, 4);
  const stop = bar(page).getByRole('button', { name: 'Stop' });
  await stop.click();
  await expect(bar(page)).toHaveAttribute('data-state', 'paused');
  await expect(bar(page)).toContainText('Draft not saved');
  await expect(page.getByTestId('wf-rec-review')).toHaveCount(0);
  await taskEvidence(page, 'recording-retry', true);
  await page.setViewportSize({ width: 360, height: 640 });
  const navigation = page.getByRole('navigation', { name: 'Primary' });
  await expect(navigation).toBeVisible();
  await expectFullyInViewport(page, bar(page));
  await expect.poll(async () => {
    const controls = await bar(page).boundingBox();
    const nav = await navigation.boundingBox();
    return !!controls && !!nav && controls.y + controls.height <= nav.y;
  }).toBe(true);
  for (const name of ['Resume', 'Stop', 'Discard']) {
    await bar(page).getByRole('button', { name }).click({ trial: true });
  }
  await stop.click();
  await expect(page.getByTestId('wf-rec-preview')).toContainText('Investigate build #4');
  await expect(bar(page)).toHaveCount(0);
  expect(writes).toEqual([]);
});

test('Discard while recording keeps nothing; a reload ends the recording', async ({ page }) => {
  await setup(page);
  await page.goto('/#/workflows');
  await startRecording(page);
  await hash(page, '#/ci');
  await openBuild(page, 5);
  await expect(bar(page)).toContainText('Opened build #5');
  await bar(page).getByRole('button', { name: 'Discard' }).click();
  await page.getByRole('dialog', { name: 'Discard the recording?' }).getByRole('button', { name: 'Discard recording' }).click();
  await expect(bar(page)).toHaveCount(0);
  expect(await page.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith('otto.workflowRecording')))).toEqual([]);
  await hash(page, '#/workflows');
  await startRecording(page);
  await page.reload();
  await expect(page.getByTestId('page-header')).toContainText('Workflows');
  await expect(bar(page)).toHaveCount(0);
});

test('outward action → approval gate; Create opens the editor; replay stops for approval', async ({ page }) => {
  const { ws, writes } = await setup(page);
  const target = await createWorkflow(api!, 'Release notes', chain(agentStep('one', 'Draft notes')));
  await page.goto('/#/workflows');
  await startRecording(page);
  await hash(page, '#/ci');
  await openBuild(page, 5);
  await expect(bar(page)).toContainText('Opened build #5 of Menu');
  // An outward action Otto sends with a receipt: start a run from the Run… form.
  await hash(page, '#/workflows/' + target);
  await page.getByTestId('page-header').first().getByRole('button', { name: 'Run…' }).click();
  await page.getByTestId('wf-start-run').click();
  await expect(page).toHaveURL(/\/runs\//);
  await expect(bar(page)).toContainText('Started workflow ' + target);
  await bar(page).getByRole('button', { name: 'Stop' }).click();

  const review = page.getByTestId('wf-rec-review');
  await expect(page.getByTestId('wf-rec-step-s2')).toContainText('Outward · stops for approval');
  await expect(page.getByTestId('wf-rec-unsupported')).toContainText('Start workflow ' + target);
  await expect(page.getByTestId('wf-rec-preview')).toContainText('Stops for your approval: Start workflow ' + target);
  await page.getByTestId('wf-rec-param-build').fill('4');
  await taskEvidence(page, 'review-outward', true);
  const before = writes.length;
  await page.getByTestId('wf-rec-create').click();
  await expect(review).toHaveCount(0);
  await expect(page).toHaveURL(/#\/workflows\/[^/]+$/);
  const id = new URL(page.url()).hash.split('/')[2];
  expect(id).not.toBe(target);
  expect(writes.slice(before)).toEqual(['POST /api/v1/workspaces/' + ws + '/workflows']);
  await taskEvidence(page, 'editor');

  const wf = await api!.get<Workflow>('/workflows/' + id);
  expect(wf.graph.nodes.map(n => n.kind)).toEqual(['manual_trigger', 'agent_prompt', 'human_approval', 'log']);
  const inputs = (wf.graph.nodes[0].params as { inputs: { key: string; hint: string }[] }).inputs;
  expect(inputs.map(i => i.key)).toEqual(['build']);
  expect(inputs[0].hint).toContain('reviewed: #4');
  expect(await api!.get<unknown[]>('/workflows/' + id + '/triggers')).toEqual([]);
  expect((await api!.get<{ workflow_id?: string }[]>('/workspaces/' + ws + '/scheduled-tasks')).filter(t => t.workflow_id === id)).toEqual([]);
  expect(await api!.get<unknown[]>('/workflows/' + id + '/runs?summary=true')).toEqual([]);

  // Replay with another build: it stops at the approval, never past it.
  const run = await api!.post<{ id: string }>('/workflows/' + id + '/run', { input: { build: '4' } });
  const parked = await waitRun(api!, run.id, (r: WorkflowRun) => !!r.waiting_approval || r.status === 'error');
  expect(parked.waiting_approval).toBe(true);
  expect(parked.approval_node_id).toBe('s2-approve');
  await api!.post('/workflow-runs/' + run.id + '/cancel');
});
