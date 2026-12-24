import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { pickSync } from './git-commit-card-fixture';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const report = 'git commit failed (exit 1):\nFormatting check failed\nsrc/notes.ts:7';

// Only the disposable workspace is real. Every repository read and commit
// request stays in Playwright, with a gate for navigating during submission.
async function openComposer(page: Page, phone: boolean, withRemote = false) {
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base).finally(() => ctx.dispose());
  const branch = 'feature/notes';
  const repos = ['notes', 'calendar'].map(id => ({
    id, name: id, workspace_id: workspace, path: '/virtual/' + id, branch,
    remote_url: withRemote ? 'https://example.invalid/org/notes' : undefined,
    default_branch: 'main', ahead: 0, behind: 0, dirty: 1,
  }));
  const sha = 'a'.repeat(40);
  const status = { branch, ahead: 0, behind: 0, changes: [
    { path: 'src/notes.ts', status: 'modified', staged: true, additions: 1, deletions: 0 },
  ] };
  const refs = { head: sha, branch, local: [{ name: branch, sha }], remote: [], tags: [] };
  const overview = { status, refs, stashes: [], worktrees: [], submodules: [] };
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_git_tabs_' + id, JSON.stringify(['notes', 'calendar']));
  }, workspace);
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  const writes: string[] = [];
  const refresh = { fail: false, reads: 0, redirectAfterCommit: false };
  let committed = false;
  await page.route('**/api/v1/**/repos**', route => route.fulfill({ json: repos }));
  await page.route('**/api/v1/repos**', async route => {
    const req = route.request();
    const path = new URL(req.url()).pathname.split('/repos')[1];
    if (path.endsWith('/fetch')) return route.fulfill({ json: status });
    if (withRemote && req.method() === 'GET') {
      if (path.endsWith('/remotes')) return route.fulfill({ json: [{ name: 'origin' }] });
      if (path.endsWith('/push-target')) {
        refresh.reads++;
        if (refresh.fail) return route.fulfill({ status: 503, json: { message: 'Unavailable for this read' } });
        return route.fulfill({ json: { branch, source_sha: committed ? 'b'.repeat(40) : sha, remote: committed ? 'backup' : 'origin', destination_ref: 'refs/heads/' + branch } });
      }
    }
    if (req.method() !== 'GET') {
      writes.push(path);
      if (path !== '/notes/commit') return route.abort();
      if (refresh.redirectAfterCommit) {
        committed = true;
        refresh.fail = false;
        return route.fulfill({ json: { sha: 'b'.repeat(40) } });
      }
      await delayed;
      return route.fulfill({ status: 400, json: { code: 'bad_request', message: report } });
    }
    if (!path) return route.fulfill({ json: repos });
    const [, id, resource] = path.split('/');
    const json = !resource ? repos.find(r => r.id === id)
      : resource === 'overview' ? overview : resource === 'status' ? status
      : resource === 'refs' ? refs : resource === 'diff' ? { files: [] }
      : resource === 'log' || resource === 'graph' ? { commits: [], has_more: false } : [];
    return route.fulfill({ json });
  });
  await page.goto('/#/git/notes/changes');
  const card = page.getByTestId('commit-card');
  const input = card.getByLabel('Commit summary');
  await expect(input).toBeVisible();
  if (phone) {
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.locator('.git-views').getByRole('tab', { name: /^Changes/ })).toHaveAttribute('aria-selected', 'true');
  }
  await input.fill('Keep my draft');
  if (withRemote) return { release, writes, input, refresh };
  await card.locator('.wc-commit').click();
  await expect.poll(() => writes).toEqual(['/notes/commit']);
  return { release, writes, input, refresh };
}

test('a failed refresh labels the last destination and keeps the displayed keyboard action', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { input, writes, refresh } = await openComposer(page, false, true);
  const label = page.locator('.wc-destination');
  const shortcut = page.locator('.wc-shortcut');
  await expect(label).toHaveText('Push to origin/feature/notes');
  await expect(shortcut).toContainText('Commit and push');
  const reads = refresh.reads;
  refresh.fail = true;
  await pickSync(page, 'Fetch');
  await expect(label).toHaveText('Last known destination origin/feature/notes');
  expect(refresh.reads).toBeGreaterThan(reads);
  await input.focus();
  await expect(shortcut).toBeVisible();
  await expect(shortcut).toContainText('Commit and push');
  await taskEvidence(page, 'last-known-push-destination');
  refresh.fail = false;
  await pickSync(page, 'Fetch');
  await expect(label).toHaveText('Push to origin/feature/notes');
  await expect(input).toHaveValue('Keep my draft');
  expect(writes).toEqual([]);
});

test('the commit shortcut checks a stale destination again before pushing', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { input, writes, refresh } = await openComposer(page, false, true);
  const label = page.locator('.wc-destination');
  await expect(label).toHaveText('Push to origin/feature/notes');
  refresh.fail = true;
  await pickSync(page, 'Fetch');
  await expect(label).toHaveText('Last known destination origin/feature/notes');
  const before = refresh.reads;
  refresh.redirectAfterCommit = true;
  await input.press('Control+Enter');
  await expect(page.locator('.toast.error').filter({ hasText: 'Push stopped' })).toContainText('destination changed');
  expect(refresh.reads).toBeGreaterThan(before);
  await taskEvidence(page, 'push-stopped-after-changed-destination');
  expect(writes).toEqual(['/notes/commit']);
});

const notice = (page: Page) => page.locator('.toast.error').filter({ hasText: 'Couldn’t commit the changes' });

for (const destination of ['card', 'phone', 'home', 'calendar']) {
  test('one formatting failure notice on ' + destination, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    const { release, writes, input } = await openComposer(page, destination === 'phone');
    const inline = page.getByTestId('commit-failure');
    try {
      if (destination === 'home') {
        await page.evaluate(() => { location.hash = '#/home'; });
        // Git stays mounted, hidden, while Home shows (shell/keepAlive).
        await expect(input).toBeHidden();
      } else if (destination === 'calendar') {
        await page.evaluate(() => { location.hash = '#/git/calendar/changes'; });
        await expect(input).toHaveValue('');
      }
      release();
      if (destination === 'card' || destination === 'phone') {
        await expect(inline).toContainText('Formatting check failed');
        await expect(inline).toBeInViewport();
        await expect(input).toHaveValue('Keep my draft');
        expect(await notice(page).count()).toBe(0);
        await taskEvidence(page, 'formatter-' + destination);
        await inline.getByRole('button', { name: 'View report' }).press('Enter');
        await expect(page.getByRole('dialog', { name: 'Commit failed' })).toContainText(report);
        await page.keyboard.press('Escape');
        await expect(input).toHaveValue('Keep my draft');
      } else {
        await expect(notice(page)).toHaveCount(1);
        await expect(notice(page)).toBeVisible();
        await expect(notice(page)).not.toContainText('src/notes.ts');
        await expect(inline).toBeHidden();
        await taskEvidence(page, 'formatter-' + destination);
      }
      expect(writes).toEqual(['/notes/commit']);
    } finally { release(); }
  });
}
