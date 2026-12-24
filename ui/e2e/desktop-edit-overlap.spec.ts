import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { editing, prepare } from './agent-edit-fixture';
import { basename, join } from 'node:path';
import { realpathSync } from 'node:fs';
import { apiCtx, tempDir } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

let ctx: APIRequestContext;
let api: string;
let workspace: string;
let runtimeId = '';

test.afterEach(async () => {
  if (runtimeId) await ctx.post(`${api}/runtime-sessions/${runtimeId}/close`).catch(() => {});
  runtimeId = '';
  await ctx?.dispose();
});

async function shots(page: Page, width: number) {
  await page.setViewportSize({ width, height: 850 });
  const modal = page.getByRole('dialog', { name: 'Session overview' });
  await expect(modal).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await expect.poll(() => modal.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  if (!process.env.OTTO_E2E_SHOTS) return;
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/comparison-${width}-${scheme}.png`, animations: 'disabled' });
  }
}

test('overlap compares recorded edits once, separates a linked worktree and opens an unsent draft', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'Desktop only');
  const setup = await apiCtx();
  ctx = setup.ctx;
  api = setup.base + '/api/v1';
  const dir = realpathSync(tempDir('otto-release-'));
  const linked = join(realpathSync(tempDir('otto-separate-')), 'alternate');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' });
  git('init', '-q', '-b', 'main');
  git('worktree', 'add', '--orphan', '-b', 'alternate', linked);
  const before = git('worktree', 'list', '--porcelain');
  const ws = await ctx.post(`${api}/workspaces`, { data: { name: 'Release review', root_path: dir } });
  expect(ws.ok(), await ws.text()).toBeTruthy();
  workspace = (await ws.json()).id;
  const repo = await ctx.post(`${api}/workspaces/${workspace}/repos`, { data: { path: dir, name: basename(dir) } });
  expect(repo.ok(), await repo.text()).toBeTruthy();
  const first = await editing(ctx, api, workspace, dir, 'Release notes', 'const label = 2');
  const second = await editing(ctx, api, workspace, dir, 'Build check', 'const label = 3');
  const other = await editing(ctx, api, workspace, linked, 'Separate branch', 'const label = 4');
  await prepare(workspace, page, [first, second, other]);
  await page.setViewportSize({ width: 1440, height: 850 });
  await page.goto('/#/agents/' + first);
  await expect(page.getByText('Finished Release notes', { exact: true })).toBeVisible({ timeout: 30_000 });
  await page.getByRole('button', { name: 'Agents actions' }).click();
  await page.getByRole('menuitem', { name: 'Session overview…' }).click();
  await expect(page.getByRole('dialog', { name: 'Session overview' })).toContainText('Open two agent conversations');
  await page.keyboard.press('Escape');
  for (const [id, title] of [[second, 'Build check'], [other, 'Separate branch']]) {
    await page.getByTestId('agents-row-' + id).click({ modifiers: ['ControlOrMeta'] });
    await expect(page.getByText('Finished ' + title, { exact: true })).toBeVisible();
  }
  const writes: string[] = [];
  let reads = 0;
  page.on('request', req => {
    const path = new URL(req.url()).pathname;
    if (req.method() === 'POST' && /\/(?:sessions|runtime-sessions|input|message|prompt|worktrees|setup)$/.test(path)) writes.push(path);
    if (req.method() === 'GET' && /\/(?:transcript|events)$/.test(path)) reads++;
  });
  await page.getByRole('button', { name: 'Agents actions' }).click();
  await page.getByRole('menuitem', { name: 'Session overview…' }).click();
  const modal = page.getByRole('dialog', { name: 'Session overview' });
  const record = modal.getByTestId('shared-edit');
  await expect(record).toHaveCount(1);
  await expect(record).toContainText('Overlap on line 21');
  await expect(record).not.toContainText('Separate branch');
  await expect(record).not.toContainText('const label');
  const compare = record.getByRole('button', { name: 'Compare edits' });
  await compare.focus();
  await page.keyboard.press('Enter');
  await expect(record).toContainText('+const label = 2');
  await expect(record).toContainText('+const label = 3');
  await expect(record).not.toContainText('+const label = 4');
  await shots(page, 1440);
  await shots(page, 390);
  await page.setViewportSize({ width: 1440, height: 850 });
  // Stub only the write sink. A fixture must never replace the system clipboard.
  await page.evaluate(() => {
    Object.defineProperty(navigator, 'clipboard', { value: {
      writeText: async (text: string) => { sessionStorage.setItem('copied-note', text); },
    } });
    document.hasFocus = () => true;
  });
  await record.getByRole('button', { name: 'Copy coordination note' }).click();
  const note = await page.evaluate(() => sessionStorage.getItem('copied-note'));
  expect(note).toContain('src/version.ts');
  expect(note).toContain('Overlap on line 21');
  expect(note).not.toContain(dir);
  expect(note).not.toContain('const label');
  expect(reads).toBe(0);
  await record.getByRole('button', { name: 'Open thread draft…' }).click();
  const stage = page.getByTestId('new-thread-stage');
  await expect(stage).toBeVisible();
  await expect(stage.getByTestId('new-thread-project')).toContainText(basename(dir));
  await stage.getByTestId('new-thread-checkout').click();
  await page.getByRole('menuitemcheckbox', { name: /New worktree/ }).click();
  await expect(stage.getByTestId('new-thread-checkout')).toContainText('New worktree');
  expect(git('worktree', 'list', '--porcelain')).toBe(before);
  expect(writes).toEqual([]);
});

test('a shared file without line overlap drops out when recorded edits expire', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'Desktop only');
  const setup = await apiCtx();
  ctx = setup.ctx;
  api = setup.base + '/api/v1';
  const dir = realpathSync(tempDir('otto-separate-lines-'));
  const ws = await ctx.post(`${api}/workspaces`, { data: { name: 'Separate changes', root_path: dir } });
  expect(ws.ok(), await ws.text()).toBeTruthy();
  workspace = (await ws.json()).id;
  const first = await editing(ctx, api, workspace, dir, 'Reader', 'const label = 2');
  const writer = await ctx.post(`${api}/workspaces/${workspace}/runtime-sessions`, {
    data: { provider: 'codex', cwd: dir, title: 'Writer' },
  });
  expect(writer.ok(), await writer.text()).toBeTruthy();
  runtimeId = (await writer.json()).id;
  // The fake provider has no edit command. Supply only its recorded
  // snapshot, keeping real session rows, projection folding and timers.
  const at = new Date().toISOString();
  const common = { started_at: at, completed_at: at, status: 'completed' };
  await page.route('**/api/v1/runtime-sessions/' + runtimeId + '/events**', route => route.fulfill({ json: {
    kind: 'snapshot', snapshot_sequence: 3, snapshot: {
      provider_session: { status: 'ready', cwd: dir, model: null, updated_at: at, last_error: null },
      provider_thread: null, turns: [{ id: 'turn', ordinal: 1, ...common }], runtime_requests: [], plans: [],
      turn_items: [{
        id: 'change', turn_id: 'turn', title: null, ordinal: 1, updated_at: at, ...common,
        type: 'file_change', file_name: join(dir, 'src/version.ts'), diff_str: '@@ -51 +51 @@\n-x\n+new value',
      }],
    },
  } }));
  await prepare(workspace, page, [first]);
  await page.clock.setFixedTime(new Date());
  await page.goto('/#/agents/' + first);
  await expect(page.getByText('Finished Reader', { exact: true })).toBeVisible({ timeout: 30_000 });
  await page.getByTestId('agents-row-' + runtimeId).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Open beside' }).click();
  await expect(page.getByTestId('runtime-thread-' + runtimeId)).toBeVisible();
  await page.getByRole('button', { name: 'Agents actions' }).click();
  await page.getByRole('menuitem', { name: 'Session overview…' }).click();
  const modal = page.getByRole('dialog', { name: 'Session overview' });
  const record = modal.getByTestId('shared-edit');
  await expect(record).toContainText('Shared file');
  await expect(record).not.toContainText('Overlap on');
  await record.getByRole('button', { name: 'Compare edits' }).click();
  await expect(record.getByRole('button', { name: 'Open Reader' })).toBeVisible();
  await expect(record).toContainText('+new value');
  await page.clock.setFixedTime(new Date(Date.now() + 16 * 60_000));
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(record).toHaveCount(0);
  await expect(modal).toContainText('No shared edits recorded');
  await expect(modal).toContainText('2 loaded conversations');
  await expect(modal).toContainText('2 sessions');
});
