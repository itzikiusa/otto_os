import { holdResponse } from './controlled-transport';
import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes } from './db-mock';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';

test.use({ hasTouch: true, serviceWorkers: 'block' });
const names = ['staging postgres', 'staging mysql', 'analytics clickhouse', ...Array.from({ length: 7 }, (_, i) => 'staging warehouse replica ' + i)];
const engines = ['postgres', 'mysql', 'clickhouse'] as const;
let wsId = '';
const ids: string[] = [];
const profiles: unknown[] = [];
test.beforeAll(async () => {
  // A fully parallel worker can re-enter this hook for another test group.
  // Never append a second set of same-name profiles to the intercepted list.
  ids.length = profiles.length = 0;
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

async function setup(page: Page, width: number, all = false, customSections = false) {
  await page.emulateMedia({ colorScheme: width === 320 ? 'light' : 'dark' });
  await page.setViewportSize({ width, height: width === 320 ? 568 : width === 834 ? 1112 : 844 });
  await page.addInitScript(({ wsId, ids, all }) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_connhub_filter', 'all');
    if (all) localStorage.setItem('otto_db_open', JSON.stringify({ open: ids, selected: ids[0] }));
  }, { wsId, ids, all });
  // Other test workers can seed global profiles, even matching these names.
  if (!customSections) for (const path of ['connection-sections', 'brokers/clusters']) {
    await page.route(`**/workspaces/${wsId}/${path}`, route => route.fulfill({ json: [] }));
  }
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

async function expectDraftStripFits(page: Page) {
  const list = page.locator('.open-strip-list');
  const draft = list.getByText('PostgreSQL · Current · Draft');
  await expect(draft).toBeVisible();
  // A short strip fits without scrolling. Include the actual scrollport as
  // WebKit can paint the horizontal scrollbar across the second line.
  await expect.poll(() => draft.evaluate(meta => {
    const strip = meta.closest('.open-strip-list')!;
    const top = strip.getBoundingClientRect().top + strip.clientTop;
    const { top: start, bottom } = meta.getBoundingClientRect();
    return Math.max(strip.scrollWidth - strip.clientWidth, strip.scrollHeight - strip.clientHeight,
      top - start, bottom - top - strip.clientHeight);
  }), { message: 'Session subtitle fits inside the short strip without scrollbars' }).toBeLessThanOrEqual(1);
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
  await row(page, 0).locator('.row-open').getByText('Open', { exact: true }).tap();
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
  await page.getByTestId('conn-open-sessions').tap();
  const sessions = page.getByTestId('open-session-tab');
  await expect(sessions).toHaveCount(2);
  await expect(sessions.filter({ hasText: names[0] })).toContainText('PostgreSQL · Current · Draft');
  await expect(sessions.filter({ hasText: names[1] })).toContainText('MySQL · Draft');
  await expect(page.getByTestId('conn-open-sessions')).toHaveAccessibleName(/draft/);
  await expectDraftStripFits(page);
  for (const button of await sessions.locator('button').all()) {
    const size = (await button.boundingBox())!;
    // Chromium can report 43.999969 CSS px inside the translated dialog.
    expect(Number(Math.min(size.width, size.height).toFixed(3))).toBeGreaterThanOrEqual(44);
  }
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/conn-drafts-' + width + '.png'});
  await page.keyboard.press('Escape');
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
  await page.getByTestId('conn-open-sessions').tap();
  await expect(page.getByTestId('open-session-tab')).toHaveCount(10);
});

test('phone test action and keyboard preview keep a full failure and retry', async ({ page }) => {
  await setup(page, 320);
  const reason = 'Rejected connection to the requested schema because of unavailable routing through the primary bastion. Request 12899.';
  await page.route(`**/connections/${ids[0]}/db/test`, r => r.fulfill({ json: { ok: false, message: reason, latency_ms: 389 } }));
  await row(page, 0).locator('.details').tap();
  await page.getByRole('button', { name: 'Test staging postgres' }).tap();
  await page.keyboard.press('Escape');
  await expect(row(page, 0).locator('.conn-check-msg')).toContainText(reason.slice(0, 40));
  await row(page, 0).getByRole('button', { name: 'Actions for staging postgres' }).tap();
  await page.getByRole('menuitem', { name: 'Show details' }).tap();
  const details = page.getByRole('region', { name: 'Connection details' });
  for (const field of ['389 ms', 'Last check', reason, '127.0.0.1:9']) await expect(details).toContainText(field);
  await page.keyboard.press('Escape');
  await page.setViewportSize({width: 1400, height: 880});
  await page.getByRole('combobox', { name: 'Search connections' }).fill(names[1]);
  await row(page, 1).locator('.details').press('Enter');
  const previewButton = details.getByRole('button', { name: 'Test staging mysql' });
  await previewButton.press('Enter');
  await expect(details).toContainText('Last check');
  await expect(page).toHaveURL(/#\/connections/);
});

test('pull refresh reloads connections and schema without changing scope or running SQL', async ({ page, browserName }) => {
  await setup(page, 390);
  const session = browserName === 'chromium' ? await page.context().newCDPSession(page) : null;
  async function pull(start: string, path: string) {
    await expect(page.locator('[data-pull-refresh="idle"]:visible').first()).toBeVisible();
    const el = page.locator(start).first();
    await expect(el).toBeVisible();
    const box = (await el.boundingBox())!;
    const pos = { x: box.x + 25, y: box.y + box.height / 2 };
    async function touch(type: 'touchStart' | 'touchMove' | 'touchEnd', dy: number) {
      const point = { x: pos.x, y: pos.y + dy };
      if (session) return session.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [point] });
      // WebKit has no CDP input driver. Exercise the same gesture handlers
      // and release threshold with a DOM touch sequence.
      await el.evaluate((node, { type, point }) => {
        const finger = { identifier: 1, clientX: point.x, clientY: point.y };
        const event = new Event(type.toLowerCase(), { bubbles: true, cancelable: true, composed: true });
        node.dispatchEvent(Object.assign(event, { touches: type === 'touchEnd' ? [] : [finger], changedTouches: [finger] }));
      }, { type, point });
    }
    await touch('touchStart', 0);
    for (const delta of [25, 60, 110]) await touch('touchMove', delta);
    await expect(page.locator('[data-pull-refresh="armed"]')).toBeVisible();
    const response = page.waitForResponse(r => new URL(r.url()).pathname.endsWith(path));
    await touch('touchEnd', 110);
    expect((await response).ok()).toBeTruthy();
  }
  const queries: unknown[] = [];
  page.on('request', r => { if (r.url().endsWith('/db/query')) queries.push(r); });
  await pull('.conn-row .tr-main', '/connections');
  await row(page, 0).locator('.tr-main').tap();
  await type(page, 'SELECT 19');
  await page.getByRole('button', { name: 'Back to Tables' }).tap();
  await pull('.node-label', '/db/schema');
  await expect(page.getByRole('button', { name: /^(?:In use|Use for queries) — shop$/ })).toHaveAttribute('aria-pressed', 'false');
  expect(queries).toHaveLength(0);
});

test('expansion does not select a database, Run and variable prompts name and bind the active target', async ({ page }) => {
  await setup(page, 1400);
  await row(page, 1).locator('.tr-main').click();
  const run = page.getByTestId('page-header').locator('.btn.primary');
  const queries: {node: string|null}[] = [];
  page.on('request', r => { if (r.url().endsWith('/db/query')) queries.push(r.postDataJSON()); });
  const use = page.getByRole('button', {name:/^(?:In use|Use for queries) — shop$/});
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
  await page.getByRole('menuitemcheckbox', { name: /^Record/ }).tap();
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
  await expect(page.locator('.conn-row')).toHaveCount(names.length);
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await search.fill('staging');
  const body = page.locator('.conn-root .page-body');
  await body.evaluate(el => el.scrollTop = 96);
  await expect.poll(() => body.evaluate(el => el.scrollTop)).toBe(96);
  // Rows are two lines tall here, so reaching the row scrolls further than that.
  await row(page, 4).locator('.tr-main').scrollIntoViewIfNeeded();
  const top = await body.evaluate(el => el.scrollTop);
  expect(top).toBeGreaterThanOrEqual(96);
  await row(page, 4).locator('.tr-main').tap();
  await expect(editor(page)).toBeVisible();
  await library(page).tap();
  await expect(row(page, 4)).toHaveAttribute('aria-selected', 'true');
  await expect.poll(() => body.evaluate(el => el.scrollTop)).toBe(top);
});

for (const mode of ['pointer', 'keyboard', 'narrow']) test(`Back keeps the unopened connection preview by ${mode}`, async ({ page }) => {
  await taskTheme(page);
  await setup(page, 1400);
  if (mode === 'pointer') await page.emulateMedia({ colorScheme: 'light' });
  await row(page, 0).locator('.tr-main').click();
  await type(page, 'SELECT 91');
  await library(page).click();
  if (mode === 'narrow') await page.setViewportSize({ width: 820, height: 644 });
  const search = page.getByRole('combobox', { name: 'Search connections' });
  const target = row(page, 4);
  const detail = page.getByRole('region', { name: 'Connection details' });
  const reads: string[] = [];
  page.on('request', r => {
    const path = new URL(r.url()).pathname;
    if (path.includes('/connections/' + ids[4] + '/') || path.endsWith('/db/query')) reads.push(path);
  });
  await search.fill('staging');
  await expect(target).toBeVisible();
  if (mode === 'pointer') await target.locator('.details').click();
  else {
    for (let i = 0; i < names.length && await target.getAttribute('aria-selected') !== 'true'; i++) {
      await search.press('ArrowDown');
    }
  }
  await expect(target).toHaveAttribute('aria-selected', 'true');
  if (mode !== 'pointer') await page.getByRole('button', { name: 'Details for ' + names[4], exact: true }).press('Enter');
  await expect(detail).toContainText(names[4]);
  await page.keyboard.press('Escape');
  await taskEvidence(page, 'selected');
  if (mode === 'pointer') await page.locator('[data-nav-id="home"]:visible').first().click();
  else {
    await page.keyboard.press('Meta+k');
    const palette = page.getByRole('combobox', { name: 'Search commands' });
    await expect(palette).toBeFocused();
    await page.keyboard.type('hom');
    await expect(page.locator('[data-cmd][aria-selected="true"]')).toContainText('Go to Home');
    await page.keyboard.press('Enter');
  }
  await expect(page.getByRole('heading', { name: 'Home' }).first()).toBeVisible();
  if (mode === 'pointer') await page.getByRole('button', { name: 'Go back', exact: true }).first().click();
  else await page.keyboard.press('Meta+Shift+ArrowLeft');
  await expect(search).toHaveValue('staging');
  await expect(target).toBeVisible();
  const hint = page.locator('.conn-search-hint');
  await expect(hint).toContainText('Open ' + names[4] + ' · Staging · 127.0.0.1:9');
  if (mode === 'pointer') await expect(search).not.toBeFocused();
  else await expect(search).toBeFocused();
  if (mode === 'narrow') {
    for (const profile of [target, row(page, 0)]) {
      await expectFullyInViewport(page, profile.locator('.row-open'));
    }
  } else {
    await page.getByRole('button', { name: 'Details for ' + names[4], exact: true }).press('Enter');
    const open = detail.getByRole('button', { name: 'Open ' + names[4] + ' in workbench' });
    await expect(open).toBeVisible();
    await expect(open).not.toHaveClass(/ghost|primary/);
    await page.keyboard.press('Escape');
  }
  await expect(page.getByTestId('conn-open-sessions')).toHaveAccessibleName(/draft/);
  await taskEvidence(page, 'returned');
  await expect(target).toHaveAttribute('aria-selected', 'true');
  if (mode !== 'pointer') {
    await page.keyboard.press('ArrowDown');
    await expect(target).toHaveAttribute('aria-selected', 'false');
    await page.keyboard.press('ArrowUp');
    await expect(target).toHaveAttribute('aria-selected', 'true');
  }
  await expect(hint).toContainText(names[4]);
  expect(reads).toEqual([]);
  if (mode === 'narrow') await page.setViewportSize({ width: 1400, height: 844 });
  await row(page, 0).locator('.tr-main').click();
  await expect(editor(page)).toContainText('SELECT 91');
  expect(reads).toEqual([]);
});

test('switching workbench tabs takes priority over the library preview', async ({ page }) => {
  await setup(page, 1400);
  await row(page, 0).locator('.tr-main').click();
  await type(page, 'SELECT 92');
  await library(page).click();
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await search.fill('staging');
  await row(page, 1).locator('.tr-main').click();
  const tabs = page.getByRole('tablist', { name: 'Open connections' });
  await expect(tabs.getByRole('tab', { name: names[1] })).toHaveAttribute('aria-selected', 'true');
  await tabs.getByRole('tab', { name: names[0] }).click();
  await expect(editor(page)).toContainText('SELECT 92');
  await library(page).click();
  await page.keyboard.press('Escape');
  await expect(search).toHaveValue('staging');
  await expect(row(page, 0)).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator('.conn-search-hint')).toContainText(names[0]);
});

test('connection details keeps Tab on its buttons and restores the actions trigger', async ({ page }) => {
  await taskTheme(page);
  await setup(page, 820);
  await page.setViewportSize({ width: 820, height: 644 });
  const calls: string[] = [];
  await page.route('**/connections/' + ids[4] + '/**', route => {
    calls.push(route.request().method());
    return route.abort();
  });
  const actions = row(page, 4).getByRole('button', { name: 'Actions for ' + names[4] });
  await actions.click();
  await page.getByRole('menuitem', { name: 'Show details' }).click();
  await checkDetailsKeys(page, 4);
  expect(calls).toEqual([]);
});

async function checkDetailsKeys(page: Page, index: number) {
  const actions = row(page, index).getByRole('button', { name: 'Actions for ' + names[index] });
  const dialog = page.getByRole('dialog', { name: 'Connection details' });
  const button = (name: string) => dialog.getByRole('button', { name, exact: true });
  const close = button('Close');
  const pin = button('Pin ' + names[index]);
  const check = button('Test ' + names[index]);
  const open = button('Open ' + names[index] + ' in workbench');
  // Warm and cold previews start on the same action.
  for (const control of [pin, check, open]) await expect(control).toBeEnabled();
  await expect(pin).toBeFocused();
  await taskEvidence(page, 'connection-details-tab');
  for (const next of [check, open, button('Edit'), button('Copy destination'), close]) {
    await page.keyboard.press('Tab');
    await expect(next).toBeFocused();
  }
  for (const previous of [button('Copy destination'), button('Edit'), open, check, pin, close]) {
    await page.keyboard.press('Shift+Tab');
    await expect(previous).toBeFocused();
  }
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(actions).toBeFocused();
  await expect(page).toHaveURL(/#\/connections$/);
}

for (const route of ['ready', 'resize', 'home', 'agents']) test('Back restores a scrolled preview before keyboard details and the draft stays unsent' +
    (route === 'resize' ? ' after a resize' : route === 'ready' ? '' : ' immediately from ' + route), async ({ page }) => {
  const shrink = route === 'resize';
  await taskTheme(page);
  await setup(page, 1400);
  await row(page, 0).locator('.tr-main').click();
  const draft = 'SELECT 93';
  await type(page, draft);
  await library(page).click();
  await page.setViewportSize({ width: 820, height: 644 });
  await expect(page.getByTestId('conn-open-sessions')).toHaveAccessibleName(/draft/);

  const index = 2; // This profile matches staging by environment, after the name matches.
  const target = row(page, index);
  const search = page.getByRole('combobox', { name: 'Search connections' });
  const body = page.locator('.conn-root .page-body');
  const offset = () => body.evaluate(el => el.scrollTop);
  // Only the existing editor may read its mocked schema. Never open or
  // test the preview, run a query, or mutate a profile while navigating.
  const blocked: string[] = [];
  await page.route('**/api/v1/**', route => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    if (!['GET', 'HEAD', 'OPTIONS'].includes(req.method()) || path.endsWith('/db/query')
        || path.split('/').includes(ids[index])) {
      blocked.push(req.method() + ' ' + path.split('/').pop());
      return route.abort();
    }
    return route.fallback();
  });
  await search.fill('staging');
  await search.press('ArrowUp'); // Wrap from the current profile to the last match.
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(target).toBeInViewport();
  await expect.poll(offset).toBeGreaterThan(0);
  const top = await offset();
  await taskEvidence(page, 'scrolled-preview');

  await page.keyboard.press('Meta+k');
  const commands = page.getByRole('combobox', { name: 'Search commands' });
  await expect(commands).toBeFocused();
  await page.keyboard.type(route === 'agents' ? 'agents' : 'hom');
  await expect(page.locator('[data-cmd][aria-selected="true"]')).toContainText(route === 'agents' ? 'Go to Agents' : 'Go to Home');
  await page.keyboard.press('Enter');
  if (route === 'agents' || route === 'home') await expect(page).toHaveURL(new RegExp('#/' + route));
  else await expect(page.getByRole('heading', { name: 'Home' }).first()).toBeVisible();
  if (shrink) await page.setViewportSize({ width: 820, height: 500 });
  await page.keyboard.press('Meta+Shift+ArrowLeft');

  // Assert before bringing anything into view with Playwright.
  await expect(page).toHaveURL(/#\/connections$/);
  await expect(search).toHaveValue('staging');
  await expect(search).toBeFocused();
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(search).toHaveAttribute('aria-activedescendant', (await target.getAttribute('id'))!);
  await expect(page.getByTestId('conn-open-sessions')).toHaveAccessibleName(/draft/);
  if (!shrink) await expect.poll(offset).toBe(top);
  // A pending resize on Back must not be treated as a software keyboard.
  if (shrink) await expect(page.locator('html')).not.toHaveAttribute('data-kb', 'open');
  await expect(target).toBeInViewport({ ratio: 0.98 });
  await taskEvidence(page, shrink ? 'scrolled-shorter' : 'scrolled-return');
  if (shrink) {
    const trigger = target.getByRole('button', { name: 'Show details for ' + names[index] });
    await expectFullyInViewport(page, trigger);
    await trigger.tap();
    const sheet = page.getByRole('dialog', { name: 'Connection details' });
    await expect(sheet.getByRole('heading', { name: names[index], exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(sheet).toBeHidden();
    await expect(trigger).toBeFocused();
    await expect(target).toBeInViewport({ ratio: 0.98 });
  }
  const actions = target.getByRole('button', { name: 'Actions for ' + names[index] });
  await actions.press('Enter');
  await page.getByRole('menuitem', { name: 'Show details' }).press('Enter');
  await checkDetailsKeys(page, index);
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await page.getByTestId('conn-open-sessions').press('Enter');
  const tab = page.getByTestId('open-session-tab');
  await expect(tab).toHaveCount(1);
  await tab.getByRole('button', { name: /^staging postgres/ }).press('Enter');
  await expect(editor(page)).toHaveText(draft);
  expect(blocked).toEqual([]);
});

test('Escape from the palette restores normal text selection in Connections', async ({ page }) => {
  await setup(page, 820);
  const field = page.getByRole('combobox', { name: 'Search connections' });
  await field.fill('staging');
  await page.keyboard.press('Meta+k');
  await expect(page.getByRole('combobox', { name: 'Search commands' })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(field).toBeFocused();
  await page.keyboard.press('End');
  await page.keyboard.press('Meta+Shift+ArrowLeft');
  await expect.poll(() => field.evaluate((el: HTMLInputElement) => [el.selectionStart, el.selectionEnd])).toEqual([0, 7]);
  await expect(page).toHaveURL(/#\/connections$/);
});

for (const part of ['.tr-title', '.conn-meta']) test(`Search opens exactly the target clicked on ${part}`, async ({ page }) => {
  await setup(page, 1400);
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await search.fill('warehouse');
  await row(page, 4).locator('.details').click();
  await expect(page).toHaveURL(/#\/connections$/);
  await page.keyboard.press('Escape');
  await row(page, 5).locator(part).click();
  await expect(editor(page)).toBeVisible();
  await expect(page).toHaveURL(new RegExp(ids[5]));
});

for (const width of [1400, 390]) test(`Search shows the target and opens the named result at ${width}`, async ({ page }) => {
  await taskTheme(page);
  await setup(page, width);
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await search.fill('postgres 127.0.0.1:9 default');
  const results = page.locator('.conn-row');
  await expect(results).toHaveCount(4);
  if (width === 1400) {
    await expect(results.first().locator('.conn-route')).toHaveText('127.0.0.1:9');
    await expect(results.first().locator('.engine')).toHaveText('PostgreSQL, default');
  } else {
    await expect(results.first()).toContainText('PostgreSQL, default');
    await expect(results.first()).toContainText('127.0.0.1:9');
  }
  const hint = page.locator('.conn-search-hint');
  await expect(hint).toContainText('4 matches');
  await expect(hint).toContainText('127.0.0.1:9 · default');
  if (width === 1400) {
    await results.first().locator('.details').click();
    const detail = page.getByRole('region', { name: 'Connection details' });
    await expect(detail.getByRole('heading', { name: names[0] })).toBeVisible();
    await expect(detail.getByText('default', { exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
  }
  const target = hint.getByRole('button');
  await expectFullyInViewport(page, target);
  const id = await results.first().getAttribute('data-connection-id');
  await taskEvidence(page, 'matched-database-' + width);
  await target.click();
  await expect(editor(page)).toBeVisible();
  await expect(page).toHaveURL(new RegExp(String(id)));
});

test('Section and connection move menus keep their own destinations without writing', async ({ page }) => {
  await page.route(`**/workspaces/${wsId}/brokers/clusters`, route => route.fulfill({ json: [
    { id: 'lab-stream', name: 'Lab stream', environment: 'staging', bootstrap_servers: 'example.invalid:9092', read_only: true },
  ] }));
  await page.route(`**/workspaces/${wsId}/connection-sections`, route => route.fulfill({ json: [
    { id: 'team', name: 'Team', parent_id: null, position: 0 },
    { id: 'qa', name: 'QA', parent_id: 'team', position: 0 },
    { id: 'lab', name: 'Lab', parent_id: null, position: 1 },
  ] }));
  await setup(page, 1400, false, true);
  const section = page.getByRole('button', { name: 'Section actions for QA', exact: true });
  await expect(section).toBeVisible();
  const writes: string[] = [];
  await page.route('**/api/v1/**', route => {
    const method = route.request().method();
    if (['GET', 'HEAD', 'OPTIONS'].includes(method)) return route.fallback();
    writes.push(method);
    return route.abort();
  });
  const checkMenu = async (name: string, labels: string[], current: string) => {
    await page.getByRole('menuitem', { name, exact: true }).tap();
    const menu = page.getByRole('menu', { name, exact: true });
    await expect(menu.getByRole('menuitemcheckbox')).toHaveText(labels);
    await expect(menu.getByRole('menuitemcheckbox', { checked: true })).toHaveText(current);
    await page.keyboard.press('Escape');
    await expect(menu).toBeHidden();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('menu')).toHaveCount(0);
  };
  await section.tap();
  await checkMenu('Move into', ['Top level', 'Team', 'Lab'], 'Team');
  await row(page, 0).getByRole('button', { name: 'Actions for ' + names[0] }).tap();
  await checkMenu('Move to section', ['Ungrouped', 'Team', 'Team / QA', 'Lab'], 'Ungrouped');
  for (const [command, title] of [
    ['Add sub-section…', 'New sub-section'], ['Rename…', 'Rename section'], ['Delete…', 'Delete section'],
  ]) {
    await section.tap();
    await page.getByRole('menuitem', { name: command, exact: true }).tap();
    const dialog = page.getByRole('dialog', { name: title, exact: true });
    await expect(dialog).toBeVisible();
    if (title === 'Rename section') await expect(dialog.getByRole('textbox')).toHaveValue('QA');
    if (title === 'Delete section') await expect(dialog).toContainText('“QA”');
    await dialog.getByRole('button', { name: 'Cancel' }).tap();
    await expect(dialog).toBeHidden();
    await expect(section).toBeFocused();
  }
  for (const [name, command, title] of [
    [names[0], 'Delete…', 'Delete connection'], ['Lab stream', 'Remove…', 'Remove cluster'],
  ]) {
    const actions = page.getByRole('button', { name: 'Actions for ' + name, exact: true });
    await actions.tap();
    await page.getByRole('menuitem', { name: command, exact: true }).tap();
    const dialog = page.getByRole('dialog', { name: title, exact: true });
    await expect(dialog).toContainText('“' + name + '”');
    await dialog.getByRole('button', { name: 'Cancel' }).tap();
    await expect(dialog).toBeHidden();
    await expect(actions).toBeFocused();
  }
  expect(writes).toEqual([]);
});

// Reach the action from the combobox without locator.press() moving focus.
for (const width of [320, 390, 820]) test(`Selected connection details without opening at ${width}`, async ({ page, browserName }) => {
  await taskTheme(page);
  await setup(page, width);
  const blocked: string[] = [];
  await expect(row(page, 2)).toBeVisible();
  await page.route('**/api/v1/**', route => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    if (!['GET', 'HEAD', 'OPTIONS'].includes(req.method()) || path.split('/').includes(ids[2])) {
      blocked.push(req.method() + ' ' + path.split('/').pop());
      return route.abort();
    }
    return route.fallback();
  });
  const search = page.getByRole('combobox', { name: 'Search connections' });
  const target = row(page, 2);
  const trigger = target.getByRole('button', { name: 'Show details for ' + names[2] });
  const shortcut = page.getByRole('button', { name: 'Details for ' + names[2], exact: true });
  await expect(shortcut).toHaveCount(0);
  await expect(trigger).toHaveCount(1);
  await search.fill('staging');
  await page.keyboard.press('ArrowUp');
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('button', { name: /^Show details for / })).toHaveCount(names.length);
  await expect(target).toBeInViewport({ ratio: 0.98 });
  await expectFullyInViewport(page, trigger);
  const bounds = (await trigger.boundingBox())!;
  expect(Math.min(bounds.height, bounds.width)).toBeGreaterThanOrEqual(44);
  await taskEvidence(page, 'selected-connection-details');
  // The last of ten matches is a single Tab away, without changing Enter
  // on the search field or navigating every intervening connection.
  const tab = browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab';
  const dialog = page.getByRole('dialog', { name: 'Connection details' });
  await expect(search).toBeFocused();
  await page.keyboard.press(tab);
  await expect(shortcut).toBeFocused();
  await expectFullyInViewport(page, shortcut);
  await taskEvidence(page, 'search-details-focus');
  await page.keyboard.press('Enter');
  await expect(dialog.getByRole('heading', { name: names[2], exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(search).toBeFocused();
  await expect(search).toHaveValue('staging');
  await expect(search).toHaveAttribute('aria-activedescendant', (await target.getAttribute('id'))!);
  await expect(target).toHaveAttribute('aria-selected', 'true');
  // Details, then the environments (one stop), then More filters.
  for (let n = 0; n < 3 && !(await page.getByTestId('conn-filter').evaluate(el => el === document.activeElement)); n++) await page.keyboard.press(tab);
  await expect(page.getByTestId('conn-filter')).toBeFocused();
  if (width === 820) {
    // Select a unique match so the walk covers only this row.
    await search.fill(names[2]);
    await expect(page.locator('.conn-row')).toHaveCount(1);
    await expect(search).toBeFocused();
    // macOS WebKit uses Option+Tab to include buttons when Tab visits only fields.
    for (let n = 0; n < 8 && !(await trigger.evaluate(el => el === document.activeElement)); n++) {
      await page.keyboard.press(tab);
    }
    await expect(trigger).toBeFocused();
    await page.keyboard.press('Enter');
  } else await trigger.tap();
  await expect(dialog.getByRole('heading', { name: names[2], exact: true })).toBeVisible();
  await expect(dialog.getByText('default', { exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(trigger).toBeFocused();
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(page).toHaveURL(/#\/connections$/);
  await expect(page.getByTestId('conn-open-sessions')).toHaveCount(0);
  await expect(editor(page)).toHaveCount(0);
  expect(blocked).toEqual([]);
  await search.fill('');
  await expect(shortcut).toHaveCount(0);
  await expect(trigger).toHaveCount(1);
});

for (const width of [390, 834, 1400]) test(`Query desk keeps drafts and switches between editor and rows at ${width}`, async ({ page }) => {
  await setup(page, width);
  const query = 'SELECT * FROM shop.orders LIMIT 10';
  await row(page, 1).locator('.tr-main').click();
  await type(page, query);
  await page.getByTestId('page-header').locator('.btn.primary').click();
  await expect(page.locator('.grid tbody tr').first()).toBeVisible();
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/query-' + width + '-' + colorScheme + '.png' });
  }
  if (width === 390) {
    await page.getByRole('button', { name: 'Edit the query' }).click();
    await expect(editor(page)).toContainText(query);
    await page.locator('.desk-modes button', { hasText: 'Results' }).click();
    await expect(page.locator('.qe-results')).toBeHidden();
    await page.getByRole('button', { name: 'Fold the editor' }).click();
    await expect(page.locator('.qe-results')).toBeVisible();
  }
  await page.getByRole('button', { name: 'New query tab', exact: true }).click();
  await expect(editor(page)).toBeVisible();
  await expect(editor(page)).not.toContainText(query);
});

test('closing the last tab during a library refresh stays closed and preserves the draft', async ({ page, browserName }) => {
  await setup(page, 1700);
  await row(page, 0).locator('.tr-main').click();
  await expect(page.getByTestId('db-conn-state')).toContainText('Connected');
  await page.getByRole('button', { name: 'New query tab' }).click();
  await type(page, 'SELECT 12345');
  await library(page).click();
  await page.getByTestId('conn-open-sessions').click();
  const current = page.getByTestId('open-session-tab').locator('.open-tab-main');
  await expect(current).toContainText('Draft');
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/open-sessions-' + browserName + '.png' });
  await page.keyboard.press('Escape');
  const path = `**/workspaces/${wsId}/connections`;
  const refresh = await holdResponse(page, { path, scope: 'library refresh' });
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Refresh connections' }).click();
  await refresh.pending;
  await page.getByTestId('conn-open-sessions').click();
  await current.click();
  const close = page.getByRole('button', { name: 'Close connection tab ' + names[0] });
  const closed = page.waitForRequest('**/connections/' + ids[0] + '/db/close');
  await close.click();
  await closed;
  await expect(page).toHaveURL(/#\/connections$/);
  await refresh.release();
  await expect(page.getByTestId('conn-open-sessions')).toHaveCount(0);
  await row(page, 0).locator('.tr-main').click();
  await expect(editor(page)).toContainText('SELECT 12345');
});
