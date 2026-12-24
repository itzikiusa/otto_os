import { test, expect, type Locator } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
});

async function expectTouchLabels(buttons: Locator, count: number): Promise<void> {
  await expect(buttons).toHaveCount(count);
  await expect.poll(() => buttons.evaluateAll((els) => els.filter((el) => {
    const box = el.getBoundingClientRect();
    const text = document.createRange();
    text.selectNodeContents(el);
    const label = text.getBoundingClientRect();
    return box.height < 36 || box.width < 36 || label.top < box.top || label.bottom > box.bottom ||
      label.left < box.left || label.right > box.right;
  }).map((el) => el.textContent))).toEqual([]);
}

test('Git Focus and Workflow filters keep their labels inside their touch targets', async ({ page }) => {
  await page.goto('/#/git/focus');
  const choices = page.getByRole('group', { name: 'Which pull requests' }).getByRole('button');
  await expectTouchLabels(choices, 2);
  await choices.last().tap();
  await expect(choices.last()).toHaveAttribute('aria-pressed', 'true');
  await expectNoHorizontalOverflow(page);

  await page.goto('/#/workflows/runs');
  await expectTouchLabels(page.getByRole('tablist', { name: 'Workflows view' }).getByRole('tab'), 2);
  // The statuses are in the one filter menu; the picked one is a removable chip.
  const filter = page.getByTestId('wf-runs-filter');
  const box = (await filter.boundingBox())!;
  expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
  // iOS zooms into a field whose text is under 16px.
  const search = page.getByTestId('wf-runs-search');
  await expect(search).toHaveCSS('font-size', '16px');
  expect((await search.locator('xpath=..').boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await filter.tap();
  await expectTouchLabels(page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: /^(Any status|Failed|Running|Finished|Canceled)$/ }), 5);
  await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: 'Failed', exact: true }).tap();
  await expectTouchLabels(page.getByTestId('wf-runs-filter-status'), 1);
  await expectNoHorizontalOverflow(page);
});

test('Kubernetes pods with the same prefix retain their unique suffix in the name column', async ({ page }) => {
  await page.goto('/#/kubernetes/k8s_dev');
  for (const suffix of ['x2kqp', 'm8vzt']) {
    const name = page.getByTestId('k8s-row').locator('.resource-name').filter({ hasText: 'payments-api-7d9f8b6c4-' + suffix });
    await expect(name).toBeVisible();
    const tail = name.locator('.name-suffix');
    await expect(tail).toHaveText('-' + suffix);
    await expectFullyInViewport(page, tail, 'pod name suffix');
    expect(await name.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  }
  await expectNoHorizontalOverflow(page);
});
