import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx, seedWorkspace } from './seed';
import { openPage } from './helpers';

// Removal re-checks the tree first (GET …/worktrees/status); an unknown status
// is refused outright — no confirm, and no remove request (force or not).
test('unknown locked worktree status is visible and never requests force', async ({ page }) => {
  const dir = mkdtempSync(join(tmpdir(), 'otto-e2e-status-'));
  const { ctx, base } = await apiCtx();
  try {
    execFileSync('git', ['init', '-q', dir]);
    execFileSync('git', ['-C', dir, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.test', '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-qm', 'fixture']);
    const ws = await seedWorkspace(ctx, base);
    const name = 'e2e-unknown-worktree';
    const seeded = await ctx.post(`${base}/api/v1/workspaces/${ws}/repos`, { data: { path: dir, name } });
    expect(seeded.ok()).toBeTruthy();
    const repo = await seeded.json();
    const path = `${dir}-unknown`;
    const rows = [{path,head:'abc',branch:'unknown-branch',detached:false,bare:false,is_main:false,locked:true,lock_reason:'fixture',prunable:false,dirty:false,dirty_known:false}];
    // The fixture replaces /worktrees: skip the one-request overview so the graph reads it.
    await page.route(`**/api/v1/repos/${repo.id}/overview`, route => route.fulfill({status:404, json:{code:'not_found', message:'fixture'}}));
    await page.route(`**/api/v1/repos/${repo.id}/worktrees`, route => route.fulfill({json:rows}));
    let statusChecks = 0;
    await page.route(`**/api/v1/repos/${repo.id}/worktrees/status?*`, route => {
      statusChecks += 1;
      return route.fulfill({json:rows[0]});
    });
    let removal: {path:string;force:boolean} | undefined;
    await page.route(`**/api/v1/repos/${repo.id}/worktrees/remove`, async route => {
      removal = route.request().postDataJSON();
      await route.fulfill({json:[]});
    });
    await page.addInitScript(id => { localStorage.setItem('otto_workspace', id); localStorage.setItem('otto_firstrun_dismissed','1'); }, ws);
    await openPage(page, 'git');
    await page.locator('.git-tab-new').click();
    await page.locator('.ctx-menu .ctx-search-input').fill(name);
    await page.getByRole('menuitem', {name, exact:true}).click();
    await page.getByRole('button', {name:/^Worktrees\b/}).click();
    const row = page.locator('.is-worktree').filter({hasText:'unknown-branch'});
    await expect(row.getByTitle('Changes unknown — status check unavailable')).toHaveText('?');
    await row.click({button:'right'});
    await page.getByRole('menuitem', {name:'Remove worktree…',exact:true}).click();
    await expect(page.getByText('Can’t remove this worktree').first()).toBeVisible();
    await expect.poll(() => statusChecks).toBe(1);
    await expect(page.getByRole('dialog', {name:/remove worktree/i})).toHaveCount(0);
    expect(removal).toBeUndefined();
  } finally {
    await ctx.dispose();
    rmSync(dir, {recursive:true,force:true});
  }
});
