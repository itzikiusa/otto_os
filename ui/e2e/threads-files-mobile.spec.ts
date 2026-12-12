import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow, expectFullyInViewport } from './helpers';
import { setupFileThread } from './threadFilesFixture';

test.use({ serviceWorkers: 'block' });

test('tap a generated report, inspect its source and return to the draft', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Touch files');
  await ctx.dispose();
  await page.route('**/api/v1/fs/browse?*', r => r.fulfill({ json: {
    path: '/tmp/harbor', parent: '/tmp', is_git_repo: false,
    entries: [{ path: '/tmp/harbor/notes.md', name: 'notes.md', is_dir: false, is_git_repo: false }],
  } }));
  await setupFileThread(page, workspace, true);
  const composer = page.getByTestId('runtime-composer');
  await composer.fill('בדיקה 🪴');
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().tap();
  const panel = page.getByTestId('threads-inspector');
  const files = panel.getByTestId('inspector-files-tab');
  const frame = files.getByTestId('file-preview-html-frame');
  await expect(frame).toBeVisible();
  await expect(frame).toHaveAttribute('sandbox', '');
  await expect(frame.contentFrame().getByRole('heading', { name: 'Layout review' })).toBeVisible();
  await expect(page.locator('.rpanel')).toBeHidden();
  await expectNoHorizontalOverflow(page);
  const source = files.getByRole('button', { name: 'Source' });
  await expectFullyInViewport(page, source);
  await source.tap();
  await expect(files.locator('.cm-content')).toContainText('Layout review');
  await expectFullyInViewport(page, files.getByRole('button', { name: 'Wrap lines' }));
  await page.screenshot({ path: info.outputPath('source.png'), animations: 'disabled' });
  const browse = files.getByRole('button', { name: 'Browse files' });
  await browse.tap();
  const notes = files.getByRole('treeitem', { name: 'notes.md' });
  await expect(notes).toBeVisible();
  await expectFullyInViewport(page, notes);
  if (await panel.evaluate(node => node.classList.contains('sheet'))) {
    await expect(files.locator('.cm-content')).toBeHidden();
    await files.getByRole('button', { name: 'Return to out.html' }).tap();
  } else {
    await expect(files.locator('.cm-content')).toBeVisible();
    await browse.tap();
  }
  await expect(files.locator('.cm-content')).toBeVisible();
  const close = page.getByTestId('threads-inspector-close');
  await expectFullyInViewport(page, close);
  await close.tap();
  await expect(panel).toBeHidden();
  const toggle = page.getByTestId('open-side-panel');
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expectFullyInViewport(page, toggle);
  await toggle.tap();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(files.locator('.cm-content')).toContainText('Layout review');
  await expect(page.locator('.rpanel')).toBeHidden();
  await close.tap();
  await expect(panel).toBeHidden();
  await expect(composer).toHaveValue('בדיקה 🪴');
});
