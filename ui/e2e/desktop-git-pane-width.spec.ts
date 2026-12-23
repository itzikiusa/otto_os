import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { openPage } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1100, height: 800 } });

test('Git keeps each destination and the branch list accessible beside Files', async ({ page }) => {
  await taskTheme(page);
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
  await page.goto('/#/git/rep_otto/graph');
  const git = page.locator('.gitpage');
  const side = page.getByRole('button', { name: 'Side panel', exact: true });
  await expect(git.locator('.gsb-input')).toBeVisible();
  if (await side.getAttribute('aria-expanded') !== 'true') await side.click();
  await expect(side).toHaveAttribute('aria-expanded', 'true');
  await expect.poll(() => git.evaluate(el => el.clientWidth)).toBeLessThan(640);
  const views = git.locator('.git-views');
  await expect(views.getByRole('tab')).toHaveText([/^\s*Changes/, 'History', /^\s*Pull requests/, 'Review']);
  // Measuring before any clicks matters. A click can scroll clipped tabs into view.
  await expect.poll(() => views.getByRole('tab').evaluateAll(tabs => tabs.filter(tab => {
    const r = tab.getBoundingClientRect();
    return [r.left + 4, r.right - 4].some(x => !tab.contains(document.elementFromPoint(x, r.top + r.height / 2)));
  }).map(tab => tab.textContent))).toEqual([]);
  const mode = git.getByRole('combobox', { name: 'Search by', exact: true });
  await expect(mode).toBeVisible();
  await expect.poll(() => mode.evaluate(el => el.getBoundingClientRect().right <= el.closest('.gsb')!.getBoundingClientRect().right)).toBe(true);
  const show = git.getByRole('button', { name: 'Show Branches' });
  await expect(show).toBeVisible();
  await taskEvidence(page, 'history-beside-files');
  await show.press('Enter');
  const branches = page.getByRole('dialog', { name: 'Branches', exact: true });
  await expect(branches).toBeVisible();
  await taskEvidence(page, 'branches-beside-files');
  await page.keyboard.press('Escape');
  await expect(branches).toBeHidden();
  await expect(show).toBeFocused();
  await side.click();
  await expect(side).toHaveAttribute('aria-expanded', 'false');
  await expect(git.getByTestId('git-history').locator('.ld-list')).toBeVisible();
  await expect(show).toBeHidden();
  await expect(views.getByRole('tab', { name: 'History' })).toHaveAttribute('aria-selected', 'true');
  await taskEvidence(page, 'history-after-files');
});

test('the uncommitted files stay one step from History without covering it after narrowing', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 1360, height: 844 });
  await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
  await page.goto('/#/git/rep_otto/graph');
  const views = page.locator('.git-views');
  const wip = page.locator('.gitpage .wip-row');
  await wip.click();
  await expect(views.getByRole('tab', { name: /^Changes/ })).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator('.wip-panel')).toBeVisible();
  await views.getByRole('tab', { name: 'Review' }).click();
  await expect(wip).toBeHidden();
  await page.setViewportSize({ width: 834, height: 844 });
  await views.getByRole('tab', { name: 'History' }).click();
  await expect(wip).toBeVisible();
  await expect(page.locator('.wip-panel')).toBeHidden();
  await taskEvidence(page, 'tablet-restored-history');
  await wip.press('Enter');
  await expect(page.locator('.wip-panel')).toBeVisible();
  await views.getByRole('tab', { name: 'History' }).click();
  await expect(page.locator('.wip-panel')).toBeHidden();
  await expect(wip).toBeVisible();
});

test('History keeps the graph first and distinguishes long branch, worktree and file names', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  const root = tempDir('otto-history-');
  const dir = join(root, 'checkout-service');
  mkdirSync(dir);
  const run = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
  run('init', '-q', '-b', 'main');
  run('config', 'user.email', 'fixture@example.test');
  run('config', 'user.name', 'Anika Shah');
  run('config', 'commit.gpgsign', 'false');
  const file = 'resolvePendingRequest.ts';
  for (const title of ['Cache the last successful result', 'Retry interrupted requests', 'Validate the response before saving']) {
    writeFileSync(join(dir, file), `// ${title}\n`);
    run('add', '.');
    run('commit', '-qm', title);
  }
  const prefix = 'feature/CHK-1842-recover-interrupted-checkout-';
  const current = prefix + 'requests';
  const linked = prefix + 'responses';
  const folder = 'checkout-service-recover-interrupted-responses';
  run('worktree', 'add', '-q', '-b', linked, join(root, folder));
  run('switch', '-qc', current);
  const other = 'resolvePendingRequest.test.ts';
  writeFileSync(join(dir, file), 'export const enabled = true;\n');
  writeFileSync(join(dir, other), '// Test the response cache\n');
  run('add', '.');
  run('commit', '-qm', 'Keep the previous response while refreshing');
  writeFileSync(join(dir, 'retryPolicy.ts'), 'export const attempts = 3;\n');
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  const response = await ctx.post(`${base}/api/v1/workspaces/${ws}/repos`, { data: { path: dir, name: 'checkout-service' } });
  expect(response.ok()).toBeTruthy();
  const { id } = await response.json();
  await ctx.dispose();

  const patches: string[] = [];
  page.on('request', req => {
    const url = new URL(req.url());
    if (url.pathname.endsWith(`/repos/${id}/diff`) && url.searchParams.get('target')?.startsWith('commit:') && !url.searchParams.has('summary')) patches.push(url.href);
  });
  await openPage(page, `git/${id}/graph`);
  const target = page.locator('.history-target');
  await expect(target).toHaveText(current);
  const first = page.locator('.graph-row[data-sha]').first();
  await expect(first.locator('.graph-select')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.wip-row')).toContainText('1 uncommitted file');
  const files = page.locator('.cf-row[data-path]');
  await expect(files).toHaveCount(2);
  const worktree = page.locator('[aria-label="Worktrees"] .is-worktree').filter({ hasText: folder });
  await expect(worktree.locator('.wt-branch')).toHaveText(linked);
  for (const el of [worktree.locator('.wt-folder'), worktree.locator('.wt-branch'), target, page.locator('.refs-panel .ref-row.current .ref-name').first()]) {
    await expect(el).toBeVisible();
    expect(await el.evaluate(e => e.scrollWidth <= e.clientWidth + 1 && e.scrollHeight <= e.clientHeight + 1)).toBeTruthy();
  }
  expect(patches).toEqual([]);
  await taskEvidence(page, 'history-first');
  const filter = page.getByTestId('git-refs-filter');
  await filter.fill('1842 responses');
  await expect(page.locator('[aria-label="Worktrees"] .is-worktree')).toHaveCount(1);
  await expect(page.locator('.refs-panel .ref-name').filter({ hasText: linked })).toBeVisible();
  await filter.clear();

  await page.getByRole('searchbox', { name: 'Filter changed files' }).fill('.test');
  await expect(files).toHaveCount(1);
  await files.click();
  await expect(page.locator('.df-path')).toHaveText(other);
  await page.getByRole('searchbox', { name: 'Filter changed files' }).clear();
  await page.getByRole('button', { name: 'Next file', exact: true }).click();
  await expect(page.locator('.df-path')).toHaveText(file);
  await expect(page.locator('.dl-code').first()).toBeVisible();
  await taskEvidence(page, 'history-file');
  await target.click();
  const picker = page.getByRole('dialog', { name: 'Go to a branch, worktree or repository' });
  const input = picker.getByRole('combobox');
  await input.fill('1842 responses');
  await expect(picker.getByRole('option')).toHaveCount(2);
  await input.press('ArrowDown');
  await input.press('Enter');
  await expect(picker).toBeHidden();
  await expect(page.locator('.graph-row-selected')).toContainText('Validate the response');
  expect(run('branch', '--show-current')).toBe(current);

  await page.setViewportSize({ width: 390, height: 844 });
  await page.reload();
  await expect(first).toBeInViewport();
  await expect(target).toHaveText(current);
  await expect(page.locator('.wip-panel')).toHaveCount(0);
  await taskEvidence(page, 'history-phone');
  await target.click();
  await input.fill('1842');
  await expect(picker.getByRole('option').first()).toContainText(folder);
  await taskEvidence(page, 'history-picker');
  await page.keyboard.press('Escape');
  await page.locator('.wip-row').click();
  await expect(page.locator('.wip-panel')).toBeVisible();
});
