import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

// Home's one list with three views (desktop-browser only): the headline answers
// "what needs me?", Now / Catch up / Timeline draw the same row, what works,
// what is next and the plan limits stand in a quiet column that goes away with
// nothing in it, and the time zone is one setting for both views. What each view
// lists: desktop-home-briefing / desktop-home-timeline / desktop-attention-queue.

test.use({ serviceWorkers: 'block' });
test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
});

const today = (page: Page) => page.getByRole('region', { name: 'Today' });
const card = (page: Page, id: string) => today(page).locator(`[data-card="${id}"]`);

async function open(page: Page, name: string, busy: boolean): Promise<void> {
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base, name);
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, ws);
  const now = new Date().toISOString();
  const run = (id: string, title: string, extra: object) => ({ run_id: id, workflow_id: 'wf-' + id, workspace_id: ws, workflow_name: title,
    status: 'running', started_at: now, nodes_total: 8, nodes_done: 2, ...extra });
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, (r) => r.fulfill({ json: [] }));
  await page.route('**/mcp/approvals?status=pending', (r) => r.fulfill({ json: busy ? [{
    id: 'export', title: 'Review invoice export', workspace_id: ws, requested_by: 'someone', status: 'pending', server_name: 'Accounting',
    kind: 'human_ask', created_at: now, args_redacted_json: '{}',
  }] : [] }));
  await page.route(`**/api/v1/workspaces/${ws}/workflow-runs/active`, (r) => r.fulfill({ json: busy ? [
    run('digest', 'Weekly digest', { current_step: 'Collect' }),
    run('nightly', 'Nightly check', { waiting_approval: true, current_step: 'Publish' }),
  ] : [] }));
  // The timeline lists the runs of the workflows it can name.
  await page.route(`**/api/v1/workspaces/${ws}/workflows`, (r) => r.fulfill({ json: busy ? ['digest', 'nightly'].map((id) => ({
    id: 'wf-' + id, workspace_id: ws, name: id, description: '', version: 1, graph: { nodes: [], edges: [] }, created_at: now, updated_at: now,
  })) : [] }));
  await page.route(`**/api/v1/workspaces/${ws}/scheduled-tasks`, (r) => r.fulfill({ json: busy ? [
    { id: 'backup', workspace_id: ws, name: 'Check the backups', enabled: true, next_run_at: new Date(Date.now() + 3_600_000).toISOString() },
  ] : [] }));
  await page.route('**/api/v1/usage/limits', (r) => r.fulfill({ json: { generated_at: now, stale_after_secs: 3600, accounts: busy ? [{
    key: 'claude:default', provider: 'claude', account_id: null, label: 'default', source: 'default', status: 'ok', reason: null, plan: 'Pro', taken_at: now,
    windows: [{ id: 'secondary', name: 'Weekly', window_minutes: 10080, used_percent: 92, left_percent: 8, resets_at: null, reset_since_snapshot: false }],
    credits: null, limit_reached: null,
  }] : [] } }));
  await page.goto('/#/home');
  await expect(today(page).locator('.hello')).toHaveText(/^(Nothing needs you|\d+ things? needs? you)$/, { timeout: 30_000 });
}

test('the headline counts what waits; a workflow approval is in the list and what works is beside it', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page, 'Home views', true);
  const list = card(page, 'needs');
  await expect(list.getByTestId('home-row-approval:export')).toContainText('Review invoice export');
  const gate = list.getByTestId('home-row-run:nightly');
  await expect(gate).toContainText('Nightly check wants to go ahead');
  await expect(gate).toContainText('waiting at Publish');
  await expect(list.getByRole('button', { name: 'Review: Nightly check' })).toBeVisible();
  // The headline and the sidebar's Home row say one number.
  const count = Number((await today(page).locator('.hello').textContent())!.match(/^\d+/)?.[0]);
  expect(count).toBeGreaterThanOrEqual(2);
  await expect(page.locator('[data-nav-id="home"]').first()).toHaveAccessibleName(new RegExp(`^Home ?, ${count} waiting on you`));

  // Beside it: quiet, no actions of its own. A run that waits is not "working".
  await expect(card(page, 'running')).toContainText('Weekly digest');
  await expect(card(page, 'running')).toContainText('Step 3 of 8');
  await expect(card(page, 'running')).not.toContainText('Nightly check');
  await expect(card(page, 'next')).toContainText('Check the backups');
  // The plan limits are read a few seconds after the first paint.
  await expect(card(page, 'limits')).toContainText('8% left', { timeout: 30_000 });
  // Rows have no card: the page tints its backdrop so their dim text is readable.
  expect(await page.getByRole('region', { name: 'Home dashboard' }).evaluate((el) => getComputedStyle(el, '::before').backgroundImage)).toMatch(/^linear-gradient/);
  const main = (await today(page).locator('.main').boundingBox())!;
  const side = (await today(page).locator('.beside').boundingBox())!;
  expect(side.x).toBeGreaterThanOrEqual(main.x + main.width);
  await taskEvidence(page, 'home-now', true);

  // Narrow: the column goes under the list.
  await page.setViewportSize({ width: 820, height: 1100 });
  await expect.poll(async () => (await today(page).locator('.beside').boundingBox())!.y).toBeGreaterThan((await today(page).locator('.main').boundingBox())!.y + 40);
  await expectNoHorizontalOverflow(page);
});

test('a waiting thread says what it wants and how long ago it asked, after a reload too', async ({ page }) => {
  const ago = (min: number) => new Date(Date.now() - min * 60_000 - 5_000).toISOString();
  await page.route((u) => u.pathname.endsWith('/api/v1/runtime-sessions'), (r) => (r.request().method() === 'GET' ? r.fulfill({ json: [{
    id: 'thread-asks', workspace_id: 'w', provider: 'claude', title: 'Rename the billing flag', cwd: '/work/app', status: 'awaiting_permission', access_mode: 'approval-required',
    created_by: 'root', created_at: ago(60), last_active_at: ago(3), last_sequence: 1, parent_id: null, meta: null, capabilities: {},
  }] }) : r.fallback()));
  // It asked before its last activity: the request's own time counts.
  await page.route((u) => u.pathname.endsWith('/runtime-sessions/thread-asks/events'), (r) => r.fulfill({ json: { kind: 'snapshot', snapshot: {
    runtime_requests: [{ id: 'ask', kind: 'command', status: 'pending', created_at: ago(8) }],
    turn_items: [{ id: 'item', type: 'approval_request', status: 'waiting', request_id: 'ask', prompt: 'npm run migrate' }],
  } } }));
  await open(page, 'Home waiting thread', false);
  const asks = card(page, 'needs').getByTestId('home-row-thread:thread-asks');
  await expect(asks).toContainText('Thread, wants to run npm run migrate, 8 min', { timeout: 20_000 });
  await page.reload();
  await expect(asks).toContainText('Thread, wants to run npm run migrate, 8 min', { timeout: 20_000 });
});

test('a group with nothing in it is not drawn', async ({ page }) => {
  await open(page, 'Home quiet', false);
  // Other specs' sessions run on the same daemon, so "needs" follows the headline.
  const nothing = (await today(page).locator('.hello').textContent()) === 'Nothing needs you';
  await expect(card(page, 'needs')).toHaveCount(nothing ? 0 : 1);
  for (const id of ['next', 'limits', 'recent']) await expect(card(page, id), id).toHaveCount(0);
  await expect(today(page)).not.toContainText('Snoozed (');
  await expect(today(page)).not.toContainText('Action receipts');
});

test('Now, Catch up and Timeline are one list seen three ways, in one row style', async ({ page }) => {
  await open(page, 'Home three views', true);
  const tabs = page.getByRole('tablist', { name: 'Home view' });
  await expect(tabs.getByRole('tab')).toHaveText(['Now', 'Catch up', 'Timeline']);
  const now = tabs.getByRole('tab', { name: 'Now' });
  await expect(now).toHaveAttribute('aria-selected', 'true');
  // Loaded only when opened.
  await expect(page.getByTestId('morning-briefing')).toHaveCount(0);
  const rowOf = (panel: string, text: string) => page.locator(`#home-panel-${panel} .home-row`).filter({ hasText: text }).first();
  const look = (panel: string, text: string) => rowOf(panel, text).locator('.hr-title').first().evaluate((el) => {
    const css = getComputedStyle(el);
    return [css.fontSize, css.fontWeight, css.color];
  });
  const style = await look('now', 'Review invoice export');

  // The arrows move between the views; the column beside them stays.
  await now.focus();
  await page.keyboard.press('ArrowRight');
  await expect(tabs.getByRole('tab', { name: 'Catch up' })).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator('#home-panel-now')).toBeHidden();
  await expect(rowOf('catchup', 'Review invoice export')).toBeVisible({ timeout: 30_000 });
  expect(await look('catchup', 'Review invoice export')).toEqual(style);
  await expect(card(page, 'running')).toBeVisible();
  await taskEvidence(page, 'home-catch-up');

  await page.keyboard.press('ArrowRight');
  await expect(tabs.getByRole('tab', { name: 'Timeline' })).toHaveAttribute('aria-selected', 'true');
  await expect(rowOf('timeline', 'Nightly check')).toBeVisible({ timeout: 30_000 });
  expect(await look('timeline', 'Nightly check')).toEqual(style);
  await taskEvidence(page, 'home-timeline');

  await now.click();
  await expect(card(page, 'needs')).toBeVisible();
  await expect(page.locator('#home-panel-timeline')).toBeHidden();
});

test('the time zone is set once, in ⋯, for Catch up and Timeline', async ({ page }) => {
  await open(page, 'Home time zone', true);
  const dialog = page.getByRole('dialog', { name: 'Time zone and quiet hours' });
  const openDialog = async () => {
    await page.getByTestId('page-header').getByRole('button', { name: 'More actions' }).click();
    await page.getByRole('menuitem', { name: /Time zone and quiet hours/ }).click();
    await expect(dialog).toBeVisible();
  };
  await openDialog();
  await dialog.getByLabel('Timezone (IANA)').fill('Nowhere/Land');
  await dialog.getByRole('button', { name: 'Save preferences' }).click();
  await expect(dialog).toContainText('Enter a valid IANA timezone');
  await dialog.getByLabel('Timezone (IANA)').fill('Asia/Tokyo');
  await taskEvidence(page, 'home-time-zone');
  await dialog.getByRole('button', { name: 'Save preferences' }).click();
  await expect(dialog).toBeHidden();

  await page.getByTestId('home-briefing-toggle').click();
  await expect(page.locator('#home-panel-catchup')).toContainText('Asia/Tokyo', { timeout: 30_000 });
  await page.reload();
  await expect(today(page)).toBeVisible({ timeout: 30_000 });
  await openDialog();
  await expect(dialog.getByLabel('Timezone (IANA)')).toHaveValue('Asia/Tokyo');
});
