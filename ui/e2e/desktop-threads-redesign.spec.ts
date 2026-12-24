import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, openThreadPanel, threadListAction } from './helpers';

// Threads around the conversation: a title-first header, the same list as
// Agents (workspace headings, counts that filter), one side panel with four
// fixed tabs, and one Terminal entry that holds both shells.

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let dir = '';
let first = '';
let second = '';

test.beforeAll(async () => {
  ({ ctx, base } = await apiCtx());
  dir = mkdtempSync(join(tmpdir(), 'harbor-panel-'));
  const git = (...a: string[]) => execFileSync('git', ['-c', 'user.email=e2e@otto', '-c', 'user.name=e2e', ...a], { cwd: dir });
  writeFileSync(join(dir, 'README.md'), '# harbor\n');
  git('init', '-q', '-b', 'feat/panel');
  git('add', '.');
  git('commit', '-qm', 'init');
  const r = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Harbor panel', root_path: dir } });
  expect(r.ok(), await r.text()).toBeTruthy();
  wsId = (await r.json()).id as string;
  const thread = async (title: string): Promise<string> => {
    const t = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider: 'codex', cwd: dir, title } });
    expect(t.ok(), await t.text()).toBeTruthy();
    return (await t.json()).id as string;
  };
  first = await thread('Keep the reading place');
  second = await thread('Tidy the side panel');
});

test.afterAll(async () => {
  for (const id of [first, second]) if (id) await ctx?.post(`${base}/api/v1/runtime-sessions/${id}/close`).catch(() => {});
  await ctx?.dispose();
  if (dir) rmSync(dir, { recursive: true, force: true });
});

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.addInitScript((id) => {
    if (sessionStorage.getItem('panel-init')) return;
    sessionStorage.setItem('panel-init', '1');
    localStorage.setItem('otto_workspace', id as string);
    localStorage.removeItem('otto_threads_v1');
    localStorage.removeItem('otto_threads_chrome_v1');
  }, wsId);
});

async function open(page: Page, id: string): Promise<void> {
  await page.goto(`/#/threads/${id}`);
  await expect(page.getByTestId(`runtime-thread-${id}`)).toBeVisible({ timeout: 30_000 });
}

test('the title leads the header, then where it runs; the list groups by workspace', async ({ page }) => {
  await open(page, first);
  const crumbs = page.getByTestId('threads-breadcrumb');
  await expect(crumbs).toHaveText(/^\s*Keep the reading place/);
  await expect(page.getByTestId('threads-header-branch')).toHaveText('feat/panel', { timeout: 15_000 });
  const title = (await crumbs.getByRole('button').first().boundingBox())!;
  const where = (await page.getByTestId('threads-header-project').boundingBox())!;
  expect(title.x).toBeLessThan(where.x);

  const side = page.getByTestId('threads-sidebar');
  await expect(side.getByPlaceholder('Find a thread')).toBeVisible();
  const heading = side.getByTestId(`threads-workspace-${wsId}`);
  await expect(heading).toContainText('Harbor panel');
  // Opening the older thread, or folding and unfolding, moves neither row.
  const order = () => side.getByTestId('threads-active-list').locator('[data-testid^="thread-row-"]')
    .evaluateAll((els) => els.map((e) => e.getAttribute('data-testid')));
  const mine = async () => (await order()).filter((id) => id === `thread-row-${first}` || id === `thread-row-${second}`);
  expect(await mine()).toEqual([`thread-row-${second}`, `thread-row-${first}`]);
  await heading.click();
  // Folded, the thread in front of you still shows.
  await expect.poll(mine).toEqual([`thread-row-${first}`]);
  await heading.click();
  await expect.poll(mine).toEqual([`thread-row-${second}`, `thread-row-${first}`]);
});

test('the list starts with search, filter and New thread; its own actions end the filter menu', async ({ page }) => {
  await open(page, first);
  const side = page.getByTestId('threads-sidebar');
  await expect(side.locator('.side-pane-head')).toHaveCount(0);
  await expect(side.getByTestId('threads-new-btn')).toBeVisible();
  // The search row is the pane's first line.
  const top = (await side.boundingBox())!.y;
  expect((await side.getByTestId('threads-search').boundingBox())!.y - top).toBeLessThan(40);

  const filter = side.getByTestId('threads-project-filter');
  await filter.click();
  const pop = page.getByTestId('threads-project-filter-popover');
  await expectFullyInViewport(page, pop, 'filter menu');
  const actions = pop.getByRole('group', { name: 'List actions' });
  for (const name of ['Select threads', 'Add project…', 'Pull requests', 'Threads settings…', 'Usage…', 'Expand all subagents', 'Collapse all subagents', 'Refresh threads and git status', /^Hide Threads/]) {
    await expect(actions.getByRole('button', { name })).toBeAttached();
  }
  await page.keyboard.press('Escape');
  await expect(filter).toBeFocused();

  // Select: on from the menu, off from the bar's Done or Esc.
  await threadListAction(page, 'Select threads');
  const tools = page.getByTestId('threads-select-tools');
  await expect(tools).toBeVisible();
  const mine = side.getByTestId(`thread-row-${first}`).locator('.tr-main');
  await expect(mine).toHaveAttribute('aria-pressed', 'false');
  await mine.click();
  await expect(mine).toHaveAttribute('aria-pressed', 'true');
  await page.keyboard.press('Escape');
  await expect(tools).toHaveCount(0);
});

test('one side panel: Changes, Files, Browser and More, with the details at its foot', async ({ page }) => {
  await open(page, first);
  await expect(page.getByTestId('threads-inspector')).toHaveCount(0);
  const panel = await openThreadPanel(page, 'more');
  await expect(panel.getByRole('tab')).toHaveText([/^\s*Changes/, /^\s*Files/, 'Browser', 'More']);
  const foot = panel.getByTestId('thread-details-card');
  await expect(foot.getByTestId('details-folder')).toContainText('harbor-panel-');
  await expect(foot.getByTestId('details-no-subagents')).toHaveText(/Subagents\s*None/);

  // A row of More opens in place, with one step back to the list.
  const more = panel.getByTestId('threads-surface-launcher');
  await expect(more.getByTestId('threads-surface-pr')).toBeDisabled();
  await more.getByTestId('threads-surface-tasks').click();
  await expect(panel.getByTestId('threads-more-title')).toHaveText('Background tasks');
  await expect(panel.getByTestId('threads-tab-more')).toHaveAttribute('aria-selected', 'true');
  await panel.getByTestId('threads-more-back').click();
  await expect(more).toBeVisible();
  await expect(more.getByTestId('threads-surface-tasks')).toBeFocused();
  // The single keys still work while the list has focus.
  await page.keyboard.press('f');
  await expect(panel.getByTestId('threads-tab-files')).toHaveAttribute('aria-selected', 'true');
  await expect(panel.getByTestId('inspector-files-tab')).toBeVisible({ timeout: 15_000 });
  // A file has the panel's full height: the foot is back with the next tab.
  await expect(foot).toHaveCount(0);
  await panel.getByTestId('threads-tab-changes').click();
  await expect(foot.getByTestId('details-folder')).toBeVisible();
  const [box, whole] = [(await foot.boundingBox())!, (await panel.boundingBox())!];
  expect(box.y, 'the details are the panel\'s foot').toBeGreaterThan(whole.y + whole.height / 2);
  expect(box.y + box.height).toBeLessThanOrEqual(whole.y + whole.height + 1);
  await panel.getByTestId('threads-tab-files').click();
  await expect(foot).toHaveCount(0);

  // The tab and the open panel are remembered.
  await page.reload();
  await expect(page.getByTestId('threads-tab-files')).toHaveAttribute('aria-selected', 'true', { timeout: 30_000 });
  await expectNoHorizontalOverflow(page);
});

test('one Terminal entry holds the thread’s shell and the folder’s', async ({ page }) => {
  await open(page, first);
  await page.getByTestId('threads-thread-menu').click();
  const entry = page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: /^Terminal/ });
  await expect(entry).toHaveCount(1);
  await entry.click();
  const pick = page.getByTestId('terminal-switch');
  await expect(pick).toHaveCount(1, { timeout: 20_000 });
  const shell = pick.getByRole('button', { name: 'This thread' });
  const folder = pick.getByRole('button', { name: 'Folder' });
  await expect(shell).toHaveAttribute('aria-pressed', 'true');
  await folder.click();
  await expect(pick).toHaveCount(1);
  await expect(folder).toHaveAttribute('aria-pressed', 'true');
  await shell.click();
  await expect(shell).toHaveAttribute('aria-pressed', 'true');
});
