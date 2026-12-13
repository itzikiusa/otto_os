import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { expectFullyInViewport, openPage } from './helpers';

// Git page repo tabs: the branch shows inline only while the strip has room
// (measured, not a repo count); otherwise names only, the active tab keeping
// its branch if that fits. The branch is always in the tab's accessible name
// and tooltip. Tabs that don't fit the header go under a "+N" menu at the
// strip's end — never the whole strip: the active repo is always a tab.
// And Focus is a page-level view, not a repo sub-tab.

let workspaceId = '';
const repos: { id: string; name: string; branch: string }[] = [];

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  for (let i = 0; i < 10; i++) {
    const dir = tempDir('otto-git-tabs-');
    const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
    const branch = `release/5.02.${40 + i}-long-branch-name`;
    git('init', '-q', '-b', branch);
    git('config', 'user.email', 'tabs@otto.local');
    git('config', 'user.name', 'Tabs');
    git('config', 'commit.gpgsign', 'false');
    writeFileSync(join(dir, 'a.txt'), 'a\n');
    git('add', '.');
    git('commit', '-qm', 'init');
    // Real-world lengths (the owner's repos), not "repo-1".
    const name = ['otto', 'platform_docs', 'bo_common_ui', 'go_utilities', 'go_casino_kit', 'koala-groove', 'claude_ade', 'go_tests_utils', 'pr_bo_migrations', 'wallet-gateway'][i];
    const r = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/repos`, { data: { path: dir, name } });
    expect(r.ok()).toBeTruthy();
    repos.push({ id: (await r.json()).id, name, branch });
  }
  await ctx.dispose();
});

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((id) => {
    if (sessionStorage.getItem('tabs-seeded')) return;
    sessionStorage.setItem('tabs-seeded', '1');
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_right_open', '0');
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
  }, workspaceId);
});

async function openTabs(page: Page, count: number): Promise<void> {
  const ids = repos.slice(0, count).map((r) => r.id);
  // Seeded once: a reload must read what the page itself stored.
  await page.addInitScript((state) => {
    if (sessionStorage.getItem('open-tabs-seeded')) return;
    sessionStorage.setItem('open-tabs-seeded', '1');
    localStorage.setItem('otto_git_open_tabs', state);
  }, JSON.stringify({ openRepoIds: ids, activeRepoId: ids[0], sub: {} }));
  await openPage(page, 'git');
}
const tab = (page: Page, i: number) => page.getByRole('tab', { name: `${repos[i].name} — ${repos[i].branch}`, exact: true });

const reEscape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

test('few repos: every tab shows its branch inline', async ({ page }) => {
  // Wide enough for both branches beside the header's always-visible verbs.
  await page.setViewportSize({ width: 2200, height: 800 });
  await openTabs(page, 2);
  for (const i of [0, 1]) {
    await expect(tab(page, i)).toBeVisible();
    await expect(tab(page, i).locator('.git-tab-branch')).toBeVisible();
    await expect(tab(page, i)).toHaveAttribute('title', new RegExp(`^${reEscape(repos[i].name)} — ${reEscape(repos[i].branch)}`));
  }
  await expect(page.locator('.git-tablist')).toHaveAttribute('data-branches', 'all');
});

const shownTabs = (page: Page) => page.locator('.git-tablist .git-tab:visible');
const more = (page: Page) => page.getByTestId('git-tabs-overflow');

test('ten repositories on a 2000 px window are ten tabs: close, +, switch, reload, close one', async ({ page }) => {
  // The owner's window: rc.2 turned the whole strip into one "<repo> ▾" switcher here.
  await page.setViewportSize({ width: 2000, height: 900 });
  await openTabs(page, 10);
  await expect(page.getByTestId('git-repo-switch')).toHaveCount(0);
  await expect(page.locator('.git-tab.active .git-tab-name')).toHaveText(repos[0].name);
  // Most are tabs (each with its close button); any that don't fit are "+N".
  await page.waitForTimeout(300); // ui-guards: allow — the fit runs on the next frame
  const n = await shownTabs(page).count();
  expect(n, 'tabs shown on a 2000 px window').toBeGreaterThanOrEqual(8);
  if (n < 10) await expect(more(page)).toHaveText(`+${10 - n}`);
  else await expect(more(page)).toBeHidden();
  const list = page.locator('.git-tablist');
  for (let i = 0; i < n; i++) await expect(list.getByRole('button', { name: `Close ${repos[i].name}`, exact: true })).toBeVisible();
  await expect(page.locator('.git-tab-new')).toBeVisible();
  await page.screenshot({ path: test.info().outputPath('git-tabs-2000.png') });
  // Switch between them.
  await tab(page, 3).click();
  await expect(page.locator('.git-tab.active .git-tab-name')).toHaveText(repos[3].name);
  await tab(page, 6).click();
  await expect(page.locator('.git-tab.active .git-tab-name')).toHaveText(repos[6].name);
  await page.waitForTimeout(300); // ui-guards: allow — the fit runs on the next frame
  const n6 = await shownTabs(page).count();
  // A reload brings the same tabs back, the active one still active.
  await page.reload();
  await expect(page.locator('.git-tab.active .git-tab-name')).toHaveText(repos[6].name);
  await expect(shownTabs(page)).toHaveCount(n6);
  // Closing one leaves nine open, and that sticks.
  await list.getByRole('button', { name: `Close ${repos[2].name}`, exact: true }).click();
  await expect.poll(async () => (await shownTabs(page).count()) + Number((await more(page).isVisible()) ? (await more(page).textContent())!.slice(1) : 0)).toBe(9);
  await expect(list.getByText(repos[2].name, { exact: true })).toHaveCount(0);
  const stored = await page.evaluate(() => JSON.parse(localStorage.getItem('otto_git_open_tabs') ?? '{}').openRepoIds as string[]);
  expect(stored).toHaveLength(9);
  expect(stored).not.toContain(repos[2].id);
});

test('a narrow header shows the tabs that fit and "+N" with the rest; the active repo is always a tab', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 800 });
  await openTabs(page, 10);
  await expect(page.getByTestId('git-repo-switch')).toHaveCount(0);
  await expect(more(page)).toBeVisible();
  const n = await shownTabs(page).count();
  expect(n).toBeGreaterThanOrEqual(1);
  expect(n).toBeLessThan(10);
  await expect(more(page)).toHaveText(`+${10 - n}`);
  await expect(page.locator('.git-tab.active')).toBeVisible();
  await expect(page.locator('.git-tab.active .git-tab-name')).toHaveText(repos[0].name);
  await page.screenshot({ path: test.info().outputPath('git-tabs-overflow.png') });
  // The menu lists exactly the hidden repos; picking the last makes it the active, visible tab.
  await more(page).click();
  const items = page.locator('.ctx-menu').getByRole('menuitem');
  await expect(items).toHaveCount(10 - n);
  await expect(items.last()).toContainText(repos[9].name);
  await items.last().click();
  await expect(page.locator('.git-tab.active .git-tab-name')).toHaveText(repos[9].name);
  await expect(page.locator('.git-tab.active')).toBeVisible();
  for (const t of [page.locator('.git-tab.active'), more(page), page.locator('.git-tab-new')]) await expectFullyInViewport(page, t, 'repo strip');
  // A wider window brings every tab back; close tabs until the branches fit too.
  await page.setViewportSize({ width: 2200, height: 800 });
  await expect(shownTabs(page)).toHaveCount(10);
  await expect(more(page)).toBeHidden();
  const list = page.locator('.git-tablist');
  for (let i = 8; i >= 2; i--) await list.getByRole('button', { name: `Close ${repos[i].name}`, exact: true }).click();
  await expect(list).toHaveAttribute('data-branches', 'all');
  await expect(tab(page, 1).locator('.git-tab-branch')).toBeVisible();
});

test('"+N" keeps keyboard focus across fit passes (R3-004)', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 800 });
  await openTabs(page, 10);
  await expect(more(page)).toBeVisible();
  await more(page).focus();
  await page.setViewportSize({ width: 1080, height: 800 }); // a resize re-runs the fit, still overflowing
  await page.waitForTimeout(300); // ui-guards: allow — the fit runs on the next frame
  await expect(more(page)).toBeVisible();
  await expect(more(page)).toBeFocused();
});

test('no open repo on a narrow header: no "+N" (R3-005)', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('otto_right_open', '1'));
  await page.setViewportSize({ width: 1100, height: 800 });
  await openTabs(page, 0);
  await expect(page.locator('.git-tab-new')).toBeVisible();
  await page.waitForTimeout(300); // ui-guards: allow — proves an absence after the fit's frame
  await expect(more(page)).toBeHidden();
});

test('Focus is a page-level view, not a repo sub-tab', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 800 });
  await openTabs(page, 2);
  await expect(page.locator('.rv-tabs')).toBeVisible();
  await expect(page.locator('.rv-tabs').getByRole('tab', { name: 'Focus' })).toHaveCount(0);
  const focus = page.getByRole('button', { name: 'Focus', exact: true });
  await focus.click();
  await expect(focus).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.rv-tabs').getByRole('tab')).toHaveCount(0);
  await expect(page.locator('h1.ph-title')).toContainText('Focus');
  // The repo toolbar is gone in Focus, so the freed room brings branches back.
  await expect(page.locator('.git-tablist')).toHaveAttribute('data-branches', 'all');
  await page.screenshot({ path: test.info().outputPath('git-focus.png') });
  await expect(page.locator('.git-tab[aria-selected="true"]')).toHaveCount(0);
  // A repo tab brings its view back.
  await tab(page, 1).click();
  await expect(focus).toHaveAttribute('aria-pressed', 'false');
  await expect(tab(page, 1)).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator('.rv-tabs')).toBeVisible();
  // The Side panel's Git tab has no Focus either.
  await openPage(page, 'home');
  await page.getByTestId('page-header').getByTestId('open-side-panel').click();
  await page.getByRole('button', { name: 'Open another tab' }).click();
  await page.getByRole('menuitemcheckbox', { name: 'Git', exact: true }).click();
  await expect(page.getByTestId('rpanel-tab-git')).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator('.rpanel .rv-tabs').getByRole('tab', { name: 'Focus' })).toHaveCount(0);
});
