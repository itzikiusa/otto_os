import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { setDbView } from './helpers';

// Dashboard widgets against mocked dashboard / widget / engine routes (no
// Docker): the Add sheet picks the connection (C-199) and a card opens its
// statement in a query tab (C-200).
test.use({ serviceWorkers: 'block' });

const STMT = 'SELECT status, COUNT(*) FROM shop.orders GROUP BY status';

async function setup(page: Page) {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `widgets-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  let connId: string;
  let otherId: string;
  try {
    connId = await seedMockDbConnection(ctx, base, workspaceId, name);
    otherId = await seedMockDbConnection(ctx, base, workspaceId, `${name}-eu`);
  } finally { await ctx.dispose(); }
  await mockDbRoutes(page, connId);
  const now = new Date().toISOString();
  const dash = { id: 'd1', workspace_id: workspaceId, name: 'Ops', layout: [], created_at: now, updated_at: now };
  const widget = { id: 'w1', workspace_id: workspaceId, dashboard_id: 'd1', connection_id: connId, title: 'Orders by status', statement: STMT, viz: 'table', mapping: {}, options: {}, created_at: now, updated_at: now };
  const posted: Record<string, unknown>[] = [];
  await page.route(/\/db\/dashboards$/, (route) => route.fulfill({ json: [dash] }));
  await page.route(/\/db\/widgets$/, async (route) => {
    if (route.request().method() === 'POST') {
      const body = route.request().postDataJSON();
      posted.push(body);
      return route.fulfill({ json: { ...widget, ...body, id: 'w2' } });
    }
    return route.fulfill({ json: [widget] });
  });
  await page.route(/\/db\/widgets\/[^/]+\/run$/, (route) => route.fulfill({ json: {
    columns: [{ name: 'status' }, { name: 'n' }], rows: [['new', 3]], stats: { row_count: 1, duration_ms: 1 }, truncated: false,
  } }));
  await page.addInitScript((id) => { localStorage.setItem('otto_workspace', id); localStorage.setItem('otto_rail_expanded', '0'); }, workspaceId);
  return { connId, otherId, name, posted };
}

test('the Add widget sheet saves on the connection picked in it', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const { connId, otherId, name, posted } = await setup(page);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).first().dblclick();
  await setDbView(page, 'Dashboards');
  await page.getByRole('button', { name: /Add widget/ }).first().click();
  const sheet = page.getByRole('dialog', { name: 'Add widget' });
  await expect(sheet.getByLabel('Connection')).toHaveValue(connId);
  await sheet.getByLabel('Connection').selectOption(otherId);
  await sheet.getByLabel('Title').fill('Signups');
  await sheet.getByLabel('Statement').fill('SELECT 1');
  await sheet.getByRole('button', { name: 'Add widget' }).click();
  await expect.poll(() => posted.length).toBe(1);
  expect(posted[0].connection_id).toBe(otherId);
});

test('a widget card opens its statement in a query tab on its connection', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const { name } = await setup(page);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).first().dblclick();
  await setDbView(page, 'Dashboards');
  const card = page.getByRole('group', { name: 'Orders by status' });
  await expect(card).toBeVisible();
  await card.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Open in query tab' }).click();
  await expect(page.locator('.qe-edit .cm-content')).toContainText(STMT);
});
