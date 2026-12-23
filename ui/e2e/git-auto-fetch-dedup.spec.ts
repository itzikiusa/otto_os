import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';

// E2E for the two Git features:
//   1. Auto-fetch — a quiet background `git fetch` when a repo opens, then on
//      the active/background cadence. Verifies the loop fires a fetch, that the visible
//      ahead/behind chip updates when the upstream advances, that the toggle
//      persists, and that pausing it stops the fetches.
//   2. De-dup — registering the same repository path twice returns the SAME repo
//      (no duplicate row) so the Git page never opens a second identical tab.
//
// Opening the repo schedules the initial fetch immediately. The active repo's
// next fetch is due after 60s; intervalSec configures the background cadence.

let workspaceId = '';
// A repo whose origin/<branch> is AHEAD of the local clone, so a `git fetch`
// turns the local repo "behind" — letting us assert the chip updates live.
let upstreamRepoId = '';

const git = (dir: string, ...args: string[]) =>
  execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' });

/** Make a fresh local git repo with one commit. Returns its dir. */
function initRepo(prefix: string): string {
  const dir = tempDir(prefix);
  git(dir, 'init', '-q');
  git(dir, 'config', 'user.email', 'e2e@otto.local');
  git(dir, 'config', 'user.name', 'E2E');
  git(dir, 'config', 'commit.gpgsign', 'false');
  writeFileSync(join(dir, 'README.md'), 'hello\n');
  git(dir, 'add', '-A');
  git(dir, 'commit', '-q', '-m', 'initial');
  return dir;
}

/**
 * Seed a working repo bound to a bare "remote" that is one commit AHEAD of the
 * working clone's remote-tracking ref. Before a fetch the repo reports behind=0;
 * after the auto-fetch runs, origin/<branch> advances and the repo reports
 * behind=1 — exactly the signal we assert in the UI.
 */
async function seedUpstreamAheadRepo(): Promise<string> {
  const { ctx, base } = await apiCtx();
  // 1) A working repo with an initial commit.
  const work = initRepo('otto-e2e-af-work-');
  const branch = execFileSync('git', ['-C', work, 'rev-parse', '--abbrev-ref', 'HEAD'], {
    encoding: 'utf8',
  }).trim();
  // 2) A bare remote; push the working repo to it.
  const bare = tempDir('otto-e2e-af-bare-');
  git(bare, 'init', '--bare', '-q');
  git(work, 'remote', 'add', 'origin', bare);
  git(work, 'push', '-q', '-u', 'origin', branch);
  // 3) Advance the bare via a throwaway second clone so origin/<branch> is now
  //    ahead of the working repo's (still stale) remote-tracking ref.
  const pusher = tempDir('otto-e2e-af-push-');
  execFileSync('git', ['clone', '-q', bare, pusher], { stdio: 'ignore' });
  git(pusher, 'config', 'user.email', 'e2e@otto.local');
  git(pusher, 'config', 'user.name', 'E2E');
  git(pusher, 'config', 'commit.gpgsign', 'false');
  writeFileSync(join(pusher, 'README.md'), 'hello\nupstream advance\n');
  git(pusher, 'add', '-A');
  git(pusher, 'commit', '-q', '-m', 'upstream advance');
  git(pusher, 'push', '-q', 'origin', `HEAD:${branch}`);
  // 4) Register the WORKING repo.
  const r = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/repos`, {
    data: { path: work, name: 'e2e-upstream' },
  });
  if (!r.ok()) throw new Error(`register upstream repo → ${r.status()} ${await r.text()}`);
  const repo = (await r.json()) as { id: string };
  await ctx.dispose();
  return repo.id;
}

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  upstreamRepoId = await seedUpstreamAheadRepo();
});

/** Seed localStorage BEFORE the app boots: workspace + the default auto-fetch
 *  config (enabled unless `paused`). */
async function boot(page: Page, opts: { paused?: boolean } = {}): Promise<void> {
  await page.addInitScript(
    ([wsId, cfg]) => {
      localStorage.setItem('otto_workspace', wsId as string);
      localStorage.setItem('otto_rail_expanded', '0');
      localStorage.setItem('otto_git_auto_fetch', cfg as string);
    },
    [workspaceId, JSON.stringify({ enabled: !opts.paused, intervalSec: 120 })] as const,
  );
}

const isFetch = (url: string) => /\/repos\/[^/]+\/fetch$/.test(new URL(url).pathname);

// ────────────────────────────────────────────────────────────────────────────
// AUTO-FETCH
// ────────────────────────────────────────────────────────────────────────────

test('auto-fetch: fires a background git fetch for the open repo', async ({ page }) => {
  await boot(page);
  // Observe before navigation: the initial fetch can complete before the Git
  // page becomes visible, and the next active-repo fetch is not due for 60s.
  const fetched = page.waitForResponse(
    (r) => r.request().method() === 'POST' && new URL(r.url()).pathname === `/api/v1/repos/${upstreamRepoId}/fetch`,
    { timeout: 20_000 },
  );
  await page.goto(`/#/git/${upstreamRepoId}/graph`);
  await expect(page.locator('.gitpage')).toBeVisible({ timeout: 30_000 });
  const response = await fetched;
  expect(response.ok(), await response.text()).toBe(true);
  expect(await response.json()).toMatchObject({ behind: 1 });
});

test('auto-fetch: updates the behind chip after the upstream advances', async ({ page }) => {
  await boot(page);
  await page.goto(`/#/git/${upstreamRepoId}/graph`);
  await expect(page.locator('.gitpage')).toBeVisible({ timeout: 30_000 });
  // The seeded upstream is 1 commit ahead → once the auto-fetch runs, the
  // header's state words say so ("↓1 to pull") after the initial fetch.
  await expect(page.getByTestId('git-state')).toContainText('↓1 to pull', { timeout: 25_000 });
});

test('auto-fetch: on by default (a checked ⋯ item); pausing it persists and says so', async ({ page }) => {
  await boot(page);
  await page.goto(`/#/git/${upstreamRepoId}/graph`);
  await expect(page.locator('.gitpage')).toBeVisible({ timeout: 30_000 });
  // Fetch is available in the sync button's menu, on a phone in overflow. The automatic toggle is a separate item.
  await expect(page.getByTestId('git-state')).toBeAttached({ timeout: 15_000 });
  await expect(page.getByTestId('git-autofetch-paused')).toHaveCount(0);
  const fetch = page.getByRole('menuitem', { name: 'Fetch', exact: true });
  const options = page.locator('.git-header').getByRole('button', { name: 'Sync options', exact: true });
  const inHeader = await options.count() > 0;
  if (inHeader) {
    await options.click();
    await expect(fetch).toHaveCount(1);
    await page.keyboard.press('Escape');
  }
  await page.locator('.gitpage').getByRole('button', { name: 'More actions', exact: true }).click();
  await expect(fetch).toHaveCount(inHeader ? 0 : 1);
  const item = page.getByRole('menuitemcheckbox', { name: /Auto-fetch/ });
  await expect(item).toHaveAttribute('aria-checked', 'true');

  // Pause it → state flips, says so in the header, and is persisted to localStorage.
  await item.click();
  await expect(page.getByTestId('git-autofetch-paused')).toBeVisible();
  if (await item.isVisible()) await expect(item).toHaveAttribute('aria-checked', 'false');
  await page.keyboard.press('Escape');
  const persisted = await page.evaluate(() =>
    JSON.parse(localStorage.getItem('otto_git_auto_fetch') ?? '{}'),
  );
  expect(persisted.enabled).toBe(false);
  await page.getByTestId('git-autofetch-paused').click();
  await expect(page.getByTestId('git-autofetch-paused')).toHaveCount(0);
});

test('auto-fetch: paused → one fetch on arrival, then no background rounds', async ({ page }) => {
  await boot(page, { paused: true });
  let fetches = 0;
  page.on('request', (r) => {
    if (r.method() === 'POST' && isFetch(r.url())) fetches++;
  });
  await page.goto(`/#/git/${upstreamRepoId}/graph`);
  await expect(page.locator('.gitpage')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('git-autofetch-paused')).toHaveText('Auto-fetch paused');
  // Paused stops the rounds, not the arrival fetch: opening the page fetches
  // the selected repo once, and the five-second loop ticks add nothing.
  await expect.poll(() => fetches, { timeout: 15_000 }).toBe(1);
  await page.waitForTimeout(6_000);
  expect(fetches, 'paused auto-fetch issues only the arrival fetch').toBe(1);
});

// ────────────────────────────────────────────────────────────────────────────
// DE-DUP
// ────────────────────────────────────────────────────────────────────────────

test('dedup: registering the same path twice returns the same repo (no duplicate)', async () => {
  const { ctx, base } = await apiCtx();
  const dir = initRepo('otto-e2e-dedup-');

  const reg = async () => {
    const r = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/repos`, {
      data: { path: dir, name: 'e2e-dedup' },
    });
    expect(r.ok(), `register → ${r.status()}`).toBe(true);
    return (await r.json()) as { id: string };
  };
  const first = await reg();
  const second = await reg();
  // Even a SUBDIRECTORY of the repo must dedup to the same root.
  const subdir = join(dir, 'nested');
  execFileSync('mkdir', ['-p', subdir]);
  const r3 = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/repos`, {
    data: { path: subdir, name: 'e2e-dedup-sub' },
  });
  const third = (await r3.json()) as { id: string };

  expect(second.id).toBe(first.id);
  expect(third.id).toBe(first.id);

  // Count rows for THIS repo's path only: other workers register repos in the
  // same daemon concurrently, so a global before/after count races.
  const after = (await (await ctx.get(`${base}/api/v1/git/repos`)).json()) as { path: string }[];
  const mine = after.filter((r) => r.path.endsWith(basename(dir)) || r.path.includes(`${basename(dir)}/`));
  expect(mine.length, 'exactly one repo row for this path').toBe(1);
  await ctx.dispose();
});

test('dedup: opening an already-open repo keeps a single tab', async ({ page }) => {
  await boot(page);
  await page.goto(`/#/git/${upstreamRepoId}/graph`);
  await expect(page.locator('.gitpage')).toBeVisible({ timeout: 30_000 });
  // A phone shows the repo as the header's title, not a tab strip: count the open tabs the store keeps.
  const openTabs = (): Promise<number> =>
    page.evaluate(() => (JSON.parse(localStorage.getItem('otto_git_open_tabs') ?? '{}').openRepoIds ?? []).length);
  await expect.poll(openTabs, { timeout: 15_000 }).toBe(1);
  // Re-opening the same repo (same hash route) must not mint a second tab.
  await page.goto(`/#/git/${upstreamRepoId}/history`);
  await expect(page.locator('.gitpage')).toBeVisible({ timeout: 30_000 });
  await expect.poll(openTabs).toBe(1);
});
