import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, openThreadPanel } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Thread details: the header says the project and branch beside the title and
// carries the one git action the checkout is ready for; the right panel's foot
// (ThreadDetailsCard.svelte) has the folder (Open in ▾), the context and the
// thread's subagents, and folds to one line (remembered) from ⋯ › View.
// Real structured threads on the isolated daemon: Claude via otto-fake-claude
// (`agent <s>` runs a background subagent), Codex via otto-fake-codex.
// ─────────────────────────────────────────────────────────────────────────────

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let dir = '';
const git = (...a: string[]): string => execFileSync('git', ['-c', 'user.email=e2e@otto', '-c', 'user.name=e2e', ...a], { cwd: dir }).toString();

test.beforeAll(async () => {
  const c = await apiCtx();
  ctx = c.ctx;
  base = c.base;
  dir = mkdtempSync(join(tmpdir(), 'harbor-'));
  writeFileSync(join(dir, 'README.md'), '# harbor\n');
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'e2e@otto');
  git('config', 'user.name', 'e2e');
  git('add', '.');
  git('commit', '-qm', 'init');
  git('checkout', '-qb', 'feat/offline-sync');
  writeFileSync(join(dir, 'queue.ts'), 'export const queue = [];\nexport const drain = () => queue.shift();\n');
  const r = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Harbor', root_path: dir } });
  expect(r.ok(), await r.text()).toBeTruthy();
  wsId = (await r.json()).id as string;
});

test.afterAll(async () => {
  if (ctx && wsId) {
    const rows = (await (await ctx.get(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`)).json()) as { id: string }[];
    for (const s of rows) await ctx.post(`${base}/api/v1/runtime-sessions/${s.id}/close`).catch(() => {});
  }
  await ctx?.dispose();
  if (dir) rmSync(dir, { recursive: true, force: true });
});

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  await page.addInitScript((id) => {
    if (sessionStorage.getItem('details-init')) return;
    sessionStorage.setItem('details-init', '1');
    localStorage.setItem('otto_workspace', id as string);
    localStorage.removeItem('otto_threads_v1');
    localStorage.removeItem('otto_threads_chrome_v1');
  }, wsId);
});

async function thread(provider: 'claude' | 'codex', title: string): Promise<string> {
  const created = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider, cwd: dir, title } });
  expect(created.ok(), await created.text()).toBeTruthy();
  return (await created.json()).id as string;
}

const overlaps = (a: { x: number; y: number; width: number; height: number }, b: typeof a): boolean =>
  a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;

async function shots(page: Page, name: string): Promise<void> {
  const dirOut = process.env.THRC_SHOTS;
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: dirOut ? `${dirOut}/${name}-${scheme}.png` : test.info().outputPath(`${name}-${scheme}.png`), animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

test('the header leads with the title, the panel’s foot has the details, and lists its subagents', async ({ page }) => {
  test.setTimeout(150_000);
  await page.setViewportSize({ width: 1600, height: 1000 });
  const id = await thread('claude', 'Sync offline edits on reconnect');
  await page.goto(`/#/threads/${id}`);
  const conv = page.getByTestId(`runtime-thread-${id}`);
  await expect(conv).toBeVisible({ timeout: 30_000 });

  // Header: the title first, then where it runs, and the one git action (a
  // dirty checkout → Commit).
  const crumbs = page.getByTestId('threads-breadcrumb');
  await expect(crumbs).toHaveText(/^\s*Sync offline edits on reconnect/);
  await expect(crumbs.getByTestId('threads-header-project')).toContainText('harbor-');
  await expect(crumbs.getByTestId('threads-header-branch')).toHaveText('feat/offline-sync', { timeout: 15_000 });
  expect(await crumbs.evaluate((el) => getComputedStyle(el).fontSize)).toBe('15px');
  const gitAction = page.getByTestId('threads-git-action');
  await expect(gitAction).toHaveAttribute('data-kind', 'commit');
  await expect(gitAction).toHaveText('Commit…');

  // The panel is closed until asked for; its foot has the folder, and Changes
  // counts what is not committed.
  const card = page.getByTestId('thread-details-card');
  await expect(card).toHaveCount(0);
  const panel = await openThreadPanel(page, 'changes');
  await expect(panel.getByText(/^Not committed/).first()).toBeVisible();
  await expect(panel.getByRole('tabpanel', { name: /^Changes/ })).toContainText('+2');
  // A new file is "A", a plain letter, as in Git; the word behind it is Untracked.
  const letter = panel.getByRole('button', { name: /^Untracked queue\.ts/ }).locator('.tch-kind');
  await expect(letter).toHaveText('A');
  await expect(letter).toHaveAttribute('title', 'Untracked');
  expect(await letter.evaluate((el) => getComputedStyle(el).borderTopWidth)).toBe('0px');
  await shots(page, 'details-changes');
  await openThreadPanel(page, 'more');
  await expect(card).toHaveCount(1);
  await expect(card.getByTestId('details-folder')).toContainText('harbor-');
  await expectFullyInViewport(page, card, 'thread details');

  // Open in ▾ carries the project scripts (moved off the card).
  await card.getByTestId('details-open-in').click();
  const menu = page.locator('.ctx-menu');
  await expectFullyInViewport(page, menu, 'Open in menu');
  for (const name of ['Files', 'Git', 'Terminal', 'Copy path', 'Add project script…']) await expect(menu.getByRole('menuitem', { name })).toBeVisible();
  await page.keyboard.press('Escape');

  // A running background subagent shows under "Subagents · 1 working" with its time.
  const composer = conv.getByTestId('runtime-composer');
  await composer.fill('agent 120');
  await composer.press('Enter');
  await expect(conv.getByText("I'm waiting for the PR sweep to come back.")).toBeVisible({ timeout: 20_000 });
  const subs = card.getByTestId('details-subagents');
  await expect(subs).toContainText('Subagents · 1 working');
  const sub = subs.getByTestId('details-subagent');
  await expect(sub).toHaveAttribute('data-word', 'Working');
  await expect(sub).toContainText(/PR sweep\s*Working\s*·\s*\d+ s\b/);

  // Nothing in the conversation runs under the panel.
  const panelBox = (await panel.boundingBox())!;
  for (const el of [conv.getByText('agent 120', { exact: true }), conv.getByText("I'm waiting for the PR sweep to come back."), composer]) {
    expect(overlaps((await el.boundingBox())!, panelBox), 'a message runs under the panel').toBe(false);
  }
  await shots(page, 'details-desktop');

  // A turn's own subagent has no thread of its own (its row is in the
  // timeline): its row here opens its live activity in the same panel.
  await expect(sub.getByTestId('agents-tasks-stop')).toBeVisible();
  await sub.getByRole('button', { name: /^PR sweep Working/ }).click();
  await expect(page.getByTestId('thread-details-card')).toHaveCount(1);
  await expect(panel.getByTestId('thread-details-card')).toBeVisible();
  // Under the running worker the foot folds the roster; it opens without
  // leaving that worker.
  await expect(panel.getByRole('tabpanel', { name: 'PR sweep' })).toContainText('Working');
  await expect(panel.getByTestId('threads-more-title')).toHaveText('PR sweep');
  await expect(panel.getByTestId('details-subagent')).toHaveCount(0);
  await panel.getByTestId('details-subagents-cap').click();
  await expect(panel.getByTestId('details-subagent')).toContainText('PR sweep');
  const workerWidth = (await panel.boundingBox())!.width;
  await shots(page, 'details-panel');

  // Changes is wide enough for a diff, the conversation beside it, and the
  // panel keeps its one width.
  await page.getByTestId('threads-tab-changes').click();
  await expect(panel.getByRole('tabpanel', { name: /^Changes/ })).toBeVisible();
  await expect(panel.getByTestId('details-folder')).toBeVisible();
  await expect(panel.getByTestId('details-subagent')).toHaveCount(0);
  expect((await panel.boundingBox())!.width).toBeGreaterThanOrEqual(480);
  expect((await panel.boundingBox())!.width).toBe(workerWidth);
  expect((await conv.boundingBox())!.width).toBeGreaterThanOrEqual(600);

  // Commit over the thread: Git's changes panel in a sheet, everything staged,
  // the message, Commit. The action then moves on — with no remote there is
  // no next step, so the button goes (never a dead one) and Changes says so.
  await gitAction.click();
  const sheet = page.getByTestId('thread-commit-sheet');
  await expect(sheet).toBeVisible();
  await expect(page.getByRole('dialog')).toContainText('Commit to feat/offline-sync');
  await expect(sheet.getByText('Nothing staged yet.')).toHaveCount(0);
  // Pull from the sheet, without leaving the thread (no remote here: disabled, says why).
  await expect(sheet.getByTestId('git-verbs-sync').getByRole('button', { name: /^Pull\b/ })).toBeVisible();
  await expect(conv).toBeAttached();
  await shots(page, 'details-commit-sheet');
  await sheet.getByLabel('Commit summary').fill('Queue offline edits');
  await sheet.locator('.wc-commit').click();
  await expect(sheet).toHaveCount(0, { timeout: 20_000 });
  expect(git('log', '-1', '--format=%s').trim()).toBe('Queue offline edits');
  await expect(gitAction).toHaveCount(0, { timeout: 20_000 });
  await expect(panel.getByRole('tabpanel', { name: /^Changes/ })).toContainText('Nothing to commit');

  // Folded to one line and remembered; ⋯ › View › Thread details does both ways.
  const toggleDetails = async () => {
    await page.getByTestId('threads-thread-menu').click();
    await page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true }).click();
    await page.locator('.ctx-submenu').getByRole('menuitemcheckbox', { name: 'Thread details' }).click();
  };
  await toggleDetails();
  await expect(card.getByTestId('details-summary')).toBeVisible();
  await expect(card.getByTestId('details-folder')).toHaveCount(0);
  await page.reload();
  await expect(conv).toBeVisible({ timeout: 30_000 });
  await openThreadPanel(page, 'changes');
  await expect(card.getByTestId('details-summary')).toBeVisible();
  await expect(card.getByTestId('details-folder')).toHaveCount(0);
  // A file has the panel's full height: no foot there, not even the line.
  await openThreadPanel(page, 'files');
  await expect(card).toHaveCount(0);
  await openThreadPanel(page, 'browser');
  await expect(card.getByTestId('details-summary')).toBeVisible();
  await openThreadPanel(page, 'changes');
  await toggleDetails();
  await expect(card.getByTestId('details-folder')).toBeVisible();
  // With the panel closed the same row opens it.
  await page.getByTestId('open-side-panel').click();
  await expect(card).toHaveCount(0);
  await toggleDetails();
  await expect(card.getByTestId('details-folder')).toBeVisible();

  // A narrower window: the same one panel, open or closed as a whole.
  await page.setViewportSize({ width: 1300, height: 900 });
  await openThreadPanel(page, 'changes');
  await expect(page.getByTestId('threads-inspector').getByTestId('thread-details-card')).toBeVisible();
  await page.getByTestId('open-side-panel').click();

  // Phone: the drawer's foot has it, with the branch the header has no room for.
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByTestId('thread-details-card')).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
  await page.getByTestId('open-side-panel').click();
  const drawerCard = page.getByTestId('thread-details-card');
  await expect(drawerCard).toBeVisible();
  await expect(drawerCard.getByTestId('details-branch')).toContainText('feat/offline-sync');
  await expect(drawerCard.getByTestId('details-changes')).toHaveText('No changes');
  await expectFullyInViewport(page, drawerCard, 'thread details (phone drawer)');
  await expectNoHorizontalOverflow(page);
  await shots(page, 'details-phone');
});

test('a Codex thread gets the same details; with no subagents they say None', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1000 });
  const id = await thread('codex', 'Codex details');
  await page.goto(`/#/threads/${id}`);
  const conv = page.getByTestId(`runtime-thread-${id}`);
  await expect(conv).toBeVisible({ timeout: 30_000 });
  const composer = conv.getByTestId('runtime-composer');
  await composer.fill('hello');
  await composer.press('Enter');
  await expect(conv.getByText('hello').last()).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('threads-header-branch')).toHaveText('feat/offline-sync', { timeout: 15_000 });
  await openThreadPanel(page, 'more');
  const card = page.getByTestId('thread-details-card');
  await expect(card).toBeVisible();
  await expect(card.getByTestId('details-subagents')).toHaveCount(0);
  await expect(card.getByTestId('details-no-subagents')).toHaveText(/Subagents\s*None/);
  // The new-thread stage has the same details for the draft's folder.
  await page.goto('/#/threads/new');
  await expect(page.getByTestId('new-thread-stage')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('thread-details-card')).toBeVisible();
  await shots(page, 'details-stage');
});
