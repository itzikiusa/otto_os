import { test, expect, type Page } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { openApiHeaderMenu, openPage } from './helpers';

// API from a repository:
//   • Import… → Repository reads a folder and shows a review; nothing is saved
//     until "Create collection"
//   • the collection opens beside its code, with the checks and the table; its
//     row is marked and the tab has its name
//   • the new environment is chosen when none was, and never replaces one
//   • "Update from repo" lists what changed before it applies it and never
//     deletes a request
//   • trying refuses a production environment, and needs a tick when neither
//     the name nor the host says it is not production
// Desktop-browser project only.

let ws = '';
let dir = '';
const RUN = Math.random().toString(36).slice(2, 7);
const NAME = `Orders ${RUN}`;

const spec = (paths: string): string =>
  `openapi: 3.0.3\ninfo: {title: Orders, version: "1"}\npaths:\n${paths}`;
const op = (path: string, summary: string): string =>
  `  ${path}:\n    get:\n      summary: ${summary}\n      responses: {"200": {description: ok}}\n`;

test.beforeAll(async () => {
  const s = await apiCtx();
  ws = await seedWorkspace(s.ctx, s.base);
  await s.ctx.dispose().catch(() => {});
  dir = tempDir('otto-e2e-api-repo-');
  writeFileSync(join(dir, 'openapi.yaml'), spec(op('/orders', 'List orders') + op('/health', 'Health')));
});

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((wsId) => {
    if (!localStorage.getItem('otto_workspace')) localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);
});

/** The active environment is shared by every page of this daemon. Here it is
 *  `active` or none, and choosing another one is only noted, not saved. */
async function ownEnvironment(page: Page, active: string | null): Promise<string[]> {
  const chosen: string[] = [];
  await page.route(/\/api-client\/environments$/, async (route) => {
    if (route.request().method() !== 'GET') return route.continue();
    const response = await route.fetch();
    const list = (await response.json()) as { id: string; is_active: boolean }[];
    await route.fulfill({ response, json: list.map((env) => ({ ...env, is_active: env.id === active })) });
  });
  await page.route(/\/api-client\/environments\/[^/]+\/activate$/, (route) => {
    chosen.push(route.request().url().split('/').at(-2)!);
    return route.fulfill({ json: {} });
  });
  return chosen;
}

test('reads a folder, reviews it, saves it, then follows the code', async ({ page }) => {
  const chosen = await ownEnvironment(page, null);
  await openPage(page, 'api');
  await openApiHeaderMenu(page);
  await page.getByRole('menuitem', { name: 'Import…', exact: true }).dispatchEvent('click');
  await page.getByRole('dialog').getByRole('tab', { name: 'Repository' }).click();
  await page.getByRole('button', { name: 'Choose a repository…' }).click();

  const dialog = page.getByRole('dialog');
  await dialog.getByRole('tab', { name: 'Folder' }).click();
  await dialog.getByLabel('Folder', { exact: true }).and(page.locator('input')).fill(dir);
  await dialog.getByRole('button', { name: 'Read it' }).click();

  // The review, before anything exists.
  await expect(dialog.getByRole('heading', { name: /^Add the repository “/ })).toBeVisible({ timeout: 30_000 });
  await expect(dialog.getByText('2 routes', { exact: true })).toBeVisible({ timeout: 30_000 });
  await expect(dialog.getByText('Started from openapi.yaml in the repository.')).toBeVisible();
  await expect(page.locator('.tree').getByText(NAME)).toHaveCount(0);
  await dialog.getByLabel('Collection name').fill(NAME);
  await dialog.getByLabel('Environment name').fill(`Production ${RUN}`);
  const address = dialog.getByLabel('Address');
  await address.fill('https://orders.eu-west-1.staging.internal.example.com/v1');
  expect(await address.evaluate((el) => el.scrollWidth - el.clientWidth), 'the whole address shows').toBeLessThanOrEqual(0);
  await address.fill('https://api.example.com');
  await dialog.getByRole('button', { name: 'Create collection' }).click();

  // The collection beside its code.
  await expect(page.getByRole('heading', { name: NAME })).toBeVisible({ timeout: 15_000 });
  expect(page.url()).toContain('#/api/repo/');
  // Its row in the list says where it comes from. The test below may save one at the same time.
  await expect(page.locator('.tree').getByRole('treeitem').filter({ hasText: NAME }).getByRole('img', { name: 'Read from a repository' })).toHaveCount(1);
  const marked = page.locator('.tree').getByRole('treeitem', { selected: true });
  await expect(marked).toHaveCount(1);
  await expect(marked).toContainText(NAME);
  await expect(page.locator('.req-tab.active')).toHaveText(NAME);
  // No environment was chosen: the new one is.
  await expect(page.getByRole('button', { name: /^Environment: Production/ })).toBeVisible();
  expect(chosen).toHaveLength(1);
  await expect(page.getByText('The spec is valid and every example matches its schema')).toBeVisible();
  await page.getByRole('tab', { name: /^All/ }).click();
  const table = page.getByRole('table', { name: 'Requests' });
  await expect(table.getByText('/orders')).toBeVisible();

  // The document, to view and save.
  await page.getByRole('button', { name: 'OpenAPI file' }).click();
  await expect(dialog.getByRole('button', { name: 'Save as JSON' })).toBeEnabled();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);

  // The code moves on: one route added, one gone.
  writeFileSync(join(dir, 'openapi.yaml'), spec(op('/orders', 'List orders') + op('/invoices', 'List invoices')));
  await page.getByRole('button', { name: 'Update from repo' }).click();
  await expect(dialog.getByText('GET /invoices')).toBeVisible({ timeout: 30_000 });
  await expect(dialog.getByText('Marks the request as removed and keeps it')).toBeVisible();
  await dialog.getByRole('button', { name: 'Apply 2 changes' }).click();
  await expect(dialog).toHaveCount(0, { timeout: 15_000 });
  await page.getByRole('tab', { name: /^All/ }).click();
  await expect(table.getByText('/invoices')).toBeVisible();
  await expect(table.getByText('/health')).toBeVisible();
  await expect(table.getByText('Removed from the code')).toBeVisible();

  // Production is refused before anything could be sent.
  await page.getByRole('button', { name: 'Try…' }).click();
  await expect(dialog.getByRole('button', { name: /^Send 0 GET requests/ })).toBeDisabled();
  await dialog.getByRole('button', { name: 'Close', exact: true }).last().click();

  // The same address under a name that says nothing. Nothing is sent here.
  const { ctx, base } = await apiCtx();
  const environments = `${base}/api/v1/workspaces/${ws}/api-client/environments`;
  const made = (await (await ctx.get(environments)).json()).find((e: { name: string }) => e.name === `Production ${RUN}`);
  const plain = await ctx.post(environments, { data: { name: `Plain ${RUN}`, variables: made.variables } });
  expect(plain.ok()).toBe(true);
  const plainId = (await plain.json()).id as string;
  await ctx.dispose();
  await page.reload();
  await page.getByRole('button', { name: 'Try…' }).click();
  await dialog.getByLabel('Environment').selectOption(plainId);
  await expect(dialog.getByText('Otto can’t tell whether this is production.')).toBeVisible();
  const send = dialog.getByRole('button', { name: /^Send \d+ GET request/ });
  await expect(send).toBeDisabled();
  await dialog.getByLabel('I checked: api.example.com is not production').check();
  await expect(send).toBeEnabled();
});

test('saving a collection keeps the environment the person chose', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const mine = await ctx.post(`${base}/api/v1/workspaces/${ws}/api-client/environments`, { data: { name: `Mine ${RUN}` } });
  expect(mine.ok()).toBe(true);
  const chosen = await ownEnvironment(page, (await mine.json()).id as string);
  await ctx.dispose();
  await openPage(page, 'api');
  const environment = page.getByRole('button', { name: `Environment: Mine ${RUN}` });
  await expect(environment).toBeVisible();

  // The header has the button beside New request, and neither is the primary one.
  const add = page.getByRole('button', { name: 'Add a repository…', exact: true });
  await expect(page.locator('.page-header-bar .btn.primary')).toHaveCount(0);
  await add.click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('tab', { name: 'Folder' }).click();
  await dialog.getByLabel('Folder', { exact: true }).and(page.locator('input')).fill(dir);
  await dialog.getByRole('button', { name: 'Read it' }).click();
  await dialog.getByLabel('Collection name').fill(`Second ${RUN}`);
  await dialog.getByLabel('Environment name').fill(`Staging ${RUN}`);
  await dialog.getByRole('button', { name: 'Create collection' }).click();
  await expect(page.getByRole('heading', { name: `Second ${RUN}` })).toBeVisible({ timeout: 15_000 });
  await expect(environment).toBeVisible();
  expect(chosen).toEqual([]);
});
