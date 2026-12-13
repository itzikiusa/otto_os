import { test, expect, type Locator, type Page } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { pickDbMenuItem } from './helpers';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection, type MockTable } from './db-mock';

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
  await c.first().dblclick();
  await visual(page).click();
  await expect(page.locator('.builder')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTitle('Add orders to the canvas', { exact: true })).toBeVisible({ timeout: 15_000 });
}

const sqlText = (page: Page) => page.getByTestId('qb-sql');
const header = (page: Page) => page.getByTestId('page-header');
const visual = (page: Page) => header(page).getByRole('button', { name: 'Visual', exact: true });
const sqlMode = (page: Page) => header(page).getByRole('button', { name: 'SQL', exact: true });
const editorText = async (page: Page) => (await page.locator('.qe-edit .cm-line').allInnerTexts()).join('\n');
/** A clause tab under the canvas (its label carries a count: "Columns 2"). */
const clauseTab = (page: Page, name: string) => page.getByRole('tab', { name: new RegExp(`^${name}`) }).click();
/** A column picker: one filterable menu (#162). */
async function pickCol(page: Page, trigger: Locator, name: string): Promise<void> {
  await trigger.click();
  await page.getByRole('menuitemcheckbox', { name, exact: true }).click();
}
const SHOTS = '/private/tmp/claude-501/s/604356322407/scratchpad/conn-h4';
/** axe on the builder only (the query-tab strip around it has its own baseline). */
async function builderAxe(page: Page): Promise<void> {
  const { violations } = await new AxeBuilder({ page }).include('.builder').withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).analyze();
  expect(violations.filter((v) => v.impact === 'critical' || v.impact === 'serious').map((v) => `${v.id}: ${v.nodes[0]?.html}`)).toEqual([]);
}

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
  await clauseTab(page, 'Columns');
  await page.getByRole('button', { name: 'Aggregate' }).click();
  const agg = page.locator('.sel-row').nth(1);
  await agg.getByLabel('Aggregate', { exact: true }).selectOption('SUM');
  await pickCol(page, agg.getByLabel('Aggregate of'), 'orders.total');
  await expect(sqlText(page)).toContainText('SUM(`orders`.`total`) AS `sum_total`');
  await expect(sqlText(page)).toContainText('GROUP BY `orders`.`region`');

  // WHERE: status = 'paid' OR status contains "ship" (escaped value).
  await clauseTab(page, 'Filters');
  await page.getByRole('button', { name: 'Group', exact: true }).click();
  const grp = page.locator('.cgroup.nested').first();
  const c1 = grp.locator('.qb-row.cond').first();
  await pickCol(page, c1.getByLabel('Column'), 'orders.status');
  await c1.getByLabel('Operator').selectOption('=');
  await c1.getByLabel('Value').fill("pa'id");
  await grp.getByRole('button', { name: 'Condition', exact: true }).click();
  const c2 = grp.locator('.qb-row.cond').nth(1);
  await pickCol(page, c2.getByLabel('Column'), 'orders.status');
  await c2.getByLabel('Operator').selectOption('CONTAINS');
  await c2.getByLabel('Value').fill('50%');
  await expect(sqlText(page)).toContainText("WHERE (`orders`.`status` = 'pa''id' OR `orders`.`status` LIKE '%50\\\\%%')");

  // HAVING COUNT(*) > 2, ORDER BY the aggregate DESC NULLS LAST (emulated on MySQL).
  await clauseTab(page, 'Group');
  await page.locator('section[aria-labelledby="qb-having"]').getByRole('button', { name: 'Condition', exact: true }).click();
  const h = page.locator('section[aria-labelledby="qb-having"] .qb-row.cond').first();
  await h.getByLabel('Value').fill('2');
  await expect(sqlText(page)).toContainText('HAVING COUNT(*) > 2');
  await clauseTab(page, 'Sort');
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
  await clauseTab(page, 'Columns');
  await page.getByRole('button', { name: 'Aggregate' }).click();
  // The auto GROUP BY took both; remove one to provoke the error.
  await clauseTab(page, 'Group');
  const chips = page.locator('section[aria-labelledby="qb-group"] .chip');
  await expect(chips).toHaveCount(2);
  await chips.first().getByRole('button').click();
  const err = page.locator('.issues li.err');
  await expect(err).toContainText('neither grouped nor aggregated');
  await clauseTab(page, 'SQL');
  await err.getByRole('button', { name: /Group by it/ }).click();
  await expect(page.locator('.issues li.err')).toHaveCount(0);
});

test('round trip: Open in Builder parses a query tab; unsupported SQL is refused inline', async ({ page }) => {
  await page.goto('/#/database');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30_000 });
  await page.locator('.conn-list .tr-title', { hasText: CONN }).first().dblclick();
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
    await page.emulateMedia({ colorScheme: s, reducedMotion: 'reduce' }); // no theme cross-fade in the shot
    await page.screenshot({ path: `${SHOTS}/builder-read-only-${s}.png` });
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
  await page.locator('.conn-list .tr-title', { hasText: CONN }).first().dblclick();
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
  await clauseTab(page, 'Filters');
  const where = page.locator('section[aria-labelledby="qb-where"]');
  await where.getByRole('button', { name: 'Expression' }).click();
  await where.getByLabel('SQL condition').fill('`orders`.`created_at` > now() - INTERVAL 7 DAY');
  await where.getByRole('button', { name: 'NOT' }).click();
  await expect(sqlText(page)).toContainText('WHERE NOT (`orders`.`created_at` > now() - INTERVAL 7 DAY)');

  const shots = SHOTS;
  for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s, reducedMotion: 'reduce' }); // no theme cross-fade in the shot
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
  await page.getByRole('button', { name: 'More builder actions' }).click();
  await page.getByRole('menuitem', { name: 'Clear the builder' }).click();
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

  const shots = SHOTS;
  for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s, reducedMotion: 'reduce' }); // no theme cross-fade in the shot
    await page.screenshot({ path: `${shots}/visual-mode-${s}.png` });
  }
  await page.emulateMedia({ colorScheme: 'light' });
  await page.getByTestId('qb-tables-toggle').click(); // closed first: as a sheet it would cover the canvas
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByRole('dialog', { name: 'Tables' })).toHaveCount(0);
  await page.screenshot({ path: `${shots}/visual-mode-390.png` });
});

// ── H4: the calm screen, keyboard, large schemas, saved visual queries, phone ──

/** 2,000 tables of 150 columns each (only the cards' tables are ever fetched). */
const WIDE: MockTable[] = Array.from({ length: 2000 }, (_, i) => ({
  name: `wide_${i}`,
  kind: 'table' as const,
  pk: ['c0'],
  rows: 10,
  cols: Array.from({ length: 150 }, (_, c) => ({ name: `c${c}`, type: c % 3 ? 'int' : 'varchar(40)' })),
}));
async function addWide(page: Page, i: number): Promise<void> {
  await page.getByLabel('Filter tables').fill(`wide_${i}`);
  await page.getByTitle(`Add wide_${i} to the canvas`, { exact: true }).click();
}

test('calm screen: one toolbar row, five clause tabs, column pickers build no options (screenshots)', async ({ page }) => {
  await mockDbRoutes(page, connId, { seen, tables: WIDE });
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: CONN }).first().dblclick();
  await visual(page).click();
  await expect(page.locator('.builder')).toBeVisible({ timeout: 15_000 });
  for (const i of [10, 11, 12]) await addWide(page, i);
  await expect(page.locator('.builder .content > .node')).toHaveCount(3);
  await expect(page.locator('.builder .col-row')).not.toHaveCount(0);

  // One row of controls over the canvas, none floating over the cards.
  const bar = page.getByTestId('qb-bar');
  expect(await bar.locator(':scope > button, :scope > [role="group"]').count()).toBeLessThanOrEqual(5);
  await expect(page.locator('.builder .canvas .btn')).toHaveCount(0);
  await expect(page.getByRole('tablist', { name: 'Query parts' }).getByRole('tab')).toHaveText([/Columns/, /Filters/, /Group/, /Sort/, /SQL/]);

  // Clause rows on 3 × 150 columns: pickers are menus built on open (#162).
  await clauseTab(page, 'Columns');
  for (let i = 0; i < 3; i++) await page.locator('[data-qb-add="select"]').click();
  await page.getByRole('button', { name: 'Aggregate' }).click();
  await clauseTab(page, 'Filters');
  await page.getByRole('button', { name: 'Condition', exact: true }).click();
  await page.getByRole('button', { name: 'Condition', exact: true }).click();
  await clauseTab(page, 'Sort');
  await page.getByRole('button', { name: 'Sort', exact: true }).click();
  expect(await page.locator('.builder option').count()).toBeLessThan(50);
  await page.getByLabel('Sort by').click();
  await page.getByPlaceholder('Find a column').fill('wide_10.c149');
  await page.getByRole('menuitemcheckbox', { name: 'wide_10.c149', exact: true }).click();
  await expect(sqlText(page)).toContainText('ORDER BY `c149`'); // one reached table: written unqualified

  await builderAxe(page);
  for (const w of [1024, 1440]) {
    await page.setViewportSize({ width: w, height: 900 });
    for (const s of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: s, reducedMotion: 'reduce' }); // no theme cross-fade in the shot
      await page.screenshot({ path: `${SHOTS}/calm-${w}-${s}.png` });
    }
  }
  await page.emulateMedia({ colorScheme: 'light' });
});

test('large schema: 30 cards × 150 columns pan within the frame budget; a card adds fast (measurement)', async ({ page }) => {
  test.setTimeout(180_000);
  await mockDbRoutes(page, connId, { seen, tables: WIDE });
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: CONN }).first().dblclick();
  await visual(page).click();
  await expect(page.locator('.builder')).toBeVisible({ timeout: 15_000 });
  // Add-card time, in the page: click → the new card's rows drawn (includes the mocked fetch).
  const adds: number[] = [];
  for (let i = 0; i < 30; i++) {
    await page.getByLabel('Filter tables').fill(`wide_${100 + i}`);
    await expect(page.getByTitle(`Add wide_${100 + i} to the canvas`, { exact: true })).toBeVisible();
    adds.push(await page.evaluate(async (title) => {
      const name = title.slice(4, -14);
      const drawn = () => [...document.querySelectorAll<HTMLInputElement>('.builder .alias-input')].some((a) => a.value === name && a.closest('.node')?.querySelector('.col-row'));
      const t0 = performance.now();
      (document.querySelector(`[title="${title}"]`) as HTMLElement).click();
      while (!drawn() && performance.now() - t0 < 5000) await new Promise((r) => requestAnimationFrame(r));
      return performance.now() - t0;
    }, `Add wide_${100 + i} to the canvas`));
  }
  await expect(page.locator('.builder .node')).not.toHaveCount(0);
  // Past 20 cards, the ones out of view are culled.
  expect(await page.locator('.builder .content > .node').count()).toBeLessThan(30);
  const frames = await page.evaluate(async () => {
    const el = document.querySelector('.canvas-scroll') as HTMLElement;
    const deltas: number[] = [];
    let last = performance.now();
    for (let i = 0; i < 120; i++) {
      el.scrollLeft += 12;
      el.scrollTop += 6;
      await new Promise((r) => requestAnimationFrame(r));
      const now = performance.now();
      deltas.push(now - last);
      last = now;
    }
    return deltas.sort((a, b) => a - b);
  });
  const p95 = frames[Math.floor(frames.length * 0.95)];
  const sorted = [...adds].sort((a, b) => a - b);
  const addP50 = Math.round(sorted[15]);
  const addMax = Math.round(sorted[29]);
  console.log(`[H4 C-488] pan p95 frame ${p95.toFixed(1)} ms over ${frames.length} frames; add-card p50 ${addP50} ms, max ${addMax} ms (click → rows drawn, incl. the mocked fetch)`);
  test.info().annotations.push({ type: 'measure', description: `pan p95 ${p95.toFixed(1)} ms; add-card p50 ${addP50} ms` });
  expect(p95).toBeLessThanOrEqual(34); // two 60 Hz frames: headless Chromium's rAF is not a display clock
  expect(addMax).toBeLessThan(250);
});

test('keyboard only: a two-table LEFT join and a filter', async ({ page }) => {
  await openBuilder(page);
  for (const t of ['orders', 'customers']) {
    await page.getByTitle(`Add ${t} to the canvas`, { exact: true }).focus();
    await page.keyboard.press('Enter');
  }
  await expect(page.locator('.builder .content > .node')).toHaveCount(2);
  // Drop the FK auto-join with Delete on its badge, then join by keyboard.
  await page.locator('.edge-badge').first().focus();
  await page.keyboard.press('Delete');
  await expect(page.locator('.edge-badge')).toHaveCount(0);
  await page.locator('.canvas-scroll').focus();
  await page.keyboard.press('ArrowRight'); // orders
  await expect(page.locator('.node.kb')).toHaveCount(1);
  await page.keyboard.press('ArrowDown'); // id
  await page.keyboard.press('ArrowDown'); // customer_id
  await expect(page.locator('.col-row.kb')).toHaveAttribute('data-col', 'customer_id');
  await page.keyboard.press('Space');
  await page.keyboard.press('Enter'); // start the join
  await page.keyboard.press('ArrowRight'); // customers.id
  await page.keyboard.press('Enter');
  await expect(page.locator('.edge-badge')).toHaveCount(1);
  await page.locator('.edge-badge').first().focus();
  await page.keyboard.press('Enter');
  await page.getByRole('menuitemcheckbox', { name: 'LEFT JOIN' }).press('Enter');
  // A filter from the clause tabs.
  await page.getByRole('tab', { name: /^SQL/ }).focus();
  await page.keyboard.press('Home'); // Columns
  await page.keyboard.press('ArrowRight'); // Filters
  await page.getByRole('button', { name: 'Condition', exact: true }).focus(); // Tab passes Distinct and Limit first
  await page.keyboard.press('Enter');
  const cond = page.locator('section[aria-labelledby="qb-where"] .qb-row.cond').first();
  await cond.getByLabel('Value').focus();
  await page.keyboard.type('7');
  await expect(sqlText(page)).toContainText('LEFT JOIN `shop`.`customers` ON `orders`.`customer_id` = `customers`.`id`');
  await expect(sqlText(page)).toContainText('WHERE `orders`.`id` = 7');
  await expect(sqlText(page)).toContainText('SELECT `orders`.`customer_id`');
  // Delete on the focused card removes it.
  await page.locator('.canvas-scroll').focus();
  await page.keyboard.press('Delete');
  await expect(page.locator('.builder .content > .node')).toHaveCount(1);
  await builderAxe(page);
});

test('a saved visual query reopens on the same canvas (C-489)', async ({ page }) => {
  await openBuilder(page);
  await page.getByTitle('Add orders to the canvas', { exact: true }).click();
  await page.getByTitle('Add customers to the canvas', { exact: true }).click();
  await expect(sqlText(page)).toContainText('INNER JOIN');
  const card = page.locator('.builder .content > .node').nth(1);
  const box = (await card.locator('.node-head').boundingBox())!;
  await page.mouse.move(box.x + 150, box.y + 15);
  await page.mouse.down();
  await page.mouse.move(box.x + 330, box.y + 95, { steps: 5 });
  await page.mouse.up();
  const pos = await card.getAttribute('style');
  const built = (await sqlText(page).innerText()).trim();
  const name = `visual-${Math.random().toString(36).slice(2, 7)}`;
  await pickDbMenuItem(page, /^Save query/);
  await page.getByLabel('Query name').fill(name);
  await page.keyboard.press('Enter');
  await expect(page.getByText('Query saved')).toBeVisible();
  // Close the tab, then open the saved query from the sidebar.
  await page.locator('.qe-tab').first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Close', exact: true }).click();
  await expect(page.locator('.qe-tab', { hasText: name })).toHaveCount(0);
  await page.getByRole('tablist', { name: 'Sidebar view' }).getByRole('tab', { name: 'Saved', exact: true }).click();
  await page.locator('.saved-open', { hasText: name }).click();
  await expect(page.locator('.builder .content > .node')).toHaveCount(2, { timeout: 15_000 });
  await expect(page.locator('.builder .content > .node').nth(1)).toHaveAttribute('style', pos ?? '');
  await expect(sqlText(page)).toHaveText(built);
});

test('phone: the list form builds a join with a filter and runs it, no sideways scroll (screenshot)', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: CONN }).first().click();
  await pickDbMenuItem(page, 'Visual'); // the header's SQL · Visual switch folds into ⋯ on a phone
  const form = page.getByTestId('qb-list-form');
  await expect(form).toBeVisible({ timeout: 15_000 });
  await expect(page.locator('.builder .canvas')).toHaveCount(0);
  for (const t of ['orders', 'customers']) {
    await form.getByRole('button', { name: 'Table', exact: true }).click();
    await page.getByTitle(`Add ${t} to the canvas`, { exact: true }).click();
    await page.keyboard.press('Escape');
  }
  await expect(form.locator('.lf-row')).toHaveCount(2);
  await expect(form.locator('.lf-on')).toContainText('orders.customer_id = customers.id');
  await form.locator('.lf-row').nth(1).click();
  await page.getByRole('dialog').getByLabel('Join').selectOption('LEFT');
  await page.getByRole('dialog').getByLabel('name').check();
  await page.getByRole('dialog').getByRole('button', { name: 'Done' }).click();
  await clauseTab(page, 'Filters');
  await page.getByRole('button', { name: 'Condition', exact: true }).click();
  await page.locator('section[aria-labelledby="qb-where"] .qb-row.cond').first().getByLabel('Value').fill('3');
  await page.screenshot({ path: `${SHOTS}/phone-list-form-390.png` });
  await expect(sqlText(page)).toContainText('LEFT JOIN `shop`.`customers`');
  const generated = (await sqlText(page).innerText()).trim();
  await header(page).getByRole('button', { name: /^Run/ }).click();
  await expect.poll(() => seen.at(-1)?.trim()).toBe(generated);
  const overflow = await page.evaluate(() => {
    const b = document.querySelector('.builder') as HTMLElement;
    return { doc: document.scrollingElement!.scrollWidth - window.innerWidth, builder: b.scrollWidth - b.clientWidth };
  });
  expect(overflow.doc).toBeLessThanOrEqual(0);
  expect(overflow.builder).toBeLessThanOrEqual(0);
  await page.screenshot({ path: `${SHOTS}/phone-after-run-390.png` });
});
