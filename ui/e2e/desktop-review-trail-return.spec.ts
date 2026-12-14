// I9 (saved references only): from a saved finding's linked pull request and
// back. The PR is a local reference that no repository answers for, standing
// in for an inaccessible destination: it must not invent a title, and Back
// must land on the same report, group and occurrence without reselecting the
// project, even when that occurrence is past the first page of groups.
import { expect, test } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

test('a linked PR that cannot be read shows no title, and Back restores the exact occurrence past the first page', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Trail ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 130);
    const { saved, security, scanId } = await saveReport(ctx, project, report(130));
    const findings: { fingerprint: string; rule: string }[] = (await (await ctx.get(saved)).json()).findings;
    const target = findings.find((f) => f.rule === 'sample-00120')!;
    await expect(await ctx.post(security + '/manage', { data: { action: 'review_finding', scan_id: scanId, fingerprint: target.fingerprint,
      previous: null, decision: { state: 'in_progress', repo_id: 'local-fixture', number: 8 } } })).toBeOK();
    const before = await (await ctx.get(saved + '/review-status')).json();

    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups.first()).toBeVisible({ timeout: 20_000 });
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click({ timeout: 10_000 });
    // 130 groups: the target is on the second page of 100.
    const group = groups.filter({ hasText: 'sample-00120' });
    await expect(group).toHaveCount(0);
    await panel.getByRole('button', { name: /Show more findings \(30 more groups\)/ }).click({ timeout: 10_000 });
    await expect(group).toHaveCount(1, { timeout: 15_000 });
    const show = group.getByRole('button', { name: 'Show details' });
    if (await show.count()) await show.first().click({ timeout: 10_000 });
    await group.getByRole('button', { name: 'In progress · PR #8' }).click({ timeout: 10_000 });

    // The destination: the pull request route for a repository nobody can read.
    await expect(panel).toBeHidden({ timeout: 15_000 });
    await expect(page).toHaveURL(/#\/git\/local-fixture\/pr\/8/);
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    // The local way back names only the report.
    const backlink = page.getByRole('button', { name: 'Back to report' });
    await expect(backlink).toBeVisible();
    const destination = (await page.locator('#app-content').textContent({ timeout: 10_000 })) ?? '';
    // Nothing describes the PR: no title, branch or author from anywhere.
    for (const leak of ['Review SAST finding', 'sample-00120', project.root]) expect(destination).not.toContain(leak);
    await taskEvidence(page, 'linked-pr-unreadable', true);

    await page.goBack();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(page).toHaveURL(/#\/ide\/security$/);
    // Same project (no reselect), same report, the exact occurrence focused.
    await expect(page.getByTestId('ide-target-switcher')).toContainText(name);
    // Restored without pressing "Show more" again.
    const restored = groups.filter({ hasText: 'sample-00120' });
    await expect(restored).toHaveCount(1, { timeout: 15_000 });
    await expect(restored).toBeInViewport();
    await expect(restored.locator(':focus')).toHaveCount(1, { timeout: 15_000 });
    await taskEvidence(page, 'trail-returned');
    expect(await (await ctx.get(saved + '/review-status')).json()).toEqual(before);
    writeFileSync(info.outputPath('trail.json'), JSON.stringify({ destination: 'git/local-fixture/pr/8', destinationChars: destination.length, returned: true }, null, 2));
  } finally {
    await ctx.dispose();
  }
});

test('"Back to report" on a linked PR returns to the same report and occurrence without browser history', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Backlink ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 130);
    // Two reports: the link lives on the older one, so "same report" is checked.
    const older = await saveReport(ctx, project, report(130));
    await saveReport(ctx, project, report(3));
    const findings: { fingerprint: string; rule: string }[] = (await (await ctx.get(older.saved)).json()).findings;
    const target = findings.find((f) => f.rule === 'sample-00120')!;
    await expect(await ctx.post(older.security + '/manage', { data: { action: 'review_finding', scan_id: older.scanId, fingerprint: target.fingerprint,
      previous: null, decision: { state: 'in_progress', repo_id: 'local-fixture', number: 8 } } })).toBeOK();
    const before = await (await ctx.get(older.saved + '/review-status')).json();

    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups.first()).toBeVisible({ timeout: 20_000 });
    const picker = panel.getByRole('combobox', { name: /Report/ }).first();
    await picker.selectOption(older.scanId, { timeout: 10_000 });
    await expect(groups).toHaveCount(100, { timeout: 20_000 });
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click({ timeout: 10_000 });
    await panel.getByRole('button', { name: /Show more findings \(30 more groups\)/ }).click({ timeout: 10_000 });
    const group = groups.filter({ hasText: 'sample-00120' });
    await expect(group).toHaveCount(1, { timeout: 15_000 });
    const show = group.getByRole('button', { name: 'Show details' });
    if (await show.count()) await show.first().click({ timeout: 10_000 });
    await group.getByRole('button', { name: 'In progress · PR #8' }).click({ timeout: 10_000 });

    await expect(page).toHaveURL(/#\/git\/local-fixture\/pr\/8/);
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    const backlink = page.getByRole('button', { name: 'Back to report' });
    await expect(backlink).toHaveText('Back to report');
    await taskEvidence(page, 'backlink-on-pr', true);
    await backlink.click({ timeout: 10_000 });

    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(page).toHaveURL(/#\/ide\/security$/);
    await expect(page.getByTestId('ide-target-switcher')).toContainText(name);
    await expect(picker).toHaveValue(older.scanId);
    const restored = groups.filter({ hasText: 'sample-00120' });
    await expect(restored).toHaveCount(1, { timeout: 15_000 });
    await expect(restored).toBeInViewport();
    await expect(restored.locator(':focus')).toHaveCount(1, { timeout: 15_000 });
    // Used once: the link is gone when the PR is opened again from elsewhere.
    await page.goto('/#/git/local-fixture/pr/8');
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('button', { name: 'Back to report' })).toHaveCount(0);
    expect(await (await ctx.get(older.saved + '/review-status')).json()).toEqual(before);
  } finally {
    await ctx.dispose();
  }
});
