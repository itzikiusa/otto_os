import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { existsSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { expectFullyInViewport, openPage } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Git "+" repo picker with MANY registered repos (desktop-browser only).
//
// Regression 1: the picker is a context menu listing every not-yet-open repo.
// With enough registered repos the menu grew taller than the window; the
// clamp logic "flipped" it above the cursor (top = y - height → negative), so
// the whole menu rendered above the viewport — only its last item peeked out
// at the very top and nothing was clickable. The menu must instead be clamped
// INSIDE the viewport and scroll internally.
//
// The picker is now also FILTERABLE: it shows at most 12 repo rows (a "+N
// more" hint collapses the rest) with a pinned search input that narrows the
// list — so every repo stays reachable by typing, not by scrolling a
// window-height menu.
// ─────────────────────────────────────────────────────────────────────────────

const REPO_COUNT = 30; // enough rows to exceed the 800px viewport height
// One worker for the file: the repos are seeded in beforeAll, and a second
// worker would re-run it and register every repo twice.
test.describe.configure({ mode: 'serial' });
/** Each seeded repo's id and folder, by its number. */
const seeded: { id: string; dir: string }[] = [];

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  seeded.length = 0;
  for (let i = 0; i < REPO_COUNT; i++) {
    const dir = tempDir('otto-e2e-menu-');
    const git = (...a: string[]) => execFileSync('git', ['-C', dir, ...a], { stdio: 'ignore' });
    git('init', '-q');
    git('config', 'user.email', 'e2e@otto.local');
    git('config', 'user.name', 'E2E');
    git('config', 'commit.gpgsign', 'false');
    git('commit', '-q', '--allow-empty', '-m', 'init');
    const name = `e2e-menu-${String(i).padStart(2, '0')}`;
    const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/repos`, {
      data: { path: dir, name },
    });
    if (!r.ok()) throw new Error(`repo seed failed: ${r.status()} ${await r.text()}`);
    seeded.push({ id: ((await r.json()) as { id: string }).id, dir });
  }
  await ctx.dispose();
});

test('add-repo picker stays inside the viewport and every entry is reachable', async ({ page }) => {
  await openPage(page, 'git');

  await page.locator('.git-tab-new').click();
  const menu = page.locator('.ctx-menu');
  await expect(menu).toBeVisible();
  // Give the post-render clamp (rAF) a beat to land before measuring.
  await page.waitForTimeout(100);

  await expectFullyInViewport(page, menu, 'add-repo picker menu');

  // The pinned "add" actions at the top must be visible…
  await expect(menu.getByRole('menuitem', { name: 'Clone a repository…' })).toBeVisible();

  // …the repo list is capped (12 rows + a "Show all N" row + the 3 pinned
  // actions) instead of a window-height scroll…
  const rows = menu.getByRole('menuitem');
  await expect(rows).toHaveCount(12 + 1 + 3);
  await expect(menu.locator('.ctx-more')).toContainText('Show all');

  // …and the LAST repo (hidden by the cap) is reachable via the search input
  // and actually works: narrowing to it and clicking opens that repo as a tab.
  const lastName = `e2e-menu-${REPO_COUNT - 1}`;
  await menu.locator('.ctx-search-input').fill(lastName);
  const last = menu.getByRole('menuitem', { name: lastName });
  await expect(last).toBeVisible();
  await last.click();
  await expect(page.locator('.git-tab-name', { hasText: lastName })).toBeVisible();
});

// Regression 2: with several repos open, the tab strip overflowed the header's
// inline-tabs slot and the trailing + (the last child of the SAME scroller) was
// clipped at its edge. Only the tab row scrolls now; + and auto-fetch are
// pinned after it and must be fully inside the slot, however many tabs.
test('+ stays fully visible when many repo tabs are open', async ({ page }) => {
  await openPage(page, 'git');
  for (let i = 0; i < 8; i++) {
    await page.locator('.git-tab-new').click();
    const menu = page.locator('.ctx-menu');
    await menu.locator('.ctx-search-input').fill(`e2e-menu-${String(i).padStart(2, '0')}`);
    await menu.getByRole('menuitem').filter({ hasText: 'e2e-menu-' }).first().click();
    await expect(menu).toBeHidden();
  }
  // ≥ 8: the previous test's opened tab may persist.
  await expect.poll(() => page.locator('.git-tab').count(), { timeout: 10_000 }).toBeGreaterThanOrEqual(8);
  // The tab row really is crowded — it scrolls, or its tabs have shrunk to
  // ellipsized names (otherwise this proves nothing)…
  // (or the tabs that don't fit went under "+N")…
  const overflows = await page
    .locator('.git-tablist')
    .evaluate((el) => !!el.querySelector('.git-tab.off') || el.scrollWidth > el.clientWidth + 1 || Array.from(el.querySelectorAll('.git-tab-name')).some((n) => n.scrollWidth > n.clientWidth + 1));
  expect(overflows).toBe(true);
  // …yet + sits wholly inside the header's inline-tabs slot.
  const within = await page.locator('.git-tab-new').evaluate((btn) => {
    const slot = btn.closest('.ph-tabs-inline') ?? btn.parentElement!;
    const b = btn.getBoundingClientRect();
    const s = slot.getBoundingClientRect();
    return b.left >= s.left - 0.5 && b.right <= s.right + 0.5 && b.width >= 20;
  });
  expect(within).toBe(true);
  await expectFullyInViewport(page, page.locator('.git-tab-new'), 'open-repo + button');
  // …and the strip USES the header's free width: it used to stop at 50% of
  // the row, ellipsizing repo names beside an empty half-row. Its trailing
  // edge must reach close to where the header's own actions begin (the sync
  // button and what it says beside it), or the row's end without any.
  // (polled: the strip settles a frame after the last tab's branch loads)
  await expect.poll(() => page.locator('.git-tab-new').evaluate((btn) => {
    const row = btn.closest('.ph-row') as HTMLElement;
    const actions = Array.from(row.querySelectorAll<HTMLElement>('.ph-actions > *, .ph-more'))
      .map((el) => el.getBoundingClientRect())
      .filter((r) => r.width > 0 && r.height > 0);
    const end = actions.length
      ? Math.min(...actions.map((r) => r.left))
      : row.getBoundingClientRect().right;
    return end - btn.getBoundingClientRect().right;
  })).toBeLessThan(80);

  // Check the actual clipping ancestors. An active tab can have a nonzero
  // bounding box even when the list around it shrinks to zero pixels.
  for (const dir of ['ltr', 'rtl']) {
    await page.evaluate((direction) => { document.documentElement.dir = direction; }, dir);
    for (const width of [1025, 1100, 1280, 1440]) {
      await page.setViewportSize({ width, height: 800 });
      await expect.poll(() => page.locator('.git-tabs').evaluate((strip) => {
        const slot = strip.closest('.ph-tabs-inline')!.getBoundingClientRect();
        const list = strip.querySelector('.git-tablist')!.getBoundingClientRect();
        const active = strip.querySelector('.git-tab.active')!.getBoundingClientRect();
        const add = strip.querySelector('.git-tab-new')!.getBoundingClientRect();
        return active.width >= 20 && active.left >= Math.max(slot.left, list.left) - 0.5
          && active.right <= Math.min(slot.right, list.right) + 0.5
          && add.width >= 20 && add.left >= slot.left - 0.5 && add.right <= slot.right + 0.5;
      }), { message: `active repository and add button at ${width}px (${dir})` }).toBe(true);
    }
  }
});

async function registeredIds(): Promise<string[]> {
  const { ctx, base } = await apiCtx();
  const list = (await (await ctx.get(`${base}/api/v1/git/repos`)).json()) as { id: string }[];
  await ctx.dispose();
  return list.map((r) => r.id);
}

test('a repository is removed from its tab; its folder stays on disk', async ({ page }) => {
  const { id, dir } = seeded[20];
  await openPage(page, `git/${id}`);
  const tab = page.locator(`.git-tab-main[data-repo-id="${id}"]`);
  await expect(tab).toBeVisible({ timeout: 15_000 });
  await tab.click({ button: 'right' });
  const menu = page.locator('.ctx-menu');
  await expect(menu.getByRole('menuitem', { name: 'Close tab' })).toBeVisible();
  await expectFullyInViewport(page, menu, 'repository tab menu');
  await menu.getByRole('menuitem', { name: 'Remove from Otto…' }).click();
  const dialog = page.getByRole('dialog').filter({ hasText: 'Remove “e2e-menu-20” from Otto?' });
  await dialog.getByRole('button', { name: 'Remove', exact: true }).click();
  await expect(tab).toHaveCount(0);
  await expect(page.getByText('Repository not found')).toHaveCount(0);
  expect(await registeredIds()).not.toContain(id);
  expect(existsSync(join(dir, '.git'))).toBe(true);
});

test('a repository whose folder is gone is removed beside Retry', async ({ page }) => {
  const { id, dir } = seeded[21];
  // The daemon lists a repository for a few seconds after its folder is gone.
  // Hold it in that window until it is removed, however slow the machine is.
  const { ctx, base } = await apiCtx();
  const row = ((await (await ctx.get(`${base}/api/v1/git/repos`)).json()) as { id: string }[]).find((r) => r.id === id);
  await ctx.dispose();
  expect(row).toBeTruthy();
  let removed = false;
  page.on('response', (r) => { if (r.request().method() === 'DELETE' && r.url().endsWith('/repos/' + id) && r.ok()) removed = true; });
  await page.route('**/api/v1/git/repos', async (route) => {
    const response = await route.fetch();
    const rows = (await response.json()) as { id: string }[];
    await route.fulfill({ response, json: removed || rows.some((r) => r.id === id) ? rows : [...rows, row] });
  });
  rmSync(dir, { recursive: true, force: true });
  await openPage(page, `git/${id}`);
  const failed = page.getByTestId('load-error');
  await expect(failed).toContainText('remove the repository and add it again.', { timeout: 15_000 });
  await expect(failed.getByRole('button', { name: 'Retry' })).toBeVisible();
  await failed.getByRole('button', { name: 'Remove from Otto…' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Remove', exact: true }).click();
  await expect.poll(() => removed).toBe(true);
  await expect(page.locator(`.git-tab-main[data-repo-id="${id}"]`)).toHaveCount(0);
  await expect(page.getByText('Repository not found')).toHaveCount(0);
  expect(await registeredIds()).not.toContain(id);
});
