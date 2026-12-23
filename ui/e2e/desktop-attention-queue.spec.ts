import { expect, test, type Page, type Route } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

const bell = (page: Page) => page.locator('.navigator .nav-head').getByRole('button', { name: /^Notifications/ });
const now = (page: Page) => page.getByTestId('nav-now');
// What waits on the person. The block itself also stays up while any session
// works, and other specs run theirs on the same daemon.
const waiting = (page: Page) => now(page).locator('.now-needs, [data-testid="nav-now-row"]');
const approval = (page: Page, id = 'request1') => page.getByTestId('home-row-approval:' + id);

async function prepare(page: Page, agents = false) {
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Team requests');
  const user = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id;
  if (agents) {
    const session = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/sessions', {
      data: { kind: 'agent', provider: 'shell', title: 'Monthly review', cwd: '/tmp', meta: { origin: 'e2e' } },
    });
    expect(session.ok()).toBe(true);
  }
  await ctx.dispose();
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '1');
  }, workspace);
  let send: (event: object) => void;
  await page.routeWebSocket(/\/ws\/events/, socket => { send = e => socket.send(JSON.stringify(e)); });
  const timestamp = new Date().toISOString();
  const request = { id: 'request1', title: 'Review invoice export', workspace_id: workspace, requested_by: 'someone',
    status: 'pending', server_name: 'Accounting', kind: 'human_ask', created_at: timestamp, args_redacted_json: '{}' };
  const notice = { id: 'n1', created_at: timestamp, title: request.title, kind: 'system',
    severity: 'warn', read: false, body: 'Waiting on your approval', source_key: 'mcp_approval:request1' };
  return { request, user, workspace, notice, emit: (e: object) => send(e) };
}

test('REST, notice and live approval copies share one snooze and disappear on a remote decision', async ({ page }) => {
  const { request, notice, emit, workspace } = await prepare(page, true);
  let decisions = 0;
  await page.route('**/mcp/approvals/*/decide', route => { decisions++; return route.fulfill({ status: 409 }); });
  // Keep replaying the old list after settlement. A stale server read cannot
  // resurrect this globally unique ID.
  await page.route('**/mcp/approvals?status=pending', route => route.fulfill({ json: [request, request] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, route => route.fulfill({ json: [notice] }));
  await page.goto('/#/home');
  await expect(approval(page)).toHaveCount(1);
  await expect(now(page)).toContainText('1 needs you');
  emit({ type: 'mcp_approval_changed', approval_id: request.id, workspace_id: workspace, status: 'pending' });
  await expect(bell(page)).toHaveAccessibleName('Notifications, 1 approval');
  await bell(page).click();
  const panel = page.getByRole('dialog', { name: 'Notifications' });
  await expect(panel.getByTestId('approval-shortcut')).toHaveText('1 approval');
  await expect(panel.locator('.nb-row')).toHaveCount(0);
  await taskEvidence(page, 'bell');
  await panel.getByTestId('approval-shortcut').press('Enter');
  await expect(panel).toBeHidden();
  await expect(approval(page)).toBeVisible();
  const snooze = page.getByRole('button', { name: 'Snooze ' + request.title + ' for 15 minutes' });
  await snooze.focus();
  await taskEvidence(page, 'approval', true);
  await snooze.press('Enter');
  await expect(approval(page)).toHaveCount(0);
  await expect(waiting(page)).toHaveCount(0);
  await expect(bell(page)).toHaveAccessibleName('Notifications');
  await page.reload();
  await page.getByText('Snoozed (1)', { exact: true }).click();
  await expect(approval(page)).toHaveCount(0);
  await taskEvidence(page, 'snoozed', true);
  await page.getByRole('button', { name: 'Show ' + request.title + ' now' }).press('Enter');
  await expect(approval(page)).toHaveCount(1);
  await page.goto('/#/agents');
  await expect(page.getByTestId('approval-shortcut')).toHaveText('1 approval');
  await taskEvidence(page, 'agents');
  await page.getByTestId('approval-shortcut').click();
  await expect(approval(page)).toBeVisible();
  emit({ type: 'mcp_approval_changed', approval_id: request.id, workspace_id: workspace, status: 'denied' });
  await expect(approval(page)).toHaveCount(0);
  await expect(waiting(page)).toHaveCount(0);
  await expect(bell(page)).toHaveAccessibleName('Notifications');
  await page.goto('/#/agents');
  await expect(page.getByTestId('agents-current-ws')).toBeVisible();
  await expect(page.getByTestId('approval-shortcut')).toHaveCount(0);
  expect(decisions).toBe(0);
});

test('busy decisions cannot repeat, failed decisions are retryable and self requests explain the denial', async ({ page }) => {
  const { request, user } = await prepare(page);
  const mine = { ...request, id: 'self', title: 'Personal request', requested_by: user, requested_by_kind: 'user' };
  await page.route('**/mcp/approvals?status=pending', route => route.fulfill({ json: [request, mine] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, route => route.fulfill({ json: [] }));
  let waiting: Route | undefined, calls = 0;
  await page.route('**/mcp/approvals/*/decide', route => {
    calls++;
    if (calls === 1) { waiting = route; return; }
    return route.fulfill({ json: { ...request, status: 'approved' } });
  });
  await page.goto('/#/home');
  const actions = page.getByTestId('home-approval-request1');
  await expect(page.getByText(/another admin has to decide/)).toBeVisible();
  await expect(page.getByTestId('home-approval-self').getByRole('button', { name: 'Approve' })).toBeDisabled();
  await actions.getByRole('button', { name: 'Approve' }).click();
  await expect(actions.getByRole('button', { name: 'Approving…' })).toBeDisabled();
  await expect.poll(() => !!waiting).toBeTruthy();
  await taskEvidence(page, 'pending', true);
  await waiting!.fulfill({ status: 403, json: { code: 'forbidden', message: 'Permission denied' } });
  await expect(approval(page)).toBeVisible();
  await expect(actions.getByRole('button', { name: 'Approve' })).toBeEnabled();
  // The assertive announcer repeats the error for assistive technology.
  // Verify that the visible decision panel also renders it.
  await expect(page.getByRole('region', { name: 'Today' }).getByText(/Permission denied/)).toBeVisible();
  await taskEvidence(page, 'denied', true);
  await actions.getByRole('button', { name: 'Approve' }).click();
  await expect(approval(page)).toHaveCount(0);
  await expect(approval(page, 'self')).toBeVisible();
  expect(calls).toBe(2);
});

test('a concurrent decision without a live event clears stale badges, leaving other notices intact', async ({ page }) => {
  const { request, notice } = await prepare(page);
  const other = { ...notice, id: 'other', source_key: 'approval:other', title: 'Independent request' };
  await page.route('**/mcp/approvals?status=pending', route => route.fulfill({ json: [request] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, route => route.fulfill({ json: [notice, other] }));
  let attempts = 0;
  await page.route('**/mcp/approvals/*/decide', route => {
    attempts++;
    return route.fulfill({ status: 409, json: { code: 'conflict', message: 'approval is already denied' } });
  });
  await page.goto('/#/home');
  await expect(bell(page)).toHaveAccessibleName('Notifications, 1 unread, 1 approval');
  await page.getByTestId('home-approval-request1').getByRole('button', { name: 'Approve' }).click();
  await expect(page.getByText('This request is no longer pending')).toBeVisible();
  await expect(approval(page)).toHaveCount(0);
  await expect(waiting(page)).toHaveCount(0);
  await expect(bell(page)).toHaveAccessibleName('Notifications, 1 unread');
  await bell(page).click();
  await expect(page.locator('.nb-row')).toContainText(other.title);
  expect(attempts).toBe(1);
});

test('work updates respect workspace, snooze one revision and retry a failed read without running work', async ({ page }) => {
  const { notice, emit, workspace } = await prepare(page);
  const blocked = { ...notice, title: 'Waiting on a staging build', source_key: 'automation:wf_hold:run1',
    action: { type: 'open_route', route: 'workflows/wf1/runs/run1', workspace_id: workspace } };
  const failed = { ...notice, id: 'notice2', severity: 'error', title: 'Daily report failed', source_key: 'automation:scheduled_task:task1',
    action: { type: 'open_route', route: 'scheduled-tasks/task1/runs/run2', workspace_id: workspace } };
  const other = { ...failed, id: 'other', title: 'Other workspace', action: { ...failed.action, workspace_id: 'elsewhere' } };
  await page.route('**/mcp/approvals?status=pending', route => route.fulfill({ json: [] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, route => route.fulfill({ json: [blocked, failed, other] }));
  let attempts = 0;
  await page.route('**/notifications/read', route => ++attempts === 1
    ? route.fulfill({ status: 503, json: { message: 'Unavailable' } }) : route.fulfill({ json: { changed: 1 } }));
  await page.goto('/#/home');
  const updates = page.getByRole('region', { name: 'Updates (2)' });
  await expect(updates).not.toContainText(other.title);
  await expect(updates).toContainText(failed.title);
  await expect(updates.getByRole('button', { name: 'Mark read' })).toHaveCount(2);
  await updates.getByRole('button', { name: /Snooze Waiting/ }).click();
  await expect(bell(page)).toHaveAccessibleName('Notifications, 2 unread');
  emit({ type: 'notification', notice: { ...blocked, created_at: new Date(Date.now() + 1_000).toISOString() } });
  await expect(updates).toContainText(blocked.title);
  await updates.getByRole('button', { name: 'Mark read' }).last().click();
  await expect(page.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  await taskEvidence(page, 'updates', true);
  await page.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(page.getByText(failed.title)).toHaveCount(0);
  expect(attempts).toBe(2);
});
