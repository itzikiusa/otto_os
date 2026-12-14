// Companion workflow gate with two real UI clients and a synthetic responder.
// Both requests are held until both clients show busy controls. No workflow
// executes. The fake responder supplies the conflict, the UI must reconcile it.
import { expect, test, type BrowserContext, type Route, type WebSocketRoute } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { chain, node } from './workflowsFixture';
import { openRun, stepRow } from './workflowsUi';
import { taskEvidence, taskTheme } from './task-evidence';

const now = new Date().toISOString();
const workspace = { id: '01ARZ3NDEKTSV4RRFFQ69G5FAV', name: 'Local example', root_path: '/fixture/example', my_role: 'admin', settings: {} };
const user = { id: 'fixture', username: 'fixture', display_name: 'Reviewer', is_root: true };
const workflow = {
  id: 'companion-check', workspace_id: workspace.id, name: 'Local checkpoint', version: 1,
  graph: chain(node('gate', 'human_approval', 'Check local example'), node('done', 'log', 'Local check finished')),
  created_by: user.id, created_at: now, updated_at: now,
};
const runId = 'companion-run';
const runPath = '/workflow-runs/' + runId;
const endpoint = runPath + '/approve';

function snapshot(done: boolean) {
  return {
    id: runId, workflow_id: workflow.id, workspace_id: workspace.id, workflow_version: 1,
    status: done ? 'success' : 'running', waiting_approval: !done, approval_node_id: done ? null : 'gate',
    rev: done ? 2 : 1, started_at: now, finished_at: done ? now : null, resume_attempts: 0,
    input: null, checkpoints: [], checkpoint_rev: 0, checkpoint_generation: 0,
    nodes: workflow.graph.nodes.map(({ id }, index) => ({
      node_id: id, step_no: index + 1, status: done || id === 'start' ? 'success' : id === 'gate' ? 'running' : 'pending',
      logs: [], sessions: [], attempts: 1, has_output: false, detail_version: id + (done ? '-2' : '-1'),
    })),
  };
}

type Client = 'desktop' | 'phone';
test('two companion views race for one gate and the stale view reconciles without retrying', async ({ browser, baseURL }, info) => {
  test.setTimeout(90_000);
  const origin = new URL(baseURL!).origin;
  const attempts: { client: Client; body: unknown }[] = [];
  const held = new Map<Client, Route>();
  const rejected: string[] = [];
  const errors: string[] = [];
  const reads: { client: Client; path: string; rev: number }[] = [];
  let settled = false;

  async function mount(context: BrowserContext, client: Client) {
    const page = await context.newPage();
    page.on('pageerror', error => errors.push(client + ': ' + error.message));
    await taskTheme(page);
    await page.addInitScript(id => Object.assign(localStorage, {
      otto_base: location.origin, otto_token: 'fixture', otto_workspace: id,
      otto_firstrun_dismissed: '1', otto_bar_pref: 'hidden',
    }), workspace.id);
    let events: WebSocketRoute | undefined;
    await context.routeWebSocket(/.*/, socket => {
      if (new URL(socket.url()).pathname === '/ws/events') events = socket;
    });
    await context.route('**/*', route => {
      const req = route.request();
      const url = new URL(req.url());
      const method = req.method();
      const refuse = () => {
        rejected.push(client + ' ' + method + ' ' + url.pathname);
        return route.abort();
      };
      if (url.origin !== origin) return refuse();
      if (!url.pathname.startsWith('/api/v1/')) return method === 'GET' ? route.continue() : refuse();
      const path = url.pathname.slice('/api/v1'.length);
      const send = (json: unknown) => route.fulfill({ json });
      if (method === 'POST' && path === endpoint) {
        attempts.push({ client, body: req.postDataJSON() });
        if (held.has(client)) return refuse();
        held.set(client, route);
        return;
      }
      if (method !== 'GET') return refuse();
      if (path === '/meta') return send({ needs_onboarding: false, version: 'fixture', tools: [], providers: [] });
      if (path === '/auth/me') return send({ user, real_user: user });
      if (path === '/auth/capabilities') return send({ capabilities: {} });
      if (path === '/machine/status') return send({
        queued: [], busy: false, low_disk: false, cores: 8, load1: 1,
        background_live: 0, background_max_live: 6, memory_pressure: 'normal', disk_free_bytes: 10 ** 11,
      });
      if (path === '/workspaces') return send([workspace]);
      if (path === '/workspaces/' + workspace.id + '/workflows') return send([workflow]);
      if (path === '/workflows/' + workflow.id || path === '/workflows/' + workflow.id + '/versions/1') return send(workflow);
      if (path.startsWith(runPath + '/nodes/')) {
        const run = snapshot(settled);
        const body = run.nodes.find(n => path === runPath + '/nodes/' + n.node_id);
        return body ? send({ body, detail_version: body.detail_version, rev: run.rev }) : refuse();
      }
      if (path === runPath || path === runPath + '/progress') {
        const run = snapshot(settled);
        reads.push({ client, path, rev: run.rev });
        if (path === runPath) return send(run);
        return send(Number(url.searchParams.get('after_rev')) === run.rev
          ? { changed: false, rev: run.rev }
          : { changed: true, rev: run.rev, run: { ...run, summary: true } });
      }
      if (path.endsWith('/thread-flows')) return send({ runs: [] });
      return send([]);
    });
    const view = await openRun(page, workflow.id, runId);
    const card = view.locator('[data-testid="wf-run-card"][data-kind="approval"]');
    await expect(card).toContainText('Check local example');
    const approve = card.getByRole('button', { name: 'Approve', exact: true });
    await expect(approve).toBeEnabled();
    await expect.poll(() => !!events).toBe(true);
    return { page, view, card, approve, client, events: events! };
  }

  const options = { baseURL, serviceWorkers: 'block' as const, storageState: { cookies: [], origins: [] } };
  const desktop = await browser.newContext({ ...options, viewport: { width: 1440, height: 900 } });
  const phone = await browser.newContext({ ...options, viewport: { width: 390, height: 844 } });
  try {
    const [a, b] = await Promise.all([mount(desktop, 'desktop'), mount(phone, 'phone')]);
    expect(attempts).toEqual([]);
    const responses = [a, b].map(({ page }) => page.waitForResponse(res => res.url().endsWith(endpoint)));
    await Promise.all([a.approve.press('Enter'), b.approve.click()]);
    await expect.poll(() => held.size).toBe(2);
    for (const { card } of [a, b]) {
      await expect(card.getByRole('button', { name: 'Approving…' })).toBeDisabled();
      await expect(card.getByRole('button', { name: 'Deny…' })).toBeDisabled();
    }
    const body = { node_id: 'gate', approved: true };
    expect(attempts).toHaveLength(2);
    expect(attempts).toContainEqual({ client: 'desktop', body });
    expect(attempts).toContainEqual({ client: 'phone', body });

    // Only the winner gets the event. The phone has to recover from the
    // conflict response alone, without another decision or a manual reload.
    const answer = (request: Route) => {
      if (settled) return request.fulfill({ status: 409, json: {
        code: 'conflict', message: 'conflict: only a running run can be approved or rejected',
      } });
      settled = true;
      return request.fulfill({ json: { approved: true, approved_by: user.id, note: null } });
    };
    await answer(held.get('desktop')!);
    await answer(held.get('phone')!);
    const statuses = (await Promise.all(responses)).map(res => res.status());
    expect(statuses).toEqual([200, 409]);
    a.events.send(JSON.stringify({
      type: 'workflow_run_updated', workspace_id: workspace.id, run_id: runId, status: 'success', rev: 2, waiting_approval: false,
    }));
    await expect(b.page.getByText('Your decision wasn’t applied.')).toBeVisible();
    await expect(a.page.getByText('Approved — run resuming')).toBeVisible();
    await expect(b.page.getByText('Approved — run resuming')).toHaveCount(0);
    for (const { page, client, view, card } of [a, b]) {
      await expect(view).toHaveAttribute('data-state', 'succeeded');
      await expect(card).toHaveCount(0);
      await expect(stepRow(page, 'done')).toHaveAttribute('data-status', 'success');
      expect(reads).toContainEqual({ client, path: runPath + '/progress', rev: 2 });
      await taskEvidence(page, 'resolved-' + client);
    }
    await b.page.reload();
    await expect(b.view).toHaveAttribute('data-state', 'succeeded');
    await expect(b.card).toHaveCount(0);
    expect(attempts).toHaveLength(2);
    expect(rejected).toEqual([]);
    expect(errors).toEqual([]);
    const decisions = { desktop: statuses[0], phone: statuses[1] };
    writeFileSync(info.outputPath('two-views.json'), JSON.stringify({ attempts, decisions, reads, rejected, errors }, null, 2));
  } finally {
    await Promise.all([desktop.close(), phone.close()]);
  }
});
