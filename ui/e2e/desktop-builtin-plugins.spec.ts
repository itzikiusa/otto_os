import { test, expect, devices, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

let workspace = '';
let story = '';
const title = `Saved workflow handoff ${process.pid}`;
const shots = process.env.OTTO_E2E_SHOTS;
const tabs = (page: Page) => page.getByRole('tablist', { name: 'View' });
const enable = (page: Page) => page.getByRole('button', { name: 'Enable Product', exact: true });

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  try {
    workspace = await seedWorkspace(ctx, base, 'Built-in plugins');
    const created = await ctx.post(`${base}/api/v1/workspaces/${workspace}/product/drafts`, { data: { title } });
    expect(created.ok(), await created.text()).toBeTruthy();
    story = (await created.json()).story.id;
  } finally {
    await ctx.dispose();
  }
});

test.beforeEach(async ({ context }) => {
  await context.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_bar_pref', 'hidden');
  }, workspace);
});

test('same-name plugin grants remain independent in the sidebar and a saved link', async ({ page }) => {
  const user = { id: 'member', username: 'member', display_name: 'Member', is_root: false, disabled: false };
  await page.route('**/api/v1/auth/me', r => r.fulfill({ json: { user, real_user: user } }));
  await page.route('**/api/v1/auth/capabilities', r => r.fulfill({ json: {
    capabilities: { design: 'edit', git: 'none', agents: 'view' },
    plugin_capabilities: { design: 'none', git: 'view' },
  } }));
  await page.route('**/api/v1/plugins', r => r.fulfill({ json: [
    { slug: 'design', name: 'Team drawings', has_ui: true, icon: 'box', running: false },
    { slug: 'git', name: 'Team activity', has_ui: true, icon: 'box', running: false },
  ] }));
  const loads: string[] = [];
  await page.route(/\/plugins\/(design|git)\/ui\//, route => {
    loads.push(route.request().url());
    return route.fulfill({ status: 200, contentType: 'text/html', body: '<p>Test plugin</p>' });
  });
  await page.goto('/#/plugin/design');
  await expect(page.getByText('You don’t have access to Team drawings plugin')).toBeVisible();
  const more = page.getByRole('button', { name: /^More \(\d+\)$/, expanded: false });
  if (await more.isVisible()) await more.click();
  await expect(page.locator('[data-nav-id="design"]').first()).toBeVisible();
  await expect(page.locator('[data-nav-id="plugin/design"]')).toHaveCount(0);
  await expect(page.locator('[data-nav-id="git"]')).toHaveCount(0);
  expect(loads).toHaveLength(0);
  await page.locator('[data-nav-id="plugin/git"]').first().click({ timeout: 6_000 });
  await expect(page.getByText('Team activity’s service stopped')).toBeVisible();
});

test('an old story link is inert until enabled, survives reload and leaves saved work intact when disabled', async ({ page }) => {
  const requests: string[] = [];
  page.on('request', (r) => {
    if (/\/(?:assets\/ProductPage-[^/]+\.js|modules\/product\/ProductPage\.svelte|stores\/product\.svelte\.ts|api\/v1\/product\/stories\/)/.test(r.url())) requests.push(r.url());
  });
  await page.goto(`/#/product/${story}`);
  await expect(enable(page)).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('[data-nav-id="product"]')).toHaveCount(0);
  expect(requests).toEqual([]);
  await enable(page).click();
  await expect(page.locator('.product-page')).toBeVisible();
  await expect(page.locator('.story-row[aria-current="true"]', { hasText: title })).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`#/product/${story}$`));
  expect(requests.some((url) => url.includes('/product/stories/'))).toBe(true);
  await page.reload();
  await expect(page.locator('.product-page')).toBeVisible();
  await page.goto('/#/settings/appearance');
  const toggle = page.getByTestId('builtin-product');
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await expect(page.locator('.product-page')).toHaveCount(0);
  await expect(page.locator('[data-nav-id="product"]')).toHaveCount(0);
  await page.goto(`/#/product/${story}`);
  await expect(enable(page)).toBeVisible();
  if (shots) await page.screenshot({ path: `${shots}/saved-story.png` });
  await enable(page).click();
  await expect(page.locator('.story-row[aria-current="true"]', { hasText: title })).toBeVisible();
});

test('a preference change from another window waits for a live editor to leave', async ({ page, context }) => {
  await page.goto(`/#/product/${story}`);
  await enable(page).click();
  await expect(page.locator('.product-page')).toBeVisible();
  const settings = await context.newPage();
  await settings.goto('/#/settings/appearance');
  await settings.getByTestId('builtin-product').click();
  await expect(settings.getByTestId('builtin-product')).toHaveAttribute('aria-checked', 'false');
  await expect(page.locator('.product-page')).toBeVisible();
  await page.goto('/#/design');
  await expect(page.getByTestId('design-lobby')).toBeVisible();
  await expect(page.locator('.product-page')).toHaveCount(0);
  await page.goto(`/#/product/${story}`);
  await expect(enable(page)).toBeVisible();
});

test('the Design Hall entry takes over the old favorite and opens Create', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_sidebar_known_modules', JSON.stringify(['product']));
    localStorage.setItem('otto_sidebar_favorites', JSON.stringify(['product']));
  });
  await page.goto('/#/settings/appearance');
  const design = page.locator('[data-nav-id="design"]:visible').first();
  await expect(design).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('[data-nav-id="product"]')).toHaveCount(0);
  await design.click();
  await expect(page).toHaveURL(/#\/design\/create$/);
  await expect(tabs(page).getByRole('tab')).toHaveText(['Create', 'Designs', 'Voice']);
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem('otto_sidebar_favorites') ?? '[]'))).toContain('design');
});

const { defaultBrowserType: _, ...phone } = devices['iPhone 14 Pro Max'];
for (const size of ['desktop', 'phone']) {
  test.describe(size, () => {
    if (size === 'phone') test.use(phone);
    test('old Design links retain Create, Designs and Voice on a clean device', async ({ page }) => {
      await page.goto('/#/product/design');
      await expect(page).toHaveURL(/#\/design$/);
      await expect(page.getByTestId('design-lobby')).toBeVisible({ timeout: 30_000 });
      await expect(tabs(page).getByRole('tab')).toHaveText(['Create', 'Designs', 'Voice']);
      for (const colorScheme of ['light', 'dark'] as const) {
        await page.emulateMedia({ colorScheme });
        await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
        await expectNoHorizontalOverflow(page);
        if (shots) await page.screenshot({ path: `${shots}/design-${size}-${colorScheme}.png` });
      }
      await tabs(page).getByRole('tab', { name: 'Voice' }).click();
      await expect(page).toHaveURL(/#\/design\/tts$/);
      await expect(tabs(page).getByRole('tab', { name: 'Voice' })).toHaveAttribute('aria-selected', 'true');
      await expectNoHorizontalOverflow(page);
      await tabs(page).getByRole('tab', { name: 'Create' }).click();
      await expect(page).toHaveURL(/#\/design\/create$/);
      await expect(tabs(page).getByRole('tab', { name: 'Create' })).toHaveAttribute('aria-selected', 'true');
      await expectNoHorizontalOverflow(page);
    });
  });
}
