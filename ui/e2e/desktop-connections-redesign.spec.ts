import { test, expect, type Locator, type Page } from '@playwright/test';
import { mockDbRoutes } from './db-mock';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

// One list on Connections: what is open first, then pins, then the folders;
// "All | Open" moves between the list and the work; each row says when it was
// last used or why its last test failed; old Message Brokers links still open
// the cluster. Every profile and engine call is synthetic.
test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });

const yesterday = () => { const d = new Date(); d.setDate(d.getDate() - 1); return d.toISOString(); };

async function setup(page: Page): Promise<void> {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const profile = (id: string, name: string, kind: string, environment: string, extra: object = {}) => ({
    id, name, kind, environment, workspace_id: workspace, section_id: null, read_only: false, pinned: false,
    params: { host: id + '.invalid', db: 'shop' }, last_opened_at: null, ...extra,
  });
  await page.route(`**/workspaces/${workspace}/connections`, r => r.fulfill({ json: [
    profile('orders', 'orders-db', 'mysql', 'staging'),
    profile('billing', 'billing-db', 'postgres', 'prod', { pinned: true, last_opened_at: yesterday() }),
    profile('reports', 'reports', 'clickhouse', 'dev', { section_id: 'platform' }),
  ] }));
  await page.route(`**/workspaces/${workspace}/connection-sections`, r => r.fulfill({ json: [{ id: 'platform', name: 'Platform', parent_id: null, position: 0 }] }));
  await page.route(`**/workspaces/${workspace}/brokers/clusters`, r => r.fulfill({ json: [
    { id: 'events', name: 'events', workspace_id: workspace, section_id: 'platform', environment: 'dev', read_only: false, bootstrap_servers: 'b1.invalid:9092,b2.invalid:9092', security_protocol: 'plaintext' },
  ] }));
  await page.route('**/brokers/clusters/events/**', r => r.fulfill({ json: r.request().url().endsWith('/test') ? { ok: true, message: 'ok', latency_ms: 2 } : r.request().url().endsWith('/overview')
    ? { brokers: [], topic_count: 0, internal_topic_count: 0, partition_count: 0, consumer_group_count: 0, controller_id: 0 }
    : { throughput: [], messages_per_sec: null, total_messages: 0, brokers: [], prometheus_available: false, sampled_at: new Date().toISOString() } }));
  for (const id of ['orders', 'billing', 'reports']) await mockDbRoutes(page, id);
  // The daemon does not know these profiles, so it can't say who may query them.
  const access = (id: string, child: string | null = null) => ({ kind: 'connection', resource_id: id, user_id: 'me', mode: 'legacy', child, operations: {} });
  await page.route(/\/access\/connection\/(orders|billing|reports)\/capabilities/, r => {
    const url = new URL(r.request().url()), id = url.pathname.split('/').at(url.pathname.endsWith('/batch') ? -3 : -2)!;
    const children = url.pathname.endsWith('/batch') ? (r.request().postDataJSON() as { children: string[] }).children : null;
    return r.fulfill({ json: children ? children.map(child => access(id, child)) : access(id, url.searchParams.get('child')) });
  });
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace);
}
const row = (page: Page, id: string) => page.locator(`.conn-row[data-connection-id="${id}"]`);
const group = (page: Page, name: string) => page.getByRole('region', { name, exact: true }).locator('.conn-row');

test('open connections lead the list, and one click moves between it and the work', async ({ page }) => {
  await setup(page);
  await page.goto('/#/connections');
  await expect(group(page, 'Pinned')).toHaveCount(1);
  await expect(group(page, 'Platform')).toHaveCount(2);
  await expect(page.getByRole('region', { name: 'Open now' })).toHaveCount(0);
  await expect(page.getByTestId('conn-open-tab')).toBeDisabled();
  await expect(row(page, 'billing')).toContainText('Used yesterday');
  await expect(row(page, 'orders')).toContainText('Never used');
  await expect(row(page, 'events')).toContainText('Kafka, 2 brokers', { useInnerText: true });

  await row(page, 'orders').locator('.tr-main').click();
  await expect(page).toHaveURL(/#\/database\/orders$/);
  // Nothing has run yet: the editor has the height, not an empty results panel.
  await expect(page.locator('.qe-edit .cm-content')).toBeVisible();
  await expect(page.locator('.qe-results')).toBeHidden();
  await page.locator('.qe-edit .cm-content').click();
  await page.keyboard.insertText('SELECT * FROM shop.orders LIMIT 5');

  await page.getByRole('button', { name: 'All connections', exact: true }).click();
  await expect(group(page, 'Open now')).toHaveCount(1);
  await expect(row(page, 'orders')).toHaveCount(1);
  await expect(row(page, 'orders')).toContainText('1 draft');
  await expect(row(page, 'orders').locator('.row-open')).toHaveText('Go to');
  await expectNoHorizontalOverflow(page);

  await page.getByTestId('conn-open-tab').filter({ visible: true }).click();
  await expect(page).toHaveURL(/#\/database\/orders$/);
  await page.locator('.qe-edit .cm-content').click();
  await page.keyboard.press('ControlOrMeta+Enter');
  await expect(page.locator('.grid tbody tr').first()).toBeVisible();
});

test('an old link to a cluster added since the list was read opens that cluster', async ({ page }) => {
  await setup(page);
  let clusters: object[] = [];
  await page.route('**/workspaces/*/brokers/clusters', r => r.fulfill({ json: clusters }));
  await page.goto('/#/connections');
  await expect(row(page, 'orders')).toBeVisible();
  await expect(row(page, 'events')).toHaveCount(0);
  clusters = [{ id: 'events', name: 'events', workspace_id: 'w', section_id: null, environment: 'dev', read_only: false, bootstrap_servers: 'b1.invalid:9092', security_protocol: 'plaintext' }];
  await page.evaluate(() => { location.hash = '#/brokers/events'; });
  await expect(page).toHaveURL(/#\/database\/events$/);
  await expect(page.getByRole('tablist', { name: 'Kafka cluster views' })).toBeVisible();
  await expect(page.getByText('Cluster unavailable')).toHaveCount(0);
});

test('in a narrow window with a mouse the search text keeps the size it has in a wide one', async ({ page }) => {
  await setup(page);
  await page.goto('/#/connections');
  const search = page.getByRole('combobox', { name: 'Search connections' });
  await expect(search).toHaveCSS('font-size', '13px');
  await page.setViewportSize({ width: 900, height: 800 });
  await expect(row(page, 'orders')).toBeVisible();
  await expect(search).toHaveCSS('font-size', '13px');
});

test('a scrolled list passes under the search bar, never above it', async ({ page }) => {
  await setup(page);
  await page.route('**/workspaces/*/connections', r => r.fulfill({ json: Array.from({ length: 60 }, (_, i) => ({
    id: 'many-' + i, name: 'many ' + i, kind: 'mysql', environment: 'dev', workspace_id: 'w', section_id: null, read_only: false, pinned: false, params: { host: 'many.invalid' }, last_opened_at: null,
  })) }));
  await page.goto('/#/connections');
  await expect(page.locator('.conn-row')).toHaveCount(61);
  const body = page.locator('.conn-root .page-body');
  const start = (await page.locator('.conn-search-field').boundingBox())!.y;
  await body.evaluate(el => { el.scrollTop = 500; });
  await expect.poll(async () => (await page.locator('.conn-search-field').boundingBox())!.y).toBeCloseTo(start, 0);
  // Every point from the header down to the field belongs to the bar.
  const above = await body.evaluate(el => {
    const field = el.querySelector('.conn-search-field')!.getBoundingClientRect(), top = el.getBoundingClientRect().top;
    const hits: string[] = [];
    for (let y = top + 1; y < field.bottom; y += 4) if (document.elementFromPoint(field.left + 40, y)?.closest('.conn-row, .group')) hits.push(String(y));
    return hits;
  });
  expect(above).toEqual([]);
});

test('a failed test says why on the row, with Test again beside it', async ({ page }) => {
  await setup(page);
  await page.route('**/connections/billing/db/test', r => r.fulfill({ json: { ok: false, message: 'the password was refused', latency_ms: 40 } }));
  await page.goto('/#/connections');
  await row(page, 'billing').getByRole('button', { name: 'Actions for billing-db' }).click();
  await page.getByRole('menuitem', { name: 'Test', exact: true }).click();
  await expect(row(page, 'billing')).toContainText('Last test failed: the password was refused');
  await row(page, 'billing').hover();
  await expect(row(page, 'billing').getByRole('button', { name: 'Test again' })).toBeVisible();
});

test('“Connect to …” in the command palette goes to the connection', async ({ page }) => {
  await setup(page);
  await page.goto('/#/connections');
  await expect(row(page, 'reports')).toBeVisible();
  await page.keyboard.press('ControlOrMeta+k');
  await page.getByRole('combobox', { name: 'Search commands' }).fill('reports');
  await page.locator('[data-cmd]').filter({ hasText: /Connect to.*reports/ }).first().click();
  await expect(page).toHaveURL(/#\/database\/reports$/);
  await expect(page.getByRole('tablist', { name: 'Open connections' }).getByRole('tab', { name: /reports/ })).toHaveAttribute('aria-selected', 'true');
});

/** Two more sections, one of them nested, and a record of every move sent. */
async function movable(page: Page): Promise<string[]> {
  const moves: string[] = [];
  const sections = [['platform', 'Platform', null], ['nested', 'Nested', 'platform'], ['archive', 'Archive', null]]
    .map(([id, name, parent_id], position) => ({ id, name, parent_id, position }));
  await page.route('**/workspaces/*/connection-sections', r => r.fulfill({ json: sections }));
  await page.route('**/connection-sections/*/move', r => {
    const id = r.request().url().split('/').at(-2)!, { parent_id } = r.request().postDataJSON();
    moves.push(`section ${id} > ${parent_id}`);
    return r.fulfill({ json: { ...sections.find(s => s.id === id), parent_id } });
  });
  await page.route('**/brokers/clusters/events', r => {
    const body = r.request().postDataJSON();
    // The full profile goes along: a section alone would reset the rest.
    expect(body).toMatchObject({ name: 'events', bootstrap_servers: 'b1.invalid:9092,b2.invalid:9092', environment: 'dev' });
    moves.push(`${r.request().method()} events > ${body.section_id}`);
    return r.fulfill({ json: { id: 'events', ...body } });
  });
  return moves;
}
const head = (page: Page, name: string) => page.getByRole('region', { name, exact: true }).locator('.head');

/** HTML5 drag through explicit events sharing one DataTransfer (see
 *  desktop-pane-reorder.spec.ts). `during` runs while the drag is on. */
async function drag(page: Page, source: Locator, target: Locator, during?: () => Promise<void>): Promise<void> {
  await expect(source).toHaveAttribute('draggable', 'true');
  const from = (await source.elementHandle())!;
  const dataTransfer = await page.evaluateHandle(() => new DataTransfer());
  await from.dispatchEvent('dragstart', { dataTransfer });
  await during?.();
  await target.dispatchEvent('dragover', { dataTransfer });
  await target.dispatchEvent('drop', { dataTransfer });
  await from.dispatchEvent('dragend', { dataTransfer });
  await dataTransfer.dispose();
}

test('a Kafka cluster is dragged into a section and out of it again', async ({ page }) => {
  await setup(page);
  const moves = await movable(page);
  await page.goto('/#/connections');
  await expect(group(page, 'Platform').filter({ hasText: 'events' })).toHaveCount(1);
  await expect(row(page, 'orders')).not.toHaveAttribute('draggable', 'true');

  await drag(page, row(page, 'events'), head(page, 'Archive'), async () => {
    for (const name of ['Platform', 'Platform / Nested', 'Archive', 'Ungrouped']) await expect(head(page, name)).toHaveClass(/\bdrop\b/);
    await expect(head(page, 'Pinned')).not.toHaveClass(/\bdrop\b/);
  });
  await expect(group(page, 'Archive').filter({ hasText: 'events' })).toHaveCount(1);
  await expect(page.locator('.head.drop')).toHaveCount(0);

  await drag(page, row(page, 'events'), head(page, 'Ungrouped'));
  await expect(group(page, 'Ungrouped').filter({ hasText: 'events' })).toHaveCount(1);
  // Pinned takes no drop, and where it already is changes nothing.
  await drag(page, row(page, 'events'), head(page, 'Pinned'));
  await drag(page, row(page, 'events'), head(page, 'Ungrouped'));
  await expect(group(page, 'Pinned')).toHaveCount(1);
  expect(moves).toEqual(['PATCH events > archive', 'PATCH events > null']);

  // The menu does the same without a pointer.
  await row(page, 'events').getByRole('button', { name: 'Actions for events' }).click();
  await page.getByRole('menuitem', { name: 'Move to section' }).click();
  await page.getByRole('menuitemcheckbox', { name: 'Archive', exact: true }).click();
  await expect(group(page, 'Archive').filter({ hasText: 'events' })).toHaveCount(1);
  expect(moves.at(-1)).toBe('PATCH events > archive');
});

test('a section is dragged into another one and back to the top level', async ({ page }) => {
  await setup(page);
  const moves = await movable(page);
  await page.goto('/#/connections');
  await drag(page, head(page, 'Archive'), head(page, 'Platform'));
  await expect(head(page, 'Platform / Archive')).toBeVisible();
  await drag(page, head(page, 'Platform / Archive'), head(page, 'Ungrouped'));
  await expect(head(page, 'Archive')).toBeVisible();
  await drag(page, head(page, 'Platform'), head(page, 'Platform / Nested'));
  await expect(page.getByText('Cannot nest a section inside itself')).toBeVisible();
  expect(moves).toEqual(['section archive > platform', 'section archive > null']);
});

test('an open cluster can be filed too, and Open now takes no drop', async ({ page }) => {
  await setup(page);
  const moves = await movable(page);
  await page.goto('/#/brokers/events');
  await expect(page).toHaveURL(/#\/database\/events$/);
  await page.getByRole('button', { name: 'All connections', exact: true }).click();
  await expect(group(page, 'Open now')).toHaveCount(1);
  await drag(page, row(page, 'events'), head(page, 'Open now'));
  await drag(page, head(page, 'Archive'), head(page, 'Open now'));
  await drag(page, row(page, 'events'), head(page, 'Archive'));
  await expect.poll(() => moves).toEqual(['PATCH events > archive']);
  await expect(group(page, 'Open now')).toHaveCount(1);
});

test('a click on a section’s name folds and unfolds it; a right-click there only opens the menu', async ({ page }) => {
  await setup(page);
  await page.goto('/#/connections');
  await expect(group(page, 'Platform')).toHaveCount(2);
  const name = head(page, 'Platform').getByText('Platform', { exact: true });
  const fold = head(page, 'Platform').locator('button[aria-expanded]');
  await expect(fold).toHaveCount(1);
  await name.click();
  await expect(fold).toHaveAttribute('aria-expanded', 'false');
  await expect(group(page, 'Platform')).toHaveCount(0);
  await name.click({ button: 'right' });
  await expect(page.getByRole('menuitem', { name: 'Rename…' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(fold).toHaveAttribute('aria-expanded', 'false');
  await name.click();
  await expect(fold).toHaveAttribute('aria-expanded', 'true');
  await expect(group(page, 'Platform')).toHaveCount(2);
});

test('right-click: a section heading has its menu, a Kafka row has Test', async ({ page }) => {
  await setup(page);
  await page.goto('/#/connections');
  await head(page, 'Platform').click({ button: 'right' });
  await expect(page.getByRole('menuitem', { name: 'Rename…' })).toBeVisible();
  await page.keyboard.press('Escape');
  await row(page, 'events').locator('.tr-main').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Test', exact: true }).click();
  await expect(page.getByText('ok · 2ms')).toBeVisible();
  await expect(row(page, 'events')).toContainText('Reachable, 2 ms');
});

test('someone who is not the owner can still add a Kafka cluster and a section', async ({ page }) => {
  await setup(page);
  await page.route('**/api/v1/auth/me', async r => {
    const res = await r.fetch(), me = await res.json(), user = { ...me.user, is_root: false };
    await r.fulfill({ response: res, json: { ...me, user, real_user: user } });
  });
  await page.route('**/api/v1/auth/capabilities', r => r.fulfill({ json: { capabilities: { connections: 'edit', database: 'edit' } } }));
  await page.goto('/#/connections');
  await page.getByRole('button', { name: 'New connection', exact: true }).click();
  await expect(page.getByRole('menuitem', { name: /^Database…/ })).toBeDisabled();
  await expect(page.getByRole('menuitem', { name: 'New section…' })).toBeEnabled();
  await page.getByRole('menuitem', { name: 'Kafka cluster…' }).click();
  await expect(page.getByRole('dialog')).toBeVisible();
});

test('old Message Brokers links open the cluster beside the other connections', async ({ page }) => {
  await setup(page);
  await page.goto('/#/brokers/events');
  await expect(page).toHaveURL(/#\/database\/events$/);
  await expect(page.getByRole('tablist', { name: 'Kafka cluster views' })).toBeVisible();
  // The bare address opens the last cluster used.
  await page.getByRole('button', { name: 'All connections', exact: true }).click();
  await expect(group(page, 'Open now')).toHaveCount(1);
  await page.goto('/#/brokers');
  await expect(page).toHaveURL(/#\/database\/events$/);
  // A cluster that is gone says so and leaves you on the list.
  await page.goto('/#/brokers/removed');
  await expect(page).toHaveURL(/#\/connections$/);
  await expect(page.getByText('Cluster unavailable')).toBeVisible();
});
