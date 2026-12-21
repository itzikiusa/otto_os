import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';

// Factory against the REAL daemon — no mocked routes. The mocked spec
// (desktop-factory.spec.ts) proves the page's states; this one proves the page
// reads what the daemon really sends: a wrong field name or a missing array
// would throw while drawing and leave a blank pane.
// The item is created with `start: false`, so no agent session is spawned.
const SHOTS = process.env.OTTO_E2E_SHOTS;
const shot = async (page: Page, name: string): Promise<void> => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' });
};

test('a real queued item lists, opens, stops and deletes without a page error', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  // A flow's checkout must sit inside its workspace, so the repo is made there.
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-ws-')));
  const dir = join(root, 'app');
  mkdirSync(dir);
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' });
  git('init', '-q');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  writeFileSync(join(dir, 'README.md'), '# app\n');
  git('add', '-A');
  git('commit', '-q', '-m', 'init');
  const post = async (url: string, data: unknown) => {
    const r = await ctx.post(url, { data });
    expect(r.ok(), await r.text()).toBe(true);
    return r.json();
  };
  const ws = (await post(`${base}/api/v1/workspaces`, { name: 'Factory real', root_path: root })).id as string;
  const repoId = (await post(`${base}/api/v1/workspaces/${ws}/repos`, { path: dir, name: 'app' })).id as string;

  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));

  const created = await ctx.post(`${base}/api/v1/workspaces/${ws}/factory/items`, {
    data: { request: 'Add a --dry-run flag to the export command.', title: 'Export: add --dry-run', repo_id: repoId, start: false },
  });
  expect(created.status(), await created.text()).toBe(201);
  const item = await created.json();
  expect(item.key).toBe('F-1');
  expect(item.state).toBe('queued');

  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w as string);
  }, ws);
  await page.goto('/#/factory');
  const row = page.getByTestId('queue-row-F-1');
  await expect(row).toBeVisible({ timeout: 20_000 });
  await expect(row).toContainText('Export: add --dry-run');
  await shot(page, 'real-queue');

  await row.locator('button.tr-main').click();
  await expect(page.getByRole('heading', { name: /Export: add --dry-run/ }).or(page.getByText('Export: add --dry-run').first())).toBeVisible();
  await expect(page.getByText('Spec', { exact: true }).first()).toBeVisible();
  await expect(page.getByText('Ship', { exact: true }).first()).toBeVisible();
  // A queued item has no run: it offers Start, and never a Pause the daemon refuses.
  await expect(page.getByTestId('item-start')).toBeVisible();
  await shot(page, 'real-item-queued');

  // The detail the page just drew is the daemon's own shape.
  const detail = await (await ctx.get(`${base}/api/v1/factory/items/${item.id}`)).json();
  expect(Array.isArray(detail.gates)).toBe(true);
  expect(Array.isArray(detail.stage_info)).toBe(true);
  expect(detail.stage_info).toHaveLength(6);

  // Stop it; the page follows the daemon's event without a reload.
  const stopped = await ctx.post(`${base}/api/v1/factory/items/${item.id}/control`, { data: { action: 'stop' } });
  expect(stopped.ok(), await stopped.text()).toBe(true);
  await expect(page.getByText(/Stopped/i).first()).toBeVisible({ timeout: 15_000 });
  await shot(page, 'real-item-stopped');

  const gone = await ctx.delete(`${base}/api/v1/factory/items/${item.id}`);
  expect(gone.ok(), await gone.text()).toBe(true);
  await page.goto('/#/factory');
  await expect(page.getByTestId('queue-row-F-1')).toHaveCount(0, { timeout: 15_000 });
  await shot(page, 'real-empty');

  await ctx.dispose();
  expect(errors, errors.join('\n')).toEqual([]);
});
