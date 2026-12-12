import { expect, test } from '@playwright/test';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block', timezoneId: 'America/Los_Angeles', locale: 'en-US' });

test('a schedule outage leaves completed reports one action away', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.route('**/api/v1/insights/config', r => r.fulfill({ status: 504, json: {} }));
  await page.route('**/api/v1/insights/reports', r => r.fulfill({ json: [{
    kind: 'daily', period_start: '2026-09-24', period_end: '2026-09-24', summary: '# Daily review\n\nLast saved report.',
    html_path: '', created_at: '2026-09-25T08:00:00Z',
  }] }));
  await page.goto('/#/settings/insights');
  await expect(page.getByText(/Scheduled report times cannot be checked/)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'View report history' }).click();
  await expect(page).toHaveURL(/#\/insights$/);
  await expect(page.getByTestId('report-list').locator('.rep-row')).toContainText(/Last saved report|Sep 24|24 Sep/);
});

for (const width of [390, 834, 1440]) {
  test(`the schedule preview survives reopening across host midnight at ${width}px without running reports`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 850 });
    await page.addInitScript(dark => localStorage.setItem('otto_scheme', dark ? 'dark' : 'light'), width === 390);
    await page.route('**/api/v1/library/bundled', r => r.fulfill({ json: [{ name: 'insights', state: 'installed' }] }));
    let reopen = false, legacy = false;
    const writes: string[] = [];
    await page.route('**/api/v1/insights/**', route => {
      const req = route.request();
      if (req.method() !== 'GET') {
        writes.push(req.url());
        return route.fulfill({ status: 409, json: {} });
      }
      if (!req.url().endsWith('/config')) return route.fallback();
      const end = reopen ? '2027-01-31' : '2027-01-30';
      const next_at = reopen ? '2027-02-01T15:00:00Z' : '2027-01-31T15:00:00Z';
      return route.fulfill({ json: {
        daily: true, weekly: true, monthly: true,
        schedule_preview: legacy ? undefined : [
          { cadence: 'daily', start: end, end, next_at, state: reopen ? 'running' : 'complete' },
          { cadence: 'weekly', start: reopen ? '2027-01-25' : '2027-01-18', end: reopen ? end : '2027-01-24', next_at: reopen ? '2027-02-07T15:00:00Z' : next_at, state: reopen ? 'due' : 'complete' },
          { cadence: 'monthly', start: reopen ? '2027-01-01' : '2026-12-01', end: reopen ? end : '2026-12-31', next_at: reopen ? '2027-02-28T15:00:00Z' : next_at, state: reopen ? 'due' : 'no_activity' },
        ],
      } });
    });
    await page.goto('/#/settings/insights');
    const region = page.getByRole('region', { name: 'Schedule preview' });
    await expect(region).toContainText('No reports due on reopen.');
    await expect(region).toContainText('Daily, Weekly, Monthly');
    reopen = true;
    await page.reload();
    await expect(region).toContainText('America/Los_Angeles');
    await expect(region).toContainText(/Feb 1, 2027.*7:00/);
    await expect(region.getByRole('listitem')).toHaveText([/Weekly.*Jan 25.*Jan 31/, /Monthly.*Jan 1,.*Jan 31/]);
    await expect(region).toContainText('In progress · Daily');
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: info.outputPath('insights-schedule.png') });
    legacy = true;
    await page.reload();
    await expect(region).toContainText('Schedule unconfirmed');
    await expect(region.getByRole('listitem')).toHaveCount(0);
    expect(writes).toEqual([]);
  });
}

test('a pending change is unconfirmed until its saved projection arrives', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 760 });
  await page.route('**/api/v1/library/bundled', r => r.fulfill({ json: [{ name: 'insights', state: 'installed' }] }));
  const config = { daily: false, weekly: false, monthly: false, schedule_preview: [], schedule_status: {} };
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  const writes: unknown[] = [];
  await page.route('**/api/v1/insights/config', async route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: config });
    writes.push(route.request().postDataJSON());
    await pending;
    return route.fulfill({ json: { ...config, daily: true, schedule_preview: [
      { cadence: 'daily', start: '2027-01-31', end: '2027-01-31', state: 'paused', next_at: '2027-02-01T15:00:00Z' },
    ] } });
  });
  await page.goto('/#/settings/insights');
  const daily = page.getByRole('switch', { name: 'Daily', exact: true });
  await daily.press('Space');
  const region = page.getByRole('region', { name: 'Schedule preview' });
  await expect(region).toContainText('Schedule unconfirmed');
  await expect(daily).toBeDisabled();
  release();
  await expect(region).toContainText('Paused · Daily');
  await expect(region.getByRole('listitem')).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
  expect(writes).toEqual([{ daily: true, weekly: false, monthly: false }]);
});
