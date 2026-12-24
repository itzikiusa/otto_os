import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, selectSessions } from './helpers';

// The Agents page header and panes: One | Tiles, "Next that needs you" with how
// many wait and where the next one is, layouts in the page's ⋯, and in every
// pane the title, its workspace, the status word and End — the one button that
// ends a session. × only closes a view.

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let otherId = '';
const ids: Record<string, string> = {};
const OTHER = 'Harbor redesign';

async function session(ws: string, title: string): Promise<void> {
  const r = await ctx.post(`${base}/api/v1/workspaces/${ws}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title, cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  ids[title] = (await r.json()).id as string;
}

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  ({ ctx, base } = await apiCtx());
  wsId = await seedWorkspace(ctx, base);
  otherId = await seedWorkspace(ctx, base, OTHER);
  await session(wsId, 'Donadoni');
  await session(wsId, 'Evani');
  await session(otherId, 'Massaro');
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '1');
    localStorage.setItem('otto_agents_fold_nav', '1');
    localStorage.removeItem('otto_close_tab_pref');
  }, wsId);
  await page.setViewportSize({ width: 1440, height: 900 });
});

test.afterEach(async () => {
  for (const id of Object.values(ids)) await ctx?.delete(`${base}/api/v1/sessions/${id}`).catch(() => {});
  await ctx?.dispose();
});

const row = (page: Page, title: string) => page.getByTestId(`agents-row-${ids[title]}`);
const pane = (page: Page, title: string) => page.locator(`[data-pane-key][data-session="${ids[title]}"]`).first();

async function raise(page: Page, title: string): Promise<void> {
  await page.evaluate(async (id) => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    ws.markNeedsYou(id);
  }, ids[title]);
}

test('"Next that needs you" says how many wait and where, and opens the next one', async ({ page }) => {
  await page.goto(`/#/agents/${ids.Donadoni}`);
  await expect(pane(page, 'Donadoni')).toBeVisible({ timeout: 20_000 });
  const next = page.getByTestId('agents-next-needs-you');
  await expect(next).toHaveAccessibleName('Next that needs you');
  await expect(page.getByTestId('agents-next-where')).toHaveCount(0);

  await raise(page, 'Massaro');
  await expect(next).toHaveAccessibleName(/^Next that needs you, [1-9]\d* waiting$/);
  await expect(page.getByTestId('agents-next-where')).toHaveText(`in ${OTHER}`);
  await next.click();
  await expect(pane(page, 'Massaro')).toBeVisible({ timeout: 15_000 });
  await expect(pane(page, 'Massaro').getByTestId('pane-workspace')).toHaveText(OTHER);
  await expect(row(page, 'Massaro')).toHaveClass(/selected/);
});

test('the list starts with search and filter; the workspace heads its rows in both scopes', async ({ page }) => {
  await page.goto(`/#/agents/${ids.Donadoni}`);
  await expect(row(page, 'Massaro')).toBeVisible({ timeout: 20_000 });
  const inbox = page.getByTestId('agents-inbox');
  await expect(inbox.locator('.side-pane-head')).toHaveCount(0);
  expect((await inbox.getByTestId('agents-search').boundingBox())!.y - (await inbox.boundingBox())!.y).toBeLessThan(40);
  const list = page.getByTestId('agents-list');
  const mine = list.getByTestId(`agents-workspace-${wsId}`);
  const other = list.getByTestId(`agents-workspace-${otherId}`);
  // Other specs may have sessions here too: only this one's count.
  const titles = async () => (await list.locator(`.ai-row[data-workspace="${wsId}"] .tr-title`).allInnerTexts()).filter((t) => t in ids);
  await expect(other).toContainText(OTHER);
  await expect(mine).toBeVisible();
  expect(await titles()).toEqual(['Evani', 'Donadoni']);

  // Only this workspace: its heading stays, and the rows with it.
  const scope = page.getByTestId('agents-scope').getByRole('button');
  await scope.last().click();
  await expect(scope.last()).toHaveAttribute('aria-pressed', 'true');
  await expect(other).toHaveCount(0);
  await expect(mine).toBeVisible();
  await expect(list.locator('.tr-proj')).toHaveCount(0);
  expect(await titles()).toEqual(['Evani', 'Donadoni']);
  // Another order is the person's choice; the heading stays over it too.
  await page.getByTestId('agents-sort-toggle').click();
  await page.getByRole('menuitemcheckbox', { name: 'Sort: Recent activity' }).click();
  await expect(mine).toBeVisible();

  // Select is in the filter menu, and says how to leave it.
  await selectSessions(page);
  await page.getByTestId('agents-sort-toggle').click();
  await expectFullyInViewport(page, page.locator('.ctx-menu'), 'filter menu');
  await page.getByRole('menuitem', { name: 'Done selecting' }).click();
  await expect(page.getByTestId('agents-select-tools')).toHaveCount(0);
  // The rest of the old header row is in the page's ⋯.
  await page.getByRole('button', { name: 'Agents actions' }).click();
  const menu = page.locator('.ctx-menu');
  await expectFullyInViewport(page, menu, 'page menu');
  for (const name of ['Session overview…', 'Refresh sessions', 'New session (no workspace)…', 'Usage', 'Add workspace…', 'Removed workspaces…', 'Hide Sessions']) {
    await expect(menu.getByRole('menuitem', { name })).toBeAttached();
  }
});

test('One and Tiles, with free layout and the presets in the page ⋯', async ({ page }) => {
  await page.goto(`/#/agents/${ids.Donadoni}`);
  await expect(pane(page, 'Donadoni')).toBeVisible({ timeout: 20_000 });
  const one = page.getByTestId('agents-view-one');
  const tiles = page.getByTestId('agents-view-tiles');
  await expect(one).toHaveText('One');
  await expect(tiles).toHaveText('Tiles');
  await expect(one).toHaveAttribute('aria-pressed', 'true');

  await tiles.click();
  await expect(tiles).toHaveAttribute('aria-pressed', 'true');
  const grid = page.locator('[data-tile-id]');
  await expect.poll(() => grid.count(), { timeout: 20_000 }).toBeGreaterThanOrEqual(2);
  // Every tile says its workspace, its status and how to end it.
  const tile = page.locator(`[data-tile-id="${ids.Donadoni}"]`);
  await expect(tile.getByTestId('pane-workspace')).toBeVisible();
  await expect(tile.getByTestId('pane-status')).toHaveText(/\S/);
  await expect(tile.getByTestId('pane-end')).toHaveText('End');
  await expectNoHorizontalOverflow(page);

  await page.getByRole('button', { name: 'Agents actions' }).click();
  await expect(page.locator('.ctx-menu').getByRole('menuitem', { name: 'Free layout' })).toBeVisible();
  await page.keyboard.press('Escape');
  await one.click();
  await expect(grid).toHaveCount(0);
});

test('End ends the session after one question; closing its view leaves it running', async ({ page }) => {
  await page.goto(`/#/agents/${ids.Evani}`);
  await expect(pane(page, 'Evani')).toBeVisible({ timeout: 20_000 });
  const alive = async (title: string) => {
    const r = await ctx.get(`${base}/api/v1/sessions/${ids[title]}`);
    return r.ok() && ((await r.json()) as { archived?: boolean }).archived !== true;
  };

  // The list's row menu names both: ending is never called closing.
  await row(page, 'Donadoni').locator('.tr-main').click();
  await expect(pane(page, 'Donadoni')).toBeVisible();
  const tab = page.locator(`.tab[data-tab-id="${ids.Donadoni}"]`);
  await tab.locator('.tab-close').click();
  await expect(tab).toHaveCount(0);
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(row(page, 'Donadoni')).toBeVisible();
  expect(await alive('Donadoni')).toBe(true);

  await expect(pane(page, 'Evani')).toBeVisible();
  await pane(page, 'Evani').getByTestId('pane-end').click();
  const dialog = page.getByRole('dialog', { name: 'End session?' });
  await expect(dialog).toBeVisible();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toHaveCount(0);
  expect(await alive('Evani')).toBe(true);
  await pane(page, 'Evani').getByTestId('pane-end').click();
  await dialog.getByRole('button', { name: 'Archive session' }).click();
  await expect.poll(() => alive('Evani'), { timeout: 15_000 }).toBe(false);
  expect(await alive('Donadoni')).toBe(true);
});
