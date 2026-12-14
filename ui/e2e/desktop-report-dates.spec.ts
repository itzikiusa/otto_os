import { expect, test } from '@playwright/test';
import { dailyFixture } from './dailyJourneyFixtures';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', reducedMotion: 'reduce' });

test('saved reports remain selectable when dates and triggers are missing or malformed', async ({ page }) => {
  await taskTheme(page);
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  const url = /\/api\/v1\/ide\/projects\/sample-local\/security(?:\?.*)?$/;
  const details = '**/api/v1/ide/projects/sample-local/security/scans/';
  // Chromium can discard intercepted response bodies during navigation.
  // Use the exact objects served by the fixture for the second load.
  const { writes, overview: original, saved } = await dailyFixture(page, 'draft');

  // Replay the same saved example with old and incomplete metadata. Fall
  // through to dailyFixture for any writes so it blocks and records them.
  const time = '2026-01-25T10:02:03Z';
  const scans = [
    { ...saved.scan, created_at: 'not-a-date', trigger: undefined },
    { ...saved.scan, id: 'blank', created_at: '   ', trigger: 'scheduled' },
    { ...saved.scan, id: 'unknown', created_at: time, trigger: 'other' },
    { ...saved.scan, id: 'valid', created_at: time, trigger: 'manual' },
  ];
  await page.route(url, route => route.request().method() === 'GET' ? route.fulfill({ json: {
    ...original, scans, engine: { version: '1.0', updated_at: ' ' },
    opengrep: { version: '  ', updated_at: 'unrecorded' }, gosec: { version: '2.0', updated_at: time },
  } }) : route.fallback());
  await page.route(details + '*', route => {
    const scan = scans.find(row => route.request().url().endsWith('/' + row.id));
    return scan && route.request().method() === 'GET' ? route.fulfill({ json: { ...saved, scan } }) : route.fallback();
  });
  await page.reload();

  const local = await page.evaluate(value => new Date(value).toLocaleString(), time);
  const panel = page.getByTestId('ide-security-page');
  const bar = panel.locator('.report-bar');
  const picker = bar.getByLabel('Report', { exact: true });
  await expect(picker.locator('option')).toHaveText([
    'Date unavailable · Trigger unavailable · 1 finding', 'Date unavailable · scheduled · 1 finding',
    local + ' · Trigger unavailable · 1 finding', local + ' · 1 finding',
  ]);
  await expect(picker).toHaveAttribute('title', 'Date unavailable · Trigger unavailable · 1 finding');
  await bar.locator('summary').click();
  await expect(bar.locator('.engines span')).toHaveText([
    'Trivy 1.0 · Update time unavailable', 'Opengrep Version unavailable · Update time unavailable',
    'gosec 2.0 · updated ' + local,
  ]);
  await taskEvidence(page, 'report-missing-time');
  await page.setViewportSize({ width: 390, height: 844 });
  const compact = bar.locator('.compact');
  await expect(compact).toBeVisible();
  await expect(compact).toHaveText('Date unavailable');
  await picker.selectOption('blank');
  await expect(picker).toHaveAttribute('title', 'Date unavailable · scheduled · 1 finding');
  await expect(compact).toHaveText('Date unavailable');
  await taskEvidence(page, 'report-missing-time-phone');
  await picker.selectOption('valid');
  await expect(picker).toHaveAttribute('title', local + ' · 1 finding');
  await expect(compact).toHaveText(/\d/);
  await picker.selectOption('record');
  await expect(compact).toHaveText('Date unavailable');
  await expect(bar).not.toContainText('Invalid Date');
  expect(errors).toEqual([]);
  expect(writes).toEqual([]);
});
