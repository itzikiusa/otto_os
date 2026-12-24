import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

// Tiles hold the current workspace's sessions, whatever the list shows; the
// page's ⋯ can add every workspace's. A tile's header keeps to title, workspace, state, ⋯ and End.
let ctx: APIRequestContext;
let base = '';
let mine = '';
const ids: Record<string, string> = {};

const tile = (page: Page, id: string) => page.locator(`.tile-slot[data-tile-id="${id}"]`);
const row = (page: Page, id: string) => page.getByTestId('agents-row-' + id);

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  ({ ctx, base } = await apiCtx());
  mine = await seedWorkspace(ctx, base, 'Tile harbor');
  const other = await seedWorkspace(ctx, base, 'Tile wallet');
  for (const [title, ws] of [['Donadoni', mine], ['Evani', mine], ['Virdis', other]] as const) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${ws}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title, cwd: '/tmp', meta: { origin: 'e2e' } },
    });
    expect(r.ok(), await r.text()).toBeTruthy();
    ids[title] = (await r.json()).id;
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    if (!localStorage.getItem('otto_nav_all_ws')) localStorage.setItem('otto_nav_all_ws', '1');
  }, mine);
  await page.goto('/#/agents/' + ids.Donadoni);
  await expect(page.locator('[data-pane-key]').first()).toBeVisible({ timeout: 30_000 });
  await page.getByTestId('agents-view-tiles').click();
  await expect(tile(page, ids.Donadoni)).toBeVisible({ timeout: 20_000 });
});

test.afterEach(async () => {
  for (const id of Object.values(ids)) await ctx?.delete(`${base}/api/v1/sessions/${id}`).catch(() => {});
  await ctx?.dispose();
});

/** The page's ⋯ → Tiles from all workspaces. */
async function toggleAllTiles(page: Page, was: boolean): Promise<void> {
  await page.getByRole('button', { name: 'Agents actions', exact: true }).click();
  const item = page.getByRole('menuitemcheckbox', { name: /^Tiles from all workspaces/ });
  await expect(item).toHaveAttribute('aria-checked', String(was));
  await item.click();
  await page.keyboard.press('Escape');
}

test('tiles are the current workspace’s even when the list shows all; ⋯ adds the others, and using one stays in yours', async ({ page }) => {
  const virdis = tile(page, ids.Virdis);
  // The list has every workspace; the grid only this one.
  await expect(row(page, ids.Virdis)).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('.tile-slot')).toHaveCount(2);
  await expect(virdis).toHaveCount(0);

  await toggleAllTiles(page, false);
  await expect(virdis).toHaveCount(1, { timeout: 20_000 });
  await virdis.scrollIntoViewIfNeeded();
  // Over the live budget a tile is a placeholder first: a click attaches it.
  const pane = virdis.locator('.pane');
  await expect(async () => {
    if (!(await pane.isVisible())) await virdis.locator('.tile-placeholder').click({ timeout: 1_000 });
    await expect(pane).toBeVisible({ timeout: 3_000 });
  }).toPass({ timeout: 20_000 });
  await expect(pane.locator('.pane-head')).toContainText('Tile wallet');
  await pane.locator('.pane-body').click();
  await expect(row(page, ids.Virdis)).toHaveClass(/selected/);
  await expect(page.getByTestId('agents-current-ws')).toHaveAttribute('aria-label', /Tile harbor/);
  expect(page.url()).toContain(ids.Donadoni);

  // End asks about this session, not about the one selected in your workspace.
  // It is in ⋯ at every width; a narrow tile has it only there.
  await pane.locator('button[title="More…"]').click();
  await page.getByRole('menuitem', { name: 'End session…' }).click();
  await expect(page.getByRole('dialog')).toContainText('Virdis');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // Your own tile takes the focus back.
  await tile(page, ids.Evani).scrollIntoViewIfNeeded();
  await row(page, ids.Evani).locator('.tr-main').click();
  await expect(row(page, ids.Evani)).toHaveClass(/selected/);
  await expect(row(page, ids.Virdis)).not.toHaveClass(/selected/);

  // The choice is the tiles' own: it outlives a reload and the list's scope.
  await page.getByTestId('agents-scope').getByRole('button', { name: 'Tile harbor' }).click();
  await expect(virdis).toHaveCount(1);
  await page.reload();
  await expect(virdis).toHaveCount(1, { timeout: 30_000 });
  await toggleAllTiles(page, true);
  await expect(virdis).toHaveCount(0);
  await expect(page.locator('.tile-slot')).toHaveCount(2);
});

test('a tile header shows the title, workspace, state, ⋯ and End; zoom comes with the pointer, the keyboard and ⋯', async ({ page }) => {
  await page.getByTestId('agents-scope').getByRole('button', { name: 'Tile harbor' }).click();
  await expect(page.locator('.tile-slot')).toHaveCount(2);
  const head = tile(page, ids.Evani).locator('.pane-head');
  await page.getByTestId('agents-search').hover();
  await expect(head.locator('.pane-title')).toHaveText('Evani');
  await expect(head).toContainText('Tile harbor');
  await expect(head.getByTestId('pane-status')).toBeVisible();
  await expect(head.locator('button[title="More…"]')).toBeVisible();
  await expect(head.getByTestId('pane-end')).toBeVisible();
  const zoom = head.locator('.pane-zoom');
  const width = async () => (await zoom.boundingBox())?.width ?? 0;
  expect(await width()).toBeLessThan(2);
  await head.hover();
  await expect.poll(width).toBeGreaterThan(15);
  await page.getByTestId('agents-search').hover();
  await expect.poll(width).toBeLessThan(2);
  await zoom.focus();
  await expect.poll(width).toBeGreaterThan(15);
  await head.locator('button[title="More…"]').click();
  await page.getByRole('menuitem', { name: 'Zoom in on this session' }).click();
  await expect(page.locator('.tiled.single .pane')).toHaveCount(1);
  await page.locator('button[title="Restore tiled view"]').click();
  await expect(page.locator('.tile-slot')).toHaveCount(2);
});
