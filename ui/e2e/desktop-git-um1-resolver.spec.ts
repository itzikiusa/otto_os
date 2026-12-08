import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { openPage } from './helpers';

// Batch UM1 (desktop-browser only): conflict sides named by what they are
// (G-261), picks kept across leaving the resolver (G-263), Skip in the
// resolver during a rebase (G-264), and reopening a resolved file (G-260).
// Real repositories, left mid-merge / mid-rebase by git itself.

test.describe.configure({ mode: 'serial' });

const MERGE_REPO = 'e2e-um1-merge';
const REBASE_REPO = 'e2e-um1-rebase';

function repo(prefix: string): { dir: string; git: (...a: string[]) => void } {
  const dir = tempDir(prefix);
  const git = (...a: string[]) => execFileSync('git', ['-C', dir, ...a], { stdio: 'ignore' });
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  git('config', 'commit.gpgsign', 'false');
  return { dir, git };
}
/** Three lines far enough apart to conflict as three separate hunks. */
const lines = (a: string, b: string, c: string): string =>
  [a, 'k1', 'k2', 'k3', 'k4', b, 'k5', 'k6', 'k7', 'k8', c, ''].join('\n');

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);

  const m = repo('otto-e2e-um1-merge-');
  writeFileSync(join(m.dir, 'f.txt'), lines('x', 'y', 'z'));
  m.git('add', '.');
  m.git('commit', '-q', '-m', 'base');
  m.git('checkout', '-q', '-b', 'feature');
  writeFileSync(join(m.dir, 'f.txt'), lines('feature-1', 'feature-2', 'feature-3'));
  m.git('commit', '-q', '-am', 'feature');
  m.git('checkout', '-q', 'main');
  writeFileSync(join(m.dir, 'f.txt'), lines('main-1', 'main-2', 'main-3'));
  m.git('commit', '-q', '-am', 'main');
  try { m.git('merge', 'feature'); } catch { /* expected: conflict */ }

  const r = repo('otto-e2e-um1-rebase-');
  writeFileSync(join(r.dir, 'g.txt'), 'base\n');
  r.git('add', '.');
  r.git('commit', '-q', '-m', 'base');
  r.git('checkout', '-q', '-b', 'topic');
  writeFileSync(join(r.dir, 'g.txt'), 'mine one\n');
  r.git('commit', '-q', '-am', 'Mine one');
  writeFileSync(join(r.dir, 'g.txt'), 'mine two\n');
  r.git('commit', '-q', '-am', 'Mine two');
  r.git('checkout', '-q', 'main');
  writeFileSync(join(r.dir, 'g.txt'), 'upstream\n');
  r.git('commit', '-q', '-am', 'Upstream');
  r.git('checkout', '-q', 'topic');
  try { r.git('rebase', 'main'); } catch { /* expected: conflict at commit 1 */ }

  for (const [dir, name] of [[m.dir, MERGE_REPO], [r.dir, REBASE_REPO]]) {
    const res = await ctx.post(`${base}/api/v1/workspaces/${wsId}/repos`, { data: { path: dir, name } });
    if (!res.ok()) throw new Error(`repo seed failed: ${res.status()} ${await res.text()}`);
  }
  await ctx.dispose();
});

async function openRepo(page: Page, name: string): Promise<void> {
  await openPage(page, 'git');
  await page.locator('.git-tab-new').click();
  const menu = page.locator('.ctx-menu');
  await menu.locator('.ctx-search-input').fill(name);
  await menu.getByRole('menuitem', { name }).click();
  await page.getByRole('button', { name: 'Resolve conflicts', exact: true }).click({ timeout: 15_000 });
  await expect(page.locator('.resolver')).toBeVisible();
}

test('merge: sides named, picks survive History, a resolved file reopens', async ({ page }) => {
  await openRepo(page, MERGE_REPO);
  const hunks = page.locator('.hunk');
  await expect(hunks).toHaveCount(3);
  // G-261: the pills name the branches, the headers say which is which.
  await expect(hunks.first().locator('.preset-pill.ours')).toHaveText('main');
  await expect(hunks.first().locator('.preset-pill.theirs')).toHaveText('feature');
  await expect(hunks.first().locator('.side-head.ours .side-name')).toHaveText('main (your branch)');

  // G-263: two of three picked, leave for History, come back.
  await hunks.nth(0).locator('.preset-pill.ours').click();
  await hunks.nth(1).locator('.preset-pill.theirs').click();
  await expect(page.locator('.pane-head .progress')).toHaveText('2/3 resolved');
  await page.getByRole('tab', { name: 'History' }).click();
  await expect(page.locator('.resolver')).toHaveCount(0);
  await page.getByRole('button', { name: 'Resolve conflicts', exact: true }).click();
  await expect(page.locator('.pane-head .progress')).toHaveText('2/3 resolved');

  // G-260: finish, mark resolved, then reopen and see the conflicts again.
  await hunks.nth(2).locator('.preset-pill.both').click();
  await page.locator('.pane-head .btn.primary').click();
  const row = page.getByTestId('conflict-file').filter({ hasText: 'f.txt' });
  await expect(row).toContainText('Resolved');
  await row.click();
  await page.getByRole('button', { name: 'Reopen conflict…' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Reopen', exact: true }).click();
  await expect(row).toContainText('Conflict');
  await expect(hunks).toHaveCount(3);
  await expect(page.locator('.pane-head .progress')).toHaveText('0/3 resolved');
});

test('rebase: sides say "your commit", Skip works from the resolver', async ({ page }) => {
  await openRepo(page, REBASE_REPO);
  const hunk = page.locator('.hunk').first();
  await expect(hunk.locator('.preset-pill.ours')).toHaveText('main');
  await expect(hunk.locator('.preset-pill.theirs')).toContainText('your commit');
  await expect(hunk.locator('.side-head.theirs .side-name')).toContainText('(“Mine one”)');
  await expect(page.getByTestId('conflict-files')).toContainText('commit 1 of 2');
  await page.screenshot({ path: test.info().outputPath('g261-rebase-sides.png') });

  // G-264: skip both commits without opening Recovery tools.
  const skip = page.locator('.resolver-foot').getByRole('button', { name: 'Skip commit…' });
  await skip.click();
  await page.getByRole('dialog').getByRole('button', { name: 'Skip', exact: true }).click();
  await expect(page.getByTestId('conflict-files')).toContainText('commit 2 of 2', { timeout: 15_000 });
  await skip.click();
  await page.getByRole('dialog').getByRole('button', { name: 'Skip', exact: true }).click();
  await expect(page.locator('.resolver')).toHaveCount(0, { timeout: 15_000 });
});
