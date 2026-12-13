import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';

// Exercise native input → grid key bubbling through the production DOM. Engine
// requests are mocked; this regression needs no Docker database or real writes.
test.use({ serviceWorkers: 'block' });

test('Enter commits a cell draft once and Escape cancels a later edit', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `grid-keys-${Date.now()}`;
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
  await expect(editor).toBeVisible();
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText('SELECT * FROM shop.orders LIMIT 1');
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  const cell = page.locator('.grid tbody .cell').filter({ hasText: /^shipped$/ });
  await expect(cell).toBeVisible();
  await expect(cell).toHaveClass(/editable/);
  await cell.dblclick();
  const input = page.locator('.grid .cell-input');
  await expect(input).toBeVisible();
  await input.fill('reviewed');
  await input.press('Enter');
  // The same Enter must not reopen editing as it bubbles to the grid cursor.
  await expect(input).toHaveCount(0);
  const dirty = page.locator('.grid .cell.dirty');
  await expect(dirty).toHaveCount(1);
  await expect(dirty).toHaveText('reviewed');
  const pending = page.getByTestId('pending-edits-bar');
  await expect(pending).toBeVisible();
  await dirty.dblclick();
  await expect(input).toHaveValue('reviewed');
  await input.fill('discard this edit');
  await input.press('Escape');
  await expect(input).toHaveCount(0);
  await expect(dirty).toHaveText('reviewed');
  await pending.getByRole('button', { name: /Review & apply/ }).click();
  const review = page.locator('.review-modal .review-sql');
  await expect(review).toBeVisible();
  await expect(review).toHaveValue(/UPDATE[\s\S]*status[\s\S]*reviewed/);
  expect(await review.inputValue()).not.toContain('discard this edit');
  expect(seen.filter(statement => /^\s*UPDATE\b/i.test(statement))).toEqual([]);
});

test('rerunning the same result columns preserves the grid scroll position', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.setViewportSize({ width: 1280, height: 800 });
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  let connId: string;
  try {
    connId = await seedMockDbConnection(ctx, base, workspaceId, `grid-rerun-${Date.now()}`);
  } finally { await ctx.dispose(); }
  await mockDbRoutes(page, connId);
  const statement = 'SELECT id, status FROM shop.orders ORDER BY id';
  let generation = 0;
  await page.route(new RegExp(`/connections/${connId}/db/query$`), async route => {
    expect(route.request().postDataJSON().statement).toBe(statement);
    generation += 1;
    await route.fulfill({ json: {
      // Each response has fresh column objects but exactly the same shape.
      columns: [{ name: 'id', type_hint: 'BIGINT' }, { name: 'status', type_hint: 'VARCHAR(20)' }],
      rows: Array.from({ length: 100 }, (_, i) => [i + 1, `run-${generation}`]),
      stats: { row_count: 100, duration_ms: generation },
      truncated: false, auto_limited: 100,
    } });
  });
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspaceId);
  await page.goto('/#/database');
  await page.locator(`.conn-row[data-connection-id="${connId}"] .tr-title`).dblclick();
  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toBeVisible();
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(statement);
  await page.keyboard.press('Escape');
  const run = page.locator('.btn.small.primary', { hasText: 'Run' }).first();
  const grid = page.locator('.grid-scroll');
  let settledScrollTop = 0;
  for (const expectedGeneration of [1, 2]) {
    const responsePromise = page.waitForResponse(response =>
      response.request().method() === 'POST'
      && new URL(response.url()).pathname.endsWith(`/connections/${connId}/db/query`)
      && response.request().postDataJSON().statement === statement);
    await run.click();
    const response = await responsePromise;
    expect(response.ok()).toBe(true);
    expect(await response.finished()).toBeNull();
    // Prove the new result is rendered, rather than accepting the old rows
    // while its replacement is still in flight.
    await expect(page.locator('.grid tbody .cell').filter({ hasText: `run-${expectedGeneration}` }).first()).toBeVisible();
    await expect(page.locator('.qe-stop')).toHaveCount(0);
    await expect(page.locator('.rg-overlay')).toHaveCount(0);
    if (expectedGeneration === 1) {
      await grid.evaluate(el => { el.scrollTop = 400; });
      // Table/spacer geometry can round the requested position by one pixel.
      await expect.poll(() => grid.evaluate(el => Math.abs(el.scrollTop - 400))).toBeLessThanOrEqual(2);
      settledScrollTop = await grid.evaluate(el => el.scrollTop);
      expect(settledScrollTop).toBeGreaterThan(390);
    }
  }
  expect(generation).toBe(2);
  await expect.poll(() => grid.evaluate((el, before) => Math.abs(el.scrollTop - before), settledScrollTop)).toBeLessThanOrEqual(2);
});

async function openRows(page: import('@playwright/test').Page, n: number, statement = 'SELECT 1', columns = [{ name: 'id', type_hint: 'BIGINT' }, { name: 'status', type_hint: 'VARCHAR(20)' }], row = (i: number): unknown[] => [i + 1, `s${i + 1}`]) {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `grid-${n}-${Date.now()}`;
  let connId: string;
  try { connId = await seedMockDbConnection(ctx, base, workspaceId, name); } finally { await ctx.dispose(); }
  await mockDbRoutes(page, connId);
  await page.route(new RegExp(`/connections/${connId}/db/query$`), (route) => route.fulfill({ json: {
    columns, rows: Array.from({ length: n }, (_, i) => row(i)), stats: { row_count: n, duration_ms: 1 }, truncated: false,
  } }));
  await page.addInitScript((id) => { localStorage.setItem('otto_workspace', id); localStorage.setItem('otto_rail_expanded', '0'); }, workspaceId);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  const editor = page.locator('.qe-edit .cm-content');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(statement);
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  await expect(page.locator('.grid tbody .cell').first()).toBeVisible();
}

// C-209: ⌘End on a 5,000-row result scrolls the last row into view.
test('⌘End and ⌘Home jump to the last and first cell of a long result', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await openRows(page, 5000);
  await page.locator('.grid tbody .cell').first().click();
  await page.keyboard.press('ControlOrMeta+End');
  await expect(page.locator('.grid tbody td.kbd-focus')).toHaveText('s5000');
  await expect(page.locator('.grid tbody .cell', { hasText: /^5000$/ })).toBeInViewport();
  await page.keyboard.press('ControlOrMeta+ArrowUp');
  await expect(page.locator('.grid tbody td.kbd-focus')).toHaveText('s1');
});

// C-270 / C-271: a 3x2 spreadsheet paste parks 6 drafts in one undo step.
test('pasting TSV parks one draft per cell and ⌘Z takes the whole paste back', async ({ page, context }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  await openRows(page, 5, 'SELECT id, status, notes FROM shop.orders', [{ name: 'id', type_hint: 'BIGINT' }, { name: 'status', type_hint: 'VARCHAR(20)' }, { name: 'notes', type_hint: 'TEXT' }], (i) => [i + 1, 'new', `n${i}`]);
  await expect(page.locator('.grid tbody .cell.editable').first()).toBeVisible();
  await page.locator('.grid tbody .cell', { hasText: /^new$/ }).first().click();
  await page.evaluate(() => navigator.clipboard.writeText('a\tb\nc\td\n"e\nf"\t'));
  await page.keyboard.press('ControlOrMeta+V');
  const pending = page.getByTestId('pending-edits-bar');
  await expect(pending).toContainText('6 pending changes on 3 rows');
  await expect(page.locator('.grid .cell.dirty')).toHaveCount(6);
  await page.keyboard.press('ControlOrMeta+Z');
  await expect(pending).toHaveCount(0);
  await page.keyboard.press('ControlOrMeta+Shift+Z');
  await pending.getByRole('button', { name: /Review & apply/ }).click();
  const review = page.locator('.review-modal .review-sql');
  await expect(review).toHaveValue(/status[\s\S]*'e\nf'[\s\S]*notes[\s\S]*NULL/);
});

// C-197: a read-only result (a JOIN) still offers row selection for Compare / copy.
test('a JOIN result offers row selection with Compare and no Delete', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await openRows(page, 4, 'SELECT o.id, c.name FROM shop.orders o JOIN shop.customers c ON c.id = o.customer_id', [{ name: 'id', type_hint: 'BIGINT' }, { name: 'name', type_hint: 'TEXT' }]);
  await page.getByRole('checkbox', { name: 'Select row 1' }).check();
  await page.getByRole('checkbox', { name: 'Select row 3' }).check();
  const bar = page.locator('.sel-bar');
  await expect(bar).toContainText('2 selected');
  await expect(bar.getByRole('button', { name: /Compare/ })).toBeVisible();
  await expect(bar.getByRole('button', { name: /Delete/ })).toHaveCount(0);
});

// C-198: runs of spaces stay visible and a line break shows as a dim ↵.
test('the grid keeps double spaces and marks line breaks', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const vals = ['a b', 'a    b', 'top\nbottom'];
  await openRows(page, 3, 'SELECT 1', [{ name: 'id', type_hint: 'BIGINT' }, { name: 'v', type_hint: 'TEXT' }], (i) => [i + 1, vals[i]]);
  const width = async (r: number) => page.locator(`.grid tbody td[data-r="${r}"][data-c="1"]`).evaluate((td) => {
    const range = document.createRange();
    range.selectNodeContents(td.firstChild!);
    return range.getBoundingClientRect().width;
  });
  expect(await width(1)).toBeGreaterThan((await width(0)) + 10);
  const multi = page.locator('.grid tbody td[data-r="2"][data-c="1"]');
  await expect(multi.locator('.nl-glyph')).toHaveText('↵');
  await expect(multi).toContainText('top↵bottom');
});

// C-202: a binary cell saves its original bytes and previews an image.
test('a binary image cell previews and saves its original bytes', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const png = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.alloc(1016, 7)]);
  await openRows(page, 1, 'SELECT 1', [{ name: 'id', type_hint: 'BIGINT' }, { name: 'logo', type_hint: 'BLOB', binary: true } as never], () => [1, png.toString('base64')]);
  await page.locator('.grid tbody td[data-c="1"]').hover();
  await page.locator('.grid tbody td[data-c="1"] .cell-expand').click();
  await expect(page.locator('.cv-img')).toBeVisible();
  const [download] = await Promise.all([page.waitForEvent('download'), page.getByRole('button', { name: 'Save as file' }).click()]);
  expect(download.suggestedFilename()).toBe('logo.png');
  const { size } = await (await import('node:fs/promises')).stat((await download.path())!);
  expect(size).toBe(1024);
});

// C-205: the Mongo filter bar runs its rewrite without replacing a buffer that holds more than the find on screen.
test('the Mongo filter bar leaves the rest of the editor buffer alone', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `grid-mongo-${Date.now()}`;
  let connId: string;
  try { connId = await seedMockDbConnection(ctx, base, workspaceId, name); } finally { await ctx.dispose(); }
  await mockDbRoutes(page, connId);
  const seen: string[] = [];
  await page.route(new RegExp(`/connections/${connId}/db/capabilities$`), (route) => route.fulfill({ json: {
    engine: 'mongodb', sql: false, joins: false, transactions: false, multi_statement: false, cancel: true, explain: true, default_port: 27017, schema_levels: ['database', 'collection'], query_language: 'mongo',
  } }));
  await page.route(new RegExp(`/connections/${connId}/db/query$`), (route) => {
    seen.push(route.request().postDataJSON().statement);
    return route.fulfill({ json: { columns: [{ name: '_id' }, { name: 'status' }], rows: [[1, 'open']], stats: { row_count: 1, duration_ms: 1 }, truncated: false } });
  });
  await page.addInitScript((id) => { localStorage.setItem('otto_workspace', id); localStorage.setItem('otto_rail_expanded', '0'); }, workspaceId);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  const editor = page.locator('.qe-edit .cm-content');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText('db.a.find({});\ndb.b.find({})');
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  await expect.poll(() => seen.at(-1)).toBe('db.b.find({})');
  const box = page.getByLabel('Mongo filter object');
  await box.fill('{ "status": "open" }');
  await box.press('Enter');
  await expect.poll(() => seen.at(-1)).toContain('db.b.find({ "status": "open" })');
  await expect(editor).toContainText('db.a.find({});');
  await expect(editor).toContainText('db.b.find({})');
});

// C-210: a selected range shows count / exact sum / avg / min / max in the footer.
test('the footer shows stats of the selected range', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const vals = ['0.1', '0.2', null];
  await openRows(page, 3, 'SELECT 1', [{ name: 'id', type_hint: 'BIGINT' }, { name: 'amount', type_hint: 'DECIMAL(10,2)' }], (i) => [i + 1, vals[i]]);
  await page.locator('.grid tbody td[data-c="1"]').first().click();
  await page.keyboard.press('Shift+ArrowDown');
  await page.keyboard.press('Shift+ArrowDown');
  await expect(page.getByTestId('range-stats')).toHaveText('3 cells · sum 0.3 · avg 0.15 · min 0.1 · max 0.2');
  await page.keyboard.press('ArrowUp');
  await expect(page.getByTestId('range-stats')).toHaveCount(0);
});

// C-103 / C-215: a batch lists every statement in Messages; the failed one is marked and opens its set.
test('Messages lists every statement of a batch and opens one', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const set = (statement: string, extra: Record<string, unknown> = {}) => ({ columns: [{ name: 'n' }], rows: [[1]], stats: { row_count: 1, duration_ms: 7 }, truncated: false, statement, ...extra });
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `grid-msgs-${Date.now()}`;
  let connId: string;
  try { connId = await seedMockDbConnection(ctx, base, workspaceId, name); } finally { await ctx.dispose(); }
  await mockDbRoutes(page, connId);
  await page.route(new RegExp(`/connections/${connId}/db/query$`), (route) => route.fulfill({ json: {
    ...set('-- active users SELECT * FROM users'),
    more_results: [set('SELECT * FROM orders o JOIN users u ON u.id = o.uid'), { ...set('UPDATE accounts SET a = 1'), columns: [], rows: [], rows_affected: 4 },
      set('SET x=1'), { ...set('SELECT * FROM missing'), columns: [], rows: [], errored: true, message: "Table 'shop.missing' doesn't exist" }],
  } }));
  await page.addInitScript((id) => { localStorage.setItem('otto_workspace', id); localStorage.setItem('otto_rail_expanded', '0'); }, workspaceId);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  await page.locator('.qe-edit .cm-content').click();
  await page.keyboard.insertText('SELECT 1;\nSELECT 2;\nSELECT 3;\nSELECT 4;\nSELECT 5');
  await page.keyboard.press('ControlOrMeta+Shift+Enter');
  await expect(page.locator('.rg-switch .rg-seg')).toHaveText([/active users/, /orders/, /accounts/, /Result 4/, /missing/, 'Messages']);
  await page.getByRole('tab', { name: 'Messages' }).click();
  const lines = page.locator('.rg-msgs .rg-msg');
  await expect(lines).toHaveCount(5);
  await expect(lines.nth(2)).toContainText('4 affected · 7 ms');
  await expect(lines.nth(4)).toHaveClass(/err/);
  await expect(lines.nth(4)).toContainText("Table 'shop.missing' doesn't exist");
  await lines.nth(1).click();
  await expect(page.locator('.rg-msgs')).toHaveCount(0);
  await expect(page.locator('.rg-switch .rg-seg').nth(1)).toHaveAttribute('aria-selected', 'true');
  // The clicked line's statement is shown in the editor: the cursor sits at its start.
  await page.getByRole('tab', { name: 'Messages' }).click();
  await lines.nth(3).click();
  await expect.poll(() => page.evaluate(() => { const n = document.getSelection()?.anchorNode; return (n instanceof Element ? n : n?.parentElement)?.closest('.cm-line')?.textContent; })).toBe('SELECT 4;');
  await page.keyboard.type('X');
  await expect(page.locator('.qe-edit .cm-content')).toContainText('XSELECT 4;');
});

// C-211: Go to column scrolls a far-right column of a 120-column result into view.
test('Go to column brings a far column into view', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const columns = Array.from({ length: 120 }, (_, i) => ({ name: i === 118 ? 'zz_far_total' : `c${i}`, type_hint: 'INT' }));
  await openRows(page, 5, 'SELECT 1', columns, (r) => columns.map((_, i) => r * 1000 + i));
  await page.getByRole('button', { name: 'More result actions' }).click();
  await page.getByRole('menuitem', { name: 'Go to column…' }).click();
  await page.getByLabel('Find a column…').fill('far');
  await page.getByRole('menuitem', { name: 'zz_far_total' }).click();
  await expect(page.locator('.grid thead th', { hasText: 'zz_far_total' })).toBeInViewport();
  await expect(page.locator('.grid tbody td.kbd-focus')).toHaveText('118');
});

// C-212: the Columns chooser finds columns by name, toggles them and hides all-NULL ones.
test('the Columns chooser hides found columns and empty ones', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const columns = Array.from({ length: 30 }, (_, i) => ({ name: i === 29 ? 'always_null' : `col_${i}`, type_hint: 'INT' }));
  await openRows(page, 4, 'SELECT 1', columns, (r) => columns.map((_, i) => (i === 29 ? null : r + i)));
  const heads = page.locator('.grid thead tr:first-child th:not(.rownum):not(.hpad):not(.fill)');
  await expect(heads).toHaveCount(30);
  const choose = async (q: string, name: string) => {
    await page.getByRole('button', { name: 'More result actions' }).click();
    await page.getByRole('menuitem', { name: /^Columns…/ }).click();
    await page.getByLabel('Find a column…').fill(q);
    await page.getByRole('menuitemcheckbox', { name, exact: true }).click();
  };
  await choose('l_1', 'col_12');
  await choose('l_1', 'col_17');
  await expect(heads).toHaveCount(28);
  await page.getByRole('button', { name: 'More result actions' }).click();
  await page.getByRole('menuitem', { name: 'Columns… (2 hidden)' }).click();
  await page.getByRole('menuitem', { name: 'Hide empty columns (1)' }).click();
  await expect(heads).toHaveCount(27);
  await expect(page.locator('.grid thead th', { hasText: 'always_null' })).toHaveCount(0);
});
