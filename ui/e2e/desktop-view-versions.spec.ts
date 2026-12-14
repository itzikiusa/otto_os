import { expect, test } from '@playwright/test';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

test('local view versions preview, cancel and restore without losing the newer set', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  try {
    const name = 'View history ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 3);
    await saveReport(ctx, project, report(3));
    const writes: string[] = [];
    page.on('request', r => {
      if (r.url().includes('/security/') && r.method() !== 'GET') writes.push(r.method());
    });
    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const views = page.getByTestId('security-review-rules');
    await views.locator('summary').click();
    const button = (label: string) => views.getByRole('button', { name: label, exact: true });
    const versions = page.getByRole('dialog', { name: 'Saved view versions' });
    const create = async (title: string, level: string) => {
      await button('New view').click();
      await views.getByLabel('View name').fill(title);
      await views.getByLabel('View severity').selectOption(level);
      await button('Save view').click();
      await expect(button('Show ' + title)).toBeVisible();
    };
    await create('First view', 'medium');
    await button('Versions…').click();
    await versions.getByRole('button', { name: 'Save current version' }).click();
    await expect(versions).toContainText('Current views match version 1');
    const preview = versions.getByRole('list', { name: 'Views in this version' });
    const first = await preview.innerText();
    await page.keyboard.press('Escape');
    await expect(versions).toBeHidden();
    await create('New view 2', 'high');
    await button('Versions…').click();
    expect(await preview.innerText()).toEqual(first);
    const restore = versions.getByRole('button', { name: 'Restore version…' });
    await restore.click();
    const confirm = page.getByRole('dialog', { name: 'Restore version 1?' });
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    await expect(restore).toBeEnabled();
    await taskEvidence(page, 'views-preview', true);
    await restore.click();
    await confirm.getByRole('button', { name: 'Restore', exact: true }).click();
    await expect(versions).toBeHidden();
    await expect(button('Show New view 2')).toHaveCount(0);
    await expect(button('Show First view')).toBeVisible();
    await button('Versions…').click();
    await expect(versions).toContainText('Current views match version 1');
    await expect(preview).toContainText('New view 2');
    await versions.getByLabel('Preview version').selectOption('1');
    expect(await preview.innerText()).toEqual(first);
    await expect(restore).toBeDisabled();
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'views-restored', true);
    expect(writes).toEqual([]);
  } finally { await ctx.dispose(); }
});
