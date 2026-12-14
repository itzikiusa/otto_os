// I14-UI: the saved-import explanation and the occurrence pager boundary.
// Synthetic SARIF only; the daemon reply is held, dropped or refused in the
// page, so nothing reaches anything but the throwaway test daemon. The 59-row
// pager case is covered by desktop-security-sec67 and not repeated here.
import { expect, test, type Page } from '@playwright/test';
import { apiCtx } from './seed';
import { createProject, report } from './securityReviewFixture';
import { openReviewProject, within } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

/** One rule at n locations: one group with n occurrences. */
function oneRule(n: number) {
  const sarif = report(n);
  for (const r of sarif.runs[0].results) r.ruleId = 'paged-rule';
  return sarif;
}
const pick = (page: Page, sarif: unknown, name = 'fixture.sarif') =>
  page.locator('input[type=file][accept*=".sarif"]').setInputFiles({ name, mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(sarif)) });

test('import says whole-or-nothing while it runs, unknown when the reply is lost, refused with nothing saved; the pager states its last page', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Import explain ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 51);
    const reports = async () => ((await (await ctx.get(project.security)).json()).scans ?? []).length as number;
    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toBeVisible({ timeout: 20_000 });
    const before = await reports();

    // 1) Held reply: the in-flight note; then the reply is lost → unknown, not "failed".
    let release!: () => void;
    const held = new Promise<void>((r) => { release = r; });
    let reached!: () => void;
    const arrived = new Promise<void>((r) => { reached = r; });
    await page.route('**/security/manage', async (route) => {
      if (route.request().postDataJSON()?.action !== 'import_sarif') return route.continue();
      reached();
      await held;
      return route.abort('connectionreset');
    });
    await pick(page, oneRule(51), 'held.sarif');
    await within(arrived, 15_000, 'the import request never left the page');
    const note = page.getByTestId('security-import-note');
    await expect(note).toContainText('Importing held.sarif');
    await expect(note).toContainText('Otto saves the whole report or nothing.');
    await expect(note).not.toContainText(/cancel/i);
    await taskEvidence(page, 'import-in-flight', true);
    release();
    const failure = page.getByTestId('security-import-failure');
    await expect(failure).toContainText('Import result unknown');
    await expect(failure).toContainText('check the report list before importing again');
    await expect(note).toHaveCount(0);
    expect(await reports()).toBe(before);
    await page.unroute('**/security/manage');

    // 2) A refusal saved nothing and says so.
    await page.route('**/security/manage', (route) => route.request().postDataJSON()?.action === 'import_sarif'
      ? route.fulfill({ status: 413, json: { code: 'payload_too_large', message: 'payload too large: The SARIF report exceeds 10,000 findings.' } })
      : route.continue());
    await pick(page, oneRule(51), 'too-big.sarif');
    await expect(failure).toContainText('Import refused');
    await expect(failure).toContainText('The SARIF report exceeds 10,000 findings. Nothing was saved.');
    await taskEvidence(page, 'import-refused');
    expect(await reports()).toBe(before);
    await page.unroute('**/security/manage');

    // 3) Invalid JSON is refused before anything is sent.
    await page.locator('input[type=file][accept*=".sarif"]').setInputFiles({ name: 'bad.sarif', mimeType: 'application/json', buffer: Buffer.from('{not json') });
    await expect(failure).toContainText('Import refused');
    await expect(failure).toContainText('Nothing was saved.');

    // 4) A real import of 51 occurrences: one beyond the 50-row page.
    await pick(page, oneRule(51), 'paged.sarif');
    await expect(failure).toHaveCount(0, { timeout: 20_000 });
    await expect.poll(reports, { timeout: 20_000 }).toBe(before + 1);
    const group = panel.getByTestId('security-finding-group').filter({ hasText: 'paged-rule' });
    await expect(group).toHaveCount(1, { timeout: 20_000 });
    const rowToggle = group.locator('.sec-row-toggle');
    if (await rowToggle.getAttribute('aria-expanded') !== 'true') await rowToggle.click({ timeout: 10_000 });
    await expect(rowToggle).toHaveAttribute('aria-expanded', 'true');
    const range = group.getByTestId('occurrence-range');
    await expect(range).toHaveText('Showing 1–50 of 51 occurrences');
    await expect(group.locator('.sec-occ')).toHaveCount(50);
    await group.getByRole('button', { name: 'Show 1 more (1 remaining)' }).click({ timeout: 10_000 });
    await expect(range).toHaveText('Showing 1–51 of 51 occurrences');
    await expect(group.locator('.sec-occ')).toHaveCount(51);
    await expect(group.getByRole('button', { name: /^Show \d+ more/ })).toHaveCount(0);
    await taskEvidence(page, 'pager-last-page', true);
  } finally {
    await ctx.dispose();
  }
});

test('a group of exactly one page shows no pager', async ({ page }, info) => {
  test.setTimeout(90_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Pager 50 ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 50);
    await expect(await ctx.post(project.security + '/manage', { data: { action: 'import_sarif', sarif: oneRule(50) } })).toBeOK();
    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const group = page.getByTestId('ide-security-page').getByTestId('security-finding-group').filter({ hasText: 'paged-rule' });
    await expect(group).toHaveCount(1, { timeout: 20_000 });
    const rowToggle = group.locator('.sec-row-toggle');
    if (await rowToggle.getAttribute('aria-expanded') !== 'true') await rowToggle.click({ timeout: 10_000 });
    await expect(rowToggle).toHaveAttribute('aria-expanded', 'true');
    await expect(group.locator('.sec-occ')).toHaveCount(50);
    await expect(group.getByTestId('occurrence-range')).toHaveCount(0);
    await expect(group.getByRole('button', { name: /^Show \d+ more/ })).toHaveCount(0);
  } finally {
    await ctx.dispose();
  }
});
