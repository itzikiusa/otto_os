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
  await expectTouchLabels(page.getByRole('group', { name: 'Filter by run status' }).getByRole('button'), 5);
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
