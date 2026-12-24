import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { openPage } from './helpers';
import { openView, pickDiffOption } from './git-commit-card-fixture';

// ─────────────────────────────────────────────────────────────────────────────
// Hunk / line staging on the WIP panel (R3, desktop-browser only).
//
// The patch is rebuilt server-side from the daemon's own `git diff`, so these
// assertions are about BYTES on disk and in the index, not about what the UI
// drew: stage one of two hunks and the other must survive the commit; discard
// one hunk and only that hunk's lines come back (with a backup in Recovery); a CRLF
// file staged by hunk must leave NO follow-up worktree diff — the classic
// symptom of a patch rebuilt from a `\r`-stripping parser.
//
// Each test seeds its OWN uniquely-named repo: fullyParallel runs them in
// separate workers, so a shared fixture would race.
// ─────────────────────────────────────────────────────────────────────────────

/** 20 numbered lines; `dirty` retouches lines 2 and 15 → two `-U3` hunks. */
function lines(dirty: boolean): string {
  return Array.from({ length: 20 }, (_, i) => {
    const n = i + 1;
    if (dirty && n === 2) return 'LINE TWO\n';
    if (dirty && n === 15) return 'LINE FIFTEEN\n';
    return `line ${n}\n`;
  }).join('');
}

/** Seed a git repo on disk and register it; returns the dir + the repo id. */
async function seedRepo(
  name: string,
  files: Record<string, string>,
  dirty: Record<string, string>,
): Promise<{ dir: string; repoId: string }> {
  const dir = tempDir('otto-e2e-hunk-');
  const git = (...a: string[]) => execFileSync('git', ['-C', dir, ...a], { stdio: 'ignore' });
  git('init', '-q');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  git('config', 'commit.gpgsign', 'false');
  git('config', 'core.autocrlf', 'false');
  for (const [f, body] of Object.entries(files)) writeFileSync(join(dir, f), body);
  git('add', '.');
  git('commit', '-q', '-m', 'init');
  for (const [f, body] of Object.entries(dirty)) writeFileSync(join(dir, f), body);

  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/repos`, { data: { path: dir, name } });
  if (!r.ok()) throw new Error(`repo seed failed: ${r.status()} ${await r.text()}`);
  const repoId = (await r.json()).id as string;
  await ctx.dispose();
  return { dir, repoId };
}

/** Open the repo tab, then Changes from History's first row → `path`'s diff is shown. */
async function openWipFile(page: Page, name: string, path: string) {
  await openPage(page, 'git');
  const existingTab = page.locator('.git-tab-name', { hasText: name });
  if (await existingTab.count()) {
    await existingTab.first().click();
  } else {
    await page.locator('.git-tab-new').click();
    const menu = page.locator('.ctx-menu');
    await menu.locator('.ctx-search-input').fill(name);
    await menu.getByRole('menuitem', { name }).first().click();
  }
  await expect(page.locator('.rv-tabs')).toBeVisible();
  // Every change counts as included, so a hunk offers to be left out;
  // Pick hunks leaves every file out, so single hunks can be included.
  const wipRow = page.locator('.wip-row');
  await expect(wipRow).toBeVisible({ timeout: 15_000 });
  await openView(page, 'Changes');
  const panel = page.locator('.wip-panel');
  await expect(panel).toBeVisible();
  // The first file's diff opened with the panel (each seed has one file).
  await expect(panel.locator('.wp-diff')).toContainText(path);
  await expect(panel.locator('.hunk-header').getByRole('button', { name: 'Include this part' })).toHaveCount(0);
  await expect(panel.locator('.hunk-header').getByRole('button', { name: 'Leave this part out' }).first()).toBeVisible();
  await pickDiffOption(page, 'Pick hunks');
  await expect(panel.getByTestId('commit-card-included')).toHaveText(/^0 of /);
  await panel.locator('.wp-diff').getByRole('button', { name: 'Diff options', exact: true }).click();
  await expect(page.locator('.ctx-menu').getByRole('menuitem', { name: 'Close diff' })).toBeVisible();
  await expect(page.locator('.ctx-menu').getByRole('menuitem', { name: 'Pick hunks' })).toHaveCount(0);
  await page.keyboard.press('Escape');
  return panel;
}

/** `git` stdout for a repo, as a string. */
function gitOut(dir: string, ...a: string[]): string {
  return execFileSync('git', ['-C', dir, ...a], { encoding: 'utf8' });
}

test('stage one of two hunks → commit → the other hunk stays in WIP', async ({ page }) => {
  const name = 'e2e-hunk-stage-repo';
  const { dir } = await seedRepo(name, { 'two.txt': lines(false) }, { 'two.txt': lines(true) });
  const panel = await openWipFile(page, name, 'two.txt');

  // Two separated hunks, each with its own actions.
  const headers = panel.locator('.hunk-header');
  await expect(headers).toHaveCount(2);
  await expect(headers.first()).toContainText(/Lines? \d+/);
  await headers.first().getByRole('button', { name: 'Include this part' }).click();

  // Part of the file is staged and part is not: one row that says so.
  await expect(panel.getByTestId('wip-partial').first()).toBeVisible({ timeout: 10_000 });
  await expect(panel.locator('.wp-diff')).toBeVisible();

  const commitBtn = panel.locator('.btn.primary');
  await expect(commitBtn).toContainText('Commit 1 file');
  await panel.locator('.subject-input').fill('feat: only the first hunk');
  await commitBtn.click();

  // Only hunk 1 landed; hunk 2 is still dirty, so the WIP row survives.
  await expect(page.locator('.graph-row', { hasText: 'feat: only the first hunk' })).toBeVisible({
    timeout: 15_000,
  });
  await expect(page.locator('.wip-row')).toBeVisible();
  const committed = gitOut(dir, 'show', 'HEAD:two.txt');
  expect(committed).toContain('LINE TWO\n');
  expect(committed).toContain('line 15\n');
  expect(gitOut(dir, 'diff', '--', 'two.txt')).toContain('+LINE FIFTEEN');
});

test('discard one hunk restores only that hunk and keeps a backup in Recovery', async ({ page }) => {
  const name = 'e2e-hunk-discard-repo';
  const { dir, repoId } = await seedRepo(
    name,
    { 'two.txt': lines(false) },
    { 'two.txt': lines(true) },
  );
  const panel = await openWipFile(page, name, 'two.txt');

  await panel.locator('.hunk-header').first().getByRole('button', { name: 'Discard this part' }).click();
  const sheet = page.locator('.sheet');
  await expect(sheet).toContainText('backup is kept in Recovery');
  // WIP is already visible before the command. Wait for this repository's
  // discard to finish before reading a file that git apply is replacing.
  const discarded = page.waitForResponse(r => r.url().endsWith(`/repos/${repoId}/stage-hunk`)
    && r.request().method() === 'POST' && r.request().postDataJSON()?.op === 'discard');
  await sheet.getByRole('button', { name: 'Discard' }).click();
  expect((await discarded).ok()).toBe(true);

  // Only hunk 1 is reverted; hunk 2's change is untouched.
  await expect(panel.locator('.hunk-header')).toHaveCount(1, { timeout: 15_000 });
  const after = readFileSync(join(dir, 'two.txt'), 'utf8');
  expect(after).toBe(lines(false).replace('line 15\n', 'LINE FIFTEEN\n'));
  expect(after).toContain('LINE FIFTEEN\n');
  expect(after).not.toContain('LINE TWO\n');

  // The discarded bytes are kept in Recovery, not the stash list (G-243).
  const { ctx, base } = await apiCtx();
  const kept = await (await ctx.get(`${base}/api/v1/repos/${repoId}/reflog`)).json();
  expect(
    (kept as { kept?: boolean; subject: string }[]).some((e) =>
      e.kept && e.subject.includes('before hunk discard'),
    ),
  ).toBe(true);
  expect(await (await ctx.get(`${base}/api/v1/repos/${repoId}/stashes`)).json()).toEqual([]);
  await ctx.dispose();
});

test('a CRLF file staged by hunk leaves no follow-up worktree diff', async ({ page }) => {
  const name = 'e2e-hunk-crlf-repo';
  const base0 = 'c1\r\nc2\r\nc3\r\nc4\r\nc5\r\n';
  const { dir, repoId } = await seedRepo(
    name,
    { 'crlf.txt': base0 },
    { 'crlf.txt': 'c1\r\nC2\r\nc3\r\nc4\r\nc5\r\n' },
  );
  const panel = await openWipFile(page, name, 'crlf.txt');

  await panel.locator('.hunk-header').first().getByRole('button', { name: 'Include this part' }).click();
  await expect(panel.getByTestId('wip-partial')).toHaveCount(0, { timeout: 10_000 });

  // A patch rebuilt from the `\r`-stripping parser would stage LF content and
  // leave the whole file dirty again. Nothing may remain.
  const { ctx, base } = await apiCtx();
  await expect
    .poll(
      async () => {
        const r = await ctx.get(
          `${base}/api/v1/repos/${repoId}/diff?target=worktree&path=crlf.txt`,
        );
        return ((await r.json()) as { files: unknown[] }).files.length;
      },
      { timeout: 10_000 },
    )
    .toBe(0);
  await ctx.dispose();
  expect(gitOut(dir, 'show', ':crlf.txt')).toBe('c1\r\nC2\r\nc3\r\nc4\r\nc5\r\n');
});

test('same-coordinate edit after rendering rejects the stale hunk token', async ({ page }) => {
  const name = 'e2e-hunk-stale-content';
  const { dir, repoId } = await seedRepo(name, { 'two.txt': lines(false) }, { 'two.txt': lines(true) });
  const panel = await openWipFile(page, name, 'two.txt');
  const updated = lines(true).replace('LINE TWO', 'UNREVIEWED');
  await page.route(`**/repos/${repoId}/stage-hunk`, async route => {
    // Change the bytes at the request boundary so a background UI refresh
    // cannot accidentally replace the snapshot under test before the click.
    writeFileSync(join(dir, 'two.txt'), updated);
    await route.continue();
  });
  const response = page.waitForResponse(r => r.url().endsWith(`/repos/${repoId}/stage-hunk`));
  await panel.locator('.hunk-header').first().getByRole('button', { name: 'Include this part' }).click();
  expect((await response).status()).toBe(409);
  expect(gitOut(dir, 'diff', '--cached')).toBe('');
  expect(readFileSync(join(dir, 'two.txt'), 'utf8')).toBe(updated);
});
