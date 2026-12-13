import { test, expect, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection, MOCK_TABLES } from './db-mock';

test.use({ serviceWorkers: 'block' });

async function open(page: Page) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const name = 'Shop-' + Date.now();
  const id = await seedMockDbConnection(ctx, base, workspace, name);
  await ctx.dispose();
  const seen: string[] = [];
  const tables = [...MOCK_TABLES, ...Array.from({ length: 1996 }, (_, i) => ({
    ...MOCK_TABLES[0], name: 'warehouse_' + i,
  }))];
  await mockDbRoutes(page, id, { seen, tables });
  await page.addInitScript((ws) => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspace);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  const tree = page.getByRole('tree', { name: 'Schema' });
  await tree.getByRole('button', { name: 'Expand shop' }).click();
  await tree.getByRole('button', { name: 'Expand Tables' }).first().click();
  const orders = tree.locator('.node-label', { hasText: /^orders/ }).first();
  await expect(orders).toBeVisible();
  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toBeVisible();
  return { orders, editor, seen };
}

/** Deterministic network barrier. No wall-clock budget on loaded CI runners. */
async function holdMetadata(page: Page) {
  let release!: () => void;
  const wait = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/db/object', async (route) => { await wait; await route.fallback(); });
  return release;
}

test('Select Rows opens an editable tab and runs once without waiting for metadata', async ({ page }) => {
  const { orders, editor, seen } = await open(page);
  const release = await holdMetadata(page);
  await orders.click({ button: 'right' });
  const select = page.locator('.ctx-item', { hasText: /Select Rows/ });
  await select.evaluate((item) => {
    item.addEventListener('click', () => performance.mark('select-rows'), { capture: true, once: true });
  });
  await select.click();
  await expect(editor).toContainText('orders');
  const elapsed = await page.evaluate(async () => {
    await new Promise(requestAnimationFrame);
    return Math.round(performance.measure('editor-visible', 'select-rows').duration);
  });
  console.log('Select Rows to editor (ms)', elapsed);
  await expect(editor).toBeEditable();
  const sql = 'SELECT * FROM `shop`.`orders`';
  await expect.poll(() => seen).toEqual([sql]);
  await expect(editor).toHaveText(sql);
  await expect(page.locator('.grid tbody tr:not(.spacer)').first()).toBeVisible();
  await orders.click();
  await expect(page.getByRole('tab', { name: /^orders/ })).toHaveCount(1);
  expect(seen).toHaveLength(1);
  release();
});

test('editing a preview while edit keys load keeps the new text and never reruns', async ({ page }) => {
  const { orders, editor, seen } = await open(page);
  const release = await holdMetadata(page);
  const response = page.waitForResponse('**/db/object');
  await orders.click();
  await expect(page.locator('.grid tbody tr:not(.spacer)').first()).toBeVisible();
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText('SELECT 42');
  release();
  await (await response).finished();
  await expect(editor).toHaveText('SELECT 42');
  expect(seen).toEqual(['SELECT * FROM `shop`.`orders`']);
});

test('copy a selection without NULLs per row into an unexecuted draft', async ({ page }, info) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { orders, editor, seen } = await open(page);
  await orders.click();
  const rows = page.locator('.grid tbody tr:not(.spacer)');
  for (const i of [0, 4]) await rows.nth(i).locator('input[type=checkbox]').first().check();
  const options = page.getByRole('button', { name: 'INSERT options' });
  await options.click();
  const omit = page.getByRole('menuitem', { name: 'INSERT without NULLs' });
  await expect(omit).toBeVisible();
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
    await page.screenshot({ path: info.outputPath(colorScheme + '.png'), animations: 'disabled' });
  }
  await omit.click();
  await expect(editor).toContainText('INSERT INTO');
  const lines = editor.locator('.cm-line');
  await expect(lines).toHaveCount(2);
  await expect(lines.nth(0)).toContainText('`notes`');
  await expect(lines.nth(1)).not.toContainText('`notes`');
  await expect(lines.nth(1)).toContainText('`items`');
  expect(seen).toHaveLength(1);
});

test('the row menu keeps explicit NULLs by default and offers an opt-in alternative', async ({ page }) => {
  const { orders, editor, seen } = await open(page);
  await orders.click();
  const cell = page.locator('.grid tbody tr:not(.spacer)').nth(4).locator('td').nth(1);
  await cell.click({ button: 'right' });
  await expect(page.getByRole('menuitem', { name: 'INSERT without NULLs' })).toBeVisible();
  await page.locator('.ctx-item', { hasText: 'Copy row as INSERT' }).click();
  await expect(editor).toContainText('INSERT INTO');
  await expect(editor).toContainText('`notes`');
  await expect(editor).toContainText('NULL');
  expect(seen).toHaveLength(1);
});

test('INSERT choices fit at tablet and phone widths', async ({ page }, info) => {
  const { orders } = await open(page);
  await orders.click();
  const row = page.locator('.grid tbody tr:not(.spacer)').first();
  await expect(row).toBeVisible();
  for (const width of [768, 390]) {
    await page.setViewportSize({ width, height: 844 });
    await row.locator('input[type=checkbox]').first().check();
    const bar = page.locator('.sel-bar');
    await bar.getByRole('button', { name: width === 390 ? 'Actions' : 'INSERT options' }).click();
    await expectFullyInViewport(page, page.locator('.ctx-menu'), 'INSERT menu');
    await expectNoHorizontalOverflow(page);
    await expect(page.getByRole('menuitem', { name: 'INSERT without NULLs' })).toBeVisible();
    if (width === 390) await page.screenshot({ path: info.outputPath('phone.png'), animations: 'disabled' });
    await page.keyboard.press('Escape');
  }
});
