// Only saved one-row fixtures. Verify the MCP payload preview against the
// same GET as the tool route and the real offline CLI, without a live client.
import { expect, test } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dailyFixture } from './dailyJourneyFixtures';
import { taskTheme, taskEvidence } from './task-evidence';
import { expectFullyInViewport } from './helpers';

test.use({ serviceWorkers: 'block', reducedMotion: 'reduce' });

test('a saved review exposes only aggregate MCP fields and the CI export agrees', async ({ page }, info) => {
  await taskTheme(page);
  const fixture = await dailyFixture(page, 'draft');
  const status = { total: 1, open: 1, in_progress: 0, not_relevant: 0, false_positives: 0, skipped_engines: 0, truncated: false };
  let reads = 0, probes = 0;
  let response: unknown = { ...status, context: 'Internal fixture detail', locations: ['example.txt'] };
  let code = 200;
  await page.route('**/mcp/http*', route => { probes++; return route.abort(); });
  await page.route('**/ide/projects/sample-local/security/scans/record/review-status', route => {
    expect(route.request().method()).toBe('GET');
    reads++;
    return route.fulfill({ status: code, json: response });
  });
  const panel = page.getByTestId('ide-security-page');
  const scope = panel.locator('.sec-scope-summary');
  await expect(scope.locator('strong')).toHaveText(/^Scanned .+/);
  await expect(scope.locator('.preview')).toHaveCount(0);
  await panel.getByLabel('Search findings').fill('hide-all-on-screen');
  await expect(panel).toContainText('No matching findings');
  await panel.getByTestId('security-review-rules').locator('summary').click();
  const compare = panel.getByRole('button', { name: 'Compare CI policies…' });
  await compare.click();
  const dialog = page.getByRole('dialog', { name: 'Compare CI policies' });
  const preview = dialog.getByTestId('mcp-saved-counts');
  await expect(dialog).toContainText('1 total · 1 open · 0 in progress · 0 not relevant');
  await preview.locator('summary').press('Enter');
  await expect(preview).toContainText('otto.security_review_status');
  await expect(preview).toContainText('Workspace-pinned');
  const toggle = preview.getByRole('button', { name: /report IDs/ });
  const args = preview.locator('code[dir=ltr]');
  await expect(args).toHaveCount(0);
  await toggle.press('Enter');
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  expect(JSON.parse(await args.innerText())).toEqual({ project_id: 'sample-local', scan_id: 'record' });
  const shown = JSON.parse(await preview.locator('pre').innerText());
  expect(shown).toEqual(status);
  expect(reads).toBe(1);
  const { violations } = await new AxeBuilder({ page }).include('[data-testid=mcp-saved-counts]')
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).analyze();
  expect(violations.filter(v => v.impact === 'serious' || v.impact === 'critical').map(v => v.id)).toEqual([]);
  await taskEvidence(page, 'review-counts');
  await page.setViewportSize({ width: 390, height: 844 });
  await expectFullyInViewport(page, dialog);
  expect(await preview.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await taskEvidence(page, 'review-counts-phone');
  await toggle.press('Space');
  await expect(args).toHaveCount(0);
  await toggle.press('Enter');
  await expect(args).toBeVisible();
  await preview.locator('summary').press('Enter');
  await expect(args).toHaveCount(0);
  await preview.locator('summary').press('Enter');
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  const exportPolicy = dialog.getByRole('button', { name: 'Export proposed policy' });
  await exportPolicy.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, exportPolicy);
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
  const download = page.waitForEvent('download');
  await page.getByText('Export review counts (JSON)', { exact: true }).click();
  const path = info.outputPath('counts.json');
  await (await download).saveAs(path);
  expect(JSON.parse(readFileSync(path, 'utf8'))).toEqual(shown);
  const cli = spawnSync(process.execPath, ['scripts/security-review-status.mjs', '--max-open', '1', path], { encoding: 'utf8' });
  expect(cli.status).toBe(0);
  expect(JSON.parse(cli.stdout)).toMatchObject({ status: 'passed', counts: {
    total: 1, open: 1, in_progress: 0, not_relevant: 0, false_positives: 0,
  } });
  expect(reads).toBe(2);

  // A later read must never show the previous preview if the response is
  // malformed, partial or unavailable. A legacy response omits one subset.
  response = { ...status, open: { note: 'Internal fixture detail' } };
  await compare.click();
  await expect(dialog).toContainText('counts are inconsistent');
  await expect(preview).toHaveCount(0);
  const retry = dialog.getByRole('button', { name: 'Retry' });
  response = { ...status, scope_changed: true };
  await retry.click();
  await expect(dialog).toContainText('Project folders have changed');
  await expect(preview).toHaveCount(0);
  code = 403;
  response = { message: 'Forbidden' };
  await retry.click();
  await expect(dialog).toContainText('access');
  await expect(preview).toHaveCount(0);
  code = 200;
  response = { ...status, false_positives: undefined };
  await retry.click();
  await preview.locator('summary').press('Enter');
  await expect(preview).toContainText('omits the false positive count');
  expect(JSON.parse(await preview.locator('pre').innerText())).not.toHaveProperty('false_positives');
  expect(reads).toBe(6);
  expect(probes).toBe(0);
  expect(fixture.writes).toEqual([]);
});
