import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';

// Batch XU1, engine calls mocked: ⌘-click a table name opens its Structure
// (C-137); ⌘S in the grid reviews drafts (C-291); the page field jumps
// (C-217); paging away from drafts asks first, and Cancel sends nothing (C-276).
test.use({ serviceWorkers: 'block' });

async function open(page: Page, tag: string): Promise<{ queries: { statement: string; offset?: number }[] }> {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `${tag}-${Date.now()}`;
  const connId = await seedMockDbConnection(ctx, base, workspaceId, name);
  await ctx.dispose();
  await mockDbRoutes(page, connId);
  const queries: { statement: string; offset?: number }[] = [];
  page.on('request', (r) => { if (r.method() === 'POST' && /\/db\/query$/.test(new URL(r.url()).pathname)) queries.push(r.postDataJSON()); });
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspaceId);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  return { queries };
}

async function type(page: Page, sql: string): Promise<void> {
  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toBeVisible();
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(sql);
}

test('⌘-click a table name in the editor opens its Structure', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await open(page, 'xu1-link');
  const tree = page.getByRole('tree', { name: 'Schema' });
  await tree.getByRole('button', { name: 'Expand shop' }).click();
  await tree.getByRole('button', { name: 'Expand Tables' }).first().click();
  await expect(tree.locator('.node-label', { hasText: /^orders/ }).first()).toBeVisible();
  await type(page, 'SELECT * FROM orders');
  const objectReq = page.waitForRequest((r) => /\/db\/object$/.test(new URL(r.url()).pathname) && r.postDataJSON()?.path === 'db:shop/table:orders');
  const at = await page.locator('.qe-edit .cm-line').first().evaluate((line) => {
    const walker = document.createTreeWalker(line, NodeFilter.SHOW_TEXT);
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      const i = (n.textContent ?? '').indexOf('orders');
      if (i < 0) continue;
      const range = document.createRange();
      range.setStart(n, i + 2);
      range.setEnd(n, i + 3);
      const b = range.getBoundingClientRect();
      return { x: b.left + b.width / 2, y: b.top + b.height / 2 };
    }
    return null;
  });
  expect(at).not.toBeNull();
  await page.keyboard.down('ControlOrMeta');
  await page.mouse.click(at!.x, at!.y);
  await page.keyboard.up('ControlOrMeta');
  await objectReq;
  await expect(page.getByTestId('db-conn-state')).toContainText('Structure');
});

test('page field, ⌘S review and the paging question over drafts', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const { queries } = await open(page, 'xu1-pager');
  await type(page, 'SELECT * FROM shop.orders');
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  const cell = page.locator('.grid tbody .cell').filter({ hasText: /^shipped$/ }).first();
  await expect(cell).toBeVisible();
  // C-217: type 40, Enter → offset 39 × page size (the mock's page size is 1,000).
  const pageField = page.getByRole('textbox', { name: 'Page', exact: true });
  await pageField.fill('40');
  await pageField.press('Enter');
  await expect.poll(() => queries.at(-1)?.offset).toBe(39 * 1000);
  await expect(pageField).toHaveValue('40');
  // A draft, then ⌘S with the grid focused opens the review (C-291).
  await cell.dblclick();
  const input = page.locator('.grid .cell-input');
  await input.fill('reviewed');
  await input.press('Enter');
  const pending = page.getByTestId('pending-edits-bar');
  await expect(pending).toBeVisible();
  await page.locator('.grid tbody .cell').first().click();
  await page.keyboard.press('ControlOrMeta+S');
  await expect(page.locator('.review-modal .review-sql')).toHaveValue(/UPDATE[\s\S]*reviewed/);
  await page.keyboard.press('Escape');
  await expect(page.locator('.review-modal')).toHaveCount(0);
  await expect(page.locator('.save-bar, [data-testid="save-query-bar"]')).toHaveCount(0);
  // C-276: paging away asks; Cancel keeps the drafts and sends no query.
  const sent = queries.length;
  await pageField.fill('1');
  await pageField.press('Enter');
  const ask = page.getByRole('dialog', { name: 'Discard changes?' });
  await expect(ask).toBeVisible();
  await ask.getByRole('button', { name: 'Cancel' }).click();
  await expect(ask).toHaveCount(0);
  await expect(pending).toBeVisible();
  expect(queries.length).toBe(sent);
});

test('Filter on the server adds a WHERE chip and re-runs; the bar names where it filtered', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const { queries } = await open(page, 'xu1-filter');
  await type(page, 'SELECT * FROM shop.orders');
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  await expect(page.locator('.grid tbody .cell').filter({ hasText: /^shipped$/ }).first()).toBeVisible();
  await page.getByRole('button', { name: 'More result actions' }).click();
  await page.getByRole('menuitem', { name: 'Filter on the server…' }).click();
  const ask = page.getByRole('dialog', { name: 'Filter on the server' });
  await ask.getByRole('textbox').fill("status = 'paid'");
  await ask.getByRole('button', { name: 'Filter' }).click();
  await expect.poll(() => queries.at(-1)?.statement).toMatch(/WHERE \(status = 'paid'\)/);
  const bar = page.locator('.filter-bar').first();
  await expect(bar).toContainText('filtered on the server');
  await bar.screenshot({ path: info.outputPath('filter-on-server.png') });
  // A chip that has not run yet filters only the rows on screen and offers the server run.
  await page.locator('.grid tbody .cell').filter({ hasText: /^paid$/ }).first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: /^Exclude:\s+status/ }).click();
  await expect(bar).toContainText('in these rows');
  await bar.screenshot({ path: info.outputPath('filter-in-rows.png') });
  const sent = queries.length;
  await bar.getByRole('button', { name: 'Filter on server' }).click();
  await expect.poll(() => queries.length).toBe(sent + 1);
  expect(queries.at(-1)?.statement).toMatch(/\(status = 'paid'\) AND \(`status` <> 'paid'/);
  await expect(bar).toContainText('filtered on the server');
});

// E3 leftover (C-218): Shift+click secondary sort keys survive a tab switch.
test('secondary sort keys come back with their tab', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await open(page, 'xu1-sort');
  await type(page, 'SELECT * FROM shop.orders LIMIT 5');
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  const head = (name: string) => page.locator('.grid thead th').filter({ has: page.locator('.th-name', { hasText: new RegExp(`^${name}$`) }) });
  await head('status').locator('.th-sort').click();
  await head('total').locator('.th-sort').click({ modifiers: ['Shift'] });
  await expect(head('total').locator('.th-sort-ind')).toHaveText('▲2');
  await page.getByRole('button', { name: 'New query tab' }).click();
  await page.getByRole('tab', { name: /^orders/ }).click();
  await expect(head('status').locator('.th-sort-ind')).toHaveText('▲');
  await expect(head('total').locator('.th-sort-ind')).toHaveText('▲2');
});
