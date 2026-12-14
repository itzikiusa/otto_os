// Pair the same synthetic navigation in two production previews. Like
// daily-journey-evidence this is opt-in. No real provider is required.
import { test, expect, type Page } from '@playwright/test';
import { join } from 'node:path';
import { writeFileSync } from 'node:fs';
import { dailyFixture, savedTitle } from './dailyJourneyFixtures';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { apiCtx, seedWorkspace, tempDir } from './seed';

test.skip(!process.env.OTTO_JOURNEY_LABEL, 'requires a paired production preview');
test.use({ serviceWorkers: 'block', reducedMotion: 'reduce', actionTimeout: 10000 });

test.beforeEach(async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 920 });
  await page.addInitScript(() => {
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_rail_expanded', '1');
  });
  await page.route('**/*', route => ['localhost', '127.0.0.1'].includes(new URL(route.request().url()).hostname)
    ? route.fallback() : route.abort());
});

async function capture(page: Page, state: string) {
  await page.screenshot({ path: test.info().outputPath(state + '.png'), animations: 'disabled' });
}

async function roundTrip(page: Page, keyboard: boolean) {
  const route = new URL(page.url()).hash;
  await capture(page, 'selected');
  await page.locator('[data-nav-id="home"]:visible').first().click();
  await expect(page).toHaveURL(/#\/home/);
  await expect(page.getByRole('heading', { name: 'Home' }).first()).toBeVisible();
  if (keyboard) await page.keyboard.press('Meta+Shift+ArrowLeft');
  else await page.getByRole('button', { name: 'Go back', exact: true }).first().click();
  await expect.poll(() => new URL(page.url()).hash).toBe(route);
}

test('route parity · editor reopens the same selected local file after keyboard Back', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Editor');
  await ctx.dispose();
  const root = tempDir('route-parity-');
  const file = join(root, 'selected.txt');
  writeFileSync(file, 'Selected file content\n');
  writeFileSync(join(root, 'another.txt'), 'Other file\n');
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto.ide.agentOpen', '0');
  }, workspace);
  await page.goto('/#/ide?' + new URLSearchParams({ root, file }));
  const editor = page.locator('.ide-editor-area .cm-content:visible').first();
  await expect(editor).toContainText('Selected file content');
  await expect(page).toHaveURL(/#\/ide$/);
  await roundTrip(page, true);
  await expect(page.getByTestId('ide-tabs-strip').locator('.ide-tab.active')).toContainText('selected.txt');
  await expect(editor).toContainText('Selected file content');
  await capture(page, 'returned');
});

test('route parity · selected review keeps the viewed file after Back', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
  await page.goto('/#/git/rep_otto/pr/51');
  const title = page.locator('.prd-title');
  await expect(title).toContainText('VIP program');
  await expect(page).toHaveURL(/#\/git$/);
  const decision = page.getByTestId('pr-primary');
  await expect(decision).toHaveText('Open failed check');
  const files = page.getByRole('tab', { name: 'Files', exact: true });
  await files.press('Enter');
  await expect(page.locator('.dfile-head')).toHaveCount(23);
  const viewed = page.locator('.prd-code').getByRole('checkbox', { name: /viewed/i }).first();
  await viewed.check();
  await expect(viewed).toBeChecked();
  await roundTrip(page, false);
  // The compact header replaces the full title when the diff is scrolled.
  await expect(page.getByRole('region', { name: 'Files in pull request #51' })).toContainText('1/23 viewed');
  await expect(page.locator('.prd-head')).toContainText('VIP program');
  await expect(decision).toHaveText('Open failed check');
  await expect(viewed).toBeChecked();
  await capture(page, 'returned');
});

test('route parity · switching agents preserves separate unsent drafts through keyboard Back', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
  });
  type Fixture = { __mockRuntime: { seed: (r: Record<string, string>) => void; prompts: unknown[] } };
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as Fixture).__mockRuntime?.seed === 'function');
  await page.evaluate(() => {
    const fixture = (window as unknown as Fixture).__mockRuntime;
    fixture.seed({ id: 'rt_first', title: 'Review chapters', provider: 'claude' });
    fixture.seed({ id: 'rt_next', title: 'Edit glossary', provider: 'codex' });
    location.hash = '#/threads/rt_first';
  });
  const composer = (id: string) => page.getByTestId('runtime-thread-' + id).getByTestId('runtime-composer');
  const first = composer('rt_first');
  const next = composer('rt_next');
  await first.fill('Only the chapter review');
  await page.getByTestId('thread-row-rt_next').locator('.tr-main').click();
  await expect(next).toHaveValue('');
  await next.fill('Only the glossary');
  await roundTrip(page, true);
  await expect(next).toHaveValue('Only the glossary');
  await page.getByTestId('thread-row-rt_first').locator('.tr-main').click();
  await expect(first).toHaveValue('Only the chapter review');
  expect(await page.evaluate(() => (window as unknown as Fixture).__mockRuntime.prompts.length)).toBe(0);
  await capture(page, 'returned');
});

test('route parity · database keeps the exact local draft and never reruns a query on Back', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Tables');
  const id = await seedMockDbConnection(ctx, base, workspace, 'Sample shop');
  await ctx.dispose();
  const seen: string[] = [];
  await mockDbRoutes(page, id, { seen });
  await page.addInitScript(w => localStorage.setItem('otto_workspace', w), workspace);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: 'Sample shop' }).dblclick();
  const tree = page.getByRole('tree', { name: 'Schema' });
  await tree.getByRole('button', { name: 'Expand shop' }).click();
  await tree.getByRole('button', { name: 'Expand Tables' }).first().click();
  await tree.locator('.node-label', { hasText: /^orders/ }).first().click({ button: 'right' });
  await page.locator('.ctx-item', { hasText: /Select Rows/ }).click();
  const query = 'SELECT * FROM `shop`.`orders`';
  await expect.poll(() => seen).toEqual([query]);
  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toHaveText(query);
  const draft = query + ' WHERE id = 42';
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(draft);
  await expect(editor).toHaveText(draft);
  await roundTrip(page, true);
  await expect(editor).toHaveText(draft);
  expect(seen).toEqual([query]);
  await capture(page, 'returned');
});

test('route parity · Back restores the saved report without a new request to run a check', async ({ page }) => {
  const state = await dailyFixture(page, 'draft');
  const row = page.getByText(savedTitle, { exact: true }).first();
  await expect(row).toBeVisible();
  await roundTrip(page, false);
  await expect(row).toBeVisible();
  expect(state.writes).toEqual([]);
  await capture(page, 'returned');
});
