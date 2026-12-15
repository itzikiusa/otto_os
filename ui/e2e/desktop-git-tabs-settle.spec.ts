import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { openPage } from './helpers';

// The Git header's repo tab strip SETTLES: after a switch, a close (active or
// not, at the "+N" limit, several in a row) the visible set is computed once and
// stays put — no tab jumps in or out without input — and it is the set a fresh
// load of the same tabs shows.

let workspaceId = '';
const repos: { id: string; name: string; branch: string }[] = [];

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  for (let i = 0; i < 18; i++) {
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
    const name = ['otto', 'platform_docs', 'bo_common_ui', 'go_utilities', 'go_casino_kit', 'koala-groove', 'claude_ade', 'go_tests_utils', 'pr_bo_migrations', 'wallet-gateway'][i] ?? `service-${i}`;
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
const tab = (page: Page, i: number) => page.getByRole('tab', { name: new RegExp(`^${repos[i].name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}( —|,|$)`) });

/** The open tabs' ids, in strip order, and which of them show. */
const strip = (page: Page) =>
  page.evaluate(() => {
    const all = Array.from(document.querySelectorAll<HTMLElement>('.git-tablist .git-tab'));
    const id = (t: HTMLElement) => t.querySelector<HTMLElement>('[data-repo-id]')!.dataset.repoId!;
    return { open: all.map(id), shown: all.filter((t) => getComputedStyle(t).display !== 'none').map(id), active: document.querySelector<HTMLElement>('.git-tab.active [data-repo-id]')?.dataset.repoId ?? null };
  });
/** The shown set on each of the next `n` animation frames. */
const frames = (page: Page, n: number) =>
  page.evaluate(
    (n) =>
      new Promise<string[]>((done) => {
        const out: string[] = [];
        const tick = () => {
          const all = Array.from(document.querySelectorAll<HTMLElement>('.git-tablist .git-tab'));
          out.push(all.filter((t) => getComputedStyle(t).display !== 'none').map((t) => t.querySelector<HTMLElement>('[data-repo-id]')!.dataset.repoId).join(','));
          if (out.length < n) requestAnimationFrame(tick);
          else done(out);
        };
        requestAnimationFrame(tick);
      }),
    n,
  );
const changes = (rec: string[]) => rec.filter((s, i) => i > 0 && s !== rec[i - 1]).length;

/** After an action: the strip holds still for 60 frames in a row, the active tab
 *  shows, and the shown tabs keep the strip's order. Returns the settled set. */
async function settles(page: Page, what: string): Promise<string> {
  const rec = await frames(page, 120); // two seconds from the action on
  console.log(`RECORD ${what}: ${changes(rec)} change(s) in 120 frames`);
  const still = await frames(page, 60);
  expect(new Set(still).size, `${what}: the shown tabs change without input: ${[...new Set(still)].join(' | ')}`).toBe(1);
  expect(changes(rec.slice(-60)), `${what}: still moving 1 s after the action`).toBe(0);
  const s = await strip(page);
  expect(s.active, `${what}: an active tab`).not.toBeNull();
  expect(s.shown, `${what}: the active tab shows`).toContain(s.active);
  expect(s.shown, `${what}: shown tabs keep the strip order`).toEqual(s.open.filter((id) => s.shown.includes(id)));
  return still[0];
}
/** The settled set is the one a fresh load of the same tabs computes. */
async function sameAfterReload(page: Page, set: string, what: string): Promise<void> {
  await page.reload();
  await expect(page.locator('.git-tab.active')).toBeVisible();
  const again = await settles(page, what + ' (reloaded)');
  expect(again, what + ': a fresh load shows the same tabs').toBe(set);
}
const closeBtn = (page: Page, i: number) => page.locator('.git-tablist').getByRole('button', { name: `Close ${repos[i].name}`, exact: true });

test('at the "+N" limit: switch, close the active, close another, pick from "+N", rapid closes — the strip settles', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 800 });
  await openTabs(page, 18);
  await expect(page.getByTestId('git-tabs-overflow')).toBeVisible();
  let set = await settles(page, 'load');
  // Switch to the second tab.
  await tab(page, 1).click();
  await expect(page.locator('.git-tab.active [data-repo-id]')).toHaveAttribute('data-repo-id', repos[1].id);
  set = await settles(page, 'switch');
  // Close the active one: the tab after it becomes active (closeRepoTab).
  await closeBtn(page, 1).click();
  await expect(page.locator('.git-tab.active [data-repo-id]')).toHaveAttribute('data-repo-id', repos[2].id);
  set = await settles(page, 'close active');
  // Close a visible inactive tab. Which one fits depends on the header width.
  const { shown, active } = await strip(page);
  const inactive = shown.find((id) => id !== active);
  expect(inactive, 'there is an inactive tab in the strip').toBeDefined();
  await closeBtn(page, repos.findIndex(({ id }) => id === inactive)).click();
  expect((await strip(page)).open).not.toContain(inactive);
  set = await settles(page, 'close another');
  // Pick a hidden one from "+N": it becomes the active, shown tab.
  await page.getByTestId('git-tabs-overflow').click();
  await page.locator('.ctx-menu').getByRole('menuitem').last().click();
  set = await settles(page, 'pick from +N');
  // Close the active one at the limit, three times quickly.
  for (let k = 0; k < 3; k++) await page.locator('.git-tab.active .git-tab-close').click();
  set = await settles(page, 'rapid closes');
  await sameAfterReload(page, set, 'rapid closes');
});

test('every tab fits: switch and close keep the strip still', async ({ page }) => {
  await page.setViewportSize({ width: 2000, height: 800 });
  await openTabs(page, 4);
  await expect(page.getByTestId('git-tabs-overflow')).toBeHidden();
  await settles(page, 'load (fits)');
  await tab(page, 2).click();
  await settles(page, 'switch (fits)');
  await closeBtn(page, 2).click();
  await expect(closeBtn(page, 2)).toHaveCount(0);
  await settles(page, 'close active (fits)');
  await closeBtn(page, 0).click();
  await expect(closeBtn(page, 0)).toHaveCount(0);
  const set = await settles(page, 'close another (fits)');
  expect(set.split(',')).toHaveLength(2);
  await sameAfterReload(page, set, 'fits');
});

test('closing down to the limit: the tab that just fits never flickers in and out of "+N"', async ({ page }) => {
  test.setTimeout(120_000);
  await page.setViewportSize({ width: 1700, height: 800 });
  await openTabs(page, 11);
  // Close the active one: ten tabs left, the next one active.
  await page.locator('.git-tab.active .git-tab-close').click();
  await expect(page.locator('.git-tab.active [data-repo-id]')).toHaveAttribute('data-repo-id', repos[1].id);
  const more = page.getByTestId('git-tabs-overflow');
  // Find where the last tab starts to fit (coarse), then walk that edge a pixel at a time.
  let edge = 0;
  for (let w = 1100; w <= 1700; w += 16) {
    await page.setViewportSize({ width: w, height: 800 });
    await frames(page, 3);
    const rec = await frames(page, 6);
    if (rec.every((s) => s.split(',').length === 10) && !(await more.isVisible())) {
      edge = w;
      break;
    }
  }
  expect(edge, 'ten tabs fit somewhere between 1100 and 1700 px').toBeGreaterThan(1100);
  const moving: string[] = [];
  for (let w = edge - 16; w <= edge; w++) {
    await page.setViewportSize({ width: w, height: 800 });
    await frames(page, 3);
    const rec = await frames(page, 60);
    if (changes(rec) > 0) moving.push(`${w}px: ${changes(rec)} changes (${[...new Set(rec)].map((s) => s.split(',').length).join(' ↔ ')} tabs)`);
  }
  console.log(`RECORD edge ${edge - 16}–${edge} px: ${moving.length ? moving.join('; ') : 'still at every width'}`);
  expect(moving, 'the strip moves on its own at the limit').toEqual([]);
});
