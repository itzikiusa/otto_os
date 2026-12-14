import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });
test.setTimeout(65_000);

const source = '{\r\n "event":"Created", "id":18446744073709551615, "amount":1.2300e+40,\r\n "label":"東京 💡", "note":null, "id":-0\r\n}\r\n';
const encoded = (s: string) => Buffer.from(s, 'utf8').toString('base64');
const data = [encoded(source), encoded('Quarterly notes\r\nCrème brûlée 🥐'), encoded('null'),
  null, encoded(''), 'AAEC/w==', encoded('[true, 123, "A"]'), encoded('"hello"')];

async function openGrid(page: Page, opts: { readOnly?: boolean; truncated?: boolean; masked?: boolean } = {}) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Local events');
  const name = 'Event records ' + Date.now();
  const id = await seedMockDbConnection(ctx, base, workspace, name);
  await ctx.dispose();
  await taskTheme(page);
  await page.setViewportSize({ width: 1350, height: 840 });
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto_bar_pref', 'hidden');
  }, workspace);
  await mockDbRoutes(page, id);
  const stmt = opts.readOnly ? 'SELECT id, notes FROM orders JOIN customers USING (id)' : 'SELECT id, notes FROM shop.orders';
  const writes: string[] = [];
  let first = data[0];
  await page.route(new RegExp('/connections/' + id + '/db/query$'), async route => {
    const text = String(route.request().postDataJSON().statement).trim();
    if (/^UPDATE /i.test(text)) {
      writes.push(text);
      first = /SET `notes` = FROM_BASE64\('([^']*)'\)/.exec(text)?.[1] ?? first;
      return route.fulfill({ json: { columns: [], rows: [], rows_affected: 1, stats: { duration_ms: 1, row_count: 0 }, truncated: false } });
    }
    if (text !== stmt) return route.fallback();
    const values = opts.masked ? ['REDACTED'] : opts.truncated ? ['eyJhIjox…[truncated 20 chars]', encoded(source)] : [first, ...data.slice(1)];
    return route.fulfill({ json: {
      columns: [{ name: 'id', type_hint: 'BIGINT' }, { name: 'notes', type_hint: 'BLOB', binary: true }],
      rows: values.map((value, i) => [i + 1, value]),
      stats: { duration_ms: 1, row_count: values.length }, truncated: false,
      cells_truncated: !!opts.truncated, masked: !!opts.masked,
    } });
  });
  await page.goto('/#/database');
  await page.locator(`.conn-list [data-connection-id="${id}"] .tr-title`, { hasText: name }).dblclick();
  const editor = page.locator('.qe-edit .cm-content');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(stmt);
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  const cell = (i: number) => page.locator(`.grid td[data-r="${i}"][data-c="1"]`).first();
  await expect(cell(0)).toBeVisible();
  if (!opts.readOnly && !opts.truncated && !opts.masked) await expect(page.locator('.grid tbody input.sel-box').first()).toBeVisible();
  const viewer = page.locator('[role=dialog]').filter({ has: page.locator('.cell-viewer') });
  const edit = viewer.getByRole('button', { name: 'Edit', exact: true });
  const draft = viewer.getByRole('textbox', { name: 'Cell value' });
  const stage = viewer.getByRole('button', { name: 'Stage change' });
  const pending = page.getByTestId('pending-edits-bar');
  const review = page.locator('.review-modal .review-sql');
  return { cell, viewer, edit, draft, stage, pending, review, writes };
}

test('BLOB JSON keeps exact numeric tokens, duplicate keys, UTF-8 and line endings through review', async ({ page }) => {
  const { cell, viewer, edit, draft, stage, pending, review, writes } = await openGrid(page);
  await expect(cell(0)).toContainText('Created');
  await expect(cell(0)).not.toContainText(encoded(source).slice(0, 10));
  await expect(cell(2)).toHaveText('null');
  await expect(cell(3)).toHaveText('NULL');
  await expect(cell(4)).toHaveText('empty');
  await expect(cell(5)).toHaveText('AAEC/w==');
  await expect(cell(6)).toContainText('[true');
  await expect(cell(7)).toContainText('"hello"');
  await taskEvidence(page, 'blob-grid');
  const filter = page.getByPlaceholder('Filter rows…');
  await filter.fill('Created');
  await expect(cell(1)).toHaveCount(0);
  await expect(cell(0)).toBeVisible();
  await filter.fill('');
  await cell(0).dblclick();
  const body = viewer.locator('pre');
  await expect(body).toContainText('18446744073709551615');
  await expect(body).toContainText('1.2300e+40');
  await expect(body).toContainText('"id": -0');
  await taskEvidence(page, 'blob-pretty');
  await viewer.getByRole('button', { name: 'Hex', exact: true }).click();
  await expect(body).toContainText('7b 0d 0a');
  await viewer.getByRole('button', { name: 'Source' }).click();
  await edit.click();
  await expect(draft).toHaveValue(source.replaceAll('\r\n', '\n'));
  await stage.click();
  await expect(pending).toHaveCount(0);
  await cell(0).dblclick();
  await edit.click();
  await draft.fill('{');
  await stage.click();
  await expect(viewer).toContainText('Invalid JSON');
  await taskEvidence(page, 'blob-invalid');
  const edited = source.replace('Created', 'Confirmed');
  await draft.fill(edited);
  await draft.press('ControlOrMeta+Enter');
  await expect(cell(0)).toContainText('Confirmed');
  await cell(0).dblclick();
  await edit.click();
  await expect(draft).toHaveValue(edited.replaceAll('\r\n', '\n'));
  await viewer.getByRole('button', { name: 'Cancel' }).click();
  await page.keyboard.press('Escape');
  await pending.getByRole('button', { name: /Review & apply/ }).click();
  await expect(review).toHaveValue("UPDATE `shop`.`orders` SET `notes` = FROM_BASE64('" + encoded(edited) + "') WHERE `id` = 1 AND `notes` = FROM_BASE64('" + encoded(source) + "');");
  await expect(page.locator('.review-diff')).toContainText('Confirmed');
  await taskEvidence(page, 'blob-review');
  expect(writes).toHaveLength(0);
  await page.getByRole('dialog').getByRole('button', { name: 'Run', exact: true }).click();
  await expect.poll(() => writes.length).toBe(1);
  await expect(pending).toHaveCount(0);
  await expect(cell(0)).toContainText('Confirmed');
});

test('plain UTF-8 supports empty bytes and SQL NULL remains distinct from JSON null', async ({ page }) => {
  const { cell, viewer, edit, draft, stage, pending, review } = await openGrid(page);
  await cell(1).dblclick();
  await edit.click();
  await expect(draft).toHaveValue('Quarterly notes\nCrème brûlée 🥐');
  await draft.fill('');
  await stage.click();
  await cell(2).dblclick();
  await edit.click();
  await expect(draft).toHaveValue('null');
  await expect(viewer.getByRole('button', { name: 'JSON', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await draft.fill('true');
  await stage.click();
  await cell(5).dblclick();
  await expect(edit).toHaveCount(0);
  await expect(viewer.locator('pre')).toContainText('00 01 02 ff');
  await page.keyboard.press('Escape');
  await pending.getByRole('button', { name: /Review & apply/ }).click();
  await expect(review).toHaveValue(/SET `notes` = FROM_BASE64\(''\)/);
  await expect(review).toHaveValue(/SET `notes` = FROM_BASE64\('dHJ1ZQ=='\)/);
});

for (const flag of ['readOnly', 'truncated', 'masked'] as const) {
  test('BLOB viewer keeps the result safe when ' + flag, async ({ page }) => {
    const { cell, viewer, edit, writes } = await openGrid(page, { [flag]: true });
    await cell(0).dblclick();
    await expect(viewer).toBeVisible();
    await expect(edit).toHaveCount(0);
    await expect(viewer).toContainText('Read-only');
    if (flag === 'readOnly') await expect(viewer).toContainText('18446744073709551615');
    else {
      await expect(viewer).toContainText('Size unavailable');
      await expect(viewer.getByRole('button', { name: 'Save as file' })).toHaveCount(0);
    }
    await taskEvidence(page, 'blob-' + flag);
    expect(writes).toHaveLength(0);
  });
}
