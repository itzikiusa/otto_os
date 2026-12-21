import { expect, test, type Page } from '@playwright/test';
import { mockMachineStatus } from '../src/lib/api/mock-machine';
import type { WorkflowGraph } from '../src/lib/api/types';
import { expectFullyInViewport } from './helpers';
import { headerMenu, openEditor, openRun, openStartForm, saveEditor, selectStep } from './workflowsUi';

// Run the Svelte editor and run page against a per-test in-memory API.
// No request, approval, WebSocket or workflow can reach a real daemon.
test.use({ serviceWorkers: 'block', storageState: { cookies: [], origins: [] }, reducedMotion: 'reduce' });

test.afterEach(async ({ page }) => {
  expect(await page.pageErrors()).toEqual([]);
});

type Kind = 'condition' | 'check' | 'human_approval';
type Mode = 'approve' | 'stop' | 'route' | 'expired' | 'other' | 'conflict' | 'offline';
const custom = 'input.score >= 80 && output.result == true';
const user = { id: 'sam', username: 'sam', display_name: 'Sam', is_root: true };
const workspace = { id: 'sample', name: 'Sample project', my_role: 'admin', settings: {}, root_path: '/sample' };

async function fixture(page: Page, kind: Kind, scheme: 'dark' | 'light', mode: Mode = 'stop') {
  const started_at = new Date().toISOString();
  const approval = kind === 'human_approval';
  const routing = mode === 'route' || mode === 'approve';
  const graph: WorkflowGraph = {
    nodes: [
      { id: 'start', kind: 'manual_trigger', name: 'Start', x: 160, y: 0, params: {} },
      { id: 'gate', kind, name: 'Release check', x: 160, y: 160, params: approval ? (routing ? { route_rejection: true } : {}) : { expr: 'passed == true' } },
      { id: 'yes', kind: 'channel_notify', name: 'Notify team', x: 0, y: 320, params: { channel: 'slack', message: 'Ready for review' }, retry: { max_attempts: 1, backoff_ms: 1000, factor: 2 } },
      { id: 'no', kind: 'delay', name: 'Wait for changes', x: 320, y: 320, params: { ms: 1000 } },
    ],
    edges: [
      { id: 'first', source: 'start', target: 'gate' },
      { id: 'release', source: 'gate', target: 'yes', condition: approval ? 'output.approved == true' : kind === 'check' ? 'verdict == "achieved"' : 'result == true' },
      { id: 'hold', source: 'gate', target: 'no', condition: approval ? 'output.approved == false' : custom },
    ],
  };
  const workflow = { id: 'release', graph, workspace_id: workspace.id, name: 'Release review', version: 1,
    created_by: user.id, instructions: '', description: '', created_at: started_at, updated_at: started_at };
  const request = { id: 'approval-1', generation: 1, owner_name: mode === 'other' ? 'Robin' : user.display_name,
    owner_id: mode === 'other' ? 'robin' : user.id, route_rejection: routing, deadline_ms: Date.now() + (mode === 'expired' ? -1 : 600000) };
  const run = { id: 'run-1', workflow_id: workflow.id, workflow_version: 1, workspace_id: workspace.id, started_at, input: {}, rev: 1,
    waiting_approval: true, approval_node_id: 'gate', status: 'running',
    nodes: graph.nodes.map(({ id }, i) => ({ node_id: id, logs: [], status: ['success', 'running'][i] ?? 'pending',
      ...(i === 1 ? { detail_version: 'detail-1', has_output: true } : {}) })) };
  const writes: string[] = [];
  const decisions: unknown[] = [];
  await page.addInitScript((scheme) => {
    localStorage.setItem('otto_token', 'fixture');
    localStorage.setItem('otto_base', location.origin);
    localStorage.setItem('otto_workspace', 'sample');
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_rail_expanded', '0');
  }, scheme);
  await page.routeWebSocket('**/ws/**', () => {});
  await page.route('**/api/v1/**', async route => {
    const req = route.request();
    const path = new URL(req.url()).pathname.slice('/api/v1'.length);
    if (req.method() !== 'GET' && path.includes('workflow')) writes.push(path);
    if (path === '/workflows/release' && req.method() === 'PATCH') {
      workflow.graph = req.postDataJSON().graph;
      workflow.version++;
    }
    if (path === '/workflow-runs/run-1/approve') {
      decisions.push(req.postDataJSON());
      if (mode === 'conflict') return route.fulfill({ status: 409, json: { code: 'conflict', message: 'Request expired' } });
      if (mode === 'offline') return route.abort('failed');
      const { approved, note } = req.postDataJSON();
      return route.fulfill({ json: approved ? { approved, approved_by: user.id } : { approved, rejected_by: user.id, note } });
    }
    const responses: Record<string, unknown> = {
      '/machine/status': mockMachineStatus('calm'),
      '/meta': { version: '1.0', api_version: 1, needs_onboarding: false, network_listener: false, tools: [], providers: ['shell'] },
      '/auth/me': { user, real_user: user, impersonating: false },
      '/workspaces': [workspace], '/settings': {}, '/capabilities': { capabilities: {} },
      '/workspaces/sample/members': [{ user_id: 'robin', username: 'robin', display_name: 'Robin', role: 'editor' }],
      '/workspaces/sample/workflows': [workflow], '/workflows/release': workflow,
      '/workflows/node-types': graph.nodes.map(({ kind }) => ({ kind, label: kind, category: 'Flow', inputs: 1, outputs: 1 })),
      '/workflows/release/versions/1': workflow,
      '/workflows/release/validate': { valid: true, issues: [] },
      '/workflow-runs/run-1': run,
      '/workflow-runs/run-1/nodes/gate': { detail_version: 'detail-1', body: { ...run.nodes[1], output: { approval_request: request } } },
      '/workflow-runs/run-1/progress': { rev: 1, changed: false },
    };
    return route.fulfill({ json: responses[path] ?? [] });
  });
  return { workflow, decisions, writes };
}

async function capture(page: Page, label: string) {
  const dir = process.env.OTTO_WORKFLOW_EVIDENCE;
  if (dir) await page.screenshot({ path: `${dir}/qa_workflow_${test.info().project.name}_${label}.png`, animations: 'disabled' });
}

async function edge(page: Page, target: string) {
  await page.getByRole('button', { name: new RegExp(`^Connection from Release check to ${target}`) }).press('Enter');
  const inspector = page.getByTestId('wf-edge-inspector');
  await expect(inspector.getByTestId('wf-edge-route')).toContainText(target);
  return inspector;
}

async function expectDistinctLabels(page: Page) {
  const labels = page.getByTestId('wf-editor-canvas').locator('.ec-pill rect');
  await expect(labels).toHaveCount(2);
  const [first, second] = await labels.evaluateAll(nodes => nodes.map(n => n.getBoundingClientRect()).sort((a, b) => a.x - b.x));
  expect(first.right).toBeLessThan(second.left);
}

async function saveAndReload(page: Page) {
  const saved = page.waitForResponse(r => r.request().method() === 'PATCH' && r.url().endsWith('/workflows/release'));
  await saveEditor(page);
  expect((await saved).ok()).toBe(true);
  await expect(page.getByText('Saved', { exact: true }).first()).toBeVisible();
  await page.reload();
  await expect(page.getByTestId('wf-editor-canvas')).toBeVisible();
}

for (const kind of ['condition', 'check'] as const) {
  test(`${kind} presets round-trip, preserve input scope and choose the right rehearsal path`, async ({ page }) => {
    test.skip(page.viewportSize()!.width < 1025, 'Connections are edited on desktop');
    const scheme = kind === 'condition' ? 'light' : 'dark';
    const { workflow, writes } = await fixture(page, kind, scheme);
    await openEditor(page, workflow.id);
    const yes = await edge(page, 'Notify team');
    await expectDistinctLabels(page);
    await expect(yes.getByTestId('wf-edge-review')).toBeVisible();
    await capture(page, `legacy-${scheme}`);
    await yes.getByRole('button', { name: 'Yes' }).click();
    const no = await edge(page, 'Wait for changes');
    await expect(no.getByTestId('wf-edge-condition')).toHaveValue(custom);
    await expect(no.getByTestId('wf-edge-review')).toHaveCount(0);
    await no.getByRole('button', { name: 'No' }).click();
    await saveAndReload(page);
    const expressions = kind === 'condition' ? ['output.result == true', 'output.result == false']
      : ['output.verdict == "achieved"', 'output.verdict == "continue" || output.verdict == "blocked"'];
    expect(workflow.graph.edges.slice(1).map(e => e.condition)).toEqual(expressions);
    if (kind === 'condition') expect(workflow.graph.nodes[1].params).toEqual({ expr: 'passed == true' });
    for (const [i, target] of ['Notify team', 'Wait for changes'].entries()) {
      const inspector = await edge(page, target);
      await expect(inspector.getByTestId('wf-edge-condition')).toHaveValue(expressions[i]);
      await expect(inspector.getByRole('button', { name: i ? 'No' : 'Yes' })).toHaveAttribute('aria-pressed', 'true');
    }
    await capture(page, `presets-${scheme}`);
    const start = await openStartForm(page);
    await start.getByRole('button', { name: 'Rehearse…' }).click();
    const preview = page.getByTestId('wf-rehearsal');
    const cases = kind === 'condition' ? [[true, 'yes'], [false, 'no'], [undefined, 'no']] as const
      : [['achieved', 'yes'], ['continue', 'no'], ['blocked', 'no'], [undefined, 'neither']] as const;
    for (const [value, expected] of cases) {
      const scenario = kind === 'condition' ? { input: { passed: value }, outputs: {} } : { input: {}, outputs: { gate: { verdict: value } } };
      await preview.getByRole('textbox').fill(JSON.stringify(scenario, null, 2));
      await expect(preview.getByText(/→ Notify team/)).toContainText(expected === 'yes' ? 'selected' : 'skipped');
      await expect(preview.getByText(/→ Wait for changes/)).toContainText(expected === 'no' ? 'selected' : 'skipped');
      await expect(preview.getByRole('status').filter({ hasText: 'before retries' })).toContainText(new RegExp(`up to ${expected === 'yes' ? 1 : 0} operations? before retries`));
    }
    await capture(page, `rehearsal-${scheme}`);
    expect(writes.filter(path => !path.endsWith('/validate'))).toEqual(['/workflows/release']);
  });
}

test('approval editor persists owner, timeout and explicit denial routing', async ({ page }) => {
  test.skip(page.viewportSize()!.width < 1025, 'Connections are edited on desktop');
  const { workflow } = await fixture(page, 'human_approval', 'dark');
  await openEditor(page, workflow.id);
  await selectStep(page, 'gate');
  const policy = page.getByLabel('On denial');
  await expect(policy).toHaveValue('stop');
  await policy.selectOption('route');
  await page.getByLabel('Approval owner').selectOption('robin');
  await page.getByLabel('Expires after (seconds)').fill('900');
  await policy.focus();
  await capture(page, 'owner-dark');
  await saveAndReload(page);
  expect(workflow.graph.nodes[1].params).toMatchObject({ route_rejection: true, approval_owner_id: 'robin', timeout_s: 900 });
  await selectStep(page, 'gate');
  await expect(policy).toHaveValue('route');
  const denial = await edge(page, 'Wait for changes');
  await expect(denial.getByRole('button', { name: 'output.approved == false' })).toHaveAttribute('aria-pressed', 'true');
  await expectDistinctLabels(page);
  await capture(page, 'denial-edge-dark');
});

for (const mode of ['approve', 'stop', 'route', 'expired', 'other', 'conflict', 'offline'] as const) {
  test(`approval request handles ${mode}`, async ({ page }) => {
    const scheme = ['route', 'expired', 'conflict'].includes(mode) ? 'dark' : 'light';
    const { workflow, decisions } = await fixture(page, 'human_approval', scheme, mode);
    await openRun(page, workflow.id, 'run-1');
    const card = page.getByTestId('wf-run-card');
    const deny = card.getByRole('button', { name: 'Deny…' });
    const approve = card.getByRole('button', { name: 'Approve', exact: true });
    await expect(card.getByTestId('wf-approval-owner')).toContainText(mode === 'other' ? 'Robin' : 'You');
    if (mode === 'other') await expect(page.getByTestId('wf-run-headline')).toHaveText('Waiting for Robin');
    if (page.viewportSize()!.width >= 1025) {
      const preview = page.getByTestId('wf-step-pane');
      await expect(preview.locator('dd')).toHaveText(['Notify team', mode === 'route' || mode === 'approve' ? 'Wait for changes' : 'Stop the run']);
      await expect(preview.getByText('Request details')).toBeVisible();
    }
    await capture(page, `${mode}-${scheme}`);
    if (mode === 'expired' || mode === 'other') {
      await expect(card).toContainText(mode === 'other' ? 'Only the assigned owner' : 'Approval expired');
      await expect(approve).toBeDisabled();
      await expect(deny).toBeDisabled();
      expect(decisions).toEqual([]);
      return;
    }
    if (mode === 'approve') {
      await approve.click();
      await expect(page.getByText(/Approved — run resuming/).first()).toBeVisible();
      expect(decisions).toEqual([{ approved: true, node_id: 'gate', expected_detail_version: 'detail-1' }]);
    } else if (mode === 'stop' || mode === 'route') {
      await deny.click();
      const sheet = page.getByRole('dialog', { name: 'Deny request' });
      await expectFullyInViewport(page, sheet);
      await expect(sheet).toContainText(mode === 'route' ? 'denial connections' : 'stops');
      await sheet.getByRole('textbox').fill('Needs a second review');
      await capture(page, `${mode}-sheet-${scheme}`);
      expect(decisions).toEqual([]);
      await sheet.getByRole('button', { name: 'Deny', exact: true }).click();
      await expect(page.getByText(mode === 'route' ? /Denied — following/ : /Denied — the run will stop/).first()).toBeVisible();
      expect(decisions).toEqual([{ approved: false, node_id: 'gate', expected_detail_version: 'detail-1', note: 'Needs a second review' }]);
    } else {
      await approve.click();
      await expect(page.getByText(/Couldn’t record the approval/).first()).toBeVisible();
      await expect(page.getByTestId('wf-run-page')).toHaveAttribute('data-state', 'needs_you');
      if (mode === 'conflict') {
        await expect(approve).toBeDisabled();
        await expect(deny).toBeDisabled();
      }
      await capture(page, `${mode}-failure-${scheme}`);
      expect(decisions).toEqual([{ approved: true, node_id: 'gate', expected_detail_version: 'detail-1' }]);
    }
  });
}

// A pinned run with a changed-to-null field, a retried notification and a skipped branch.
test('redacted sample, selected-step rehearsal and recorded decisions agree', async ({ page }) => {
  test.skip(page.viewportSize()!.width < 1025, 'Uses the desktop editor');
  const { workflow, writes } = await fixture(page, 'condition', 'light');
  workflow.graph.edges[1].condition = 'output.result == true';
  workflow.graph.edges[2].condition = 'output.result == false';
  const input = { passed: true, reviewer: 'fixture-name', token: 'fixture-token' };
  const started_at = new Date(Date.now() - 10000).toISOString();
  const recorded = {
    id: 'previous', started_at, finished_at: new Date().toISOString(), status: 'success',
    workflow_id: workflow.id, workflow_version: workflow.version, workspace_id: workspace.id, input,
    nodes: [
      { node_id: 'start', logs: [], status: 'success', output: input },
      { node_id: 'gate', logs: ['edge → yes matched [release]', 'edge → no not taken (output.result == false)'],
        status: 'success', output: { result: true, reviewer: null } },
      { node_id: 'yes', logs: [], status: 'success', attempts: 2, output: { ok: true } },
      { node_id: 'no', logs: [], status: 'skipped' },
    ],
  };
  await page.route('**/workflows/release/runs?summary=true', route => route.fulfill({ json: [{ id: recorded.id, started_at, status: 'success' }] }));
  await page.route('**/workflow-runs/previous', route => route.fulfill({ json: recorded }));
  await openEditor(page, workflow.id);
  const form = await openStartForm(page);
  await form.getByRole('button', { name: 'Rehearse…' }).click();
  const preview = page.getByTestId('wf-rehearsal');
  await preview.getByLabel('Start from').selectOption('gate');
  await preview.getByRole('button', { name: 'Use redacted sample' }).click();
  const text = preview.getByRole('textbox');
  await expect(text).toHaveValue(/"passed": true/);
  const sample = JSON.parse(await text.inputValue());
  expect(sample.input).toEqual({ passed: true, reviewer: '[replace]' });
  await expect(preview).toContainText('selected → Notify team');
  await expect(preview).toContainText('1 operation before retries');
  await expect(preview).toContainText('2 with retries');
  await capture(page, 'sample-light');
  sample.input.passed = false;
  await text.fill(JSON.stringify(sample));
  await expect(preview).toContainText('skipped → Notify team');
  await expect(preview).toContainText('selected → Wait for changes');
  await expect(preview).toContainText('0 operations before retries');
  await openRun(page, workflow.id, recorded.id);
  await expect(page.getByTestId('wf-run-page')).toHaveAttribute('data-state', 'succeeded');
  await headerMenu(page, /Inspect branches/);
  const evidence = page.getByTestId('wf-run-evidence');
  await expect(evidence).toContainText('1 retry');
  await expect(evidence).toContainText('1 external step');
  await expect(evidence).toContainText('Skipped');
  await expect(evidence).toContainText('output.result is true');
  await expect(evidence).toContainText('$.reviewer');
  await expect(evidence).toContainText('Changed to null');
  await evidence.getByText('External steps', { exact: true }).click();
  await expect(evidence).toContainText('2 attempts');
  await capture(page, 'branch-summary-light');
  expect(writes.filter(path => !path.endsWith('/validate'))).toEqual([]);
});

test('pausing a trigger warns for this workflow only and preserves admitted runs', async ({ page }) => {
  test.skip(page.viewportSize()!.width < 1025, 'Uses the desktop inspector');
  const { workflow, writes } = await fixture(page, 'human_approval', 'light');
  const created_at = new Date().toISOString();
  const trigger = { id: 'morning', workflow_id: workflow.id, kind: 'schedule', revision: 2, enabled: true,
    created_at, spec: { cadence: 'cron', expr: '0 9 * * 1-5', timezone: 'UTC' } };
  const runs = [workflow.id, 'unrelated'].map(id => ({
    run_id: 'pending-' + id, workflow_id: id, workspace_id: workspace.id, workflow_name: id,
    status: 'running', waiting_approval: true, started_at: created_at, nodes_total: 4, nodes_done: 1,
  }));
  await page.route('**/workspaces/sample/workflow-runs/active', route => route.fulfill({ json: runs }));
  await page.route('**/workflows/release/triggers', route => route.fulfill({ json: [trigger] }));
  const patches: unknown[] = [];
  await page.route('**/workflow-triggers/morning', route => {
    patches.push(route.request().postDataJSON());
    trigger.enabled = false;
    return route.fulfill({ json: trigger });
  });
  await openEditor(page, workflow.id);
  await page.getByRole('tab', { name: 'Triggers' }).click();
  const toggle = page.getByRole('switch', { name: 'Enable Schedule trigger' });
  await toggle.click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('1 run is waiting for approval');
  await expect(dialog).toContainText('Existing runs stay active');
  await capture(page, 'pause-warning-light');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(patches).toEqual([]);
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await page.getByRole('button', { name: 'Pause all…' }).click();
  await expect(dialog).toContainText('1 run is waiting for approval');
  await dialog.getByRole('button', { name: 'Pause triggers' }).click();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  expect(patches).toEqual([{ enabled: false, expected_revision: 2 }]);
  expect(writes.filter(path => path.includes('/workflow-runs/'))).toEqual([]);
});
