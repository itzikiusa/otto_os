import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';

// Grid keyboard and layout features over mocked engine routes (no Docker):
// range selection + ⌘C as TSV (C-193, C-187), type-to-edit (C-262), Tab
// across cells (C-188) and hidden columns remembered per table (C-189).
test.use({ serviceWorkers: 'block' });

async function openGrid(page: Page, statement: string, info: { project: { name: string } }): Promise<void> {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `grid-range-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  const connId = await seedMockDbConnection(ctx, base, workspaceId, name);
  await ctx.dispose();
  await mockDbRoutes(page, connId);
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspaceId);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  await run(page, statement);
}

async function run(page: Page, statement: string): Promise<void> {
  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toBeVisible();
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(statement);
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  await expect(page.locator('.grid tbody td[data-p]').first()).toBeVisible();
}

const cell = (page: Page, r: number, p: number) => page.locator(`.grid tbody td[data-r="${r}"][data-p="${p}"]`);

test('Shift+arrows select a range that ⌘C copies as TSV', async ({ page, context }, info) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  await openGrid(page, 'SELECT * FROM shop.orders LIMIT 6', info);
  await cell(page, 0, 1).click();
  for (let i = 0; i < 3; i++) await page.keyboard.press('Shift+ArrowDown');
  await page.keyboard.press('Shift+ArrowRight');
  await expect(page.locator('.grid tbody td[aria-selected="true"]')).toHaveCount(8);
  await page.keyboard.press('ControlOrMeta+C');
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toBe('14\tshipped\n27\tpending\n40\trefunded\n53\tcancelled');
  await page.keyboard.press('Escape');
  await expect(page.locator('.grid tbody td[aria-selected="true"]')).toHaveCount(0);
});

test('a printable key starts an edit and Tab commits and moves to the next cell', async ({ page }, info) => {
  await openGrid(page, 'SELECT * FROM shop.orders LIMIT 6', info);
  const input = page.locator('.grid .cell-input');
  // The key column is read-only: typing does nothing there.
  await cell(page, 0, 0).click();
  await page.keyboard.press('7');
  await expect(input).toHaveCount(0);
  await cell(page, 0, 1).click();
  await page.keyboard.press('7');
  await expect(input).toHaveValue('7');
  await input.press('Tab');
  await expect(page.locator('.grid tbody td[data-p="2"] .cell-input')).toBeVisible();
  await expect(page.locator('.grid .cell.dirty')).toHaveCount(1);
  await input.press('Escape');
  // Past the last column the next row's first editable cell opens (id is the key).
  await cell(page, 0, 11).click();
  await page.keyboard.press('x');
  await input.press('Tab');
  await expect(page.locator('.grid tbody tr', { has: page.locator('td[data-r="1"]') }).locator('td[data-p="1"] .cell-input')).toBeVisible();
  await expect(page.locator('.grid .cell.dirty')).toHaveCount(2);
  await input.press('Escape');
  await expect(page.getByTestId('pending-edits-bar')).toBeVisible();
});

test('a hidden column stays hidden when the table is opened again', async ({ page }, info) => {
  const statement = 'SELECT * FROM shop.orders LIMIT 5';
  await openGrid(page, statement, info);
  const notes = page.locator('.grid thead th', { has: page.locator('.th-name', { hasText: /^notes$/ }) });
  await expect(notes).toHaveCount(1);
  await notes.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Hide column' }).click();
  await expect(notes).toHaveCount(0);
  await page.reload();
  // The page comes back on the same connection and tab: run it again.
  await expect(page.locator('.qe-edit .cm-content')).toContainText(statement);
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  await expect(page.locator('.grid thead .th-name', { hasText: /^status$/ })).toBeVisible();
  await expect(notes).toHaveCount(0);
});
