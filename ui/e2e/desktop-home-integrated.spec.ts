import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

async function prepare(page: Page, workspace: string) {
  await taskTheme(page);
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '1');
  }, workspace);
}

test('B10/E7: failed work updates are said on the line, show inline Retry, and recover without mutating tasks', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'Home Freshness');
  await ctx.dispose();
  await prepare(page, wsId);

  let failNotices = true;
  const nowIso = new Date().toISOString();
  const notice = {
    id: 'n-fail-1',
    created_at: nowIso,
    read: false,
    kind: 'system',
    severity: 'error',
    title: 'Nightly build failed',
    body: 'Exit code 1',
    source_key: 'automation:scheduled_task:task-nightly',
    action: { type: 'open_route', route: 'scheduled-tasks/task-nightly/runs/run-1', workspace_id: wsId },
  };

  await page.route('**/api/v1/mcp/approvals?status=pending', (r) => r.fulfill({ json: [] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, (r) => {
    if (failNotices) return r.fulfill({ status: 503, json: { message: 'Notifications service unavailable' } });
    return r.fulfill({ json: [notice] });
  });

  await page.goto('/#/home');
  // The line must say that notifications failed
  await expect(page.locator('.today .line')).toContainText('Some sources unavailable');
  await expect(page.locator('.today .line')).not.toContainText('All quiet');
  const updates = page.getByRole('region', { name: 'Updates (0)' });
  await expect(updates).toBeVisible();
  await taskEvidence(page, 'b10e7-stale-updates', true);

  // Let any post-resize remount settle on the failed state before testing manual Retry
  const retryBtn = updates.getByRole('button', { name: 'Retry', exact: true });
  await expect(retryBtn).toBeVisible();
  await page.evaluate(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
  await retryBtn.scrollIntoViewIfNeeded();

  // Retry recovers and shows the real work update
  failNotices = false;
  await retryBtn.click();
  await expect(page.getByRole('region', { name: 'Updates (1)' })).toContainText('Nightly build failed');
  await expect(page.locator('.today .line')).not.toContainText('Some sources unavailable');
  await expectNoHorizontalOverflow(page);
});

test('B10/E7 integrated: Home Recent, Needs you, Updates, Catch up and Timeline share state and preserve layout + default route', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'Home Integrated');
  const user = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id as string;
  await ctx.dispose();
  await prepare(page, wsId);

  const nowIso = new Date().toISOString();
  await page.addInitScript(({ userId, wsId: w }) => {
    localStorage.setItem('otto_home_views', JSON.stringify([{ id: 'custom-space', name: 'Operations', boxes: [] }]));
    localStorage.setItem('otto.tasks.v1.' + JSON.stringify([userId, w]), JSON.stringify([
      { id: 't-int', name: 'Release check', links: [{ kind: 'git', repo: 'r1', path: '/tmp/app', tab: 'pr', ref: '7', label: 'PR #7', uid: 'u7' }] },
    ]));
  }, { userId: user, wsId });

  const approval = {
    id: 'ap-int', title: 'Approve prod migration', workspace_id: wsId, status: 'pending',
    server_name: 'DB', created_at: nowIso, requested_by: 'other', requested_by_kind: 'agent',
  };
  await page.route('**/api/v1/mcp/approvals?status=pending', (r) => r.fulfill({ json: [approval] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, (r) => r.fulfill({
    json: [
      { id: 'n-ap', created_at: nowIso, read: false, kind: 'system', severity: 'warn', title: approval.title, body: 'Pending', source_key: 'mcp_approval:ap-int' },
      { id: 'n-wf', created_at: nowIso, read: false, kind: 'system', severity: 'error', title: 'Staging deploy blocked', body: 'Hold', source_key: 'automation:wf_hold:run-int', action: { type: 'open_route', route: 'workflows/wf-1/runs/run-int', workspace_id: wsId } },
    ],
  }));
  await page.route(`**/api/v1/workspaces/${wsId}/repos`, (r) => r.fulfill({
    json: [{ id: 'r1', workspace_id: wsId, name: 'app', provider: 'github', git_account_id: 'acc1' }],
  }));
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acc1', provider: 'github', label: 'gh' }] }));
  await page.route('**/api/v1/repos/r1/prs*', (r) => r.fulfill({
    json: { items: [{ number: 7, title: 'Release check PR', state: 'open', draft: false, updated_at: nowIso, author: 'Maya' }] },
  }));
  await page.route('**/api/v1/repos/r1/log*', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/repos/r1/local-reviews', (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${wsId}/workflows`, (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${wsId}/scheduled-tasks`, (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${wsId}/personal-agents*`, (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/jenkins/controllers', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/jenkins/pins', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/k8s/monitor/overview*', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/insights/reports*', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/usage/status', (r) => r.fulfill({
    json: { available: true, enabled: true, binary: '/bin/ch', version: '1', data_dir: '/tmp', retention_days: 30, metrics_interval_secs: 60, usage_rows: 10, metric_rows: 10, disk_bytes: 100 },
  }));
  await page.route('**/api/v1/usage/limits', (r) => r.fulfill({
    json: { generated_at: nowIso, stale_after_secs: 3600, accounts: [{ key: 'claude:default', provider: 'claude', account_id: null, label: 'Claude', source: 'default', status: 'ok', reason: null, plan: 'Pro', taken_at: nowIso, windows: [{ id: 'primary', name: '5-hour', window_minutes: 300, used_percent: 10, left_percent: 90, resets_at: null, reset_since_snapshot: false }], credits: null, limit_reached: null }] },
  }));

  // Default route stays Agents
  await page.goto('/');
  await expect(page).not.toHaveURL(/#\/home/);

  // Home preserves custom Operations space, deduplicates approval across Home + Catch up, and shows Recent + Updates
  await page.goto('/#/home');
  await expect(page.getByRole('tab', { name: 'Operations' })).toBeVisible();
  await expect(page.getByTestId('home-row-approval:ap-int')).toHaveCount(1);
  await expect(page.locator('.today .hello')).toHaveText('1 thing needs you');
  await expect(page.getByRole('region', { name: 'Updates (1)' })).toContainText('Staging deploy blocked');
  await expect(page.locator('[data-card="recent"]')).toContainText('Continue Release check');

  // Open Catch up and snooze the approval -> clears from BOTH Briefing and Home Needs you, appears once in Snoozed
  await page.getByTestId('home-briefing-toggle').click();
  const briefing = page.getByTestId('morning-briefing');
  await expect(briefing.locator('[data-briefing-item="approval:ap-int"]')).toHaveCount(1);
  await taskEvidence(page, 'b10e7-integrated', true);
  await briefing.getByRole('button', { name: 'Snooze Approve prod migration for 15 minutes' }).click();
  await expect(briefing.locator('[data-briefing-item="approval:ap-int"]')).toHaveCount(0);
  await expect(page.getByTestId('home-row-approval:ap-int')).toHaveCount(0);
  await page.getByTestId('home-now-tab').click();
  await expect(page.locator('.today .hello')).toHaveText('Nothing needs you');
  await expect(page.getByText('Snoozed (1)', { exact: true })).toBeVisible();

  // Custom dashboard layout stayed completely untouched
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem('otto_home_views') ?? '[]')[0]?.name)).toBe('Operations');
});
