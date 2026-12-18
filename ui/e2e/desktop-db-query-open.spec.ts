import { test, expect, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection, MOCK_TABLES } from './db-mock';
import { taskEvidence, taskTheme } from './task-evidence';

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
  await page.locator(`.conn-list [data-connection-id="${id}"] .tr-title`, { hasText: name }).dblclick();
  const tree = page.getByRole('tree', { name: 'Schema' });
  await tree.getByRole('button', { name: 'Expand shop' }).click();
  await tree.getByRole('button', { name: 'Expand Tables' }).first().click();
  const orders = tree.locator('.node-label', { hasText: /^orders/ }).first();
  await expect(orders).toBeVisible();
  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toBeVisible();
  return { orders, editor, seen, id, tree };
}

test('schema refresh and child retries keep the active database and unsent draft', async ({ page }) => {
  await taskTheme(page);
  await page.addInitScript(() => localStorage.setItem('otto_firstrun_dismissed', '1'));
  const { editor, seen, id, tree } = await open(page);
  const statement = 'SELECT 42 AS draft';
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(statement);
  const label = tree.locator('[data-node-id="db:shop"] .node-label').first();
  const active = tree.getByRole('button', { name: /^(?:In use|Use for queries) — shop$/ });
  await label.dblclick();
  await expect(active).toHaveAttribute('aria-pressed', 'true');
  const draft = async () => {
    await expect(editor).toHaveText(statement);
    await expect(page.locator('.db-link')).toContainText('shop');
    expect(seen).toEqual([]);
  };
  await draft();
  let roots = 0, children = 0;
  let schemaOutage = true;
  const outage = { status: 503, json: { error: 'unavailable', message: 'Schema temporarily unavailable' } };
  // Keep returning 503 for the entire outage window: during the first 6 s after
  // boot, `daemonReads` retries transient 503 GETs up to 4 times before
  // surfacing the error state, so a 1-shot counter heals before Retry renders
  // whenever startup + schema open completes in under 6 s.
  await page.route(`**/connections/${id}/db/schema`, route => {
    roots++;
    return schemaOutage ? route.fulfill(outage) : route.fallback();
  });
  await page.getByTestId('db-side-more').click();
  await page.getByRole('menuitem', { name: 'Refresh schema' }).click();
  const retry = page.getByTestId('db-conn-state').getByRole('button', { name: 'Retry', exact: true });
  await expect(retry).toBeVisible();
  await draft();
  await taskEvidence(page, 'schema-outage');
  const rootsDuringOutage = roots;
  schemaOutage = false;
  await retry.press('Enter');
  await expect(active).toHaveAttribute('aria-pressed', 'true');
  await expect(retry).toHaveCount(0);
  expect(roots).toBe(rootsDuringOutage + 1);
  await draft();
  await page.route(`**/connections/${id}/db/schema/children`, route =>
    route.request().postDataJSON().path === 'db:shop' && ++children === 1 ? route.fulfill(outage) : route.fallback());
  // Reproduce an immediate child error between the two clicks. WebKit
  // delivered the second click after the first request had already failed.
  await label.click();
  const failure = tree.getByRole('group', { name: 'shop: couldn’t load' });
  await expect(failure).toContainText('Schema temporarily unavailable');
  await label.dispatchEvent('click', { detail: 2 });
  const branchRetry = failure.getByRole('button', { name: 'retry' });
  await expect(branchRetry).toBeVisible();
  expect(children).toBe(1);
  await draft();
  await taskEvidence(page, 'schema-branch-outage');
  await branchRetry.press('Enter');
  await expect(tree.getByRole('button', { name: 'Expand Tables' }).first()).toBeVisible();
  await expect(branchRetry).toHaveCount(0);
  await expect(page.getByText('Schema temporarily unavailable', { exact: true })).toHaveCount(0);
  await expect(active).toHaveAttribute('aria-pressed', 'true');
  expect(children).toBe(2);
  await draft();
  await taskEvidence(page, 'schema-restored');
});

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

test('query scope follows a double click on a database or PostgreSQL schema, independently of delayed children', async ({page}) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const engines = ['postgres', 'mysql', 'clickhouse'] as const;
  const names = engines.map(engine => engine + '-' + Date.now());
  const ids: string[] = [];
  try {
    for (const [i, engine] of engines.entries()) {
      const id = await seedMockDbConnection(ctx, base, workspace, names[i], engine);
      ids.push(id);
      await mockDbRoutes(page, id, { engine });
    }
  } finally { await ctx.dispose(); }
  await page.route('**/connections/' + ids[0] + '/db/schema', r => r.fulfill({ json: [
    { id: 'db:shop', label: 'shop', kind: 'schema', has_children: true },
    { id: 'db:analytics', label: 'analytics', kind: 'schema', has_children: true },
  ] }));
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  let requests = 0;
  await page.route('**/connections/' + ids[0] + '/db/schema/children', async r => {
    if (r.request().postDataJSON().path === 'db:shop') { requests++; await gate; }
    await r.fallback();
  });
  const queries: { node: string | null }[] = [];
  page.on('request', req => { if (req.url().endsWith('/db/query')) queries.push(req.postDataJSON()); });
  await page.addInitScript(({ workspace, ids }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_db_open', JSON.stringify({ open: ids, selected: ids[0] }));
  }, { workspace, ids });
  await page.setViewportSize({ width: 1400, height: 850 });
  await page.goto('/#/database/' + ids[0]);
  const tree = page.getByRole('tree', { name: 'Schema' });
  const shop = tree.locator('[data-node-id="db:shop"]');
  const label = shop.locator('.node-label');
  const scope = tree.getByRole('button', { name: /^(?:In use|Use for queries) — shop$/ });
  const target = page.locator('.db-link');
  const editor = page.locator('.qe-edit .cm-content');
  const activate = (index: number) => page.getByRole('tab', { name: names[index] }).click();
  await expect(label).toBeVisible();
  await editor.click();
  await page.keyboard.insertText('SELECT 42');
  await expect(editor).toContainText('SELECT 42');
  try {
    await label.dblclick();
    await expect.poll(() => requests).toBe(1);
    await expect(shop).toHaveAttribute('aria-expanded', 'true');
    await expect(scope).toHaveAttribute('aria-pressed', 'true');
    await expect(target).toHaveAttribute('title', /Active schema/);
    await expect(target).toContainText('shop');
    await expect(editor).toContainText('SELECT 42');
    expect(queries).toHaveLength(0);
    await activate(1);
    await expect(target).toHaveAttribute('title', /Active database/);
    await expect(scope).toHaveAttribute('aria-pressed', 'false');
    await tree.locator('[data-node-id="db:analytics"] .node-label').dblclick();
    await expect(target).toContainText('analytics');
  } finally { release(); }
  await activate(2);
  await expect(scope).toHaveAttribute('aria-pressed', 'false');
  await label.dblclick();
  await expect(scope).toHaveAttribute('aria-pressed', 'true');
  await expect(target).toContainText('shop');
  await activate(1);
  await expect(target).toContainText('analytics');
  await activate(0);
  await expect(target).toContainText('shop');
  await expect(editor).toContainText('SELECT 42');
  expect(queries).toHaveLength(0);
  await label.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Clear active schema' }).click();
  await expect(scope).toHaveAttribute('aria-pressed', 'false');
  await label.focus();
  await page.keyboard.press('Enter');
  await expect(scope).toHaveAttribute('aria-pressed', 'false');
  await label.dblclick();
  await expect(scope).toHaveAttribute('aria-pressed', 'true');
  await expect(shop).toHaveAttribute('aria-expanded', 'true');
  expect(queries).toHaveLength(0);
  await page.getByTestId('page-header').locator('.btn.primary').click();
  await expect.poll(() => queries.map(q => q.node)).toEqual(['shop']);
  await expect(editor).toContainText('SELECT 42');
  for (const width of [1400, 390]) {
    await page.setViewportSize({ width, height: 850 });
    await expectNoHorizontalOverflow(page);
    if (width === 390) await expect(page.getByTitle('Query schema: shop')).toBeVisible();
    if (!process.env.OTTO_E2E_SHOTS) continue;
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
      await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/scope-' + width + '-' + scheme + '.png', animations: 'disabled' });
    }
  }
});

test('query scope keeps MongoDB database names and Redis keyspace ids distinct', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const ids: string[] = [];
  try {
    for (const engine of ['mongodb', 'redis']) {
      const profile = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/connections', {
        data: { name: 'Scope ' + engine + ' ' + Date.now(), kind: engine, environment: 'dev', read_only: false,
          params: { host: '127.0.0.1', port: 9 } },
      });
      await expect(profile).toBeOK();
      const id = (await profile.json()).id;
      ids.push(id);
      await mockDbRoutes(page, id);
      const redis = engine === 'redis';
      await page.route('**/connections/' + id + '/db/capabilities', r => r.fulfill({ json: {
        engine, sql: false, joins: false, transactions: false, multi_statement: false, cancel: true, explain: false,
        default_port: 9, schema_levels: redis ? ['database', 'key'] : ['database', 'collection'], query_language: redis ? 'redis' : 'mongo',
      } }));
      if (redis) await page.route('**/connections/' + id + '/db/schema', r => r.fulfill({ json: [
        { id: 'kdb:0', label: 'db0', kind: 'keyspace', has_children: true },
        { id: 'kdb:1', label: 'db1', kind: 'keyspace', has_children: true },
      ] }));
    }
  } finally { await ctx.dispose(); }
  const scopes: string[] = [];
  page.on('request', req => { if (req.url().endsWith('/db/query')) scopes.push(req.postDataJSON().node); });
  await page.addInitScript(({ workspace, ids }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto_db_open', JSON.stringify({ open: ids, selected: ids[0] }));
  }, { workspace, ids });
  await page.setViewportSize({ width: 1400, height: 850 });
  await page.goto('/#/database/' + ids[0]);
  const run = page.getByTestId('page-header').locator('.btn.primary');
  const enter = async (statement: string) => {
    await page.locator('.qe-edit .cm-content').click();
    await page.keyboard.press('ControlOrMeta+a');
    await page.keyboard.insertText(statement);
    await run.click();
  };
  await page.locator('[data-node-id="db:analytics"] .node-label').dblclick();
  await expect(page.getByRole('button', { name: 'In use — analytics' })).toHaveAttribute('aria-pressed', 'true');
  expect(scopes).toEqual([]);
  await enter('db.orders.find({})');
  await expect.poll(() => scopes).toEqual(['analytics']);
  await page.getByRole('tab', { name: /Scope redis/ }).click();
  await page.locator('[data-node-id="kdb:1"] .node-label').click();
  await expect(page.locator('.db-link')).toContainText('db1');
  expect(scopes).toEqual(['analytics']);
  await enter('PING');
  await expect.poll(() => scopes).toEqual(['analytics', 'kdb:1']);
});
