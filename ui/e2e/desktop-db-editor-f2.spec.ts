import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { MOCK_TABLES, mockDbRoutes, seedMockDbConnection } from './db-mock';
import { expectNoHorizontalOverflow, pickDbMenuItem } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// DB Explorer — editor & workbench batch F2 (Docker-free, the "shop" mock):
//   • C-128 Structure / Diagram / Dashboards are header tabs, not ⋯ entries;
//   • C-132 the plan panel stays with the tab that was explained;
//   • C-142 Enter on a suggestion equal to the typed word is a newline;
//   • C-135 "Expand * into columns"; C-136 hovering a table lists its columns;
//   • C-146 a dragged query tab keeps its place across a reload;
//   • C-139 a saved "reports/daily" is listed as daily under "reports".
// ─────────────────────────────────────────────────────────────────────────────

let workspaceId = '';
let connId = '';
const CONN = `mock-f2-${Math.random().toString(36).slice(2, 8)}`;

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  connId = await seedMockDbConnection(ctx, base, workspaceId, CONN);
  await ctx.dispose().catch(() => {});
});

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspaceId);
  await mockDbRoutes(page, connId);
  // Completion: a table list, or — for "SELECT t__." FROM <table> t__ — that table's columns.
  await page.route(new RegExp(`/connections/${connId}/db/completion$`), (route) => {
    const body = route.request().postDataJSON() as { prefix: string; suffix: string };
    const table = /FROM (\w+) t__/.exec(body.suffix ?? '')?.[1];
    const t = MOCK_TABLES.find((x) => x.name === table);
    const items = body.prefix.endsWith('t__.')
      ? (t?.cols ?? []).map((c) => ({ label: c.name, kind: 'column', detail: c.key === 'PRI' ? `${c.type} · PK` : c.type }))
      : [{ label: 'orders', kind: 'table' }, { label: 'orders_archive', kind: 'table' }];
    return route.fulfill({ json: { items } });
  });
  await page.route(new RegExp(`/connections/${connId}/db/query-plan$`), (route) =>
    route.fulfill({ json: { engine: 'mysql', root: { op: 'table', object: 'orders', warnings: [] }, raw: {} } }),
  );
});

async function openConn(page: Page): Promise<void> {
  await page.goto('/#/database');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  await page.locator('.conn-list .tr-title', { hasText: CONN }).first().dblclick();
  await expect(page.locator('.query-editor')).toBeVisible({ timeout: 20_000 });
}

async function setEditor(page: Page, sql: string): Promise<void> {
  await page.locator('.qe-edit .cm-content').click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(sql);
  await page.keyboard.press('Escape');
  if (sql) await expect(page.locator('.qe-edit .cm-content')).toHaveText(sql);
}

test('C-128: the workbench views are header tabs, gone from ⋯', async ({ page }) => {
  await openConn(page);
  const header = page.getByTestId('page-header');
  await expect(header.getByRole('tab', { name: 'Structure', exact: true })).toBeVisible();
  await header.getByRole('tab', { name: 'Dashboards', exact: true }).click();
  await expect(header.getByRole('tab', { name: 'Dashboards', exact: true })).toHaveAttribute('aria-selected', 'true');
  await header.getByRole('button', { name: 'More actions' }).click();
  await expect(page.getByRole('menuitemcheckbox', { name: 'Diagram', exact: true })).toHaveCount(0);
  await page.keyboard.press('Escape');
  await header.getByRole('tab', { name: 'Query', exact: true }).click();
  await expect(page.locator('.query-editor')).toBeVisible();
  // Narrowest desktop, light and dark: the connection state never runs under the tabs.
  await page.setViewportSize({ width: 1100, height: 800 });
  for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s });
    await expect(header.getByRole('tab', { name: 'Dashboards', exact: true })).toBeVisible();
    const badge = (await header.locator('.ph-badge').boundingBox())!;
    const tabs = (await header.locator('.ph-tabs-inline').boundingBox())!;
    expect(badge.x + badge.width).toBeLessThanOrEqual(tabs.x + 4);
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: test.info().outputPath(`workbench-tabs-1100-${s}.png`) });
  }
  // A tablet header has no room: the views stay under ⋯.
  await page.setViewportSize({ width: 820, height: 900 });
  await expect(header.getByRole('tab', { name: 'Structure', exact: true })).toHaveCount(0);
  await header.getByRole('button', { name: 'More actions' }).click();
  await expect(page.getByRole('menuitemcheckbox', { name: 'Structure', exact: true })).toBeVisible();
});

test('C-132: the plan panel stays with the explained tab', async ({ page }) => {
  await openConn(page);
  await setEditor(page, 'SELECT * FROM orders');
  await pickDbMenuItem(page, /^Query plan \(EXPLAIN\)/);
  await expect(page.locator('.plan-panel')).toBeVisible({ timeout: 15_000 });
  await page.getByRole('button', { name: 'New query tab' }).click();
  await expect(page.locator('.plan-panel')).toBeHidden();
  await page.locator('.qe-tab').first().click();
  await expect(page.locator('.plan-panel')).toBeVisible();
});

test('C-142: Enter after a complete name is a newline; a prefix still completes', async ({ page }) => {
  await openConn(page);
  await setEditor(page, '');
  await page.keyboard.type('select * from orders', { delay: 20 });
  await expect(page.locator('.cm-tooltip-autocomplete')).toBeVisible({ timeout: 10_000 });
  await page.waitForTimeout(200); // ui-guards: allow — CodeMirror ignores Enter for 75 ms after the popup opens (interactionDelay)
  await page.keyboard.press('Enter');
  await expect(page.locator('.qe-edit .cm-line')).toHaveCount(2);
  await expect(page.locator('.cm-tooltip-autocomplete')).toBeHidden();
  await page.keyboard.type('select * from ord', { delay: 20 });
  await expect(page.locator('.cm-tooltip-autocomplete')).toBeVisible({ timeout: 10_000 });
  await page.waitForTimeout(200); // ui-guards: allow — CodeMirror's accept interactionDelay, as above
  await page.keyboard.press('Enter');
  await expect(page.locator('.qe-edit .cm-line').nth(1)).toHaveText('select * from orders');
});

test('C-135 / C-136: expand SELECT * and hover a table for its columns', async ({ page }) => {
  await openConn(page);
  await setEditor(page, 'SELECT * FROM orders');
  // Point at the middle of the word "orders" in the editor.
  const pt = await page.evaluate(() => {
    const walker = document.createTreeWalker(document.querySelector('.qe-edit .cm-line')!, NodeFilter.SHOW_TEXT);
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      const i = n.textContent!.indexOf('orders');
      if (i < 0) continue;
      const r = document.createRange();
      r.setStart(n, i + 2);
      r.setEnd(n, i + 3);
      const b = r.getBoundingClientRect();
      return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
    }
    return null;
  });
  await page.mouse.move(pt!.x, pt!.y);
  await expect(page.getByTestId('db-table-hover')).toContainText('customer_id', { timeout: 10_000 });
  await page.mouse.move(0, 0);
  await pickDbMenuItem(page, 'Expand * into columns');
  await expect(page.locator('.qe-edit .cm-content')).toContainText('SELECT id, customer_id');
});

test('C-146: a dragged query tab keeps its place after a reload', async ({ page }) => {
  await openConn(page);
  await setEditor(page, 'SELECT 1 FROM orders');
  for (const t of ['customers', 'products']) {
    await page.getByRole('button', { name: 'New query tab' }).click();
    await setEditor(page, `SELECT 1 FROM ${t}`);
  }
  const labels = page.locator('.qe-tab .qe-tab-label');
  await expect(labels).toHaveText(['orders', 'customers', 'products']);
  await page.locator('.qe-tab').nth(2).dragTo(page.locator('.qe-tab').nth(0));
  await expect(labels).toHaveText(['products', 'orders', 'customers']);
  // The new order is written to localStorage before the reload.
  await expect.poll(() => page.evaluate(() => {
    const v = Object.entries(localStorage).find(([k]) => k.startsWith('otto_db_tabs:'))?.[1] ?? '';
    return v.includes('FROM products') && v.indexOf('FROM products') < v.indexOf('FROM orders');
  })).toBe(true);
  await page.reload();
  await expect(labels).toHaveText(['products', 'orders', 'customers'], { timeout: 20_000 });
});

test('C-139: a saved reports/daily is listed under a reports folder', async ({ page }) => {
  await openConn(page);
  await setEditor(page, 'SELECT * FROM orders');
  await pickDbMenuItem(page, /^Save query/);
  await page.getByRole('textbox', { name: 'Query name' }).fill(`reports/daily-${CONN}`);
  await page.keyboard.press('Enter');
  await page.getByRole('tab', { name: 'Saved', exact: true }).click();
  const folder = page.locator('.saved-folder', { hasText: 'reports' });
  await expect(folder).toBeVisible({ timeout: 10_000 });
  await expect(page.locator('.saved-row.in-folder', { hasText: `daily-${CONN}` })).toBeVisible();
  await folder.click();
  await expect(page.locator('.saved-row.in-folder', { hasText: `daily-${CONN}` })).toBeHidden();
});
