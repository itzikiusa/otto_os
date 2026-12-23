import { expect, test } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ viewport: { width: 1280, height: 800 }, serviceWorkers: 'block' });

test('a local recording identifies a controlled frame stall and clears without enabling collection', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Timing sample').finally(() => ctx.dispose());
  await taskTheme(page);
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);
  let writes = 0;
  let requests = 0;
  // Reads repeat a 503 by themselves right after start: absent until Retry.
  let absent = true;
  page.on('request', request => {
    if (request.url().includes('/api/v1/telemetry/') && request.method() !== 'GET') writes++;
  });
  await page.route('**/usage/metrics?minutes=1', route => {
    requests++;
    if (absent) return route.fulfill({ status: 503, json: { message: 'Simulated absence' } });
    return route.fulfill({ json: [{ ts: new Date().toISOString(), process_cpu_pct: 12, process_rss_mb: 96 }] });
  });
  await page.goto('/#/usage/otto');
  const collector = page.getByLabel('Collect application telemetry on this Mac');
  const panel = page.locator('[data-performance-panel]');
  const heading = panel.locator('summary');
  await expect(collector).not.toBeChecked();
  await heading.press('Enter');
  const start = panel.getByRole('button', { name: 'Start recording' });
  await expect(start).toBeVisible();
  expect(requests).toBe(0);
  await start.press('Enter');
  const retry = panel.getByRole('button', { name: 'Retry' });
  await expect(retry).toBeVisible();
  absent = false;
  await retry.click();
  await expect(panel).toContainText('96 MB RAM');
  await page.evaluate(() => { location.hash = '#/settings'; });
  await expect(page.getByRole('navigation', { name: 'Settings' })).toBeVisible();
  // Unrelated synthetic content never appears in the numeric history.
  await page.evaluate(async () => {
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    const event = new KeyboardEvent('keydown', { bubbles: true, key: 'Fixture-private-value' });
    const busy = (ms: number) => {
      const end = performance.now() + ms;
      while (performance.now() < end) { /* Controlled test-only stall. */ }
    };
    busy(30);
    document.body.dispatchEvent(event);
    busy(130);
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    location.hash = '#/usage/otto';
  });
  await expect(heading).toContainText('Recording');
  if (!(await panel.evaluate(el => el.hasAttribute('open')))) await heading.click();
  await panel.getByRole('button', { name: 'Pause recording' }).click();
  await expect(panel).not.toContainText('Fixture-private-value');
  const stall = panel.getByRole('listitem').filter({ hasText: 'settings · Frame stall' }).first();
  await expect(stall).toBeVisible();
  const times = (await stall.innerText()).match(/(\d+) ms/g)?.map(t => parseInt(t)) ?? [];
  expect(times[0]).toBeGreaterThanOrEqual(120);
  expect(times[1]).toBeGreaterThanOrEqual(20);
  console.log('CONTROLLED_STALL', times);
  await taskEvidence(page, 'recording', true);
  await panel.getByLabel('Frame stalls only').check();
  await expect(stall).toBeVisible();
  await expect(panel).not.toContainText('96 MB RAM');
  await panel.getByRole('button', { name: 'Clear history' }).press('Enter');
  await expect(start).toBeFocused();
  await expect(panel.getByRole('list')).toHaveCount(0);
  await expect(collector).not.toBeChecked();
  expect(writes).toBe(0);
  await taskEvidence(page, 'cleared');
});
