import { test, expect, type Page } from '@playwright/test';
import { readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';
import { bootPolyglotIde, editorContent, openPolyglotFile } from './ide-polyglot-fixtures';
import { taskEvidence } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

async function openReport(page: Page, lateStyles = false) {
  await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
  const folder = page.getByTestId('ide-project-tree').getByRole('treeitem').first();
  await expect(folder).toBeVisible();
  if (await folder.getAttribute('aria-expanded') !== 'true') await folder.press('Enter');
  const target = page.getByTestId('ide-project-tree').locator('button.tree-item[title="report.txt"]');
  await expect(target).toBeVisible();
  if (lateStyles) {
    // WebKit can render the loaded component before applying its stylesheet.
    // Reproduce the interval between locating the row and dispatching a double click.
    const sheet = await page.waitForFunction(() => Array.from(document.styleSheets).find(s =>
      /\/IdeProjectTree-[^/]+\.css(?:\?|$)/.test(s.href ?? '') ||
      (s.ownerNode instanceof HTMLElement && s.ownerNode.dataset.viteDevId?.includes('/IdeProjectTree.svelte')))!);
    await sheet.evaluate(s => { s.disabled = true; });
    await expect(target).toHaveCSS('padding-block-start', '0px');
    const before = (await target.boundingBox())!;
    await sheet.evaluate(s => { s.disabled = false; });
    await expect(target).toHaveCSS('padding-block-start', '1px');
    await sheet.dispose();
    const after = (await target.boundingBox())!;
    expect(after.y + after.height / 2).toBeCloseTo(before.y + before.height / 2, 0);
    await page.mouse.dblclick(before.x + before.width / 2, before.y + before.height / 2);
  } else await target.press('Enter');
  await expect(target).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('textbox', { name: 'Code editor for report.txt' })).toBeVisible();
}

async function startDraft(page: Page, lateStyles = false) {
  const { ctx, base, token } = await apiCtx();
  const root = realpathSync(tempDir('otto-draft-'));
  const file = join(root, 'report.txt');
  writeFileSync(file, 'Original');
  writeFileSync(join(root, 'notes.txt'), 'Adjacent');
  const response = await ctx.post(base + '/api/v1/workspaces', { data: { root_path: root, name: 'Interruption example' } });
  expect(response.ok()).toBe(true);
  const { id } = await response.json();
  await ctx.dispose();
  await page.addInitScript(() => {
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto.ide.preferences.v1', JSON.stringify({ autoSave: sessionStorage.getItem('fixture.autosave') === '1' }));
  });
  const writes: string[] = [];
  page.on('request', r => {
    if (r.method() === 'PUT' && new URL(r.url()).pathname.endsWith('/ide/fs/file')) writes.push(r.method());
  });
  await bootPolyglotIde(page, {
    base, token, workspaceId: id, workspaceRoot: root,
    target: { kind: 'local', workspace_id: id, root, connection_id: null },
  }, process.env.OTTO_TASK_THEME === 'dark' ? 'dark' : 'light');
  await openReport(page, lateStyles);
  const editor = editorContent(page);
  await expect(editor).toHaveText('Original');
  await editor.click();
  await page.keyboard.press('End');
  await page.keyboard.type(' and local edits');
  const draft = 'Original and local edits';
  await expect(editor).toHaveText(draft);
  const stored = () => page.evaluate(path => JSON.parse(localStorage.getItem('otto.ide.undoDraft:' + path) || '{}').draftContent, file);
  await expect.poll(stored).toBe(draft);
  return { file, writes, draft, editor, stored };
}

test('unresolved IDE draft survives a second interruption, comparison and tab switch without saving', async ({ page }) => {
  const { file, writes, draft, editor, stored } = await startDraft(page);
  await page.goto('about:blank');
  writeFileSync(file, 'Later external version');
  await page.goto('/#/ide');
  await openReport(page);
  const banner = page.getByTestId('ide-crash-recovery-banner');
  await expect(banner).toBeVisible({ timeout: 20_000 });
  await expect(editor).toHaveText('Later external version');
  await banner.getByTestId('ide-recovery-compare').click();
  const compare = page.getByTestId('ide-comparison-modal');
  await expect(compare).toContainText('local edits');
  await taskEvidence(page, 'recovery-compare');
  await page.keyboard.press('Escape');
  await expect(compare).toHaveCount(0);
  await openPolyglotFile(page, 'notes.txt');
  await expect(editor).toHaveText('Adjacent');
  await openPolyglotFile(page, 'report.txt');
  await expect(banner).toBeVisible();
  await page.reload();
  await openReport(page);
  await expect(banner).toBeVisible({ timeout: 20_000 });
  expect(await stored()).toBe(draft);
  await taskEvidence(page, 'recovery-again', true);
  await banner.getByTestId('ide-recovery-discard').click();
  const confirmation = page.getByRole('dialog', { name: 'Discard draft' });
  await expect(confirmation).toContainText('report.txt');
  await confirmation.getByRole('button', { name: 'Cancel' }).click();
  await expect(banner).toBeVisible();
  expect(await stored()).toBe(draft);
  await banner.getByTestId('ide-recovery-restore').click();
  await expect(editor).toHaveText(draft);
  await expect(banner).toHaveCount(0);
  expect(readFileSync(file, 'utf8')).toBe('Later external version');
  expect(writes).toEqual([]);
});

test('an interrupted file read keeps the draft for Retry and never writes the empty placeholder', async ({ page }) => {
  const { file, writes, draft, editor, stored } = await startDraft(page);
  let offline = true;
  await page.route('**/api/v1/ide/fs/file?**', route => {
    const path = new URL(route.request().url()).searchParams.get('path');
    if (!offline || !path?.endsWith('/report.txt')) return route.continue();
    return route.fulfill({ status: 503, json: { message: 'Temporary read interruption', code: 'unavailable' } });
  });
  await page.reload();
  const retry = page.getByTestId('ide-editor-area').getByRole('button', { name: 'Retry', exact: true });
  await expect(retry).toBeVisible({ timeout: 15_000 });
  await taskEvidence(page, 'offline');
  await page.reload();
  await expect(retry).toBeVisible({ timeout: 15_000 });
  expect(await stored()).toBe(draft);
  offline = false;
  await retry.click();
  await expect(editor).toHaveText(draft);
  await taskEvidence(page, 'recovered');
  expect(readFileSync(file, 'utf8')).toBe('Original');
  expect(writes).toEqual([]);
});

test('Auto-save recovery explains the overwrite and cancel protects both copies', async ({ page }) => {
  const { file, writes, draft, editor, stored } = await startDraft(page, true);
  await page.evaluate(() => sessionStorage.setItem('fixture.autosave', '1'));
  await page.goto('about:blank');
  writeFileSync(file, 'Later external version');
  await page.goto('/#/ide');
  const banner = page.getByTestId('ide-crash-recovery-banner');
  await expect(banner).toBeVisible({ timeout: 20_000 });
  await banner.getByTestId('ide-recovery-restore').click();
  const sheet = page.getByRole('dialog', { name: 'Restore draft' });
  await expect(sheet).toContainText('Auto-save will write the restored draft to disk.');
  await taskEvidence(page, 'restore-autosave');
  await sheet.getByRole('button', { name: 'Cancel' }).click();
  await expect(banner).toBeVisible();
  await expect(editor).toHaveText('Later external version');
  expect(await stored()).toBe(draft);
  await banner.getByTestId('ide-recovery-discard').click();
  await page.getByRole('dialog', { name: 'Discard draft' }).getByRole('button', { name: 'Discard draft' }).click();
  await expect(banner).toHaveCount(0);
  expect(await stored()).toBeUndefined();
  await page.reload();
  await expect(editor).toHaveText('Later external version');
  await expect(banner).toHaveCount(0);
  expect(readFileSync(file, 'utf8')).toBe('Later external version');
  expect(writes).toEqual([]);
});
