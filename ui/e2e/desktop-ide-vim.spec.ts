import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { daemonCall } from './ide-polyglot-fixtures';
import { apiCtx } from './seed';

// rc.7 should #6: the Vim keymap preset in the real editor. Motions, visual mode,
// undo / redo, `:w` through the IDE's write path (the file on disk changes) and the
// app's ⌘ chords in Normal mode (⌘1 project tree, ⌘J side panel, ⌥⌘B agent dock).

const ROOT = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-vim-')));
const FILE = join(ROOT, 'notes.txt');
const TEXT = 'alpha beta gamma\nsecond line here\nthird line\n';
test.afterAll(() => rmSync(ROOT, { recursive: true, force: true }));

let wsId = '';
async function boot(page: Page, scheme: 'dark' | 'light'): Promise<void> {
  // A worker can run this file's tests on both sides of its afterAll (fullyParallel).
  mkdirSync(ROOT, { recursive: true });
  writeFileSync(FILE, TEXT);
  if (!wsId) {
    const c = await apiCtx();
    try {
      wsId = (await daemonCall<{ id: string }>(c.ctx, c.base, c.token, 'POST', '/workspaces', { name: `Vim ${Date.now()}`, root_path: ROOT })).id;
    } finally {
      await c.ctx.dispose();
    }
  }
  await page.addInitScript(
    ({ wsId, root, scheme }) => {
      if (sessionStorage.getItem('__ide_vim_init')) return;
      sessionStorage.setItem('__ide_vim_init', '1');
      localStorage.setItem('otto_workspace', wsId);
      localStorage.setItem('otto_rail_expanded', '0');
      localStorage.setItem('otto_scheme', scheme);
      localStorage.setItem('otto_direction', 'ltr');
      localStorage.setItem('otto.ide.preferences.v1', JSON.stringify({ autoSave: false, keymapPreset: 'vim' }));
      localStorage.setItem('otto.ide.namedProjects.v1', JSON.stringify([{ id: 'proj-vim', name: 'Vim', folders: [{ path: root, name: 'vim' }], updatedAt: Date.now() }]));
    },
    { wsId, root: ROOT, scheme },
  );
  await page.goto('/#/ide');
  await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
  const f = page.getByTestId('ide-project-tree').locator('button.tree-item[title$="notes.txt"], button.tree-item[title="notes.txt"]').first();
  await expect(f).toBeVisible({ timeout: 15_000 });
  await f.dblclick();
  await expect(page.getByTestId('ide-tabs-strip').locator('.ide-tab.active')).toContainText('notes.txt', { timeout: 15_000 });
  await expect(page.locator('.cm-content')).toContainText('alpha beta gamma');
}

const line = (page: Page, n: number) => page.locator('.cm-content .cm-line').nth(n - 1);
const status = (page: Page) => page.locator('.cm-vim-panel');

for (const scheme of ['dark', 'light'] as const) {
  test(`Vim: motions, visual mode, undo/redo and :w save the file (${scheme})`, async ({ page }, info) => {
    test.setTimeout(90_000);
    await boot(page, scheme);
    await line(page, 1).click();
    await page.keyboard.press('Escape');
    await expect(status(page)).toContainText('--NORMAL--', { timeout: 15_000 });
    await expect(page.locator('.cm-fat-cursor')).toHaveCount(1);
    // gg0 w dw: delete "beta ".
    await page.keyboard.type('gg0wdw');
    await expect(line(page, 1)).toHaveText('alpha gamma');
    // j0 v e d: a visual selection of "second", deleted.
    await page.keyboard.type('j0v');
    await expect(status(page)).toContainText('--VISUAL--');
    await page.keyboard.type('ed');
    await expect(line(page, 2)).toHaveText(' line here');
    await expect(status(page)).toContainText('--NORMAL--');
    // u / ⌃R: Vim's own undo and redo (⌃R is not JetBrains' Run here).
    await page.keyboard.type('u');
    await expect(line(page, 2)).toHaveText('second line here');
    await page.keyboard.press('Control+r');
    await expect(line(page, 2)).toHaveText(' line here');
    // A: append in Insert mode, then back to Normal.
    await page.keyboard.type('A');
    await expect(status(page)).toContainText('--INSERT--');
    await page.keyboard.type(' end');
    await page.keyboard.press('Escape');
    await expect(line(page, 2)).toHaveText(' line here end');
    expect(readFileSync(FILE, 'utf8')).toBe(TEXT);
    await page.screenshot({ path: info.outputPath(`vim-${scheme}.png`) });
    await page.keyboard.type(':w');
    await expect(status(page)).toContainText(':');
    await page.keyboard.press('Enter');
    await expect.poll(() => readFileSync(FILE, 'utf8'), { timeout: 10_000 }).toBe('alpha gamma\n line here end\nthird line\n');
  });
}

test('Vim: the app chords still work in Normal mode (⌘1, ⌘J, ⌥⌘B)', async ({ page }) => {
  test.setTimeout(90_000);
  await boot(page, 'dark');
  await line(page, 1).click();
  await page.keyboard.press('Escape');
  await expect(status(page)).toContainText('--NORMAL--', { timeout: 15_000 });
  const tree = page.getByTestId('ide-project-tree');
  await page.keyboard.press('Meta+Digit1');
  await expect(tree).toBeHidden();
  await page.keyboard.press('Meta+Digit1');
  await expect(tree).toBeVisible();
  await line(page, 1).click();
  const panel = page.locator('.rpanel');
  const panelWas = await panel.isVisible();
  await page.keyboard.press('Meta+KeyJ');
  await expect(panel).toBeVisible({ visible: !panelWas });
  await page.keyboard.press('Meta+KeyJ');
  await expect(panel).toBeVisible({ visible: panelWas });
  await line(page, 1).click();
  const composer = page.getByTestId('ide-agent-composer');
  const agentWas = await composer.isVisible();
  await page.keyboard.press('Meta+Alt+KeyB');
  await expect(composer).toBeVisible({ visible: !agentWas });
  await page.keyboard.press('Meta+Alt+KeyB');
  await expect(composer).toBeVisible({ visible: agentWas });
  // None of them reached Vim: the text is as it was and Normal mode holds.
  await expect(line(page, 1)).toHaveText('alpha beta gamma');
  await line(page, 1).click();
  await expect(status(page)).toContainText('--NORMAL--');
});
