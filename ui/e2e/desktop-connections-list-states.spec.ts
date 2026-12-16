import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { holdResponse } from './controlled-transport';

// Connections list states the review found wrong: parent sections don't
// claim to be empty, a failed Kafka read says so with Retry, the hover ⋯ never
// covers line 3's text, and a slow deep link can't leave the workbench's URL
// behind. Desktop browser only.
test.use({ serviceWorkers: 'block' });

let wsId = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  wsId = await seedWorkspace(ctx, base);
  await ctx.dispose();
});
test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w as string);
    localStorage.setItem('otto_connhub_filter', 'all');
  }, wsId);
});

async function seedSsh(name: string, host = 'undo.invalid', section_id: string | null = null): Promise<string> {
  const { ctx, base } = await apiCtx();
  const res = await ctx.post(`${base}/api/v1/workspaces/${wsId}/connections`, { data: { name, kind: 'ssh', params: { host }, secret: null, section_id } });
  expect(res.ok(), await res.text()).toBeTruthy();
  const { id } = await res.json();
  await ctx.dispose();
  return id as string;
}

test('a section holding only sub-sections does not say it is empty (R1-091)', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const tag = `P${Date.now()}`;
  const post = async (data: object) => (await (await ctx.post(`${base}/api/v1/workspaces/${wsId}/connection-sections`, { data })).json()).id as string;
  const parent = await post({ name: tag });
  const child = await post({ name: 'Child', parent_id: parent });
  await ctx.dispose();
  await seedSsh(`${tag}-row`, 'child.invalid', child);
  await page.goto('/#/connections');
  await expect(page.locator('.conn-row', { hasText: `${tag}-row` })).toBeVisible();
  await expect(page.getByRole('region', { name: tag, exact: true })).toBeVisible();
  await expect(page.getByRole('region', { name: tag, exact: true }).getByText('No connections in this section.')).toHaveCount(0);
});

test('a failed Kafka cluster read shows inline with Retry (R1-070)', async ({ page }) => {
  await seedSsh(`kafka-err-${Date.now()}`);
  await page.route(/\/brokers\/clusters$/, (r) => r.fulfill({ status: 500, contentType: 'application/json', body: '{"error":"brokers down"}' }));
  await page.goto('/#/connections');
  const alert = page.getByRole('alert').filter({ hasText: 'Couldn’t load Kafka clusters' });
  await expect(alert).toBeVisible();
  await page.unroute(/\/brokers\/clusters$/);
  await alert.getByRole('button', { name: 'Retry' }).click();
  await expect(alert).toHaveCount(0);
});

test('the hover ⋯ never sits over line 3’s text (UX-C1)', async ({ page }) => {
  const name = `long-${Date.now()}`;
  await seedSsh(name, `a-very-long-host-name-${'x'.repeat(160)}.internal`);
  await page.goto('/#/connections');
  const row = page.locator('.conn-row', { hasText: name });
  await row.hover();
  const btn = row.getByRole('button', { name: `Actions for ${name}` });
  await expect(btn).toBeVisible();
  const meta = await row.locator('.conn-meta').boundingBox();
  const act = await row.locator('.tr-actions').boundingBox();
  expect(meta!.x + meta!.width).toBeLessThanOrEqual(act!.x + 1);
});

test('a slow deep link that settles last does not pin the URL (R1-048)', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const aName = `deep-a-${Date.now()}`;
  const a = await seedMockDbConnection(ctx, base, wsId, aName);
  const bName = `deep-b-${Date.now()}`;
  const b = await seedMockDbConnection(ctx, base, wsId, bName);
  await ctx.dispose();
  await mockDbRoutes(page, a);
  await mockDbRoutes(page, b);
  await page.route(new RegExp(`/connections/${a}/db/`), async (r) => {
    await new Promise((res) => setTimeout(res, 3000));
    await r.fallback();
  });
  await page.goto(`/#/database/${a}`);
  await expect(page.getByRole('heading', { level: 1, name: aName })).toBeVisible(); // A's open is in flight (delayed 3 s)
  await page.evaluate((id) => (location.hash = `#/database/${id}`), b);
  await expect(page.locator('.conn-tab', { hasText: bName })).toBeVisible();
  await page.waitForTimeout(3500); // ui-guards: allow — A's slow open settles after B's
  await page.getByRole('button', { name: 'Close connection tab ' + bName, exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`#/database/${a}$`));
});

test('a list refresh during initial load keeps the requested connection open', async ({ page }) => {
  test.setTimeout(25_000);
  const { ctx, base } = await apiCtx();
  const name = 'refresh-' + crypto.randomUUID();
  const id = await seedMockDbConnection(ctx, base, wsId, name);
  await ctx.dispose();
  await mockDbRoutes(page, id);
  let changed: (() => void) | undefined;
  await page.routeWebSocket('**/ws/events*', socket => {
    changed = () => socket.send(JSON.stringify({ type: 'connections_changed', workspace_id: wsId }));
  });
  // Playwright matches the last route first. A second read supersedes the
  // first, even when both responses include the requested connection.
  const path = `**/workspaces/${wsId}/connections`;
  const refresh = await holdResponse(page, { path, scope: 'refresh' });
  const initial = await holdResponse(page, { path, scope: 'first read' });
  await page.goto(`/#/database/${id}`);
  await initial.pending;
  await expect.poll(() => !!changed).toBe(true);
  changed!();
  await refresh.pending;
  const read = page.waitForResponse(path);
  await initial.release();
  await (await read).finished();
  await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  await refresh.release();
  await expect(page.getByTestId('db-conn-state')).toContainText('Connected');
  await expect(page).toHaveURL(new RegExp(`#/database/${id}$`));
});

test('saving an edit to a connection that could not connect connects again (R1-034)', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const name = 'fixme-' + crypto.randomUUID();
  const id = await seedMockDbConnection(ctx, base, wsId, name);
  await ctx.dispose();
  await mockDbRoutes(page, id);
  let fail = true;
  await page.route(new RegExp(`/connections/${id}/db/`), (r) =>
    fail ? r.fulfill({ status: 502, contentType: 'application/json', body: '{"error":"Access denied for user"}' }) : r.fallback());
  await page.goto(`/#/database/${id}`);
  const state = page.getByTestId('db-conn-state');
  await expect(state).toContainText(/Can’t connect|Needs sign-in/);
  await page.getByRole('button', { name: 'All connections', exact: true }).click();
  const failed = page.locator(`.conn-row[data-connection-id="${id}"]`);
  await expect(failed.locator('.tr-status')).toContainText('Can’t connect');
  await expect(failed.getByRole('button', { name: 'Test again' })).toBeVisible();
  await failed.locator('.tr-main').click();
  await expect(state).toContainText(/Can’t connect|Needs sign-in/);
  fail = false; // the edit below is the fix
  await state.getByRole('button', { name: 'Details', exact: true }).click();
  await page.getByTestId('db-conn-error-banner').getByRole('button', { name: 'Edit connection', exact: true }).click();
  await page.getByRole('dialog').getByRole('button', { name: /^Save changes\b/ }).click();
  await expect(state).toContainText('Connected');
  await page.getByRole('button', { name: 'All connections', exact: true }).click();
  const row = page.locator(`.conn-row[data-connection-id="${id}"]`);
  await expect(row).toContainText(name);
  await expect(row).not.toContainText(/Can’t connect|Needs sign-in/);
});

test('open connection tabs stay in place from one to two and back', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const names = ['Orders staging', 'Archive replica'];
  await page.emulateMedia({ colorScheme: 'dark' });
  const ids = await Promise.all(names.map((n) => seedMockDbConnection(ctx, base, wsId, n)));
  await ctx.dispose();
  for (const id of ids) await mockDbRoutes(page, id);
  await page.goto(`/#/database/${ids[0]}`);
  const strip = page.getByRole('tablist', { name: 'Open connections' });
  const first = strip.getByRole('tab', { name: names[0] });
  const ready = page.getByTestId('db-conn-state');
  await expect(ready).toContainText('Connected');
  await expect(first).toHaveAttribute('aria-selected', 'true');
  const closeFirst = page.getByRole('button', { name: 'Close connection tab ' + names[0], exact: true });
  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toBeVisible();
  const initial = await closeFirst.boundingBox();
  for (const control of [page.locator('.conn-tab-more'), page.locator('.conn-tab-close')]) {
    const box = await control.boundingBox();
    expect(Math.min(box!.width, box!.height)).toBeGreaterThanOrEqual(24);
  }
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/connections-one.png`, animations: 'disabled' });
  const top = await strip.evaluate((el) => el.getBoundingClientRect().top);
  await page.evaluate((id) => (location.hash = `#/database/${id}`), ids[1]);
  await expect(strip.getByRole('tab', { name: names[1] })).toHaveAttribute('aria-selected', 'true');
  await expect(ready).toContainText('Connected');
  expect(await strip.evaluate((el) => el.getBoundingClientRect().top)).toBe(top);
  expect(await closeFirst.boundingBox()).toEqual(initial);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/connections-two.png`, animations: 'disabled' });
  await page.locator('.conn-tab-actions.active').getByRole('button', { name: 'Close connection tab' }).click();
  await expect(first).toHaveAttribute('aria-selected', 'true');
  await expect(strip.getByRole('tab')).toHaveCount(1);
  await expect(closeFirst).toBeVisible();
  expect(await strip.evaluate((el) => el.getBoundingClientRect().top)).toBe(top);
  expect(await closeFirst.boundingBox()).toEqual(initial);
  await editor.click();
  await page.keyboard.insertText('SELECT 42');
  await page.keyboard.press('ControlOrMeta+A');
  await closeFirst.click();
  await expect(page).toHaveURL(/#\/connections$/);
  await expect(page.getByRole('combobox', { name: 'Search connections' })).toBeVisible();
  await expect(page.getByTestId('conn-open-sessions')).toHaveCount(0);
});
