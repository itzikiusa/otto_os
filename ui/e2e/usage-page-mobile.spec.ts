// Usage on a phone: the first screen reads top to bottom (what is left, the
// total and its chart, Where it went); the By-model rows never scroll sideways, and the switch is finger-sized.
import { test, expect, type Page } from '@playwright/test';
import { routeUsage, usageMore } from './usage-page-fixture';
import { expectFingerSized, expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { holdResponse } from './controlled-transport';
import { cannedLimits, routeLimits } from './usage-remaining-fixture';
import type { LimitsResp } from '../src/lib/api/types/usage-limits';

test.use({ serviceWorkers: 'block' });
const phone = (page: Page) => page.evaluate(() => window.innerWidth <= 640);

test('four logins keep plan warnings visible and the model breakdown two taps away', async ({ page }) => {
  test.skip(page.viewportSize()!.width > 640, 'phone layouts only');
  await routeUsage(page);
  const limits = cannedLimits() as LimitsResp;
  const [work, max] = limits.accounts;
  limits.accounts.push({ ...work, key: 'full', account_id: 'full', label: 'Personal',
    status: 'ok', taken_at: new Date().toISOString(), limit_reached: 'weekly',
    windows: [{ ...work.windows[1], left_percent: 0, used_percent: 100 }],
  }, { ...max, key: 'team', account_id: 'team', label: 'Team' });
  await routeLimits(page, limits);
  await page.goto('/#/usage');
  const remaining = page.getByTestId('usage-remaining');
  await expect(remaining.locator('.acct')).toHaveCount(4);
  await expect(remaining.getByTestId('limits-stale')).toBeVisible();
  await expect(remaining.getByTestId('limits-reached')).toBeVisible();
  await expect(remaining.locator('.why.open')).toHaveCount(0);
  const jump = page.getByRole('button', { name: 'Jump to breakdown' });
  await expectFullyInViewport(page, jump);
  await jump.tap();
  const tab = page.getByTestId('usage-where-model');
  await expectFullyInViewport(page, tab);
  await tab.tap();
  await expect(page.getByTestId('usage-models').locator('.cost-row')).toHaveCount(4);
  await expectNoHorizontalOverflow(page);
});

test('pull remains busy until the plan reading settles and reports a failure', async ({ page }) => {
  const { calls } = await routeUsage(page);
  const held = await holdResponse(page, { path: /usage\/limits\?refresh=1/, scope: 'Pulled limits' });
  await page.goto('/#/usage');
  const body = page.locator('.usage .page-body');
  await expect(body).toHaveAttribute('data-pull-refresh', 'idle');
  await expect(page.getByTestId('usage-spend')).toBeVisible();
  await expect(page.getByTestId('limits-stale')).toBeVisible();
  await body.evaluate(el => {
    const touch = (phase: string, y: number) => {
      const finger = { identifier: 1, clientX: 100, clientY: y };
      el.dispatchEvent(Object.assign(new Event('touch' + phase, { bubbles: true, cancelable: true }), {
        touches: phase === 'end' ? [] : [finger], changedTouches: [finger],
      }));
    };
    touch('start', 100);
    touch('move', 112);
    touch('move', 210);
    touch('end', 210);
  });
  await expect(body).toHaveAttribute('data-pull-refresh', 'busy');
  await held.pending;
  await expect(page.getByTestId('page-header')).toContainText('Refreshing limits');
  // The client repeats a 503 right after a boot, so it stays down until the page says so.
  await held.failUntil(503, 'Plan offline', () => expect(page.getByTestId('page-header')).toContainText('Limits stale'));
  await expect(body).toHaveAttribute('data-pull-refresh', 'idle');
  expect(calls.filter(c => c.endsWith('/usage/summary'))).toHaveLength(2);
});

test('model rows stay inside their card and the switch takes a finger', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  test.skip(!(await phone(page)), 'phone layouts only');
  await expect(page.getByTestId('usage-spend')).toContainText('tokens');
  await page.getByRole('button', { name: 'Est. cost' }).tap();
  await expect(page.getByTestId('usage-spend')).toContainText('on track for');
  const tab = page.getByTestId('usage-where-model');
  expect((await tab.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  // The header's Refresh and ⋯ and the table's export take a finger (design review 2, H8).
  const head = page.getByTestId('page-header');
  await expectFingerSized(...(await head.getByRole('group', { name: 'Time window' }).getByRole('button').all()));
  await expectFingerSized(...(await head.locator('.ph-actions :is(.btn, .icon-btn):visible').all()), head.locator('.ph-more'), page.getByTestId('usage-export'));
  await tab.tap();
  const models = page.getByTestId('usage-models');
  await expect(models.locator('.cost-row')).toHaveCount(4);
  const vw = page.viewportSize()!.width;
  for (const row of await models.locator('.cost-row').all()) {
    await row.scrollIntoViewIfNeeded();
    const cost = (await row.locator('.amount').boundingBox())!;
    expect(cost.x + cost.width, 'cost inside the screen').toBeLessThanOrEqual(vw);
    expect(await row.evaluate((el) => el.scrollWidth <= el.clientWidth + 1), 'row does not scroll sideways').toBe(true);
  }
  await usageMore(page, 'Budgets…');
  await expect(page.getByRole('dialog', { name: 'Budgets' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expectNoHorizontalOverflow(page);
});

test('Usage keeps current allowances before the chart at compact widths', async ({ page }, info) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  await expect(page.getByTestId('usage-refreshed')).toContainText('Updated');
  const remaining = page.getByTestId('usage-remaining');
  await expect(remaining).toBeVisible();
  if (page.viewportSize()!.width <= 640) {
    const chart = page.getByRole('heading', { name: /tokens in 30 days/ });
    expect((await remaining.boundingBox())!.y).toBeLessThan((await chart.boundingBox())!.y);
  }
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ animations: 'disabled', path: info.outputPath('usage-compact.png') });
  await page.locator('html').evaluate((el) => el.setAttribute('dir', 'rtl'));
  await expectNoHorizontalOverflow(page);
});

test('all four time windows fit their touch control and remain tappable at its bottom edge', async ({ page }) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  const group = page.getByRole('group', { name: 'Time window' });
  const buttons = group.getByRole('button');
  await expect(buttons).toHaveCount(4);
  const controls = await buttons.all();
  await expectFingerSized(...controls);
  for (const control of controls) {
    const parent = (await group.boundingBox())!;
    const box = (await control.boundingBox())!;
    expect(box.y).toBeGreaterThanOrEqual(parent.y);
    expect(box.y + box.height).toBeLessThanOrEqual(parent.y + parent.height + 1);
    await control.tap({ position: { x: box.width / 2, y: box.height - 3 } });
    await expect(control).toHaveAttribute('aria-pressed', 'true');
    const days = (await control.innerText()).replace('d', '');
    await expect(page.getByTestId('usage-spend').getByRole('heading')).toContainText('in ' + days + ' days');
  }
  await expectNoHorizontalOverflow(page);
});

test('180-day chart dates and values fit, with touch controls for the peak and adjacent days', async ({ page }, info) => {
  await routeUsage(page);
  await page.goto('/#/usage');
  await page.getByRole('button', { name: '180d', exact: true }).tap();
  const svg = page.locator('.daily-svg');
  await expect(svg.locator('[data-daily-bar]')).toHaveCount(180);
  const peak = page.getByRole('button', { name: /^Peak ·/ });
  const next = page.getByRole('button', { name: 'Next day', exact: true });
  const prev = page.getByRole('button', { name: 'Previous day', exact: true });
  await expectFingerSized(peak);
  await peak.tap();
  await expectFingerSized(next, prev);
  const selected = page.getByLabel('Chart day');
  const day = await selected.inputValue();
  await expect(page.getByTestId('usage-daily-details')).toContainText('76,000,000 tokens');
  await next.tap();
  await expect(selected).not.toHaveValue(day);
  await prev.tap();
  await expect(selected).toHaveValue(day);
  for (const dir of ['ltr', 'rtl']) {
    await page.locator('html').evaluate((root, d) => root.setAttribute('dir', d), dir);
    await expect.poll(() => svg.evaluate(el => {
      const labels = Array.from(el.querySelectorAll('.axis-label'), label => label.getBoundingClientRect());
      return labels.every((a, i) => a.left >= 0 && a.right <= innerWidth && labels.slice(i + 1)
        .every(b => a.right < b.left || b.right < a.left || a.bottom < b.top || b.bottom < a.top));
    })).toBe(true);
    await expectNoHorizontalOverflow(page);
    if (dir === 'ltr') await page.screenshot({ path: info.outputPath('usage-peak.png') });
  }
});
