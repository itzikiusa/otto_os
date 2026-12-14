import { test, expect } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1100, height: 800 } });

test('Git keeps each destination and the branch list accessible beside Files', async ({ page }) => {
  await taskTheme(page);
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
  await page.goto('/#/git/rep_otto/graph');
  const git = page.locator('.gitpage');
  const side = page.getByRole('button', { name: 'Side panel', exact: true });
  await expect(git.locator('.gsb-input')).toBeVisible();
  if (await side.getAttribute('aria-expanded') !== 'true') await side.click();
  await expect(side).toHaveAttribute('aria-expanded', 'true');
  await expect.poll(() => git.evaluate(el => el.clientWidth)).toBeLessThan(640);
  const views = git.locator('.git-views');
  await expect(views.getByRole('tab')).toHaveText(['History', 'Pull requests', 'Review']);
  // Measuring before any clicks matters. A click can scroll clipped tabs into view.
  await expect.poll(() => views.getByRole('tab').evaluateAll(tabs => tabs.filter(tab => {
    const r = tab.getBoundingClientRect();
    return [r.left + 4, r.right - 4].some(x => !tab.contains(document.elementFromPoint(x, r.top + r.height / 2)));
  }).map(tab => tab.textContent))).toEqual([]);
  const mode = git.getByRole('combobox', { name: 'Search by', exact: true });
  await expect(mode).toBeVisible();
  await expect.poll(() => mode.evaluate(el => el.getBoundingClientRect().right <= el.closest('.gsb')!.getBoundingClientRect().right)).toBe(true);
  const show = git.getByRole('button', { name: 'Show Branches' });
  await expect(show).toBeVisible();
  await taskEvidence(page, 'history-beside-files');
  await show.press('Enter');
  const branches = page.getByRole('dialog', { name: 'Branches', exact: true });
  await expect(branches).toBeVisible();
  await taskEvidence(page, 'branches-beside-files');
  await page.keyboard.press('Escape');
  await expect(branches).toBeHidden();
  await expect(show).toBeFocused();
  await side.click();
  await expect(side).toHaveAttribute('aria-expanded', 'false');
  await expect(git.getByTestId('git-history').locator('.ld-list')).toBeVisible();
  await expect(show).toBeHidden();
  await expect(views.getByRole('tab', { name: 'History' })).toHaveAttribute('aria-selected', 'true');
  await taskEvidence(page, 'history-after-files');
});

test('a working tree remains selectable without covering History after narrowing', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 1360, height: 844 });
  await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
  await page.goto('/#/git/rep_otto/graph');
  const views = page.locator('.git-views');
  const wip = page.locator('.gitpage .wip-row');
  await expect(wip).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.wip-panel')).toBeVisible();
  await views.getByRole('tab', { name: 'Review' }).click();
  await expect(wip).toBeHidden();
  await page.setViewportSize({ width: 834, height: 844 });
  await views.getByRole('tab', { name: 'History' }).click();
  await expect(wip).toBeVisible();
  await expect(page.locator('.wip-panel')).toBeHidden();
  await taskEvidence(page, 'tablet-restored-history');
  await wip.press('Enter');
  await expect(page.locator('.wip-panel')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.locator('.wip-panel')).toBeHidden();
  await expect(wip).toBeFocused();
});
