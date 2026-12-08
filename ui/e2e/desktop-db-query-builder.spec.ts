import { test, expect, type Page } from '@playwright/test';
import { pickDbMenuItem } from './helpers';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';

// ─────────────────────────────────────────────────────────────────────────────
// DB Explorer — the visual query builder (Docker-free: mocked engine routes,
// see e2e/db-mock.ts). Drives the real UI end to end:
//   • add a table → its FK partner joins itself; columns ticked on the cards;
//   • an aggregate groups by the other columns (visible, editable);
//   • WHERE with an OR group, HAVING, ORDER BY … NULLS LAST, LIMIT;
//   • the live SQL is MySQL-dialect, quoted and escaped; Run sends exactly it;
//   • it is the query tab's Visual mode: the tab text is its output, the canvas
//     survives mode switches and a reload, ⌘Z undoes, Run/Explain stay in place;
//   • "Open in Builder" on a query tab parses a statement back (round trip),
//     and a statement it can't hold is refused inline with the reason.
// The SQL generator itself is unit-tested per dialect (unit/dbQueryBuilder).
// ─────────────────────────────────────────────────────────────────────────────

let workspaceId = '';
let connId = '';
// Unique per worker: connection profiles are global, and a retried worker re-seeds.
const CONN = `mock-qb-${Math.random().toString(36).slice(2, 8)}`;

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  connId = await seedMockDbConnection(ctx, base, workspaceId, CONN);
  await ctx.dispose().catch(() => {});
});

const seen: string[] = [];

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  seen.length = 0;
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspaceId);
  await mockDbRoutes(page, connId, { seen });
});

async function openBuilder(page: Page): Promise<void> {
  await page.goto('/#/database');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  const c = page.locator('.conn-list .tr-title', { hasText: CONN });
  await expect(c.first()).toBeVisible({ timeout: 30_000 });
  await c.first().click();
  await visual(page).click();
  await expect(page.locator('.builder')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTitle('Add orders to the canvas', { exact: true })).toBeVisible({ timeout: 15_000 });
}

const sqlText = (page: Page) => page.getByTestId('qb-sql');
const header = (page: Page) => page.getByTestId('page-header');
const visual = (page: Page) => header(page).getByRole('button', { name: 'Visual', exact: true });
const sqlMode = (page: Page) => header(page).getByRole('button', { name: 'SQL', exact: true });
const editorText = async (page: Page) => (await page.locator('.qe-edit .cm-line').allInnerTexts()).join('\n');

test('build a GROUP BY report with filters, HAVING and sort — and run it', async ({ page }) => {
  await openBuilder(page);
  await page.getByTitle('Add orders to the canvas', { exact: true }).click();
  await expect(page.locator('.builder .content > .node')).toHaveCount(1);
  await expect(sqlText(page)).toContainText('SELECT *');
  await expect(sqlText(page)).toContainText('FROM `shop`.`orders`');

  // Customers joins itself on the FK (one unambiguous suggestion).
  await page.getByTitle('Add customers to the canvas', { exact: true }).click();
  await expect(page.locator('.builder .content > .node')).toHaveCount(2);
  await expect(sqlText(page)).toContainText('INNER JOIN `shop`.`customers` ON `orders`.`customer_id` = `customers`.`id`');

  // Tick orders.region on its card, then add SUM(total) → GROUP BY region appears.
  await page.getByLabel('Select orders.region').check();
  await page.getByRole('button', { name: 'Aggregate' }).click();
  const agg = page.locator('.sel-row').nth(1);
  await agg.getByLabel('Aggregate', { exact: true }).selectOption('SUM');
  await agg.getByLabel('Aggregate of').selectOption('orders.total');
  await expect(sqlText(page)).toContainText('SUM(`orders`.`total`) AS `sum_total`');
  await expect(sqlText(page)).toContainText('GROUP BY `orders`.`region`');

  // WHERE: status = 'paid' OR status contains "ship" (escaped value).
  await page.getByRole('button', { name: 'Group', exact: true }).click();
  const grp = page.locator('.cgroup.nested').first();
  const c1 = grp.locator('.qb-row.cond').first();
  await c1.getByLabel('Column').selectOption('orders.status');
  await c1.getByLabel('Operator').selectOption('=');
  await c1.getByLabel('Value').fill("pa'id");
  await grp.getByRole('button', { name: 'Condition', exact: true }).click();
  const c2 = grp.locator('.qb-row.cond').nth(1);
  await c2.getByLabel('Column').selectOption('orders.status');
  await c2.getByLabel('Operator').selectOption('CONTAINS');
  await c2.getByLabel('Value').fill('50%');
  await expect(sqlText(page)).toContainText("WHERE (`orders`.`status` = 'pa''id' OR `orders`.`status` LIKE '%50\\\\%%')");

  // HAVING COUNT(*) > 2, ORDER BY the aggregate DESC NULLS LAST (emulated on MySQL).
  await page.locator('section[aria-labelledby="qb-having"]').getByRole('button', { name: 'Condition', exact: true }).click();
  const h = page.locator('section[aria-labelledby="qb-having"] .qb-row.cond').first();
  await h.getByLabel('Value').fill('2');
  await expect(sqlText(page)).toContainText('HAVING COUNT(*) > 2');
  await page.getByRole('button', { name: 'Sort', exact: true }).click();
  const o = page.locator('section[aria-labelledby="qb-order"] .qb-row').first();
  await o.getByLabel('NULLs position').selectOption('last');
  await expect(sqlText(page)).toContainText('ORDER BY `sum_total` IS NULL ASC, `sum_total` DESC');
  await expect(sqlText(page)).toContainText('LIMIT 100;');

  // No validation errors; Run (the header's) runs exactly this SQL in this tab.
  await expect(page.locator('.issues li.err')).toHaveCount(0);
  const generated = (await sqlText(page).innerText()).trim();
  await header(page).getByRole('button', { name: /^Run/ }).click();
  await expect.poll(() => seen.at(-1)?.trim()).toBe(generated);
  await expect(page.locator('.qe-tab')).toHaveCount(1);
});

test('a loose column under GROUP BY is flagged, with a one-click fix', async ({ page }) => {
  await openBuilder(page);
  await page.getByTitle('Add orders to the canvas', { exact: true }).click();
  await page.getByLabel('Select orders.status').check();
  await page.getByLabel('Select orders.region').check();
  await page.getByRole('button', { name: 'Aggregate' }).click();
  // The auto GROUP BY took both; remove one to provoke the error.
  const chips = page.locator('section[aria-labelledby="qb-group"] .chip');
  await expect(chips).toHaveCount(2);
  await chips.first().getByRole('button').click();
  const err = page.locator('.issues li.err');
  await expect(err).toContainText('neither grouped nor aggregated');
  await err.getByRole('button', { name: /Group by it/ }).click();
  await expect(page.locator('.issues li.err')).toHaveCount(0);
});

test('round trip: Open in Builder parses a query tab; unsupported SQL is refused inline', async ({ page }) => {
  await page.goto('/#/database');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  await page.locator('.conn-list .tr-title', { hasText: CONN }).first().click();
  await expect(page.locator('.query-editor')).toBeVisible({ timeout: 20_000 });
  const content = page.locator('.qe-edit .cm-content');
  await content.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(
    "SELECT o.status, COUNT(*) AS n FROM shop.orders o WHERE o.region IN ('eu-west', 'us-east') GROUP BY o.status ORDER BY n DESC LIMIT 5",
  );
  await page.waitForTimeout(300);
  await page.locator('.qe-tab').first().click({ button: 'right' });
  await page.locator('.ctx-item', { hasText: 'Open in Builder' }).click();
  await expect(page.locator('.builder')).toBeVisible({ timeout: 10_000 });
  await expect(page.locator('.builder .content > .node')).toHaveCount(1, { timeout: 10_000 });
  await expect(page.locator('.builder .alias-input')).toHaveValue('o');
  // `o.status` in a one-table query would be written `status`: read-only until the person opts in.
  await expect(page.getByTestId('qb-read-only')).toContainText('would rewrite this query');
  await expect(page.locator('.builder .canvas')).toHaveAttribute('inert', '');
  await page.getByRole('button', { name: 'Show', exact: true }).click();
  for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s });
    await page.screenshot({ path: `/private/tmp/claude-501/s/604356322407/scratchpad/conn-h2/builder-read-only-${s}.png` });
  }
  await page.emulateMedia({ colorScheme: 'light' });
  await page.getByRole('button', { name: 'Edit visually (rewrites the SQL)' }).click();
  await expect(page.getByTestId('qb-read-only')).toHaveCount(0);
  await expect(sqlText(page)).toContainText("WHERE `region` IN ('eu-west', 'us-east')");
  await expect(sqlText(page)).toContainText('GROUP BY `status`');
  await expect(sqlText(page)).toContainText('ORDER BY `n` DESC');

  // "Edit visually" wrote the canvas's SQL into the tab.
  await sqlMode(page).click();
  await expect.poll(() => editorText(page)).toContain('GROUP BY `status`');
  // Something the builder can't hold: refused with a reason, nothing drawn.
  await content.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText('SELECT * FROM shop.orders UNION SELECT * FROM shop.orders');
  await page.waitForTimeout(300);
  await page.locator('.qe-tab').first().click({ button: 'right' });
  await page.locator('.ctx-item', { hasText: 'Open in Builder' }).click();
  await expect(page.getByTestId('qb-text-only')).toContainText('can’t draw this query');
  await expect(page.locator('.builder .content > .node')).toHaveCount(0);
});

async function openInBuilder(page: Page, sql: string): Promise<void> {
  await page.goto('/#/database');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  await page.locator('.conn-list .tr-title', { hasText: CONN }).first().click();
  await expect(page.locator('.query-editor')).toBeVisible({ timeout: 20_000 });
  const content = page.locator('.qe-edit .cm-content');
  await content.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(sql);
  await expect(content).toContainText(sql.split('\n')[0]);
  await page.locator('.qe-tab').first().click({ button: 'right' });
  await page.locator('.ctx-item', { hasText: 'Open in Builder' }).click();
  await expect(page.locator('.builder')).toBeVisible({ timeout: 10_000 });
}

test('never rewrites: a commented query stays text-only and byte-identical; Use as a source wraps it unchanged', async ({ page }) => {
  const sql = 'SELECT * FROM shop.orders -- recent ones\nWHERE  id > 5';
  await openInBuilder(page, sql);
  await expect(page.getByTestId('qb-text-only')).toContainText('comments');
  await expect(page.locator('.builder .content > .node')).toHaveCount(0);
  // Back in the editor the text is exactly what was typed.
  await page.getByRole('button', { name: 'Edit as SQL' }).click();
  await expect(page.locator('.query-editor')).toBeVisible();
  const lines = await page.locator('.qe-edit .cm-line').allInnerTexts();
  expect(lines.join('\n')).toBe(sql);
  // Use as a source: the statement verbatim as derived table q; columns from a LIMIT 0 run.
  await page.locator('.qe-tab').first().click({ button: 'right' });
  await page.locator('.ctx-item', { hasText: 'Open in Builder' }).click();
  await page.getByRole('button', { name: 'Use as a source' }).click();
  await expect(page.locator('.builder .content > .node')).toHaveCount(1);
  await expect(page.getByLabel('Select q.status')).toBeVisible();
  await expect(sqlText(page)).toContainText(`FROM (\n${sql}\n) AS \`q\``);
  expect(seen.some((s) => s === `SELECT * FROM (\n${sql}\n) AS q LIMIT 0`)).toBe(true);
});

test('joins and filters: no FULL on MySQL, ON conditions, expressions, NOT, FROM swap (screenshots)', async ({ page }, testInfo) => {
  await openBuilder(page);
  await page.getByTitle('Add orders to the canvas', { exact: true }).click();
  await page.getByTitle('Add customers to the canvas', { exact: true }).click();
  // One FK → joined at once, with an Undo toast.
  await expect(page.getByText('Joined on a foreign key')).toBeVisible();
  await expect(sqlText(page)).toContainText('INNER JOIN `shop`.`customers` ON `orders`.`customer_id` = `customers`.`id`');

  // The edge menu offers no FULL OUTER JOIN on MySQL (#153).
  await page.locator('.edge-badge').first().click();
  await expect(page.locator('.ctx-item', { hasText: 'LEFT JOIN' })).toBeVisible();
  await expect(page.locator('.ctx-item', { hasText: 'FULL OUTER JOIN' })).toHaveCount(0);
  await page.locator('.ctx-item', { hasText: 'Edit condition…' }).click();
  const modal = page.getByRole('dialog', { name: /Join condition/ });
  await modal.getByLabel(/^Operator for/).selectOption('>=');
  await modal.getByRole('button', { name: 'Expression' }).click();
  await modal.getByLabel('SQL condition').fill("`customers`.`country` <> 'US'");
  await expect(sqlText(page)).toContainText("ON `orders`.`customer_id` >= `customers`.`id` AND `customers`.`country` <> 'US'");
  await modal.getByRole('button', { name: 'Done' }).click();

  // A verbatim filter, then NOT around it (#157, #317).
  const where = page.locator('section[aria-labelledby="qb-where"]');
  await where.getByRole('button', { name: 'Expression' }).click();
  await where.getByLabel('SQL condition').fill('`orders`.`created_at` > now() - INTERVAL 7 DAY');
  await where.getByRole('button', { name: 'NOT' }).click();
  await expect(sqlText(page)).toContainText('WHERE NOT (`orders`.`created_at` > now() - INTERVAL 7 DAY)');

  const shots = '/private/tmp/claude-501/s/604356322407/scratchpad/conn-h2';
  for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s });
    await page.screenshot({ path: `${shots}/builder-joins-${s}.png` });
  }
  await page.emulateMedia({ colorScheme: 'light' });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.screenshot({ path: `${shots}/builder-joins-390.png` });
  await page.setViewportSize({ width: 1440, height: 900 });
  void testInfo;

  // Use as FROM table: customers becomes the FROM table (#168).
  await page.getByRole('button', { name: 'More for customers' }).click();
  await page.getByRole('menuitem', { name: 'Use as FROM table' }).click();
  await expect(sqlText(page)).toContainText("FROM `shop`.`customers`\nINNER JOIN `shop`.`orders` ON `orders`.`customer_id` >= `customers`.`id` AND `customers`.`country` <> 'US'");
});

test('Visual is a mode of the query tab: switches and a reload keep text and canvas; ⌘Z; Run and Explain in place (screenshots)', async ({ page }) => {
  await page.route(new RegExp(`/connections/${connId}/db/query-plan`), (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ engine: 'mysql', root: { op: 'table', object: 'orders', detail: 'ALL', est_rows: 240, warnings: ['full table scan'] }, raw: {} }) }),
  );
  await openBuilder(page);
  await page.getByTitle('Add orders to the canvas', { exact: true }).click();
  await page.getByTitle('Add customers to the canvas', { exact: true }).click();
  await expect(sqlText(page)).toContainText('INNER JOIN');
  // Move the customers card by its head.
  const card = page.locator('.builder .content > .node').nth(1);
  const box = (await card.locator('.node-head').boundingBox())!;
  await page.mouse.move(box.x + 150, box.y + 15);
  await page.mouse.down();
  await page.mouse.move(box.x + 350, box.y + 135, { steps: 5 });
  await page.mouse.up();
  const pos = await card.getAttribute('style');
  const built = (await sqlText(page).innerText()).trim();

  // Ten switches change no text and keep the canvas as drawn.
  await sqlMode(page).click();
  const text = await editorText(page);
  expect(text).toBe(built);
  for (let i = 0; i < 10; i++) {
    await visual(page).click();
    await expect(page.locator('.builder .content > .node')).toHaveCount(2);
    await sqlMode(page).click();
  }
  expect(await editorText(page)).toBe(text);

  // A reload brings back Visual, the same SQL and the same positions.
  await visual(page).click();
  // The tab drafts are written 300 ms after the last change.
  await expect.poll(() => page.evaluate(() => Object.keys(localStorage).some((k) => k.startsWith('otto_db_tabs') && (localStorage.getItem(k) ?? '').includes('"mode":"visual"')))).toBe(true);
  await page.reload();
  await expect(page.locator('.builder .content > .node')).toHaveCount(2, { timeout: 30_000 });
  await expect(sqlText(page)).toHaveText(built);
  await expect(page.locator('.builder .content > .node').nth(1)).toHaveAttribute('style', pos ?? '');

  // Clear, then ⌘Z: the canvas and the tab text come back.
  await page.getByRole('button', { name: 'Clear the builder' }).click();
  await expect(sqlText(page)).toContainText('Add a table to start.');
  await page.keyboard.press('Meta+z');
  await expect(sqlText(page)).toHaveText(built);
  await expect(page.locator('.builder .content > .node')).toHaveCount(2);

  // Run twice: rows in this tab, no new tabs; Explain opens the plan here.
  const before = seen.length;
  for (let i = 0; i < 2; i++) {
    await header(page).getByRole('button', { name: /^Run/ }).click();
    await expect.poll(() => seen.length).toBe(before + i + 1);
  }
  expect(seen.at(-1)?.trim()).toBe(built);
  await expect(page.locator('.qe-tab')).toHaveCount(1);
  await pickDbMenuItem(page, /^Query plan \(EXPLAIN\)/);
  await expect(page.locator('.plan-panel')).toBeVisible({ timeout: 10_000 });
  await sqlMode(page).click();
  expect(await editorText(page)).toBe(text);
  await visual(page).click();

  const shots = '/private/tmp/claude-501/s/604356322407/scratchpad/conn-h3';
  for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s });
    await page.screenshot({ path: `${shots}/visual-mode-${s}.png` });
  }
  await page.emulateMedia({ colorScheme: 'light' });
  await page.getByTestId('qb-tables-toggle').click(); // closed first: as a sheet it would cover the canvas
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByRole('dialog', { name: 'Tables' })).toHaveCount(0);
  await page.screenshot({ path: `${shots}/visual-mode-390.png` });
});
