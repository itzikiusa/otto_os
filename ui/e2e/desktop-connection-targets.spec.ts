import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes } from './db-mock';
import { expectFullyInViewport } from './helpers';

test.use({ hasTouch: true, serviceWorkers: 'block' });
const names = ['staging postgres', 'staging mysql', 'analytics clickhouse', ...Array.from({ length: 7 }, (_, i) => 'staging warehouse replica ' + i)];
const engines = ['postgres', 'mysql', 'clickhouse'] as const;
let wsId = '';
const ids: string[] = [];
const profiles: unknown[] = [];
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  wsId = await seedWorkspace(ctx, base);
  for (const [i, name] of names.entries()) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/connections`, {
      data: { name, kind: engines[i % 3], params: { host: '127.0.0.1', port: 9, user: 'mock', db: 'default' }, secret: 'mock', environment: 'staging', read_only: false },
    });
    expect(r.ok()).toBeTruthy();
    const profile = await r.json();
    profiles.push(profile);
    ids.push(profile.id);
  }
  await ctx.dispose();
});

async function setup(page: Page, width: number, all = false) {
  await page.emulateMedia({ colorScheme: width === 320 ? 'light' : 'dark' });
  await page.setViewportSize({ width, height: width === 320 ? 568 : width === 834 ? 1112 : 844 });
  await page.addInitScript(({ wsId, ids, all }) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_connhub_filter', 'all');
    if (all) localStorage.setItem('otto_db_open', JSON.stringify({ open: ids, selected: ids[0] }));
  }, { wsId, ids, all });
  // Other test workers can seed global profiles, even matching these names.
  await page.route(`**/workspaces/${wsId}/connections`, route => route.fulfill({ json: profiles }));
  for (const [i, id] of ids.entries()) await mockDbRoutes(page, id, { engine: engines[i % 3] });
  await page.goto(all ? '/#/database/' + ids[0] : '/#/connections');
}
const row = (page: Page, i: number) => page.locator(`.conn-row[data-connection-id="${ids[i]}"]`);
const editor = (page: Page) => page.locator('.qe-edit .cm-content');
const library = (page: Page) => page.getByRole('button', { name: 'All connections', exact: true });
const picker = (page: Page) => page.getByRole('tab', { name: /Switch connections/ });
async function type(page: Page, text: string) {
  await editor(page).tap();
  await page.keyboard.insertText(text);
  await expect(editor(page)).toContainText(text);
}

for (const width of [320, 390]) test(`${width} target menus, draft and filtered return`, async ({ page }) => {
  await setup(page, width);
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await expect(row(page, 2)).toBeVisible();
  for (const i of [0, 1, 2]) {
    const title = row(page, i).locator('.tr-title');
    await expect(title).toContainText(names[i]);
    expect(await title.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  }
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/conn-list-' + width + '.png'});
  await search.fill('staging');
  await row(page, 0).locator('.tr-main').tap();
  await type(page, 'SELECT 42');
  await expect(page.getByTestId('db-conn-state')).toBeVisible();
  const scope = page.getByTitle('Query database: default');
  await expect(scope).toBeVisible();
  expect(await scope.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/conn-wb-' + width + '.png'});
  await expectFullyInViewport(page, library(page), 'Connections');
  await expect(page.getByRole('button', { name: 'Back to Tables' })).toBeVisible();
  const more = page.locator('.target-bar .more');
  await more.tap();
  const menu = page.getByRole('menu');
  await expect(menu).toContainText(names[0]);
  for (const text of ['Test', 'Edit…', 'Close']) await expect(menu.getByRole('menuitem', { name: text, exact: true })).toBeVisible();
  await expect(menu).not.toContainText('Close others');
  await page.keyboard.press('Escape');
  await library(page).tap();
  await row(page, 1).locator('.tr-main').tap();
  await type(page, 'SELECT 71');
  await more.tap();
  await expect(menu).toContainText('Close others');
  await page.keyboard.press('Escape');
  await expect(page.locator('.conn-tab-close')).toHaveCount(0);
  await picker(page).tap();
  const choices = page.getByRole('dialog');
  await expect(choices).toContainText('127.0.0.1:9');
  await choices.getByRole('button', { name: /staging postgres/ }).tap();
  await expect(editor(page)).toContainText('SELECT 42');
  await library(page).tap();
  const sessions = page.getByTestId('open-session-tab');
  await expect(sessions).toHaveCount(2);
  await expect(sessions.filter({ hasText: names[0] })).toContainText('PostgreSQL · Current · Draft');
  await expect(sessions.filter({ hasText: names[1] })).toContainText('MySQL · Draft');
  for (const button of await sessions.locator('button').all()) {
    const size = (await button.boundingBox())!;
    expect(Math.min(size.width, size.height)).toBeGreaterThanOrEqual(44);
  }
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/conn-drafts-' + width + '.png'});
  await expect(search).toHaveValue('staging');
  await expect(row(page, 0)).toHaveAttribute('aria-selected', 'true');
  await search.press('Enter');
  await expect(editor(page)).toContainText('SELECT 42');
  await picker(page).tap();
  await choices.getByRole('button', { name: /staging mysql/ }).tap();
  await expect(editor(page)).toContainText('SELECT 71');
});

for (const width of [390, 834]) test(`${width} all ten sessions in two taps`, async ({ page }) => {
  await setup(page, width, true);
  await expect(picker(page)).toContainText('PostgreSQL · staging');
  await picker(page).tap();
  const choices = page.locator('.choices button');
  await expect(choices).toHaveCount(10);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/conn-pick-' + width + '.png'});
  await choices.filter({ hasText: names[9] }).tap();
  await expect(picker(page)).toContainText(names[9]);
  await expectFullyInViewport(page, picker(page), 'active target');
  await library(page).tap();
  await expect(page.getByTestId('open-session-tab')).toHaveCount(10);
});

test('phone test action and keyboard preview keep a full failure and retry', async ({ page }) => {
  await setup(page, 320);
  const reason = 'Rejected connection to the requested schema because of unavailable routing through the primary bastion. Request 12899.';
  await page.route(`**/connections/${ids[0]}/db/test`, r => r.fulfill({ json: { ok: false, message: reason, latency_ms: 389 } }));
  await row(page, 0).getByRole('button', { name: 'Test staging postgres' }).tap();
  await expect(row(page, 0)).toContainText(reason);
  await row(page, 0).getByRole('button', { name: 'Actions for staging postgres' }).tap();
  await page.getByRole('menuitem', { name: 'Show details' }).tap();
  const details = page.getByRole('region', { name: 'Connection details' });
  for (const field of ['389 ms', 'Last check', reason, '127.0.0.1:9']) await expect(details).toContainText(field);
  await page.keyboard.press('Escape');
  await page.setViewportSize({width: 1400, height: 880});
  await page.getByRole('combobox', { name: 'Search connections' }).fill(names[1]);
  const previewButton = details.getByRole('button', { name: 'Test staging mysql' });
  await previewButton.press('Enter');
  await expect(details).toContainText('Last check');
  await expect(page).toHaveURL(/#\/connections/);
});

test('pull refresh reloads connections and schema without changing scope or running SQL', async ({ page }) => {
  await setup(page, 390);
  const session = await page.context().newCDPSession(page);
  async function pull(start: string, path: string) {
    await expect(page.locator('[data-pull-refresh="idle"]:visible').first()).toBeVisible();
    const el = page.locator(start).first();
    await expect(el).toBeVisible();
    const box = (await el.boundingBox())!;
    const pos = { x: box.x + 25, y: box.y + box.height / 2 };
    await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [pos] });
    for (const delta of [25, 60, 110]) await session.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ ...pos, y: pos.y + delta }] });
    await expect(page.locator('[data-pull-refresh="armed"]')).toBeVisible();
    const response = page.waitForResponse(r => new URL(r.url()).pathname.endsWith(path));
    await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    expect((await response).ok()).toBeTruthy();
  }
  const queries: unknown[] = [];
  page.on('request', r => { if (r.url().endsWith('/db/query')) queries.push(r); });
  await pull('.conn-row .tr-main', '/connections');
  await row(page, 0).locator('.tr-main').tap();
  await type(page, 'SELECT 19');
  await page.getByRole('button', { name: 'Back to Tables' }).tap();
  await pull('.node-label', '/db/schema');
  await expect(page.getByRole('button', { name: 'Use shop for queries' })).toHaveAttribute('aria-pressed', 'false');
  expect(queries).toHaveLength(0);
});

test('expansion does not select a database, Run and variable prompts name and bind the active target', async ({ page }) => {
  await setup(page, 1400);
  await row(page, 1).locator('.tr-main').dblclick();
  const run = page.getByTestId('page-header').locator('.btn.primary');
  const queries: {node: string|null}[] = [];
  page.on('request', r => { if (r.url().endsWith('/db/query')) queries.push(r.postDataJSON()); });
  const use = page.getByRole('button', {name:'Use shop for queries'});
  await page.locator('[data-node-id="db:shop"] .node-label').click();
  await expect(use).toHaveAttribute('aria-pressed', 'false');
  await type(page, 'SELECT * FROM orders LIMIT 10');
  await run.click();
  await expect(page.locator('.grid tbody tr.selected, .grid tbody tr:not(.spacer)').first()).toBeVisible();
  expect(queries[0].node).toBeNull();
  await use.click();
  await expect(page.locator('.db-link')).toContainText('shop');
  await run.click();
  await expect.poll(() => queries.length).toBe(2);
  expect(queries[1].node).toBe('shop');
  await editor(page).click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.insertText('SELECT :order_id');
  await run.click();
  const prompt = page.getByTestId('vars-prompt');
  await expect(prompt).toContainText('staging mysql · 127.0.0.1:9 · shop · Staging');
  await prompt.getByLabel('Value for order_id').fill('1234');
  // Simulate a destination change underneath the modal.
  await page.locator('[data-node-id="db:analytics"] .scope-btn').evaluate(el => (el as HTMLButtonElement).click());
  await expect(prompt).toContainText('Target changed');
  await expect(page.getByRole('dialog').getByRole('button', {name:'Run'})).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(editor(page)).toContainText('SELECT :order_id');
  expect(queries).toHaveLength(2);
});

test('a filtered wide result keeps source rows 5 and 10, selection and scroll in the phone editor', async ({page}) => {
  await setup(page, 390);
  const columns = ['id', 'name', 'third', ...Array.from({length: 14}, (_, i) => 'metric' + i), 'eighteenth', 'status', 'last'];
  let runs = 0;
  await page.route(`**/connections/${ids[1]}/db/query`, route => {
    runs++;
    return route.fulfill({ json: {
      columns: columns.map(name => ({ name, type_hint: 'VARCHAR' })),
      rows: Array.from({length: 10}, (_, r) => columns.map(name => name === 'status' ? (r % 5 === 4 ? 'paid' : 'pending') : name + '-' + (r + 1))),
      stats: { duration_ms: 7, row_count: 10 }, truncated: false,
    } });
  });
  await row(page, 1).locator('.tr-main').tap();
  await type(page, 'SELECT * FROM shop.orders LIMIT 10');
  await page.getByTestId('page-header').locator('.btn.primary').tap();
  const search = page.getByRole('textbox', { name: 'Filter rows' });
  await search.fill('paid');
  await expect(page.locator('.grid tbody .rownum-n')).toHaveText(['5', '10']);
  const selected = page.getByRole('checkbox', { name: 'Select row 10' });
  await selected.check();
  for (const button of await page.locator('.sel-bar button').all()) await expectFullyInViewport(page, button, 'selection controls');
  const view = page.getByRole('button', { name: /^Result view:/ });
  await view.tap();
  await page.getByRole('menuitemcheckbox', { name: /^Vertical/ }).tap();
  await expect(page.locator('.vrec')).toHaveCount(2);
  await expect(page.locator('.vrec.selected .vrec-head')).toContainText('#10');
  await expect(page.locator('.vrec.selected .vrec-head')).toBeInViewport({ratio: 0.9});
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/conn-record.png'});
  const fields = page.getByRole('tree', { name: 'Record 10 fields' });
  await expect(fields.locator('.vk').first()).toHaveText('id');
  await expect(fields.locator('.vk').nth(1)).toHaveText('status');
  for (const value of ['third-10', 'last-10']) {
    const cell = fields.getByText(value, { exact: true });
    await cell.scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, cell, value);
    expect(await page.locator('.alt-view').evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  }
  await view.tap();
  await page.getByRole('menuitemcheckbox', { name: 'Grid', exact: true }).tap();
  await expect(search).toHaveValue('paid');
  await expect(selected).toBeChecked();
  await expect(page.locator('.grid tbody .rownum-n')).toHaveText(['5', '10']);
  const eighteenth = page.locator('.grid tbody td[data-r="9"][data-c="17"]');
  await eighteenth.scrollIntoViewIfNeeded();
  await eighteenth.tap();
  const grid = page.locator('.grid-scroll');
  const left = await grid.evaluate(el => el.scrollLeft);
  expect(left).toBeGreaterThan(0);
  await page.getByRole('button', { name: 'Edit the query' }).tap();
  await expect(editor(page)).toContainText('SELECT * FROM shop.orders');
  await page.getByRole('button', { name: 'Fold the editor' }).tap();
  await expect(selected).toBeChecked();
  await expect.poll(() => grid.evaluate(el => el.scrollLeft)).toBe(left);
  await expectFullyInViewport(page, eighteenth, 'same column');
  expect(runs).toBe(1);
});

test('returning to a scrolled list retains the saved position and highlighted row', async ({page}) => {
  await setup(page, 320);
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await search.fill('staging');
  const body = page.locator('.conn-root .page-body');
  await body.evaluate(el => el.scrollTop = 96);
  await expect.poll(() => body.evaluate(el => el.scrollTop)).toBe(96);
  await row(page, 4).locator('.tr-main').tap();
  await expect(editor(page)).toBeVisible();
  await library(page).tap();
  await expect(row(page, 4)).toHaveAttribute('aria-selected', 'true');
  await expect.poll(() => body.evaluate(el => el.scrollTop)).toBe(96);
});
