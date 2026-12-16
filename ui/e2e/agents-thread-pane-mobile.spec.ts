import { test, expect, type APIRequestContext } from '@playwright/test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectFullyInViewport } from './helpers';

// Phone (spec A2 + A6): a thread row in the Agents list pushes the full-height
// chat (the Threads conversation + composer); Back returns to the list.

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let dir = '';
let threadId = '';
const SHOTS = process.env.OTTO_E2E_SHOTS;

test.beforeEach(async ({ page }, info) => {
  test.skip(!['iphone-portrait', 'android-phone'].includes(info.project.name), 'phone projects');
  ({ ctx, base } = await apiCtx());
  dir = mkdtempSync(join(tmpdir(), 'otto-e2e-thread-pane-m-'));
  const w = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Thread Pane Phone', root_path: dir } });
  expect(w.ok(), await w.text()).toBeTruthy();
  wsId = (await w.json()).id as string;
  const t = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider: 'codex', cwd: dir, title: 'Nesta chat' } });
  expect(t.ok(), await t.text()).toBeTruthy();
  threadId = (await t.json()).id as string;
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '0');
  }, wsId);
});

test.afterEach(async () => {
  if (threadId) await ctx.post(`${base}/api/v1/runtime-sessions/${threadId}/close`).catch(() => {});
  await ctx?.dispose();
  if (dir) rmSync(dir, { recursive: true, force: true });
});

test('a thread row pushes the full-height chat; Back returns to the list', async ({ page }, info) => {
  await page.goto('/#/agents');
  const row = page.getByTestId(`agents-row-${threadId}`);
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.tap();
  const pane = page.getByTestId(`thread-pane-${threadId}`);
  await expect(pane).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('agents-inbox')).toBeHidden();
  // One header row: the chat pane's header (‹ Sessions … Side panel), no shell bar.
  await expect(page.locator('.mtopbar')).toHaveCount(0);
  await expect(pane.getByTestId('open-side-panel')).toBeVisible();
  const thread = pane.getByTestId(`runtime-thread-${threadId}`);
  await expect(thread).toBeVisible({ timeout: 30_000 });
  await expect(thread.getByTestId('runtime-composer')).toBeVisible();
  // A temporary path used to squeeze the status into “I…” even for a short title.
  await expect(pane.locator('.tpane-where')).toHaveCount(0);
  for (const label of [pane.getByTestId('pane-status'), pane.locator('.tpane-title')]) {
    await expect(label).toBeVisible();
    await expect.poll(() => label.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  }
  // Full height: the pane fills the space under the app bar.
  const vp = page.viewportSize()!;
  expect((await pane.boundingBox())!.height).toBeGreaterThan(vp.height * 0.6);
  const back = page.getByTestId('agents-back-to-list');
  expect((await back.boundingBox())!.height).toBeGreaterThanOrEqual(40);
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/agents-thread-pane-${info.project.name}.png` });
  await back.tap();
  await expect(page.getByTestId('agents-inbox')).toBeVisible();
  await row.tap();
  await expect(pane).toBeVisible({ timeout: 30_000 });
  await page.goBack();
  await expect(page.getByTestId('agents-inbox')).toBeVisible();
});

test('on a narrow phone an approval keeps the chat title and status readable without shifting the conversation', async ({ page }, info) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto('/#/agents');
  await page.getByTestId(`agents-row-${threadId}`).tap();
  const pane = page.getByTestId(`thread-pane-${threadId}`);
  const composer = pane.getByTestId('runtime-composer');
  await expect(composer).toBeVisible({ timeout: 30_000 });
  const title = pane.locator('.tpane-title');
  const status = pane.getByTestId('pane-status');
  const head = pane.locator('.tpane-head');
  const before = await head.boundingBox();
  await composer.fill('ask');
  await pane.getByTestId('runtime-send').tap();
  const dock = pane.getByTestId('runtime-attention');
  await expect(dock).toHaveAttribute('data-kind', 'approval');
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/approval-${info.project.name}.png`, scale: 'css' });
  for (const label of [title, status]) {
    await expectFullyInViewport(page, label);
    await expect.poll(() => label.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  }
  await expect(status).toHaveText('Approval');
  await expectFullyInViewport(page, pane.getByTestId('open-side-panel'));
  expect(await head.boundingBox()).toEqual(before);
  await dock.getByTestId('runtime-dock-accept').tap();
  await expect(status).toHaveText('Idle');
  expect(await head.boundingBox()).toEqual(before);
});

// ‹ returns to the list without a new history entry: the system Back from
// the list then leaves Agents instead of walking back into the session.
test('‹ steps back to the list; the system Back then leaves Agents', async ({ page }) => {
  await page.goto('/#/settings');
  await expect(page.locator('body')).toBeVisible();
  await page.evaluate(() => (location.hash = '#/agents'));
  const row = page.getByTestId(`agents-row-${threadId}`);
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.tap();
  const pane = page.getByTestId(`thread-pane-${threadId}`);
  await expect(pane).toBeVisible({ timeout: 30_000 });
  await page.getByTestId('agents-back-to-list').tap();
  await expect(page.getByTestId('agents-inbox')).toBeVisible();
  await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/agents');
  await page.goBack();
  await expect.poll(() => page.evaluate(() => location.hash)).toMatch(/^#\/settings/);
  // The shell retains the Agents page across navigation. Only Settings
  // should be visible and the parked thread must not hold focus.
  await expect(pane).toBeHidden();
  await expect(pane.locator(':focus')).toHaveCount(0);
});

// A terminal agent session's conversation is reachable on a phone: the
// Terminal ⇄ Chat switch folds out of the narrow header into its ⋯ menu.
test('a terminal agent session reaches its chat from the pane ⋯ on a phone', async ({ page }) => {
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Pirlo agent', cwd: dir, meta: { origin: 'e2e', nested_provider: 'claude' } },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  const id = (await r.json()).id as string;
  try {
    await page.goto(`/#/agents/${id}`);
    const pane = page.locator(`[data-pane-key][data-session="${id}"]`);
    await expect(pane).toBeVisible({ timeout: 30_000 });
    await pane.getByRole('button', { name: /^More…/ }).tap();
    await page.getByRole('menuitem', { name: 'Show the chat' }).tap();
    // The chat itself is what shows, not only the menu's label.
    await expect(pane.locator('.conv')).toBeVisible();
    await expect(pane.locator('.term-host')).toHaveCount(0);
    await pane.getByRole('button', { name: /^More…/ }).tap();
    await expect(page.getByRole('menuitem', { name: 'Show the terminal' })).toBeVisible();
    const manage = page.getByRole('menuitem', { name: 'Manage session' });
    await manage.scrollIntoViewIfNeeded();
    await manage.tap();
    const submenu = page.getByRole('menu', { name: 'Manage session' });
    await expectFullyInViewport(page, submenu, 'session actions on touch');
    await expect(submenu.getByRole('menuitem', { name: 'Restart session' })).toBeVisible();
  } finally {
    await ctx.delete(`${base}/api/v1/sessions/${id}`).catch(() => {});
  }
});
