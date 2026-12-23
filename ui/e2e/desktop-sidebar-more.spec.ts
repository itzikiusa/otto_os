import { test, expect, type Page } from '@playwright/test';

// "Show what he uses" (lib/sidebarMore.ts): the sidebar lists pinned modules,
// the ones used lately (cached from GET /telemetry/navigation) — or, before any
// usage is known, Agents · Git · Connections · Threads · Home · Usage. The rest
// folds inside its own section, under a "More" line that expands in place,
// remembered; a section with nothing used is one line itself. The collapsed rail
// keeps ONE "More" menu. Customize still lists everything. What favorites do to
// the sections: desktop-sidebar-folds.spec.ts. The global storage state marks
// every module used; these specs start from a clean profile instead.

async function boot(page: Page, route: string, used: string[] | null = null, seed: Record<string, string> = {}): Promise<void> {
  await page.addInitScript(({ u, extra }) => {
    if (sessionStorage.getItem('kit-more-seeded')) return; // a reload keeps what the test did
    sessionStorage.setItem('kit-more-seeded', '1');
    for (const k of ['otto_sidebar_used', 'otto_sidebar_more_open', 'otto_sidebar_more_groups', 'otto_sidebar_groups_opened', 'otto_sidebar_groups_collapsed', 'otto_sidebar_favorites', 'otto_sidebar_hidden', 'otto_sidebar_order']) localStorage.removeItem(k);
    if (u) localStorage.setItem('otto_sidebar_used', JSON.stringify(u));
    localStorage.setItem('otto_rail_expanded', '1');
    for (const [k, v] of Object.entries(extra)) localStorage.setItem(k, v);
  }, { u: used, extra: seed });
  await page.goto(`/#/${route}`);
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
}

const nav = (page: Page) => page.locator('.navigator [data-testid="sidebar-modules"]');
const navRow = (page: Page, id: string) => nav(page).locator(`.nav-item[data-nav-id="${id}"]`);
/** A section's own "More" line. */
const more = (page: Page, section = 'build') => page.getByTestId(`sidebar-more-toggle-${section}`);

test('no usage yet: the defaults show, the rest folds under a More line in its section that is remembered', async ({ page }) => {
  await boot(page, 'home');
  for (const id of ['agents', 'git', 'connections', 'threads', 'home', 'usage']) await expect(navRow(page, id), id).toHaveCount(1);
  for (const id of ['vault', 'kubernetes', 'workflows', 'aws']) await expect(navRow(page, id), id).toHaveCount(0);
  await expect(more(page)).toHaveAttribute('aria-expanded', 'false');
  // The line says what is under it.
  await expect(more(page)).toContainText('More');
  await expect(more(page)).toContainText('Vault');
  await expect(more(page, 'infra')).toContainText('Kubernetes');

  await more(page).click();
  await expect(more(page)).toHaveAttribute('aria-expanded', 'true');
  await expect(navRow(page, 'vault')).toBeVisible();
  // One section's More opens that section only.
  await expect(more(page, 'infra')).toHaveAttribute('aria-expanded', 'false');
  await page.reload();
  await expect(page.locator('.navigator')).toBeVisible();
  await expect(more(page)).toHaveAttribute('aria-expanded', 'true');
  await expect(more(page, 'infra')).toHaveAttribute('aria-expanded', 'false');
});

test('a More row left open before the sections had their own opens every one of them', async ({ page }) => {
  await boot(page, 'home', null, { otto_sidebar_more_open: '1' });
  for (const section of ['build', 'infra']) await expect(more(page, section)).toHaveAttribute('aria-expanded', 'true');
  await expect(navRow(page, 'vault')).toBeVisible();
  await expect(navRow(page, 'kubernetes')).toHaveCount(1);
});

// Where every module row sits: its section (or More) and its top edge.
const layout = (page: Page) =>
  nav(page).evaluate((el) =>
    [...el.querySelectorAll<HTMLElement>('.nav-item[data-nav-id]')].map((r) => ({
      id: r.dataset.navId,
      in: r.closest('[data-testid^="sidebar-more-"]') ? 'more' : (r.closest<HTMLElement>('[data-testid^="sidebar-group-"]')?.dataset.testid ?? '?'),
      top: Math.round(r.getBoundingClientRect().top),
    })),
  );
const inMore = (page: Page, id: string, section = 'build') => page.getByTestId(`sidebar-more-${section}`).locator(`.nav-item[data-nav-id="${id}"]`);

test('opening a module from More moves nothing: it stays in More, selected, and More stays open', async ({ page }) => {
  await boot(page, 'home');
  const count = Number((await more(page).getAttribute('title'))?.match(/^Show (\d+) more in Build$/)?.[1]);
  await more(page).click();
  const before = await layout(page);
  const vault = before.find((r) => r.id === 'vault');
  expect(vault?.in).toBe('more');
  expect(before.filter((r) => r.in === 'more').length).toBe(count);

  await inMore(page, 'vault').click();
  await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/vault');
  await expect(inMore(page, 'vault')).toHaveAttribute('aria-current', 'page');
  await expect(more(page)).toHaveAttribute('aria-expanded', 'true');
  // Every group keeps its rows and every row its place (the clicked one included).
  expect(await layout(page)).toEqual(before);
});

test('a deep link to a module under More opens More and shows it selected there', async ({ page }) => {
  await boot(page, 'vault');
  await expect(more(page)).toHaveAttribute('aria-expanded', 'true');
  await expect(inMore(page, 'vault')).toHaveAttribute('aria-current', 'page');
  expect((await layout(page)).filter((r) => r.in !== 'more').map((r) => r.id)).not.toContain('vault');
});

test('used lately replaces the defaults; a favorite from a folded section moves up; Customize lists everything', async ({ page }) => {
  await boot(page, 'agents', ['agents', 'kubernetes']);
  await expect(navRow(page, 'kubernetes')).toBeVisible();
  await expect(navRow(page, 'git')).toHaveCount(0);

  // Nothing in Build was used: the whole section is one line, open it.
  const build = page.getByTestId('sidebar-group-build');
  await expect(build).toHaveAttribute('data-open', 'false');
  await expect(more(page)).toHaveCount(0);
  const head = page.getByTestId('sidebar-group-head-build');
  await expect(head).toContainText('Vault');
  await head.click();
  await navRow(page, 'vault').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Add to Favorites' }).click();
  await head.click(); // fold the section again: Vault stays, as a favorite
  await expect(build).toHaveAttribute('data-open', 'false');
  await expect(page.getByTestId('sidebar-group-favorites').locator('.nav-item[data-nav-id="vault"]')).toBeVisible();

  await page.getByTestId('sidebar-edit-toggle').click();
  await expect(page.getByTestId('sidebar-edit-row-workflows')).toBeVisible();
  // The collapsed rail stays mounted behind the Navigator, with its own More.
  await expect(page.locator('.navigator [data-testid^="sidebar-more-"]')).toHaveCount(0);
});

test('the collapsed rail follows the same rule', async ({ page }) => {
  await boot(page, 'agents', ['agents', 'git']);
  await page.locator('.navigator').getByRole('button', { name: 'Collapse sidebar' }).click();
  const rail = page.locator('.rail');
  await expect(rail.getByTestId('rail-git')).toBeVisible();
  await expect(rail.getByTestId('rail-vault')).toHaveCount(0);
  const tops = () => rail.locator('.rail-modules').evaluate((el) => [...el.querySelectorAll<HTMLElement>('[data-testid^="rail-"]')].map((b) => [b.dataset.testid, Math.round(b.getBoundingClientRect().top)]));
  const before = await tops();
  const toggle = rail.getByTestId('sidebar-more-toggle');
  await toggle.click();
  const item = page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: 'Vault' });
  await expect(item).toBeVisible();

  // Opening it from More moves nothing on the rail either: More is selected.
  await item.click();
  await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/vault');
  await expect(toggle).toHaveClass(/active/);
  expect(await tops()).toEqual(before);
  await toggle.click();
  await expect(item).toHaveAttribute('aria-checked', 'true');
});
