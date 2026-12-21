import { test, expect, type Page } from '@playwright/test';
import { apiCtx } from './seed';

// "Show what he uses" (lib/sidebarMore.ts): the sidebar lists pinned modules,
// the ones used lately (cached from GET /telemetry/navigation) — or, before any
// usage is known, Agents · Git · Connections · Threads · Home · Usage — and ONE
// "More" row that expands the rest in place, remembered. Customize still lists
// everything. The global storage state marks every module used; these specs
// start from a clean profile instead.

async function boot(page: Page, route: string, used: string[] | null = null): Promise<void> {
  const { ctx, base } = await apiCtx();
  const owner: string = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id;
  await ctx.dispose();
  expect(owner).toBeTruthy();
  await page.route('**/telemetry/navigation?*', r => r.fulfill({ json: [] }));
  await page.addInitScript(({ u, owner }) => {
    if (sessionStorage.getItem('kit-more-seeded')) return; // a reload keeps what the test did
    sessionStorage.setItem('kit-more-seeded', '1');
    for (const k of ['otto_sidebar_used', 'otto_sidebar_more_open', 'otto_sidebar_favorites', 'otto_sidebar_hidden', 'otto_sidebar_order']) localStorage.removeItem(k);
    const key = 'otto_sidebar_used.' + owner;
    localStorage.removeItem(key);
    if (u) {
      localStorage.setItem(key, JSON.stringify(u.map(id => [id, Date.now() - 1000])));
      localStorage.setItem('otto_sidebar_used.other', JSON.stringify([['aws', Date.now() - 1000]]));
    }
    localStorage.setItem('otto_rail_expanded', '1');
  }, { u: used, owner });
  await page.goto(`/#/${route}`);
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
}

const nav = (page: Page) => page.locator('.navigator [data-testid="sidebar-modules"]');
const navRow = (page: Page, id: string) => nav(page).locator(`.nav-item[data-nav-id="${id}"]`);
const more = (page: Page) => page.getByTestId('sidebar-more-toggle').first();

test('no usage yet: the defaults show, the rest folds under one More row that is remembered', async ({ page }) => {
  await boot(page, 'home');
  for (const id of ['agents', 'git', 'connections', 'threads', 'home', 'usage']) await expect(navRow(page, id), id).toHaveCount(1);
  for (const id of ['vault', 'kubernetes', 'workflows', 'aws']) await expect(navRow(page, id), id).toHaveCount(0);
  await expect(more(page)).toHaveAttribute('aria-expanded', 'false');
  await expect(more(page)).toContainText('More');
  const moreName = (await more(page).innerText()).trim().replace(/\s+/g, ' ');
  expect(moreName).toMatch(/^More \(\d+\)$/);
  await expect(more(page)).toHaveAccessibleName(moreName);

  await more(page).click();
  await expect(more(page)).toHaveAttribute('aria-expanded', 'true');
  await expect(more(page)).toHaveAccessibleName(moreName);
  await expect(navRow(page, 'vault')).toBeVisible();
  await page.reload();
  await expect(page.locator('.navigator')).toBeVisible();
  await expect(more(page)).toHaveAttribute('aria-expanded', 'true');

});

// Where every module row sits: its section (or More) and its top edge.
const layout = (page: Page) =>
  nav(page).evaluate((el) =>
    [...el.querySelectorAll<HTMLElement>('.nav-item[data-nav-id]')].map((r) => ({
      id: r.dataset.navId,
      in: r.closest('[data-testid="sidebar-more"]') ? 'more' : (r.closest<HTMLElement>('[data-testid^="sidebar-group-"]')?.dataset.testid ?? '?'),
      top: Math.round(r.getBoundingClientRect().top),
    })),
  );
const inMore = (page: Page, id: string) => page.getByTestId('sidebar-more').first().locator(`.nav-item[data-nav-id="${id}"]`);

test('opening a module from More moves nothing: it stays in More, selected, and More stays open', async ({ page }) => {
  await boot(page, 'home');
  await more(page).click();
  // Measure after the target is fully visible, independent of the scroll
  // needed to reveal the last rows in a short viewport.
  await inMore(page, 'vault').evaluate(el => el.scrollIntoView({ block: 'center' }));
  await expect(inMore(page, 'vault')).toBeInViewport({ ratio: 1 });
  const before = await layout(page);
  const vault = before.find((r) => r.id === 'vault');
  expect(vault?.in).toBe('more');

  await inMore(page, 'vault').click();
  await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/vault');
  await expect(inMore(page, 'vault')).toHaveAttribute('aria-current', 'page');
  await expect(more(page)).toHaveAttribute('aria-expanded', 'true');
  await expect(more(page)).toContainText(String(before.filter((r) => r.in === 'more').length));
  // Every group keeps its rows and every row its place (the clicked one included).
  expect(await layout(page)).toEqual(before);
});

test('a deep link to a module under More opens More and shows it selected there', async ({ page }) => {
  await boot(page, 'vault');
  await expect(more(page)).toHaveAttribute('aria-expanded', 'true');
  await expect(inMore(page, 'vault')).toHaveAttribute('aria-current', 'page');
  expect((await layout(page)).filter((r) => r.in !== 'more').map((r) => r.id)).not.toContain('vault');
});

test('offline history extends the defaults for one account; a favorite from More moves up; Customize lists everything', async ({ page }) => {
  await boot(page, 'agents', ['agents', 'kubernetes']);
  await expect(navRow(page, 'kubernetes')).toBeVisible();
  await expect(navRow(page, 'git')).toBeVisible();
  await expect(navRow(page, 'aws')).toHaveCount(0);

  await more(page).click();
  await navRow(page, 'vault').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Add to Favorites' }).click();
  await more(page).click(); // fold More again: Vault stays, as a favorite
  await expect(page.getByTestId('sidebar-group-favorites').locator('.nav-item[data-nav-id="vault"]')).toBeVisible();

  await page.getByTestId('sidebar-edit-toggle').click();
  await expect(page.getByTestId('sidebar-edit-row-workflows')).toBeVisible();
  // The inactive rail stays mounted in a hidden, inert slot.
  await expect(nav(page).getByTestId('sidebar-more')).toHaveCount(0);
  await expect(page.locator('.rail').getByTestId('sidebar-more')).toBeHidden();
});

test('the collapsed rail follows the same rule', async ({ page }) => {
  await boot(page, 'agents', ['agents', 'git']);
  await page.locator('.navigator').getByRole('button', { name: 'Collapse sidebar' }).click();
  const rail = page.locator('.rail');
  await expect(rail.getByTestId('rail-git')).toBeVisible();
  await expect(rail.getByTestId('rail-vault')).toHaveCount(0);
  await rail.getByTestId('sidebar-more-toggle').click();
  const vault = page.getByRole('menuitemcheckbox', { name: 'Vault', exact: true });
  await expect(vault).toBeVisible();
  await expect(vault).toHaveAttribute('aria-checked', 'false');

  // Opening it from More moves nothing on the rail either.
  const tops = () => rail.locator('.rail-modules').evaluate((el) => [...el.querySelectorAll<HTMLElement>('[data-testid^="rail-"]')].map((b) => [b.dataset.testid, Math.round(b.getBoundingClientRect().top)]));
  const before = await tops();
  await vault.click();
  await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/vault');
  await expect(rail.getByTestId('sidebar-more-toggle')).toHaveClass(/active/);
  await expect(rail.getByTestId('rail-vault')).toHaveCount(0);
  await rail.getByTestId('sidebar-more-toggle').click();
  await expect(vault).toHaveAttribute('aria-checked', 'true');
  expect(await tops()).toEqual(before);
});
