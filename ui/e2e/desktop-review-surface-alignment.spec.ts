// R8: one decision, every IDE surface. A linked PR (local reference) and a
// dismissal leave the Problems panel, the status strip and the Security list
// together; restoring brings the row back everywhere, and reloading the
// project never resurfaces linked work as new. Synthetic saved rows only.
import { expect, test, type Page } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const warnings = (page: Page, n: number) =>
  expect(page.getByTestId('ide-status-problems')).toHaveAttribute('aria-label', new RegExp('0 errors, ' + n + ' warnings? — open Problems'));

test('linked work leaves new work on every surface without being erased; restore returns it everywhere', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Surfaces ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 3);
    const { saved, security, scanId } = await saveReport(ctx, project, report(3));
    const findings: { fingerprint: string; rule: string }[] = (await (await ctx.get(saved)).json()).findings;
    const fp = (i: number) => findings.find((f) => f.rule === 'sample-0000' + (i + 1))!.fingerprint;
    const manage = async (data: Record<string, unknown>) =>
      expect(await ctx.post(security + '/manage', { data: { action: 'review_finding', scan_id: scanId, previous: null, ...data } })).toBeOK();
    await manage({ fingerprint: fp(1), decision: { state: 'in_progress', repo_id: 'local-fixture', number: 8 } });
    await manage({ fingerprint: fp(2), decision: { state: 'not_relevant', reason: 'Example only' } });
    const status = async () => (await (await ctx.get(saved + '/review-status')).json());
    expect(await status()).toMatchObject({ open: 1, in_progress: 1, not_relevant: 1 });

    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    const problems = page.getByTestId('ide-problems-panel');
    const checkIde = async (open: string[]) => {
      await warnings(page, open.length);
      await page.getByTestId('ide-status-problems').click({ timeout: 15_000 });
      await expect(problems).toBeVisible();
      for (const i of [0, 1, 2]) {
        const rule = 'sample-0000' + (i + 1);
        await expect(problems.getByText(rule), rule).toHaveCount(open.includes(rule) ? 1 : 0);
      }
    };
    // Opening the project: only the open row is new work.
    await checkIde(['sample-00001']);
    await taskEvidence(page, 'ide-linked');
    // Reopening never resurfaces the linked row as new.
    await page.reload();
    await checkIde(['sample-00001']);

    // The Security list agrees and keeps the linked row with its link.
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(1);
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(groups).toHaveCount(3);
    const linked = groups.filter({ hasText: 'sample-00002' });
    await linked.getByRole('button', { name: 'Show details' }).first().click();
    await expect(linked.getByRole('button', { name: /In progress · PR #8/ })).toBeVisible();
    await taskEvidence(page, 'security-linked', true);

    // Restore the linked row from its history: it is new work again everywhere.
    await linked.getByRole('button', { name: 'Review history', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Review history' });
    await expect(dialog).toContainText('In progress · local-fixture #8');
    await expect(dialog).toContainText('Restoring this finding won’t change the pull request.');
    await dialog.getByRole('button', { name: 'Restore finding' }).click();
    await expect(dialog).toBeHidden();
    await expect(panel.getByRole('button', { name: /In progress · PR #8/ })).toHaveCount(0);
    expect(await status()).toMatchObject({ open: 2, in_progress: 0, not_relevant: 1 });
    // The earlier record stays.
    const history = await (await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fp(1)))).json();
    expect(history.events.map((e: { decision: { state: string } }) => e.decision.state)).toEqual(['reopen', 'in_progress']);

    await page.getByRole('button', { name: 'Back to IDE' }).click({ timeout: 15_000 });
    await checkIde(['sample-00001', 'sample-00002']);
    await page.reload();
    await checkIde(['sample-00001', 'sample-00002']);
    await taskEvidence(page, 'ide-restored');
    writeFileSync(info.outputPath('surfaces.json'), JSON.stringify({ status: await status(), history: history.events.length }, null, 2));
  } finally {
    await ctx.dispose();
  }
});
