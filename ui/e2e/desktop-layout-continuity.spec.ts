import { test, expect, type Page, type Locator, type TestInfo } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { mockContainersApi } from './containers-mock';
import { apiCtx, seedWorkspace } from './seed';

test.use({ actionTimeout: 9000, serviceWorkers: 'block', viewport: { width: 1440, height: 910 } });
const longPath = 'references/' + 'übersicht'.repeat(20) + '.md';
const stored = 'otto.skillTabDrafts.v1';
const marker = '# Text kept before reload';
async function library(page: Page, scheme: 'light' | 'dark', many = false) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(({ workspace, scheme, many }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_rail_expanded', '0');
    if (many) localStorage.setItem('otto_direction', 'rtl');
  }, { workspace, scheme, many });
  const state = { body: '# Original', offline: false, writes: [] as string[] };
  await page.route('**/api/v1/library/**', route => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const [, , , , action, name, tail] = path.split('/');
    if (req.method() !== 'GET') {
      state.writes.push(req.method() + ' ' + path);
      return route.abort('failed');
    }
    if (state.offline && action === 'skills') return route.fulfill({ status: 503, json: { message: 'Disconnected' } });
    const skills = Array.from({ length: many ? 70 : 1 }, (_, i) => ({
      name: 'inventory-' + i, body: state.body, category: many ? 'מלאי ' + i + ' ' + 'x'.repeat(120) : 'Inventory',
      description: 'Validate order quantities against available stock.',
    }));
    const json = action !== 'skills' ? [] : !name ? skills : tail === 'files'
      ? [{ path: 'SKILL.md', size: 64 }, { path: longPath, size: 2048 }] : tail === 'file'
        ? { path: 'SKILL.md', content: state.body } : skills.find(s => s.name === name);
    return route.fulfill({ json });
  });
  await page.goto('/#/skills-eval');
  await expect(page.getByTestId('skill-row').first()).toBeVisible();
  return state;
}

async function capture(page: Page, info: TestInfo, name: string) {
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath(name + '.png'), animations: 'disabled' });
}
async function draft(page: Page, name: string) {
  await page.getByTestId('skill-tab-draft').click();
  const menu = page.getByRole('menuitem', { name, exact: true });
  await expectFullyInViewport(page, menu, name);
  await menu.click();
}

// Playwright fill() can insert before the original text in a newly focused
// WebKit contenteditable. Exercise the real CodeMirror keyboard selection.
async function edit(page: Page, editor: Locator) {
  await expect(editor).toHaveText('# Original');
  await editor.press('ControlOrMeta+a');
  await expect.poll(() => page.evaluate(() => getSelection()?.toString())).toBe('# Original');
  await page.keyboard.insertText(marker);
  await expect(editor).toHaveText(marker);
}

async function files(page: Page) {
  const tab = page.getByRole('tab', { name: 'Files', exact: true });
  await tab.click();
  const editor = page.getByTestId('skill-editor').locator('.cm-content');
  await expect(editor).toBeVisible();
  return editor;
}

for (const changed of [false, true]) {
  test('reopen an editor draft ' + (changed ? 'after another write' : 'with its selection and preview'), async ({ page }, info) => {
    const state = await library(page, changed ? 'dark' : 'light');
    const editor = await files(page);
    await edit(page, editor);
    await page.getByText('Preview local changes before evaluation').click();
    await editor.focus();
    await page.keyboard.press('End');
    await page.keyboard.press('Shift+ArrowLeft');
    expect(await page.evaluate(key => sessionStorage.getItem(key), stored)).toBeNull();
    await draft(page, 'Keep draft in this tab');
    await expect(page.getByTestId('skill-tab-draft')).toContainText('Saved draft');
    expect(await page.evaluate(key => sessionStorage.getItem(key), stored)).toContain(marker);
    expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toContain(marker);
    if (changed) state.body = '# Changed externally';
    state.offline = changed;
    await page.reload();
    if (changed) {
      const retry = page.getByRole('button', { name: 'Retry' }).first();
      await expect(retry).toBeVisible();
      expect(await page.evaluate(key => sessionStorage.getItem(key), stored)).toContain(marker);
      state.offline = false;
      await retry.click();
    }
    await files(page);
    await expect(editor).toHaveText(state.body);
    await draft(page, 'Restore tab draft');
    await expect(editor).toHaveText(marker);
    if (changed) {
      const banner = page.getByTestId('skill-conflict');
      await expect(banner).toBeVisible();
      await editor.press('Meta+s');
      await banner.getByRole('button', { name: 'Compare' }).click();
      await expect(page.getByTestId('skill-conflict-diff')).toContainText('externally');
      await capture(page, info, 'conflict-dark');
      await banner.getByRole('button', { name: 'Reload theirs' }).click();
      await expect(editor).toHaveText(state.body);
    } else {
      await expect(editor).toBeFocused();
      await expect.poll(() => page.evaluate(() => getSelection()?.toString())).toBe('d');
      await expect(page.locator('details[open]').filter({ hasText: 'Preview local changes' })).toBeVisible();
      await capture(page, info, 'restored-light');
    }
    await draft(page, 'Clear tab draft…');
    await page.getByRole('button', { name: 'Clear', exact: true }).click();
    await expect.poll(() => page.evaluate(key => sessionStorage.getItem(key), stored)).toBeNull();
    expect(state.writes).toEqual([]);
  });
}

test('recover a new skill form without replaying an interrupted upload', async ({ page }, info) => {
  const state = await library(page, 'dark');
  await page.getByTestId('new-skill').click();
  await page.locator('#ns-name').fill('open-orders');
  await page.locator('#ns-desc').fill(marker);
  await page.locator('#ns-cat').fill('Order review');
  await draft(page, 'Keep draft in this tab');
  await expect(page.getByTestId('skill-tab-draft')).toContainText('Saved draft');
  await page.getByTestId('tpl-import').click();
  await page.locator('#ns-file').setInputFiles({ name: 'synthetic.zip', mimeType: 'application/zip', buffer: Buffer.from('No actual package') });
  await page.getByTestId('create-skill').click();
  await expect.poll(() => state.writes).toEqual(['POST /api/v1/library/skills/import']);
  expect(await page.evaluate(key => sessionStorage.getItem(key), stored)).not.toMatch(/synthetic|No actual package/);
  await page.reload();
  await page.getByTestId('new-skill').click();
  await expect(page.locator('#ns-name')).toHaveValue('');
  await draft(page, 'Restore tab draft');
  await expect(page.locator('#ns-name')).toHaveValue('open-orders');
  await expect(page.locator('#ns-desc')).toHaveValue(marker);
  await expect(page.locator('#ns-cat')).toHaveValue('Order review');
  await page.setViewportSize({ width: 812, height: 375 });
  await expectFullyInViewport(page, page.getByTestId('create-skill'), 'Create skill');
  await capture(page, info, 'form-landscape');
  await page.setViewportSize({ width: 375, height: 812 });
  await expectFullyInViewport(page, page.getByTestId('create-skill'), 'Create on phone');
  await expectFullyInViewport(page, page.getByTestId('skill-tab-draft'), 'Draft on phone');
  await capture(page, info, 'form-phone');
  await draft(page, 'Clear tab draft…');
  await page.getByRole('button', { name: 'Clear', exact: true }).click();
  await expect.poll(() => page.evaluate(key => sessionStorage.getItem(key), stored)).toBeNull();
  await expect(page.locator('#ns-name')).toHaveValue('open-orders');
  expect(state.writes).toEqual(['POST /api/v1/library/skills/import']);
});

async function lastItem(page: Page, query: string, count: number) {
  const menu = page.locator(query);
  await expectFullyInViewport(page, menu, 'Scrollable menu');
  const items = menu.getByRole(query === '.ctx-submenu' ? 'menuitemcheckbox' : 'menuitem');
  await expect(items).toHaveCount(count);
  await items.first().focus();
  await page.keyboard.press('End');
  await expect(items.last()).toBeFocused();
  await expectFullyInViewport(page, items.last(), 'Final menu item');
  // A menu with a search field keeps it in place and scrolls the list under it.
  expect(await menu.evaluate(el => {
    const list = el.querySelector('.ctx-options') ?? el;
    return list.scrollHeight > list.clientHeight && list.scrollTop > 0;
  })).toBe(true);
  const contrast = await items.last().evaluate(el => {
    const canvas = document.createElement('canvas');
    const ctx = canvas.getContext('2d')!;
    const luminance = (color: string) => {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, v => {
        const value = v / 255;
        return value < 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const style = getComputedStyle(el);
    luminance(style.getPropertyValue('--surface').trim());
    luminance(getComputedStyle(el.parentElement!).backgroundColor);
    const bg = luminance(style.backgroundColor);
    const fg = luminance(style.color);
    return (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05);
  });
  expect(contrast).toBeGreaterThanOrEqual(4.5);
}

for (const scheme of ['light', 'dark'] as const) {
  test('RTL filters and long menus at desktop, phone and tablet widths in ' + scheme, async ({ page }, info) => {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await library(page, scheme, true);
    await expect(page.locator('html')).toHaveAttribute('dir', 'rtl');
    for (const [label, width, height] of [['large', 1920, 1080], ['phone', 375, 812], ['tablet', 1024, 768], ['short', 812, 375]] as const) {
      await page.setViewportSize({ width, height });
      const more = page.getByTitle('More categories');
      await more.focus();
      await page.keyboard.press('Enter');
      await lastItem(page, '.ctx-menu', 66);
      await capture(page, info, label + '-' + scheme);
      await page.keyboard.press('Escape');
      await expect(page.locator('.ctx-menu')).toHaveCount(0);
    }
    await mockContainersApi(page, { initialOffline: false, manyContexts: 80 });
    await page.goto('/#/containers');
    await expect(page.getByTestId('container-row')).toHaveCount(3);
    const more = page.getByRole('button', { name: 'More actions', exact: true });
    await more.click();
    const context = page.getByRole('menuitem', { name: 'Switch context' });
    await context.focus();
    await page.keyboard.press('ArrowLeft');
    await lastItem(page, '.ctx-submenu', 80);
    await capture(page, info, 'submenu-' + scheme);
    await page.keyboard.press('Escape');
    await page.keyboard.press('Escape');
    await expect(page.locator('.ctx-menu')).toHaveCount(0);
  });
}

// 1280 × 900 physical pixels at 125% scaling. Preserve the real viewport
// contract for pointer and overlay coordinates in Chromium and WebKit.
test.describe('scaled desktop', () => {
  test.use({ deviceScaleFactor: 1.25, viewport: { width: 1024, height: 720 }, reducedMotion: 'reduce' });
  for (const scheme of ['light', 'dark'] as const) {
    test('long path and keyboard menu at 125% in ' + scheme, async ({ page }, info) => {
      const state = await library(page, scheme);
      const editor = await files(page);
      const back = page.getByRole('button', { name: 'Back to Files' });
      const filesList = page.getByTestId('skill-files');
      await back.press('Enter');
      const path = filesList.getByText(longPath, { exact: true });
      await expectFullyInViewport(page, path, 'Long file path');
      await path.click();
      await expect(editor).toBeVisible();
      await capture(page, info, 'path-' + scheme);
      await back.press('Enter');
      await filesList.getByText('SKILL.md', { exact: true }).click();
      await edit(page, editor);
      await page.getByTestId('skill-tab-draft').press('Enter');
      const keep = page.getByRole('menuitem', { name: 'Keep draft in this tab' });
      await expectFullyInViewport(page, keep, 'Save a tab draft');
      await capture(page, info, 'scaled-' + scheme);
      await keep.press('Enter');
      await expect(page.getByTestId('skill-tab-draft')).toContainText('Saved draft');
      await expectFullyInViewport(page, page.getByTestId('save-skill'), 'Save');
      expect(state.writes).toEqual([]);
    });
  }
});
