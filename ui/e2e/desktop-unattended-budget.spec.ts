import { expect, test, type Page } from '@playwright/test';
import type { UnattendedStatus, UnattendedUpdate } from '../src/lib/api/types/usage';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';
import { routeUsage } from './usage-page-fixture';

test.use({ serviceWorkers: 'block' });

async function fixture(page: Page) {
  await taskTheme(page);
  await page.setViewportSize({ width: 1360, height: 900 });
  const usage = await routeUsage(page);
  const writes: UnattendedUpdate[] = [];
  const response: UnattendedStatus = {
    config: null, checked_at: '2030-01-01T23:58:00Z', paused_reason: null, valid_until: null,
    windows: [{ login: 'codex:account:fixture', window: 'primary', label: 'Codex · Work · 5 hours', left_percent: 41,
      current: true, observed_at: '2030-01-01T23:57:00Z', resets_at: null }],
  };
  let fail = false;
  let reads = 0;
  await page.route('**/api/v1/usage/budgets/unattended', async route => {
    if (route.request().method() === 'PUT') {
      const update: UnattendedUpdate = route.request().postDataJSON();
      writes.push(update);
      response.config = update.action === 'enable' ? update.config : null;
      response.valid_until = response.config ? '2030-01-02T00:00:00Z' : null;
    } else {
      reads++;
      if (fail) return route.fulfill({ status: 503, json: { error: 'Try later' } });
    }
    return route.fulfill({ json: response });
  });
  await page.goto('/#/usage');
  const launch = page.getByRole('button', { name: 'Unattended work' });
  await expect(launch).toBeVisible();
  expect(reads).toBe(0);
  const sheet = page.getByRole('dialog', { name: 'Unattended work' });
  return { writes, response, usage, launch, sheet, setFailure: (value: boolean) => { fail = value; } };
}

test('the budget is opt-in and checks the selected plan window independently of spend', async ({ page }) => {
  const { sheet, launch, writes, usage, response } = await fixture(page);
  await launch.focus();
  await page.keyboard.press('Enter');
  await expect(sheet.getByText('Off', { exact: true })).toBeVisible();
  const save = sheet.getByRole('button', { name: 'Enable budget' });
  await expect(save).toBeDisabled();
  await sheet.getByLabel('Subscription window').selectOption({ label: 'Codex · Work · 5 hours' });
  await expect(sheet).toContainText('41% left');
  await expect(sheet.getByLabel('Reserve (%)')).toHaveValue('40');
  await expect(sheet.getByLabel('Check interval')).toHaveValue('30');
  await sheet.getByLabel('Stop at').fill('2030-01-02T02:00');
  await sheet.getByLabel('Time zone').fill('Asia/Jerusalem');
  await sheet.getByRole('checkbox').check();
  await expect(save).toBeDisabled();
  await sheet.getByLabel('Final stop').fill('2030-01-02T04:00');
  await taskEvidence(page, 'renewal');
  await save.click();
  await page.getByRole('button', { name: 'Cancel', exact: true }).last().click();
  expect(writes).toHaveLength(0);
  await save.click();
  await page.getByRole('button', { name: 'Apply budget', exact: true }).click();
  await expect(sheet).toContainText('Allowed at last check');
  expect(writes).toEqual([{ action: 'enable', config: {
    login: 'codex:account:fixture', window: 'primary', reserve_percent: 40, interval_minutes: 30,
    stop_at: '2030-01-02T02:00', timezone: 'Asia/Jerusalem', renew_until: '2030-01-02T04:00',
  } }]);
  response.windows[0].left_percent = 40;
  response.valid_until = null;
  response.paused_reason = 'The selected subscription window has reached its reserve.';
  await sheet.getByRole('button', { name: 'Refresh' }).click();
  await expect(sheet).toContainText('New starts paused');
  await expect(sheet).toContainText('40% left');
  await taskEvidence(page, 'paused');
  await page.setViewportSize({ width: 390, height: 844 });
  await expectFullyInViewport(page, sheet);
  expect(await sheet.evaluate(e => e.scrollWidth <= e.clientWidth)).toBe(true);
  await taskEvidence(page, 'paused-phone');
  await sheet.getByRole('button', { name: 'Turn off', exact: true }).click();
  await page.getByRole('button', { name: 'Turn off', exact: true }).last().click();
  await expect(sheet).toBeHidden();
  expect(writes[1]).toEqual({ action: 'disable' });
  expect(usage.calls.some(c => c.startsWith('PUT '))).toBe(false);
});

test('unavailable readings, retry and historical evidence never turn on a budget', async ({ page }) => {
  const { sheet, launch, writes, setFailure, response } = await fixture(page);
  setFailure(true);
  await launch.click();
  await expect(sheet.getByRole('button', { name: 'Retry' })).toBeVisible();
  setFailure(false);
  const [reading] = response.windows.splice(0);
  await sheet.getByRole('button', { name: 'Retry' }).click();
  await expect(sheet).toContainText('No eligible windows');
  response.windows = [{ ...reading, current: false }];
  await sheet.getByRole('button', { name: 'Refresh' }).click();
  await sheet.getByLabel('Subscription window').selectOption({ label: reading.label });
  await expect(sheet).toContainText('Historical');
  await sheet.getByLabel('Time zone').fill('invalid/zone');
  await expect(sheet).toContainText('Enter an IANA time zone');
  await expect(sheet.getByRole('button', { name: 'Enable budget' })).toBeDisabled();
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Discard', exact: true }).click();
  await expect(sheet).toBeHidden();
  expect(writes).toEqual([]);
});
