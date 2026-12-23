import { test, expect, type Locator, type Page, type Route } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

// The sidebar with favorites (desktop-browser only): favorites stay open on
// top, every other section is one line under "Everything else" that names what
// is inside and opens in place; a row says one live fact; a page is dragged in
// and out of Favorites at any time, from the collapsed rail too. Ordering,
// starring and reset: desktop-sidebar-favorites.spec.ts.

test.use({ serviceWorkers: 'block' });

let workspace = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspace = await seedWorkspace(ctx, base, 'Sidebar folds');
  await ctx.dispose();
});
test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop Navigator/Rail surface');
});

async function boot(page: Page, favorites: string[]): Promise<void> {
  await taskTheme(page);
  await page.context().route(/\/api\/v1\/plugins(\?|$)/, (r) => (r.request().method() === 'GET' ? r.fulfill({ json: [] }) : r.fallback()));
  await page.addInitScript(({ id, favs }) => {
    if (sessionStorage.getItem('folds-reset')) return; // a reload keeps what the test did
    sessionStorage.setItem('folds-reset', '1');
    for (const k of ['otto_sidebar_order', 'otto_sidebar_hidden', 'otto_sidebar_group_order', 'otto_sidebar_groups_collapsed', 'otto_sidebar_groups_opened', 'otto_sidebar_more_groups', 'otto_sidebar_more_open']) localStorage.removeItem(k);
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_sidebar_favorites', JSON.stringify(favs));
    localStorage.setItem('otto_rail_expanded', '1');
  }, { id: workspace, favs: favorites });
  await page.goto('/#/home');
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
}

const group = (page: Page, id: string) => page.getByTestId(`sidebar-group-${id}`);
const head = (page: Page, id: string) => page.getByTestId(`sidebar-group-head-${id}`);
const row = (page: Page, id: string) => page.locator(`.navigator .nav-item[data-nav-id="${id}"]`);
const favorites = (page: Page) => page.evaluate(() => JSON.parse(localStorage.getItem('otto_sidebar_favorites') || '[]') as string[]);

test('favorites stay open; every other section is one line that names what is inside and opens in place', async ({ page }) => {
  await boot(page, ['agents', 'git']);
  await expect(group(page, 'favorites')).toHaveAttribute('data-open', 'true');
  await expect(row(page, 'git')).toBeVisible();
  await expect(page.getByTestId('sidebar-everything-else')).toHaveText('Everything else');
  // Work holds the page on screen, so it is open; the others are one line each.
  await expect(group(page, 'work')).toHaveAttribute('data-open', 'true');
  for (const id of ['automate', 'build', 'infra', 'insight']) await expect(group(page, id), id).toHaveAttribute('data-open', 'false');
  await expect(head(page, 'build')).toContainText('Vault');
  await expect(head(page, 'build')).not.toContainText('Git');
  await expect(row(page, 'vault')).toHaveCount(0);
  await taskEvidence(page, 'sidebar-folds');
  // Forced colours drop the fill and the shadow: the page on screen keeps an outline.
  await page.emulateMedia({ forcedColors: 'active' });
  await expect(row(page, 'home')).toHaveCSS('outline-style', 'solid');
  await expect(row(page, 'git')).toHaveCSS('outline-style', 'none');
  await page.emulateMedia({ forcedColors: 'none' });

  // In place: nothing above the line moves.
  const top = async (el: Locator) => Math.round((await el.boundingBox())!.y);
  const before = [await top(row(page, 'git')), await top(head(page, 'build'))];
  await head(page, 'build').click();
  await expect(row(page, 'vault')).toBeVisible();
  await expect(head(page, 'build')).toHaveAttribute('aria-expanded', 'true');
  expect([await top(row(page, 'git')), await top(head(page, 'build'))]).toEqual(before);
  await taskEvidence(page, 'sidebar-folds-open');

  // Remembered on this device, and folded again by hand.
  await page.reload();
  await expect(group(page, 'build')).toHaveAttribute('data-open', 'true', { timeout: 30_000 });
  await expect(group(page, 'infra')).toHaveAttribute('data-open', 'false');
  await head(page, 'build').click();
  await expect(group(page, 'build')).toHaveAttribute('data-open', 'false');

  // A page inside a folded section opens it.
  await page.evaluate(() => (location.hash = '#/vault'));
  await expect(group(page, 'build')).toHaveAttribute('data-open', 'true');
  await expect(row(page, 'vault')).toHaveAttribute('aria-current', 'page');
});

test('a row says one live fact, and a folded section carries it', async ({ page }) => {
  const now = new Date().toISOString();
  const request = (id: string) => ({ id, title: 'Review export ' + id, workspace_id: workspace, requested_by: 'someone', status: 'pending',
    server_name: 'Accounting', kind: 'human_ask', created_at: now, args_redacted_json: '{}' });
  await page.route('**/mcp/approvals?status=pending', (r) => r.fulfill({ json: [request('one'), request('two')] }));
  await page.route(`**/api/v1/workspaces/${workspace}/workflow-runs/active`, (r) => r.fulfill({
    json: [{ run_id: 'gate', workflow_id: 'nightly', workspace_id: workspace, workflow_name: 'Nightly check', status: 'running', started_at: now, nodes_total: 4, nodes_done: 2, waiting_approval: true }],
  }));
  await page.route('**/api/v1/usage/limits', (r) => r.fulfill({
    json: { generated_at: now, stale_after_secs: 3600, accounts: [{
      key: 'claude:default', provider: 'claude', account_id: null, label: 'default', source: 'default', status: 'ok', reason: null, plan: 'Pro', taken_at: now,
      windows: [{ id: 'secondary', name: 'Weekly', window_minutes: 10080, used_percent: 92, left_percent: 8, resets_at: null, reset_since_snapshot: false }],
      credits: null, limit_reached: null,
    }] },
  }));
  await boot(page, ['workflows', 'usage']);
  await expect(row(page, 'workflows')).toHaveAccessibleName(/Workflows ?, 1 to approve/, { timeout: 20_000 });
  // MCP is in Infrastructure, folded: its line carries the count.
  await expect(head(page, 'infra')).toHaveAccessibleName(/, 2 waiting on you/);
  // The plan limits are read a few seconds after the first paint.
  await expect(row(page, 'usage')).toHaveAccessibleName(/8% left of a plan limit \(Weekly\)/, { timeout: 30_000 });
  await expect(row(page, 'usage')).toContainText('8%');

  await head(page, 'infra').click();
  await expect(head(page, 'infra')).not.toHaveAccessibleName(/waiting on you/);
  await expect(row(page, 'mcp')).toHaveAccessibleName(/^MCP ?, 2 approvals waiting on you/);
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'sidebar-facts');
});

test('Git and Connections say their fact on a fresh start, without opening either page', async ({ page }) => {
  const get = (json: unknown) => (r: Route) => (r.request().method() === 'GET' ? r.fulfill({ json }) : r.fallback());
  let fetched = 0;
  await page.route(`**/api/v1/workspaces/${workspace}/repos*`, get([{ id: 'facts-repo', workspace_id: workspace, name: 'app', path: '/work/app' }]));
  await page.route('**/api/v1/repos/facts-repo/**', (r) => {
    const path = new URL(r.request().url()).pathname;
    if (path.endsWith('/fetch')) fetched++;
    return path.endsWith('/status')
      ? r.fulfill({ json: { branch: 'main', upstream: 'origin/main', ahead: 0, behind: 3, changes: [] } })
      : r.fulfill({ status: 404, json: { message: 'not in this fixture' } });
  });
  const conn = (id: string) => ({ id, name: id, kind: 'mysql', environment: 'dev', workspace_id: workspace, section_id: null, read_only: false, pinned: false, params: { host: 'db.invalid' }, last_opened_at: null });
  await page.route(`**/api/v1/workspaces/${workspace}/connections`, get([conn('orders'), conn('events')]));
  // One of the tabs left open belongs to a connection that is gone.
  await page.addInitScript(() => localStorage.setItem('otto_db_open', JSON.stringify({ open: ['orders', 'events', 'gone'], selected: 'orders' })));
  await boot(page, ['git', 'connections']);
  await expect(row(page, 'git')).toContainText('3 to pull', { timeout: 30_000 });
  await expect(row(page, 'connections')).toContainText('2 open', { timeout: 30_000 });
  await expect(page).toHaveURL(/#\/home/);
  expect(fetched, 'nothing is fetched from the remote for it').toBe(0);
});

test('a page is dragged into Favorites and out again, from the collapsed rail too', async ({ page }) => {
  await boot(page, []);
  /** HTML5 drag through explicit events sharing one DataTransfer. The target
   *  may exist only while something is dragged. */
  async function drag(from: Locator, to: Locator): Promise<void> {
    const dataTransfer = await page.evaluateHandle(() => new DataTransfer());
    await from.dispatchEvent('dragstart', { dataTransfer });
    await expect(to).toBeVisible();
    await to.dispatchEvent('dragover', { dataTransfer });
    await to.dispatchEvent('drop', { dataTransfer });
    await from.dispatchEvent('dragend', { dataTransfer });
    await dataTransfer.dispose();
  }
  // No favorites: no drop area until a page is dragged.
  await expect(page.getByTestId('sidebar-fav-drop')).toHaveCount(0);
  await drag(row(page, 'vault'), page.getByTestId('sidebar-fav-drop'));
  await expect(group(page, 'favorites').locator('[data-nav-id="vault"]')).toBeVisible();
  await expect(page.getByTestId('sidebar-fav-drop')).toHaveCount(0);
  // The first one folds nothing under the pointer: what was open stays open.
  await expect(group(page, 'build')).toHaveAttribute('data-open', 'true');
  // Onto a favorite: it lands there.
  await drag(row(page, 'git'), row(page, 'vault'));
  expect(await favorites(page)).toEqual(['git', 'vault']);
  // Out: dropped among the other pages, it is back in its own section.
  await drag(row(page, 'git'), page.getByTestId('sidebar-everything-else'));
  expect(await favorites(page)).toEqual(['vault']);
  await expect(group(page, 'build').locator('[data-nav-id="git"]')).toHaveCount(1);
  // Onto a page of another section does nothing.
  await drag(row(page, 'git'), row(page, 'home'));
  expect(await favorites(page)).toEqual(['vault']);

  await page.locator('.navigator').getByRole('button', { name: 'Collapse sidebar' }).click();
  const icon = (id: string) => page.locator('.rail').getByTestId(`rail-${id}`);
  await drag(icon('git'), icon('vault'));
  expect(await favorites(page)).toEqual(['git', 'vault']);
  await drag(icon('vault'), icon('home'));
  expect(await favorites(page)).toEqual(['git']);
  await drag(icon('git'), icon('home'));
  expect(await favorites(page)).toEqual([]);
  await drag(icon('agents'), page.getByTestId('rail-fav-drop'));
  expect(await favorites(page)).toEqual(['agents']);
});
