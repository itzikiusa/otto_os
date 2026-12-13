import { expect, test } from '@playwright/test';
import { holdResponse } from './controlled-transport';

test.use({ serviceWorkers: 'block', viewport: { width: 390, height: 756 } });

test('reopening Evaluator defaults keeps the footer clear of the prior save notification', async ({ page }) => {
  const path = '**/settings/skill-eval';
  let saved: unknown;
  await page.route(path, route => {
    if (route.request().method() === 'PUT') saved = route.request().postDataJSON();
    return saved ? route.fulfill({ json: saved }) : route.fallback();
  });
  const gate = await holdResponse(page, { path, method: 'PUT', scope: 'evaluator defaults' });
  await page.goto('/#/settings/skill-eval');
  const dialog = page.getByRole('dialog', { name: 'Evaluator defaults' });
  const iterations = dialog.getByRole('spinbutton', { name: 'Iterations' });
  const save = dialog.getByRole('button', { name: 'Save', exact: true });
  await expect(iterations).toBeEditable();
  const previous = await iterations.inputValue();
  const changed = previous === '4' ? '5' : '4';
  await iterations.fill(changed);
  await save.click();
  await gate.pending;
  await expect(dialog.getByTestId('eval-defaults')).toHaveAttribute('inert', '');
  await gate.release();
  const notice = page.getByText('Skills evaluator defaults saved');
  await expect(notice).toBeVisible();
  await page.goto('/#/settings/skill-eval');
  await expect(iterations).toHaveValue(changed);
  await iterations.fill(previous);
  await expect(save).toBeEnabled();
  expect(await notice.isVisible()).toBe(false);
  expect(await save.evaluate(el => {
    const r = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
  })).toBe(true);
});
