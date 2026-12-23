import { test, expect } from '@playwright/test';
import { offlineReview, navigate } from './offlineReviewFixture';

test.use({ serviceWorkers: 'block' });

test('one offline review preserves file identity, approval, cost and draft across modules', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const project = await offlineReview(page);
  const thread = 'threads/' + project.thread;
  const draft = 'Check the retry path before submitting';
  await page.setViewportSize({ width: 1600, height: 950 });
  await page.goto('/#/' + thread);
  const composer = page.getByTestId('runtime-composer');
  await composer.fill(draft);
  await page.locator('a.file-ref', { hasText: project.file }).last().click();
  const inspector = page.getByTestId('inspector-files-tab');
  await expect(inspector).toContainText(project.text);
  await inspector.getByRole('button', { name: 'File actions' }).click();
  await page.getByRole('menuitem', { name: 'Open in IDE' }).click();
  await expect(page.locator('.ide-editor-area .cm-content').first()).toContainText(project.text);
  await navigate(page, 'git/' + project.repo);
  // History opens on the checked-out commit; the uncommitted diff is one click away.
  await page.getByRole('button', { name: /uncommitted file/ }).click();
  await expect(page.locator('.wip-panel .wp-diff')).toContainText(project.text);
  await navigate(page, 'git/' + project.repo + '/pr/' + project.pr.number);
  await expect(page.locator('.prd-title')).toHaveText(project.pr.title);
  await navigate(page, 'usage');
  await page.getByRole('button', { name: 'Est. cost' }).click();
  await page.getByTestId('usage-where-session').click();
  const cost = page.locator('.sess-row').filter({ hasText: project.cost.title });
  await expect(cost).toContainText('$2.75');
  await expect(cost).toHaveAttribute('title', new RegExp(project.thread));
  await navigate(page, thread);
  await expect(composer).toHaveValue(draft);
  await expect(page.getByTestId('runtime-approval-dock-mcp:' + project.approval.id)).toBeVisible();
  expect(errors).toEqual([]);
});
