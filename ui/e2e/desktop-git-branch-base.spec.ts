import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { existsSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { expectFullyInViewport } from './helpers';

test('release branch shows the selected base before leaving develop', async ({ page }, info) => {
  const dir = tempDir('otto-branch-base-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'fixture@otto.local');
  git('config', 'user.name', 'Fixture');
  git('config', 'commit.gpgsign', 'false');
  writeFileSync(join(dir, 'README.md'), 'Initial\n');
  git('add', '.');
  git('commit', '-qm', 'Initial');
  git('checkout', '-qb', 'develop');
  writeFileSync(join(dir, 'go.mod'), 'module example.local/demo\n');
  git('add', '.');
  git('commit', '-qm', 'Start project');
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const response = await ctx.post(`${base}/api/v1/workspaces/${workspace}/repos`, { data: { path: dir, name: 'Release demo' } });
  expect(response.ok()).toBeTruthy();
  const { id } = await response.json();
  await ctx.dispose();
  await page.addInitScript(({ workspace, scheme }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
  }, { workspace, scheme: info.project.name === 'desktop-webkit' ? 'light' : 'dark' });
  await page.goto(`/#/git/${id}/graph`);
  const dialog = page.getByRole('dialog');
  for (const ref of ['main', 'develop']) {
    await page.locator('.refs-panel .ref-name').getByText(ref, { exact: true }).or(
      page.locator('.refs-panel .ref-name').filter({ hasText: new RegExp('^' + ref + '$') }),
    ).first().click({ button: 'right' });
    await page.getByRole('menuitem', { name: /Start release branch/ }).click();
    await expect(dialog).toContainText(`Start from “${ref}”`);
    await expect(dialog).toContainText('Otto will switch to the new branch');
    await dialog.getByRole('textbox').fill('26.12.14');
    if (ref === 'main') {
      await expect(dialog).toContainText('currently on “develop”');
      await expectFullyInViewport(page, dialog, 'Branch base');
      await page.screenshot({ animations: 'disabled', path: info.outputPath('different-base.png') });
      await dialog.getByRole('button', { name: 'Cancel' }).click();
      await expect(dialog).toBeHidden();
      expect(git('branch', '--show-current')).toBe('develop');
      expect(git('branch', '--list', 'release/*')).toBe('');
    } else {
      await expect(dialog).not.toContainText('currently on');
      await page.screenshot({ animations: 'disabled', path: info.outputPath('current-base.png') });
      await dialog.getByRole('button', { name: 'Start', exact: true }).click();
      await expect.poll(() => git('branch', '--show-current')).toBe('release/26.12.14');
      expect(git('rev-parse', 'HEAD')).toBe(git('rev-parse', 'develop'));
    }
    expect(existsSync(join(dir, 'go.mod'))).toBe(true);
  }
});

test('large intentional change can be canceled, committed and published to the reviewed local alias', async ({ page }, info) => {
  test.skip(!process.env.OTTO_E2E_LARGE_PATCH, 'Opt in to the 129 MiB Git output regression');
  page.on("response", response => { if (response.status() >= 500) console.warn("Request failed", response.status(), new URL(response.url()).pathname); });
  test.setTimeout(120_000);
  await page.setViewportSize({ width: 1440, height: 900 });
  const dir = tempDir('otto-large-');
  const remote = tempDir('otto-large-dest-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'develop');
  git('config', 'user.email', 'fixture@otto.local');
  git('config', 'user.name', 'Fixture');
  git('config', 'commit.gpgsign', 'false');
  git('config', 'push.default', 'current');
  git('init', '-q', '--bare', remote);
  git('remote', 'add', 'origin', 'fixture:project');
  git('config', 'url.' + remote + '.insteadOf', 'fixture:project');
  git('commit', '--allow-empty', '-qm', 'Base project');
  git('push', '-q', '-u', 'origin', 'develop');
  git('checkout', '-qb', 'release/demo');
  const line = 'disposable generated text'.padEnd(1023, ' ') + '\n';
  const chunk = line.repeat(1024);
  const path = join(dir, 'generated.txt');
  for (let i = 0; i < 129; ++i) writeFileSync(path, chunk, { flag: 'a' });
  git('add', 'generated.txt');
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const response = await ctx.post(`${base}/api/v1/workspaces/${workspace}/repos`, { data: { path: dir, name: 'Release demo' } });
  expect(response.ok()).toBeTruthy();
  const { id } = await response.json();
  await ctx.dispose();
  await page.addInitScript(({ workspace, scheme }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
  }, { workspace, scheme: info.project.name === 'desktop-webkit' ? 'light' : 'dark' });
  const requests = { preflights: 0, pushes: 0 };
  page.on('request', req => {
    if (req.method() !== 'POST') return;
    const path = new URL(req.url()).pathname;
    if (path.endsWith(`/repos/${id}/push/preflight`)) requests.preflights++;
    if (path.endsWith(`/repos/${id}/push`)) requests.pushes++;
  });
  const preview = page.waitForResponse(res => {
    const url = new URL(res.url());
    return url.pathname.endsWith('/diff') && url.searchParams.get('path') === 'generated.txt';
  });
  await page.goto(`/#/git/${id}/graph`);
  const diff = await preview;
  expect(diff.status()).toBe(200);
  expect(await diff.json()).toMatchObject({
    truncated: true, total_added: 129 * 1024, total_deleted: 0,
    files: [{ path: 'generated.txt', hunks: [], fingerprint: '', hunks_omitted: true, too_large: true }],
  });
  const previewPanel = page.getByRole('region', { name: 'Read-only change summary' });
  await expect(previewPanel).toContainText(/132[^0-9]?096 added/);
  await expect(previewPanel).toContainText('too large to preview');
  await expectFullyInViewport(page, previewPanel);
  await expect(page.locator('.wp-diff').getByRole('button', { name: /Pick hunks|Load anyway|Stage hunk|Discard hunk|Unstage hunk/ })).toHaveCount(0);
  await page.screenshot({ path: info.outputPath('large-preview.png'), animations: 'disabled' });
  const card = page.getByTestId('commit-card');
  const summary = card.getByLabel('Commit summary');
  await summary.fill('Refresh generated dataset');
  const before = git('rev-parse', 'HEAD');
  const commit = page.getByRole('dialog', { name: /Large commit/ });
  for (const action of ['Cancel', 'Commit anyway']) {
    // Publication is an explicit second action below.
    await card.getByRole('button', { name: 'Commit only', exact: true }).click();
    await expect(commit).toContainText('128 MiB', { timeout: 20000 });
    await expectFullyInViewport(page, commit);
    if (action === 'Cancel') await page.screenshot({ path: info.outputPath('commit.png') });
    await commit.getByRole('button', { name: action }).click();
    await expect(commit).toBeHidden();
    if (action === 'Cancel') {
      expect(git('rev-parse', 'HEAD')).toBe(before);
      await expect(summary).toHaveValue('Refresh generated dataset');
      await expect(card.getByRole('button', { name: 'Commit only', exact: true })).toBeEnabled();
      await expect(page.getByTestId('commit-failure')).toHaveCount(0);
      await expect(page.getByText('Couldn’t commit the changes', { exact: true })).toHaveCount(0);
      await page.screenshot({ path: info.outputPath('commit-canceled.png'), animations: 'disabled' });
    }
  }
  // Git can update HEAD before Otto has received the commit response.
  // Publish once the UI acknowledges the new commit.
  await expect(page.getByText('Committed', { exact: true })).toBeVisible();
  await expect.poll(() => git('rev-parse', 'HEAD')).not.toBe(before);
  const shown = git('rev-parse', 'HEAD');
  expect(requests).toEqual({ preflights: 0, pushes: 0 });
  const push = page.locator('[data-verb="push"]:visible').first();
  const review = page.getByRole('dialog', { name: 'Push safety check found issues' });
  for (const action of ['Cancel', 'Push anyway']) {
    await expect(push).toBeEnabled();
    const [result] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith('/push/preflight'), { timeout: 20_000 }),
      push.click(),
    ]);
    expect(await result.json()).toMatchObject({ ok: false, incomplete: true, commits_ahead: 1, oversized_patches: [shown.slice(0, 7)] });
    await expect(review).toHaveCount(1);
    await expect(review).toContainText('129.0 MiB');
    await expect(review).toContainText(shown.slice(0, 7));
    await expectFullyInViewport(page, review);
    if (action === 'Cancel') await page.screenshot({ path: info.outputPath('push.png') });
    await review.getByRole('button', { name: action }).click();
    await expect(review).toBeHidden();
    if (action === 'Cancel') {
      await expect(push).toBeEnabled();
      await expect(page.getByText('Push stopped', { exact: true })).toHaveCount(0);
      expect(requests).toEqual({ preflights: 1, pushes: 0 });
      await page.screenshot({ path: info.outputPath('push-canceled.png'), animations: 'disabled' });
      expect(git('-C', remote, 'branch', '--list', 'release/demo')).toBe('');
    }
  }
  await expect.poll(() => git('-C', remote, 'for-each-ref', '--format=%(objectname)', 'refs/heads/release/demo'), { timeout: 20000 }).toBe(shown);
  expect(requests).toEqual({ preflights: 2, pushes: 1 });
  console.log('Large patch preview', diff.status(), 'added lines', 129 * 1024, requests);
});

test('a summary-only preview remains read-only and does not hide the next regular file', async ({ page }) => {
  const dir = tempDir('otto-preview-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'fixture@otto.local');
  git('config', 'user.name', 'Fixture');
  git('config', 'commit.gpgsign', 'false');
  git('commit', '--allow-empty', '-qm', 'Base');
  writeFileSync(join(dir, 'generated.txt'), 'summary fixture\n');
  writeFileSync(join(dir, 'regular.txt'), 'regular file content\n');
  git('add', 'generated.txt', 'regular.txt');
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const response = await ctx.post(`${base}/api/v1/workspaces/${workspace}/repos`, { data: { path: dir, name: 'Preview demo' } });
  expect(response.ok()).toBeTruthy();
  const { id } = await response.json();
  await ctx.dispose();
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
  }, workspace);
  let fullRetries = 0;
  await page.route(`**/repos/${id}/diff?*`, route => {
    const params = new URL(route.request().url()).searchParams;
    if (params.get('path') !== 'generated.txt') return route.fallback();
    if (params.get('full') === 'true') fullRetries++;
    return route.fulfill({ json: {
      truncated: true, total_added: 100, total_deleted: 12,
      files: [{ path: 'generated.txt', old_path: null, added: 100, deleted: 12, is_binary: false,
        status: 'modified', hunks: [], hunks_omitted: true, too_large: true, fingerprint: '' }],
    } });
  });
  await page.goto(`/#/git/${id}/changes`);
  const pane = page.locator('.wip-panel .wp-diff');
  const readOnly = page.getByRole('region', { name: 'Read-only change summary' });
  await expect(readOnly).toContainText('100 added · 12 deleted');
  await expect(pane.getByRole('button', { name: /hunk|Load anyway/i })).toHaveCount(0);
  await page.locator('.wp-name', { hasText: 'regular.txt' }).click();
  await expect(pane).toContainText('regular file content');
  await expect(readOnly).toHaveCount(0);
  await page.locator('.wp-name', { hasText: 'generated.txt' }).click();
  await expect(readOnly).toContainText('too large to preview');
  expect(fullRetries).toBe(0);
});
