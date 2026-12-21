import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace, seedGitRepo } from './seed';
import { expectNoHorizontalOverflow, openApiEditor } from './helpers';

test.use({ serviceWorkers: 'block', viewport: { width: 390, height: 844 } });

test('phone request tabs name edits and completion reveals the response', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(ws => localStorage.setItem('otto_workspace', ws), ws);
  await page.route('**/api-client/execute', r => r.fulfill({ json: {
    status: 200, status_text: 'OK', headers: [], body: 'Visible response', body_base64: '',
    truncated: false, too_large: false, duration_ms: 2, size_bytes: 16, content_type: 'text/plain', trace: [],
  } }));
  await openApiEditor(page);
  await page.getByLabel('Request URL', { exact: true }).fill('https://example.invalid/response');
  const active = page.locator('.req-tab.active');
  await expect(active.locator('.req-tab-main')).toHaveAccessibleName(/unsaved changes/);
  const close = active.locator('.req-tab-close');
  await expect(close).toHaveAccessibleName(/Close tab .+/);
  expect((await close.boundingBox())!.height).toBeGreaterThanOrEqual(36);
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(active.locator('.req-tab-main')).toHaveAccessibleName(/last send succeeded/);
  await expect(page.locator('.resp-pane')).toBeInViewport();
  await expectNoHorizontalOverflow(page);
});

test('site credentials are reachable and summaries identify degraded fetches', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(ws => localStorage.setItem('otto_workspace', ws), ws);
  await page.addInitScript(() => localStorage.setItem('otto.pagePrefs', JSON.stringify({ browser: { view: 'reader' } })));
  await page.route('**/browser/page?url=**', r => r.fulfill({ json: { url: 'https://example.invalid/page', title: 'Page', markdown: '# **Page**\n\n## A separate heading\nBody', html: '<p>Body</p>', engine: 'plain-fetch', degraded: true } }));
  await page.route('**/browser/summarize', r => r.fulfill({ json: { summary: 'A draft summary', engine: 'plain-fetch', degraded: true } }));
  await page.goto('/#/browser');
  // Off the desktop app (no autofill) Site credentials lives in the header ⋯.
  await page.getByRole('button', { name: 'More browser actions' }).click();
  await page.getByRole('menuitem', { name: 'Site credentials…' }).click();
  const modal = page.getByRole('dialog', { name: 'Site credentials', exact: true });
  await expect(modal.getByText('No saved site credentials', { exact: true })).toBeVisible();
  await expect(modal.getByRole('button', { name: 'Add credential', exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(modal).not.toBeVisible();
  await page.getByPlaceholder('e.g. https://example.com').fill('https://example.invalid/page');
  await page.getByPlaceholder('e.g. https://example.com').press('Enter');
  await page.getByRole('button', { name: 'More browser tools' }).click();
  await page.getByRole('menuitem', { name: 'Summarize this page' }).click();
  await expect(page.locator('.summary')).toContainText('A draft summary');
  await expect(page.locator('.summary')).toContainText('plain-fetch');
  await expect(page.locator('.summary')).toContainText('No JavaScript ran');
  await expect(page.getByRole('heading', { name: 'Page', exact: true })).toHaveCount(1);
  await expect(page.getByRole('heading', { name: 'A separate heading' })).toBeVisible();
  await expect(page.getByText('This page was fetched without running JavaScript.')).not.toBeVisible();
  await expect(page.locator('.summary time')).toBeVisible();
  await page.getByRole('button', { name: 'Close summary' }).click();
  await expect(page.getByText('This page was fetched without running JavaScript.')).toBeVisible();
  await expectNoHorizontalOverflow(page);
});

test('failed collection pull stays open and Retry closes only after success', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await seedGitRepo(ctx, base, ws);
  await ctx.dispose();
  await page.addInitScript(ws => localStorage.setItem('otto_workspace', ws), ws);
  let fail = true;
  await page.route('**/api-collections/pull', r => fail
    ? r.fulfill({ status: 503, json: { message: 'Repository unavailable' } })
    : r.fulfill({ json: { files: [] } }));
  await openApiEditor(page);
  await page.getByRole('button', { name: 'Sync with Git…', exact: true }).click();
  const modal = page.getByRole('dialog', { name: 'Sync collections with Git' });
  await modal.getByRole('combobox', { name: 'Action' }).selectOption('copy');
  await modal.getByRole('button', { name: 'Pull copies', exact: true }).click();
  await expect(modal).toBeVisible();
  await expect(modal.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  fail = false;
  await modal.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(modal).not.toBeVisible();
});

test('a tablet keeps the URL visible, and each phone tab retains its response and safe destination', async ({ page }) => {
  await page.setViewportSize({ width: 834, height: 1100 });
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_right_open', '0');
  }, ws);
  await page.route(/\/api-client\/(?:collections|requests\/summaries|history\/summaries)$/, r => r.fulfill({ json: [] }));
  await page.route('**/api-client/execute', r => r.fulfill({ json: {
    status: 200, status_text: 'OK', headers: [], body: r.request().postData()?.includes('/status') ? 'Status response' : 'Health response',
    body_base64: '', truncated: false, too_large: false, duration_ms: 2, size_bytes: 16, content_type: 'text/plain', trace: [],
  } }));
  await openApiEditor(page);
  const url = page.getByLabel('Request URL', { exact: true });
  const send = page.getByRole('button', { name: 'Send', exact: true });
  const tabs = page.locator('.req-tab-main');
  const response = page.locator('.resp-pane');
  const status = 'https://example.invalid/status';
  await url.fill(status);
  await expect(send).toBeInViewport();
  expect(await url.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await send.click();
  await expect(response).toContainText('Status response');
  const show = page.getByRole('button', { name: 'Show Collections' });
  await show.click();
  const drawer = page.getByRole('dialog', { name: 'Collections' });
  await expect(drawer).toBeVisible();
  await expect(drawer).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: test.info().outputPath('collections-tablet.png'), animations: 'disabled' });
  await page.keyboard.press('Escape');
  await expect(show).toBeFocused();
  await expect(url).toHaveValue(status);
  await expect(response).toContainText('Status response');
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('button', { name: 'New request tab' }).click();
  await url.fill('https://example.invalid/health');
  await send.click();
  await expect(response).toContainText('Health response');
  await expect(tabs).toHaveText(['GET /status', 'GET /health']);
  await page.screenshot({ path: test.info().outputPath('api-phone-tabs.png') });
  for (const tab of await tabs.all()) {
    await expect(tab).toBeInViewport({ ratio: 1 });
    await expect(tab).toHaveAccessibleName(/unsaved changes, last send succeeded/);
  }
  await tabs.first().click();
  await expect(url).toHaveValue(status);
  await expect(response).toContainText('Status response');
  await tabs.last().click();
  await expect(response).toContainText('Health response');
  await url.fill('https://private:secret@staging.invalid/status?ticket=private#hidden');
  await expect(tabs.first()).toContainText('example.invalid');
  await expect(tabs.last()).toContainText('staging.invalid');
  await expect(tabs.last()).not.toHaveAttribute('title', /private|secret|hidden/);
  await expect(page.locator('.req-tab.active .req-tab-close')).toBeInViewport({ ratio: 1 });
  for (const host of await page.locator('.req-tab-host').all()) {
    await expect(host).toBeInViewport({ ratio: 1 });
    expect(await host.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  }
  await page.screenshot({ path: test.info().outputPath('api-phone-destinations.png'), animations: 'disabled' });
  await page.locator('.req-tab.active .req-tab-close').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('staging.invalid');
  await expect(dialog).not.toContainText(/private|secret|hidden/);
  await expectNoHorizontalOverflow(page);
});
