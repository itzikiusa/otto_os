import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';

// C-213: an FK field in Row detail peeks the referenced row inline (one keyed
// SELECT … LIMIT 1); the grid's own result stays as it was. Engine calls are mocked.
test.use({ serviceWorkers: 'block' });

test('Row detail peeks the customer an order references', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.setViewportSize({ width: 1400, height: 900 });
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `fk-peek-${Date.now()}`;
  const connId = await seedMockDbConnection(ctx, base, workspaceId, name);
  await ctx.dispose();
  const seen: string[] = [];
  await mockDbRoutes(page, connId, { seen });
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspaceId);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  const editor = page.locator('.qe-edit .cm-content');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText('SELECT * FROM shop.orders LIMIT 3');
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  const cell = page.locator('.grid tbody .cell.editable').first();
  await expect(cell).toBeVisible();
  await cell.click();
  await page.getByRole('button', { name: 'Row detail' }).click();
  const detail = page.getByTestId('row-detail');
  const peekBtn = detail.getByRole('button', { name: 'Show the row customer_id references' });
  await expect(detail.getByRole('button', { name: /Show the row .* references/ })).toHaveCount(1);
  await peekBtn.click();
  const peek = detail.getByRole('region', { name: 'Row referenced by customer_id' });
  await expect(peek).toContainText('email');
  await expect(peek).toContainText(/user\d+@example\.com/);
  expect(seen.at(-1)).toMatch(/^SELECT \* FROM .shop.\..customers. WHERE .id. = \d+ LIMIT 1$/);
  await expect(page.locator('.grid tbody tr')).toHaveCount(3);
  await peekBtn.click();
  await expect(peek).toHaveCount(0);

  // The pane owns filter state and the shortcut even when the lazy field
  // renderer has been unmounted.
  const filter = detail.getByRole('textbox', { name: 'Find a field' });
  await filter.fill('customer_id');
  await expect(detail.locator('.rd-field')).toHaveCount(1);
  await peekBtn.click();
  await expect(peek).toContainText('email');
  const queries = seen.length;
  await page.getByTestId('row-detail-close').click();
  await expect(detail).toBeHidden();
  await page.keyboard.press('Alt+ControlOrMeta+KeyB');
  await expect(filter).toHaveValue('customer_id');
  await expect(peekBtn).toBeVisible();
  await expect(detail.locator('.rd-field')).toHaveCount(1);
  await expect(peek).toContainText('email');
  expect(seen).toHaveLength(queries);
  await detail.getByRole('button', { name: 'Next row' }).click();
  await expect(peek).toHaveCount(0);
});
