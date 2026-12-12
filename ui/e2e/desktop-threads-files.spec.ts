import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import { setupFileThread } from './threadFilesFixture';

test.use({ serviceWorkers: 'block' });
let workspaceId = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base, 'Files WS');
  await ctx.dispose();
});

test('the project folder picker can be cancelled and used with the keyboard', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 820 });
  await page.addInitScript(ws => localStorage.setItem('otto_workspace', ws), workspaceId);
  await page.route('**/api/v1/fs/browse?*', r => r.fulfill({ json: {
    path: '/tmp/harbor', parent: '/tmp', is_git_repo: false,
    entries: ['archive', 'reports'].map(name => ({
      path: `/tmp/harbor/${name}`, name, is_dir: true, is_git_repo: false,
    })),
  } }));
  await page.goto('/#/threads/new');
  const project = page.getByTestId('new-thread-project');
  await expect(project).toBeVisible({ timeout: 15_000 });
  const draft = page.getByTestId('new-thread-input');
  await draft.fill('Draft for this folder 👋🏽');
  const picker = page.getByRole('dialog', { name: 'Choose project folder' });
  const browse = async () => {
    await project.press('Enter');
    await page.getByRole('menuitem', { name: 'Browse folder…' }).press('Enter');
    await expect(picker.getByRole('textbox', { name: 'Filter folders' })).toBeFocused();
  };
  await browse();
  await page.keyboard.press('Escape');
  await expect(project).toBeFocused();
  await expect(draft).toHaveValue('Draft for this folder 👋🏽');
  await browse();
  const grid = picker.getByRole('grid');
  await grid.press('ArrowDown');
  await grid.press('ArrowRight');
  await grid.press('Enter');
  await expect(picker).toBeHidden();
  await expect(project).toHaveAttribute('title', /\/tmp\/harbor\/reports/);
  await expect(project).toBeFocused();
});

for (const phone of [false, true]) {
  test(`file link opens one inspector on the first action and returns to the draft (${phone ? 'phone RTL dark' : 'desktop light'})`, async ({ page }, info) => {
    await page.setViewportSize(phone ? { width: 390, height: 844 } : { width: 1600, height: 940 });
    await setupFileThread(page, workspaceId, phone);
    const link = page.locator('a.file-ref', { hasText: 'results/out.html' }).last();
    const composer = page.getByTestId('runtime-composer');
    await composer.fill('Still drafting 👩🏻‍💻');
    if (phone) await link.click();
    else await link.press('Enter');
    const panel = page.getByTestId('threads-inspector');
    const files = panel.getByTestId('inspector-files-tab');
    const frame = files.getByTestId('file-preview-html-frame');
    await expect(frame).toBeVisible({ timeout: 15_000 });
    await expect(page.locator('.rpanel')).toBeHidden();
    await expect(frame).toHaveAttribute('sandbox', '');
    await expect(frame.contentFrame().getByRole('heading', { name: 'Layout review' })).toBeVisible();
    await expect(files.getByRole('tree')).toHaveCount(0);
    await expectNoHorizontalOverflow(page);
    const initial = (await panel.boundingBox())!;
    await page.screenshot({ path: info.outputPath(phone ? 'file-rtl-dark.png' : 'file-light.png'), animations: 'disabled' });
    await files.getByRole('button', { name: 'Source' }).click();
    await expect(files.locator('.cm-content')).toContainText('Layout review');
    await expect(files.locator('.tf-editor')).toHaveCSS('direction', 'ltr');
    expect((await panel.boundingBox())!.width).toBeCloseTo(initial.width, 2);
    if (!phone) {
      const scroller = files.locator('.cm-scroller');
      await scroller.evaluate((el) => el.scrollTop = 2200);
      await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeGreaterThan(2100);
      await page.locator('a.file-ref', { hasText: 'results/notes.md' }).last().click();
      await expect(files.getByRole('heading', { name: 'Design notes' })).toBeVisible();
      expect((await panel.boundingBox())!.width).toBeCloseTo(initial.width, 2);
      await files.getByRole('tab', { name: 'notes.md' }).press('Delete');
      await expect(files.getByRole('tab', { name: 'out.html' })).toBeFocused();
      await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
      await page.keyboard.press('Escape');
    } else await page.getByTestId('threads-inspector-close').click();
    await expect(panel).toBeHidden();
    await expect(composer).toHaveValue('Still drafting 👩🏻‍💻');
    await expect(page.locator('.rpanel')).toBeHidden();
  });
}

test('keyboard navigation through the project tree keeps the pinned report and restores focus', async ({ page }) => {
  await page.setViewportSize({ width: 1540, height: 920 });
  await page.route('**/api/v1/fs/browse?*', r => {
    const path = new URL(r.request().url()).searchParams.get('path')!;
    const nested = path.endsWith('/results');
    const name = nested ? 'notes.md' : 'results';
    return r.fulfill({ json: {
      path, parent: nested ? '/tmp/harbor' : '/tmp', is_git_repo: false,
      entries: [{ path: `${path}/${name}`, name, is_dir: !nested, is_git_repo: false }],
    } });
  });
  await setupFileThread(page, workspaceId, false);
  const link = page.locator('a.file-ref', { hasText: 'results/out.html' }).last();
  await link.press('Enter');
  const files = page.getByTestId('inspector-files-tab');
  const report = files.getByRole('tab', { name: 'out.html' });
  await expect(report).toBeFocused();
  await files.getByRole('button', { name: 'Browse files' }).press('Enter');
  const dir = files.getByRole('treeitem', { name: 'results', exact: true });
  await dir.press('ArrowRight');
  const entry = files.getByRole('treeitem', { name: 'notes.md' });
  await expect(entry).toHaveAttribute('aria-level', '2');
  await dir.press('ArrowDown');
  await expect(entry).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(files.getByRole('heading', { name: 'Design notes' })).toBeVisible();
  const notes = files.getByRole('tab', { name: 'notes.md' });
  await notes.press('ArrowLeft');
  await expect(report).toBeFocused();
  await expect(files.getByTestId('file-preview-html-frame')).toBeVisible();
  await report.press('ArrowRight');
  await expect(notes).toBeFocused();
  await notes.press('Delete');
  await expect(report).toBeFocused();
  await report.press('Escape');
  await expect(files).toBeHidden();
  await expect(link).toBeFocused();
});

test('inserting a report reference replaces the selection and returns to the same composer', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setupFileThread(page, workspaceId, true);
  const draft = page.getByTestId('runtime-composer');
  await draft.fill('בדיקה 👩‍💻 replace');
  await draft.evaluate((node: HTMLTextAreaElement) => node.setSelectionRange(node.value.indexOf('replace'), node.value.length));
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().press('Enter');
  const panel = page.getByTestId('threads-inspector');
  await panel.getByRole('button', { name: 'File actions' }).press('Enter');
  await page.getByRole('menuitem', { name: 'Insert @file into composer' }).press('Enter');
  await expect(panel).toBeHidden();
  await expect(draft).toBeFocused();
  await expect(draft).toHaveValue('בדיקה 👩‍💻 @results/out.html ');
});
