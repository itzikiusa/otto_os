import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { openPage } from './helpers';

// Rooms and Scheduled Tasks (effort 2, D8): a lobby row always has an action,
// the empty lobby starts a room, a host who opens a room without its window's
// credential is not told to "ask the host"; a task's cron reads in words and
// "Fires next" says what fires first instead of repeating the list.

test.beforeEach(async ({}, ti) => {
  test.skip(ti.project.name !== 'desktop-browser', 'desktop-browser only');
});

const room = { room_id: 'r1', member_id: 'host', admission: 'admitted', session_id: 'ses_1', session_title: 'Build together', members: [] };

test('a lobby row without this window’s credential offers Open session', async ({ page }) => {
  await page.route('**/api/v1/rooms', (r) => r.fulfill({ json: [room] }));
  await openPage(page, 'rooms');
  await expect(page.getByRole('heading', { name: 'Build together' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Open session' })).toBeVisible();
});

test('the empty lobby has a Start a room action', async ({ page }) => {
  await page.route('**/api/v1/rooms', (r) => r.fulfill({ json: [] }));
  await openPage(page, 'rooms');
  await expect(page.getByRole('button', { name: 'Start a room' })).toBeVisible();
});

test('the host opening a room without its credential is pointed back, not told to ask the host', async ({ page }) => {
  await openPage(page, 'rooms/r1');
  await expect(page.getByText('Open in another window')).toBeVisible();
  await expect(page.getByText(/Ask the host/)).toHaveCount(0);
  await page.getByRole('button', { name: 'Back to Rooms' }).click();
  await expect(page).toHaveURL(/#\/rooms$/);
});

test('a cron schedule reads in words; Fires next folds the repeated list', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  for (const [name, schedule] of [
    ['Weekday digest', { cadence: 'cron', expr: '30 8 * * 0,1,2,3,4' }],
    ['Hourly sweep', { cadence: 'interval', every_min: 60 }],
  ] as const) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/scheduled-tasks`, {
      data: { name, prompt: 'Report.', schedule, timezone: 'UTC', destination: { type: 'none' }, enabled: true },
    });
    expect(r.ok(), await r.text()).toBeTruthy();
  }
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto.schedule.view', 'list');
  }, wsId);
  await openPage(page, 'scheduled-tasks');
  await expect(page.getByText('Sun–Thu at 8:30 AM · UTC')).toBeVisible();
  await expect(page.locator('code.cron')).toHaveCount(0);
  const radar = page.getByTestId('fires-next-radar');
  await expect(radar.locator('.radar-list')).toHaveCount(0);
  await radar.getByRole('button', { name: /Next \d+ upcoming/ }).click();
  await expect(radar.locator('.radar-list')).toBeVisible();
});

test('correcting a room invitation clears the old error and still requires confirmation', async ({ page }) => {
  await page.route('**/api/v1/rooms', r => r.fulfill({ json: [] }));
  await openPage(page, 'rooms');
  await page.getByRole('button', { name: 'Join room…' }).click();
  const input = page.getByLabel('Invitation link');
  await input.fill('https://team.example/#/room/review');
  const next = page.getByRole('button', { name: 'Continue', exact: true });
  await next.click();
  const error = page.getByRole('dialog').getByText(/Paste the complete room invitation/);
  await expect(error).toBeVisible();
  await input.fill('https://team.example/#/room/review/preview-example-code');
  await expect(error).toBeHidden();
  await next.click();
  await expect(page.getByText('Connect to https://team.example?', { exact: false })).toBeVisible();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toHaveCount(1);
  await expect(dialog).toContainText('Room review');
  await expect(dialog).not.toContainText('preview-example-code');
  await dialog.getByRole('button', { name: 'Edit link' }).click();
  await expect(input).toHaveValue('https://team.example/#/room/review/preview-example-code');
  await input.fill('https://team.example/#/room/other/preview-example-code');
  await next.click();
  await expect(dialog).toContainText('Room other');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await page.setViewportSize({ width: 375, height: 732 });
  await page.getByRole('button', { name: 'Join room…' }).click();
  await expect(input).toHaveValue('');
  await input.fill('https://team.example/#/room/another/preview-example-code');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await page.getByRole('button', { name: 'Join room…' }).click();
  await expect(input).toHaveValue('');
});
