import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, seedShellSession } from './seed';
import { openPage, expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// The Side panel has a page or status-bar toggle, a shared tab strip and a
// picker that reflects the current route. Files keeps its own navigation.
// Git owns the shared folder picker outside agents.

let wsA = '';
let root = '';
let root2 = '';
// Unique per worker: every worker seeds its own second workspace.
const otherWs = `Side panel other ${process.pid}-${Date.now().toString(36)}`;

test.beforeAll(async () => {
  const a = await apiCtx();
  wsA = await seedWorkspace(a.ctx, a.base);
  const list = (await (await a.ctx.get(`${a.base}/api/v1/workspaces`)).json()) as { id: string; root_path: string }[];
  root = list.find((w) => w.id === wsA)!.root_path;
  mkdirSync(join(root, 'src', 'lib'), { recursive: true });
  writeFileSync(join(root, 'README.md'), '# Side panel e2e\n');
  writeFileSync(join(root, '.env.example'), 'KEY=value\n');
  writeFileSync(join(root, 'src', 'lib', 'util.ts'), 'export const x = 1;\n');
  await seedShellSession(a.ctx, a.base, wsA);
  // A second workspace: its folder is offered by the folder bar's menu.
  const ws2 = await seedWorkspace(a.ctx, a.base, otherWs);
  const all = (await (await a.ctx.get(`${a.base}/api/v1/workspaces`)).json()) as { id: string; root_path: string }[];
  root2 = all.find((w) => w.id === ws2)!.root_path;
  writeFileSync(join(root2, 'OTHER.md'), '# other\n');
  await a.ctx.dispose();
});

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((wsId) => {
    // Only on the first load: later reloads must see what the page persisted.
    if (sessionStorage.getItem('rp-seeded')) return;
    sessionStorage.setItem('rp-seeded', '1');
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_right_open', '0');
    localStorage.setItem('otto_right_tab', 'git');
    localStorage.setItem('otto_right_width', '300');
  }, wsA);
});

const toggle = (page: Page) => page.getByRole('button', { name: 'Side panel', exact: true });
const selected = (page: Page) => page.getByTestId('rpanel-tabs').getByRole('tab', { selected: true });
const choice = (page: Page, name: string) => page.getByRole('menuitemcheckbox', { name: new RegExp('^' + name + '( |$)') });
const currentFolder = (page: Page) => page.locator('.rpanel').getByRole('navigation', { name: 'Folder path' })
  .locator('[aria-current="location"]');

async function pick(page: Page, name: string) {
  await page.getByTestId('rpanel-add-tab').click();
  await choice(page, name).click();
  await expect(selected(page)).toHaveAccessibleName(name);
}

async function widthAction(page: Page, name: string) {
  await page.getByTestId('rpanel-more').click();
  await page.getByRole('menuitem', { name, exact: true }).click();
}

test('expanded panel reserves main content in the actual row and restores its width', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('otto_rail_expanded', '1'));
  await openPage(page, 'home');
  await toggle(page).click();
  const row = page.locator('.primary-row');
  const center = row.locator('[data-shell-center]');
  const panel = row.locator('.rpanel');
  const handle = panel.getByRole('separator', { name: /Resize the Side panel/i });
  await widthAction(page, 'Expand panel');
  await expect.poll(() => center.evaluate((el) => el.clientWidth)).toBe(360);
  const max = await row.evaluate((el) => el.clientWidth - 360);
  await expect(handle).toHaveAttribute('aria-valuemax', String(max));
  await expect(handle).toHaveAttribute('aria-valuenow', String(max));
  await widthAction(page, 'Restore panel width');
  await expect(panel).toHaveCSS('width', '300px');
  await widthAction(page, 'Reset panel width');
  await expect(panel).toHaveCSS('width', '440px');
});

test('split panel drag starts at the visible edge and keeps a draft when the row narrows', async ({ page }) => {
  await page.setViewportSize({ width: 2280, height: 900 });
  await page.addInitScript(() => {
    if (window.top !== window) return;
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.setItem('otto_side_pane', JSON.stringify({ route: 'connections', share: 0.5, placement: 'trailing' }));
  });
  await openPage(page, 'home');
  await expect(page.getByTestId('split-divider')).toBeVisible();
  await toggle(page).click();
  await pick(page, 'Notes');
  const panel = page.locator('.rpanel');
  const notes = panel.getByRole('textbox', { name: 'Workspace notes' });
  await notes.fill('Keep this draft on resize');
  const handle = panel.getByRole('separator', { name: /Resize the Side panel/i });
  await handle.press('End');
  const max = await page.locator('.primary-row').evaluate((el) => Math.floor(el.clientWidth * 0.6));
  await expect(handle).toHaveAttribute('aria-valuemax', String(max));
  await expect(handle).toHaveAttribute('aria-valuenow', String(max));
  await expect(panel).toHaveCSS('width', max + 'px');
  const box = (await handle.boundingBox())!;
  await page.mouse.move(box.x + 3, box.y + 80);
  await page.mouse.down();
  await page.mouse.move(box.x + 35, box.y + 80);
  await page.mouse.up();
  await expect(panel).toHaveCSS('width', max - 32 + 'px');
  await expect(handle).toHaveAttribute('aria-valuenow', String(max - 32));
  await page.setViewportSize({ width: 1240, height: 800 });
  await expect(page.getByRole('dialog', { name: 'Side panel' })).toBeVisible();
  await expect(notes).toHaveValue('Keep this draft on resize');
  await expectNoHorizontalOverflow(page);
  await page.setViewportSize({ width: 2280, height: 900 });
  await expect(panel).toHaveCSS('width', max - 32 + 'px');
  await expect(notes).toHaveValue('Keep this draft on resize');
});

test('workspace picker, single header, stable geometry and saved panel state across pages', async ({ page }) => {
  await openPage(page, 'home');
  const panel = page.locator('.rpanel');
  await expect(panel).toHaveCount(0);
  await expect(toggle(page)).toHaveAttribute('aria-expanded', 'false');
  await toggle(page).click();
  await expect(toggle(page)).toHaveAttribute('aria-expanded', 'true');
  await expect(selected(page)).toHaveAccessibleName('Git');
  const rootName = root.split('/').at(-1)!;
  await expect(panel.locator('.folder-btn')).toContainText(rootName);
  await expect(panel.locator('.folder-btn')).toContainText('workspace');
  await page.getByTestId('rpanel-add-tab').click();
  for (const name of ['Git', 'Files', 'Notes', 'Browser', 'API', 'Info']) await expect(choice(page, name)).toBeVisible();
  for (const name of ['Session', 'Activity', 'Outputs', 'Canvas']) await expect(choice(page, name)).toHaveCount(0);
  await choice(page, 'Files').click();
  await expect(selected(page)).toHaveAccessibleName('Files');
  await expect(currentFolder(page)).toHaveText(rootName);
  await expect(panel.getByRole('tablist', { name: 'Open panels' })).toHaveCount(1);
  await expectFullyInViewport(page, panel.getByTestId('open-side-panel'));
  await expectFullyInViewport(page, page.getByTestId('rpanel-more'));
  await page.getByTestId('rpanel-more').click();
  const expand = page.getByRole('menuitem', { name: 'Expand panel' });
  await expect(expand).toBeVisible();
  await expectFullyInViewport(page, expand);
  await page.keyboard.press('Escape');
  await expectNoHorizontalOverflow(page);
  const before = (await panel.boundingBox())!;
  expect(before.width).toBeCloseTo(300, 0);
  await pick(page, 'Notes');
  await expect(panel.getByRole('textbox', { name: 'Workspace notes' })).toBeVisible();
  const after = (await panel.boundingBox())!;
  expect(after.x).toBeCloseTo(before.x, 1);
  expect(after.width).toBeCloseTo(before.width, 1);
  await panel.getByTestId('open-side-panel').click();
  await expect(panel).toHaveCount(0);
  await expect(toggle(page)).toHaveAttribute('aria-expanded', 'false');
  await expect(toggle(page)).toBeFocused();
  await toggle(page).click();
  await expect(selected(page)).toHaveAccessibleName('Notes');
  await page.getByTestId('rpanel-tab-files').click();
  await expect(selected(page)).toHaveAccessibleName('Files');
  await page.reload();
  await expect(selected(page)).toHaveAccessibleName('Files');
  expect((await panel.boundingBox())!.width).toBeCloseTo(before.width, 1);
  expect(await page.evaluate(() => [localStorage.getItem('otto_right_open'), localStorage.getItem('otto_right_tab')])).toEqual(['1', 'files']);
  await page.screenshot({ path: test.info().outputPath('side-panel-files-home.png') });

  await openPage(page, 'api');
  await page.getByTestId('rpanel-add-tab').click();
  await expect(choice(page, 'Git')).toBeVisible();
  await expect(choice(page, 'API')).toHaveCount(0);
});

test('Files: folder navigation (up, crumbs, typed path, hidden toggle, open folder)', async ({ page }) => {
  await openPage(page, 'home');
  await toggle(page).click();
  await pick(page, 'Files');
  const panel = page.locator('.rpanel');
  const crumbs = panel.getByRole('navigation', { name: 'Folder path' });
  const current = crumbs.locator('[aria-current="location"]');
  const rootName = root.split('/').at(-1)!;
  await expect(current).toHaveText(rootName);
  await expect(panel.locator('.tree-row', { hasText: 'README.md' })).toBeVisible();
  await expect(panel.locator('.tree-row', { hasText: '.env.example' })).toBeVisible();

  // Hidden toggle.
  const hidden = panel.getByRole('button', { name: 'Show hidden files' });
  await expect(hidden).toHaveAttribute('aria-pressed', 'true');
  await hidden.click();
  await expect(panel.locator('.tree-row', { hasText: '.env.example' })).toHaveCount(0);
  await hidden.click();
  await expect(panel.locator('.tree-row', { hasText: '.env.example' })).toBeVisible();

  // Open a folder as the root, then Up and Back/Forward.
  await panel.locator('.tree-item', { hasText: 'src' }).hover();
  await panel.getByRole('button', { name: 'Open folder src' }).click();
  await expect(current).toHaveText('src');
  await expect(panel.locator('.tree-row', { hasText: 'lib' })).toBeVisible();
  await panel.getByRole('button', { name: 'Up one folder' }).click();
  await expect(current).toHaveText(rootName);
  await panel.getByRole('button', { name: 'Back', exact: true }).click();
  await expect(current).toHaveText('src');
  await panel.getByRole('button', { name: 'Forward', exact: true }).click();
  await expect(current).toHaveText(rootName);

  // Typed path (relative to the shown folder).
  await panel.getByRole('button', { name: 'Folder actions' }).click();
  await page.getByRole('menuitem', { name: 'Type a path…' }).click();
  const input = panel.getByRole('textbox', { name: /Go to folder/ });
  await input.fill('src/lib');
  await input.press('Enter');
  await expect(current).toHaveText('lib');
  await expect(panel.locator('.tree-row', { hasText: 'util.ts' })).toBeVisible();

  // A breadcrumb jumps back up; "Back to <root>" follows the panel's folder again.
  await crumbs.getByRole('button', { name: 'src', exact: true }).click();
  await expect(current).toHaveText('src');
  await panel.getByRole('button', { name: 'Folder actions' }).click();
  await page.getByRole('menuitem', { name: `Back to ${rootName}` }).click();
  await expect(current).toHaveText(rootName);

  // The preview still opens beside the tree.
  await panel.locator('.tree-row', { hasText: 'README.md' }).click();
  await expect(panel.locator('.viewer-name-text')).toHaveText('README.md');
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: test.info().outputPath('side-panel-files-nav.png') });
});

test('session choices and working folder follow the active agent', async ({ page }) => {
  await openPage(page, 'agents');
  await page.getByRole('button', { name: /E2E Shell/ }).first().click();
  await toggle(page).click();
  await page.getByTestId('rpanel-add-tab').click();
  for (const name of ['Session', 'Activity', 'Outputs', 'Canvas', 'Info']) await expect(choice(page, name)).toBeVisible();
  await choice(page, 'Files').click();
  await expect(currentFolder(page)).toHaveText('tmp', { timeout: 15_000 });
  await pick(page, 'Git');
  await expect(page.locator('.rpanel-folder')).toHaveCount(0);
  await pick(page, 'Session');
  await expect(page.getByTestId('details-folder')).toContainText('tmp', { timeout: 15_000 });
  await pick(page, 'Activity');
  await openPage(page, 'home');
  await expect(selected(page)).toHaveAccessibleName('Git');
  await expect(page.getByTestId('rpanel-tab-activity')).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.getItem('otto_right_tab'))).toBe('activity');
});

test('API tab (narrow): full URL preview, params rows keep × on the row, light and dark', async ({ page }) => {
  await openPage(page, 'home');
  await toggle(page).click();
  await pick(page, 'API');
  const panel = page.locator('.rpanel');
  expect((await panel.boundingBox())!.width).toBeCloseTo(300, 0);
  await panel.getByRole('textbox', { name: 'Request URL' }).fill('https://api.example.invalid/games/attribute/get/1.0/list');
  await expect(panel.locator('.picker-label')).toHaveText('/games/attribute/get/1.0/list');
  const params: [string, string][] = [['type', 'FEATURE'], ['page', '0'], ['size', '100'], ['sort', 'name'], ['order', 'asc'], ['q', 'a b&c']];
  for (const [k, v] of params) {
    await panel.getByRole('button', { name: /Add param/ }).click();
    await panel.getByRole('textbox', { name: 'Parameter name' }).last().fill(k);
    await panel.getByRole('textbox', { name: 'Value' }).last().fill(v);
  }
  // Untick the last one: it drops out of the URL.
  await panel.getByRole('checkbox', { name: 'Send q' }).uncheck();
  await panel.locator('summary', { hasText: 'Full URL' }).click();
  const full = panel.getByTestId('api-full-url');
  await expect(full).toBeVisible();
  await expect(full).toHaveText('https://api.example.invalid/games/attribute/get/1.0/list?type=FEATURE&page=0&size=100&sort=name&order=asc');
  await panel.getByRole('checkbox', { name: 'Send q' }).check();
  await expect(full).toHaveText(/&order=asc&q=a\+b%26c$/);
  await expectFullyInViewport(page, panel.getByRole('button', { name: 'Copy the full URL' }));
  // The URL box wraps inside the panel instead of widening it.
  const box = (await full.boundingBox())!;
  const panelBox = (await panel.boundingBox())!;
  expect(box.x + box.width).toBeLessThanOrEqual(panelBox.x + panelBox.width + 0.5);
  // Every row keeps its checkbox, key, value and × on one line.
  const rows = panel.locator('.kv-row');
  for (let i = 0; i < (await rows.count()); i++) {
    const row = rows.nth(i);
    const key = (await row.getByRole('textbox', { name: 'Parameter name' }).boundingBox())!;
    const x = (await row.getByRole('button', { name: /^Remove parameter / }).boundingBox())!;
    expect(Math.abs(x.y + x.height / 2 - (key.y + key.height / 2))).toBeLessThan(4);
  }
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: test.info().outputPath('side-panel-api-light.png') });
  await page.evaluate(() => {
    localStorage.setItem('otto_scheme', 'dark');
    window.dispatchEvent(new StorageEvent('storage', { key: 'otto_scheme' }));
  });
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.screenshot({ path: test.info().outputPath('side-panel-api-dark.png') });
});

test('Files follows the panel folder: a pick re-roots a browsed tree; a vanished pick offers the workspace folder', async ({ page }) => {
  await openPage(page, 'home');
  await toggle(page).click();
  await pick(page, 'Files');
  const panel = page.locator('.rpanel');
  const current = panel.getByRole('navigation', { name: 'Folder path' }).locator('[aria-current="location"]');
  const rootName = root.split('/').at(-1)!;
  const otherName = root2.split('/').at(-1)!;
  await expect(current).toHaveText(rootName);
  // Browse away (Up), then pick another folder in the folder bar.
  await panel.getByRole('button', { name: 'Up one folder' }).click();
  await expect(current).not.toHaveText(rootName);
  await page.getByTestId('rpanel-tab-git').click();
  await panel.locator('.folder-btn').click();
  // A long, filterable menu (the shared test daemon holds many workspaces).
  const menu = page.locator('.ctx-menu');
  const find = menu.getByPlaceholder('Find a repository or workspace');
  if (await find.count()) await find.fill(otherWs);
  await menu.getByRole('menuitemcheckbox', { name: new RegExp(otherWs) }).and(page.getByTitle(root2, { exact: true })).click();
  await expect(panel.locator('.folder-btn')).toContainText(otherName);
  await page.getByTestId('rpanel-tab-files').click();
  await expect(current).toHaveText(otherName);
  await expect(panel.locator('.tree-row', { hasText: 'OTHER.md' })).toBeVisible();
  // A fresh Back/Forward history for the new folder.
  await expect(panel.getByRole('button', { name: 'Back', exact: true })).toBeDisabled();
  // The picked folder disappears: the bar says so and offers the workspace's.
  await page.getByTestId('rpanel-tab-git').click();
  expect(root2.split('/').at(-1)).toMatch(/^otto-e2e-ws-[A-Za-z0-9]+$/);
  rmSync(root2, { recursive: true, force: true });
  await page.reload();
  await expect(panel.locator('.folder-missing')).toContainText('Not found');
  await panel.getByRole('button', { name: 'Use workspace folder' }).click();
  await expect(panel.locator('.folder-btn')).toContainText(rootName);
  await expect(panel.locator('.folder-missing')).toHaveCount(0);
  await page.getByTestId('rpanel-tab-files').click();
  await expect(current).toHaveText(rootName);
});

test('pop-out windows keep the Side panel', async ({ page }) => {
  await page.goto('/?popout=1#/home');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 15_000 });
  await expect(toggle(page)).toBeVisible();
  await toggle(page).click();
  await pick(page, 'Notes');
  await expect(page.getByRole('textbox', { name: 'Workspace notes' })).toBeVisible();
  await expectNoHorizontalOverflow(page);
});

test('touch, pen, mouse and keyboard resize from the same edge and cancellation restores focus', async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 920 });
  await openPage(page, 'home');
  await toggle(page).click();
  await pick(page, 'Notes');
  const grip = page.getByRole('separator', { name: 'Resize the Side panel' });
  const notes = page.getByRole('textbox', { name: 'Workspace notes' });
  await expect(notes).toBeVisible();
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true });
  for (const input of ['touch', 'pen', 'mouse', 'cancel'] as const) {
    await grip.press('Enter');
    await expect(grip).toHaveAttribute('aria-valuenow', '440');
    await notes.focus();
    const box = (await grip.boundingBox())!;
    const x = box.x + box.width / 2, y = box.y + 90;
    if (input === 'touch' || input === 'cancel') {
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x - 120, y }] });
      await expect(grip).toHaveAttribute('aria-valuenow', '560');
      await cdp.send('Input.dispatchTouchEvent', { type: input === 'touch' ? 'touchEnd' : 'touchCancel', touchPoints: [] });
    } else {
      const args = { pointerType: input, button: 'left' as const, y };
      await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...args, x, buttons: 1 });
      await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...args, x: x - 120, buttons: 1 });
      await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...args, x: x - 120 });
    }
    await expect(grip).toHaveAttribute('aria-valuenow', input === 'cancel' ? '440' : '560');
    await expect(notes).toBeFocused();
  }
  await grip.press('ArrowLeft');
  await expect(grip).toHaveAttribute('aria-valuenow', '456');
});

test('review and activity recover separate widths when reopened, with no reflow on tab switch', async ({ page }) => {
  await page.setViewportSize({ width: 1700, height: 900 });
  await openPage(page, 'agents');
  await page.getByRole('button', { name: /E2E Shell/ }).first().click();
  await toggle(page).click();
  const grip = page.getByRole('separator', { name: 'Resize the Side panel' });
  const width = (value: number) => expect(grip).toHaveAttribute('aria-valuenow', String(value));
  const drag = async (to: number) => {
    const box = (await grip.boundingBox())!;
    const from = Number(await grip.getAttribute('aria-valuenow'));
    const x = box.x + box.width / 2, y = box.y + 100;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + from - to, y);
    await page.mouse.up();
    await width(to);
  };
  await width(300);
  await drag(720);
  await pick(page, 'Activity');
  await width(720);
  await drag(360);
  await page.getByTestId('rpanel-tab-git').click();
  await width(360);
  await toggle(page).click();
  await toggle(page).click();
  await width(720);
  await page.setViewportSize({ width: 834, height: 1100 });
  await expect(page.getByRole('dialog', { name: 'Side panel' })).toBeVisible();
  await page.setViewportSize({ width: 1700, height: 900 });
  await width(720);
  await page.getByTestId('rpanel-tab-activity').click();
  await width(720);
  await toggle(page).click();
  await toggle(page).click();
  await width(360);
});

test.describe('drawer focus', () => {
  test.use({ hasTouch: true, viewport: { width: 834, height: 1080 } });
  test('Escape, Back and outside taps return focus one layer at a time', async ({ page }) => {
    await openPage(page, 'home');
    const selector = page.getByTestId('rpanel-add-tab');
    const menu = page.locator('.ctx-menu');
    const position = () => page.evaluate(() => [scrollX, scrollY]);
    const before = await position();
    for (const close of ['Escape', 'Back', 'outside']) {
      await toggle(page).tap();
      await selector.tap();
      await expect(menu).toBeVisible();
      const dismiss = async (backdrop: string) => {
        if (close === 'Escape') await page.keyboard.press('Escape');
        else if (close === 'Back') await page.evaluate(() => history.back());
        else await page.locator(backdrop).tap({ position: { x: 10, y: 100 } });
      };
      await dismiss('.ctx-backdrop');
      await expect(menu).not.toBeVisible();
      await expect(selector).toBeFocused();
      await dismiss('.drawer-backdrop');
      await expect(selector).not.toBeVisible();
      await expect(toggle(page)).toBeFocused();
      expect(await position()).toEqual(before);
    }
    await toggle(page).tap();
    await page.getByTestId('rpanel-more').tap();
    await page.getByRole('menuitem', { name: 'Open Git full page' }).tap();
    await expect(page).toHaveURL(/#\/git/);
    await expect(page.locator('[data-shell-center]').getByRole('heading', { name: 'Git', level: 1, exact: true })).toBeFocused();
  });
});

test('workspace notes save the final input before a reload', async ({ page }) => {
  await openPage(page, 'home');
  await toggle(page).click();
  await pick(page, 'Notes');
  const panel = page.locator('.rpanel');
  const notes = panel.getByRole('textbox', { name: 'Workspace notes' });
  const text = 'Saved on the last input ' + Date.now();
  await notes.fill(text);
  await notes.press('End');
  await notes.pressSequentially('!');
  await expect(panel.getByText('Saved', { exact: true })).toBeVisible();
  await page.reload();
  await expect(notes).toHaveValue(text + '!');
});
