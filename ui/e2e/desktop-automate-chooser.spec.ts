import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

// The intent-first Automate chooser: on an EMPTY Automate page it is shown
// open (not a collapsed disclosure) with one row per place — Scheduled tasks,
// Workflows, Goal (a form on the Workflows page), Personal Agents — and each
// row goes there.

let ws = '';

test.beforeAll(async ({}, testInfo) => {
  if (testInfo.project.name !== 'desktop-browser') return;
  const a = await apiCtx();
  ws = await seedWorkspace(a.ctx, a.base, 'E2E Automate Chooser');
  await a.ctx.dispose();
});

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);
});

test('an empty Scheduled tasks page shows the chooser open, and a row opens its place', async ({ page }) => {
  await page.goto('/#/scheduled-tasks');
  const guide = page.getByTestId('automate-guide');
  await expect(guide).toBeVisible({ timeout: 15_000 });
  // Open: a section, not a collapsed <details>.
  await expect(guide).not.toHaveJSProperty('tagName', 'DETAILS');
  const rows = guide.getByTestId('automate-guide-row');
  await expect(rows).toHaveCount(4);
  await expect(rows.nth(0)).toContainText('Run one prompt or command on a schedule');
  await expect(guide.locator('[aria-current="page"]')).toContainText('Scheduled tasks');
  await expect(guide).toContainText('Every morning? One prompt → a Scheduled task.');

  await guide.getByRole('button', { name: /Workflows/ }).click();
  await expect(page).toHaveURL(/#\/workflows$/);
  await expect(page.locator('[data-testid="automate-guide"] [aria-current="page"]').filter({ visible: true })).toContainText('Workflows');
  // Goal is a place on the Workflows page: its row opens the Goal form there.
  await page.goBack();
  await expect(page).toHaveURL(/#\/scheduled-tasks$/);
  await guide.filter({ visible: true }).getByRole('button', { name: /^Keep working until your criteria are met/ }).click();
  await expect(page).toHaveURL(/#\/workflows$/);
  await expect(page.getByTestId('wf-goal-form')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('wf-goal-form')).toHaveCount(0);
  // …and from the Workflows page itself.
  await guide.filter({ visible: true }).getByRole('button', { name: /^Keep working until your criteria are met/ }).click();
  await expect(page.getByTestId('wf-goal-form')).toBeVisible();
});

test('the chooser fits a 390 px phone width', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/scheduled-tasks');
  const guide = page.getByTestId('automate-guide');
  await expect(guide).toBeVisible({ timeout: 15_000 });
  await expect(guide.getByTestId('automate-guide-row')).toHaveCount(4);
  await expectNoHorizontalOverflow(page);
});

for (const [route, label] of [['scheduled-tasks', 'Scheduled tasks'], ['workflows', 'Workflows']] as const) {
  test(`${label}: the header's ⋯ opens the chooser with this page marked`, async ({ page }) => {
    await page.goto(`/#/${route}`);
    await page.getByTestId('page-header').first().getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: /Which automation should I use/ }).click();
    const sheet = page.getByRole('dialog');
    await expect(sheet).toBeVisible();
    await expect(sheet.getByTestId('automate-guide-row')).toHaveCount(4);
    await expect(sheet.locator('[aria-current="page"]')).toContainText(label);
    await page.keyboard.press('Escape');
    await expect(sheet).toBeHidden();
  });
}
