import { expect, test } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { apiCtx } from './seed';
import { createProject, openProject, report, saveReport, status } from './securityReviewFixture';

test.use({ serviceWorkers: 'block' });

test('policy comparison uses saved counts and the exported proposal matches the offline CLI', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const name = `Policy review ${Date.now()}`;
  const dir = process.env.OTTO_E2E_REVIEW_SHOTS;
  const capture = async (state: string) => {
    if (dir) await page.screenshot({ path: join(dir, `${info.project.name}-${state}.png`), animations: 'disabled' });
  };
  try {
    const project = await createProject(ctx, base, name, 3);
    const previous = await saveReport(ctx, project, report(1));
    const current = await saveReport(ctx, project, report(3));
    const proposed = info.outputPath('proposed.json');
    const old = info.outputPath('old.json');
    const reference = info.outputPath('reference.json');
    const earlier = (await status(ctx, previous.saved, 1, 1)).counts;
    writeFileSync(old, JSON.stringify(earlier));
    writeFileSync(reference, JSON.stringify({ version: 1, max_open: 3 }));
    const saved = (await status(ctx, current.saved, 3, 3)).counts;
    const writes: string[] = [];
    page.on('request', req => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(req.method());
    });
    await page.emulateMedia({ colorScheme: info.project.name === 'desktop-webkit' ? 'dark' : 'light' });
    await openProject(page, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByPlaceholder('Search findings').fill('not-in-this-report');
    await expect(panel).toContainText('No matching findings');
    await panel.getByTestId('security-review-rules').locator('summary').click();
    await page.route('**/review-status', route => route.fulfill({ status: 503, json: { message: 'Retry later' } }), { times: 1 });
    await panel.getByRole('button', { name: 'Compare CI policies…' }).click();
    const dialog = page.getByRole('dialog', { name: 'Compare CI policies' });
    await dialog.getByRole('button', { name: /retry/i }).click();
    await expect(dialog).toContainText('3 total · 3 open');
    const before = dialog.getByRole('group', { name: /Reference/ });
    const after = dialog.getByRole('group', { name: /Proposed/ });
    const exporting = dialog.getByRole('button', { name: 'Export proposed policy' });
    await expect(exporting).toBeDisabled();
    await before.getByLabel('Open items', { exact: true }).fill('3');
    await after.getByLabel('In progress', { exact: true }).fill('-1');
    await expect(after).toContainText('whole number');
    await expect(exporting).toBeDisabled();
    await after.getByLabel('In progress', { exact: true }).fill('0');
    await after.getByLabel('Increase in open items').fill('1');
    await expect(after).toContainText('Choose an earlier report');
    await page.route(`**/scans/${previous.scanId}/review-status`, route => route.fulfill({
      json: { ...earlier, truncated: true },
    }), { times: 1 });
    await dialog.getByRole('combobox').selectOption(previous.scanId);
    await expect(dialog.getByRole('alert')).toContainText('Some rows were omitted. Choose None');
    await expect(dialog.getByTestId('mcp-saved-counts')).toHaveCount(0);
    await expect(exporting).toHaveCount(0);
    await dialog.getByRole('combobox').selectOption({ label: 'None' });
    await expect(dialog).toContainText('3 total · 3 open');
    await expect(after.getByLabel('Increase in open items')).toHaveValue('1');
    await expect(after).toContainText('Choose an earlier report');
    await dialog.getByRole('combobox').selectOption(previous.scanId);
    await expect(before).toContainText('Would pass');
    await expect(after).toContainText('Would fail');
    await expect(after).toContainText('Increase in open items · 2 > 1');
    await capture('comparison');
    await page.setViewportSize({ width: 375, height: 690 });
    await expect.poll(() => dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await exporting.scrollIntoViewIfNeeded();
    await expect(exporting).toBeInViewport();
    await capture('phone');
    const download = page.waitForEvent('download');
    await exporting.click();
    await (await download).saveAs(proposed);
    expect(JSON.parse(readFileSync(proposed, 'utf8'))).toEqual({ version: 1, max_in_progress: 0, max_unreviewed_growth: 1 });
    const comparison = JSON.parse(execFileSync(process.execPath, [
      'scripts/security-review-status.mjs', '--previous', old, '--policy', reference, '--compare-policy', proposed,
    ], { input: JSON.stringify(saved), encoding: 'utf8' }));
    expect(comparison.status).toBe('passed');
    expect(comparison.preview.status).toBe('policy_failed');
    expect(comparison.preview.checks[1]).toEqual({ rule: 'max_unreviewed_growth', actual: 2, limit: 1, passed: false });
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    expect(writes).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});
