import { test, expect, type Locator } from '@playwright/test';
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

// CodeMirror initially paints estimated line heights. Let it measure
// the visible viewport before simulating the reader's first scroll.
async function scrollSource(scroller: Locator, top: number): Promise<void> {
  await expect(scroller).toBeVisible();
  await scroller.evaluate(async (el, y) => {
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    el.scrollTop = y;
  }, top);
}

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
    await expect(panel.getByRole('tabpanel', { name: /^Files/ })).toBeVisible();
    await expect(panel.getByTestId('threads-tab-files')).toHaveAttribute('title', 'Files in results');
    await expect(panel.getByTestId('thread-details-card')).toHaveCount(0);
    const initial = (await panel.boundingBox())!;
    expect((await frame.boundingBox())!.y - initial.y).toBeLessThanOrEqual(100);
    await page.screenshot({ path: info.outputPath(phone ? 'file-rtl-dark.png' : 'file-light.png'), animations: 'disabled' });
    await files.getByRole('button', { name: 'Source' }).click();
    await expect(files.locator('.cm-content')).toContainText('Layout review');
    await expect(files.locator('.tf-editor')).toHaveCSS('direction', 'ltr');
    expect((await panel.boundingBox())!.width).toBeCloseTo(initial.width, 2);
    if (!phone) {
      const scroller = files.locator('.cm-scroller');
      await scrollSource(scroller, 2200);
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

test('file tree reports incomplete folders, including when their files are filtered out', async ({ page }) => {
  await page.setViewportSize({ width: 1540, height: 920 });
  await page.route('**/api/v1/fs/browse?*', r => {
    const path = new URL(r.request().url()).searchParams.get('path')!;
    const name = path.split('/').at(-1);
    const nested = name === 'results' || name === 'legacy';
    const entries = Array.from({ length: name === 'results' ? 1 : 5000 }, (_, i) => {
      const file = !nested && i < 2 ? ['results', 'legacy'][i] : `note-${i}.md`;
      return { path: `${path}/${file}`, name: file, is_dir: !nested && i < 2, is_git_repo: false };
    });
    return r.fulfill({ json: {
      path, parent: nested ? '/tmp/harbor' : '/tmp', is_git_repo: false, entries,
      ...(name === 'legacy' ? {} : { truncated: nested }),
    } });
  });
  await setupFileThread(page, workspaceId, false);
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().press('Enter');
  const files = page.getByTestId('inspector-files-tab');
  await files.getByRole('button', { name: 'Browse files' }).press('Enter');
  const results = files.getByRole('treeitem', { name: 'results', exact: true });
  await expect(results).toBeVisible();
  const warning = files.getByTestId('file-tree-limit');
  await expect(warning).toBeHidden(); // 5,000 and explicitly complete
  await results.press('ArrowRight');
  await expect(warning).toContainText('results');
  const filter = files.getByRole('textbox', { name: 'Filter files' });
  await filter.fill('missing');
  await expect(files.getByText(/No loaded files match/)).toBeVisible();
  await expect(warning).toContainText('results');
  await filter.fill('');
  await results.press('ArrowLeft');
  await expect(warning).toBeHidden();
  await files.getByRole('treeitem', { name: 'legacy', exact: true }).press('ArrowRight');
  await expect(warning).toContainText('legacy');
  await expectNoHorizontalOverflow(page);
});

test('filters an expanded partial directory on the host, opens the match and restores its rows', async ({ page }) => {
  await page.setViewportSize({ width: 1540, height: 920 });
  const queries: string[] = [];
  await page.route('**/api/v1/fs/browse?*', r => {
    const params = new URL(r.request().url()).searchParams;
    const path = params.get('path')!;
    const nested = path.endsWith('/results');
    const query = params.get('name_filter');
    if (query) queries.push(`${path}:${query}`);
    const names = !nested ? ['results'] : query === 'notes' ? ['notes.md'] : ['first.md'];
    const entries = names.map(name => ({ name, is_dir: !nested, path: `${path}/${name}`, is_git_repo: false }));
    return r.fulfill({ json: { path, parent: '/tmp', entries, is_git_repo: false, truncated: nested && !query } });
  });
  await setupFileThread(page, workspaceId, false);
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().press('Enter');
  const files = page.getByTestId('inspector-files-tab');
  await files.getByRole('button', { name: 'Browse files' }).press('Enter');
  await files.getByRole('treeitem', { name: 'results', exact: true }).press('ArrowRight');
  await expect(files.getByTestId('file-tree-limit')).toContainText('results');
  const filter = files.getByRole('textbox', { name: 'Filter files' });
  await filter.fill('NOTES');
  const match = files.getByRole('treeitem', { name: 'notes.md' });
  await expect(match).toBeVisible();
  // The host searched beyond the loaded results. The local row count
  // is not a valid total even when the top-level listing was complete.
  await expect(files.locator('.ft-match-cnt')).toHaveText('1');
  await expect(files.getByTestId('file-tree-limit')).toBeHidden();
  await match.click();
  await expect(files.getByRole('heading', { name: 'Design notes' })).toBeVisible();
  await filter.clear();
  await expect(files.getByRole('treeitem', { name: 'first.md' })).toBeVisible();
  await expect(match).toHaveCount(0);
  expect(queries).toHaveLength(1);
  expect(queries[0]).toMatch(/\/results:notes$/);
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
  const chip = page.getByTestId('runtime-context-chips').getByRole('button', { name: 'View context @results/out.html' });
  await chip.click();
  await expect(page.getByRole('dialog')).toContainText('File path: /tmp/harbor/results/out.html');
});

test('the Side panel button and shortcut return to the same thread file and line', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 940 });
  await page.addInitScript(() => localStorage.setItem('otto_threads_chrome_v1', JSON.stringify({ surfaces: ['files', 'changes'] })));
  await setupFileThread(page, workspaceId, false);
  const toggle = page.getByTestId('open-side-panel');
  const files = page.getByTestId('inspector-files-tab');
  const draft = page.getByTestId('runtime-composer');
  const scroller = files.locator('.cm-scroller');
  const home = (await toggle.boundingBox())!;
  await draft.fill('Keep my draft and source position');
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().click();
  await expect(files.getByTestId('file-preview-html-frame')).toBeVisible();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(toggle).toHaveAccessibleName('Side panel');
  await expect(toggle).toHaveAttribute('aria-controls', 'thread-inspector-content');
  await expect(page.locator('#thread-inspector-content')).toBeVisible();
  await expect(toggle).toHaveClass(/\bon\b/);
  await expect(page.getByTestId('threads-inspector-close')).toHaveCount(0);
  expect((await toggle.boundingBox())!.x).toBeCloseTo(home.x, 0);
  await files.getByRole('button', { name: 'Source' }).click();
  await scrollSource(scroller, 2200);
  await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
  for (const flip of [() => toggle.click(), () => page.keyboard.press('Meta+j')]) {
    await flip();
    await expect(toggle).toHaveAttribute('aria-expanded', 'false');
    await expect(files).toBeHidden();
    await expect(page.locator('.rpanel')).toHaveCount(0);
    await flip();
    await expect(toggle).toHaveAttribute('aria-expanded', 'true');
    await expect(page.getByTestId('threads-tab-changes')).toBeVisible();
    await expect(page.getByTestId('threads-tab-files')).toHaveAttribute('aria-selected', 'true');
    await expect(files.getByRole('tab', { name: 'out.html' })).toHaveAttribute('aria-selected', 'true');
    await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
    await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().press('Enter');
    await expect(files.getByRole('tab', { name: 'out.html' })).toBeFocused();
    await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
    await expect(draft).toHaveValue('Keep my draft and source position');
    await expect(page.locator('.rpanel')).toHaveCount(0);
  }
  await page.evaluate(() => { location.hash = '#/home'; });
  await expect(page.locator('.rpanel')).toBeVisible();
  await expect(page.getByTestId('rpanel-tab-files')).toHaveAttribute('aria-selected', 'true');
});

test('a source remounted behind the compact file tree returns to the same line', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(() => localStorage.setItem('otto_threads_chrome_v1', JSON.stringify({ surfaces: ['files', 'changes'] })));
  await page.route('**/api/v1/fs/browse?*', r => r.fulfill({ json: {
    path: '/tmp/harbor', parent: '/tmp', is_git_repo: false, entries: [],
  } }));
  await setupFileThread(page, workspaceId, true);
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().click();
  const files = page.getByTestId('inspector-files-tab');
  const scroller = files.locator('.cm-scroller');
  await files.getByRole('button', { name: 'Source' }).click();
  await scrollSource(scroller, 2200);
  await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
  await files.getByRole('button', { name: 'Browse files' }).click();
  const back = files.getByRole('button', { name: /Return to out.html/ });
  await expect(back).toBeVisible();
  await page.getByTestId('threads-tab-changes').click();
  await expect(scroller).toHaveCount(0);
  await page.getByTestId('threads-tab-files').click();
  await expect(scroller).toBeAttached();
  await expect(scroller).toBeHidden();
  await back.click();
  await expect(scroller).toBeVisible();
  await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
  await scroller.hover();
  await page.mouse.wheel(0, -3200);
  await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBe(0);
  await page.mouse.wheel(0, 2200);
  await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
});

test('switching to workspace tools is explicit and the thread panel comes back to its file', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 940 });
  await setupFileThread(page, workspaceId, false);
  const toggle = page.getByTestId('open-side-panel');
  const files = page.getByTestId('inspector-files-tab');
  const tools = page.locator('.rpanel');
  const home = (await toggle.boundingBox())!;
  const switchTo = async (name: string) => {
    await page.getByTestId('threads-thread-menu').click();
    await page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true }).click();
    await page.locator('.ctx-submenu').getByRole('menuitem', { name, exact: true }).click();
  };
  await page.locator('a.file-ref', { hasText: 'results/notes.md' }).last().click();
  const notes = files.getByRole('heading', { name: 'Design notes' });
  await expect(notes).toBeVisible();
  await switchTo('Workspace tools');
  await expect(notes).toBeHidden();
  await expect(tools).toBeVisible();
  await expect(toggle).toHaveAttribute('aria-controls', 'side-panel-content');
  await expect(page.getByRole('button', { name: 'Side panel', exact: true })).toHaveCount(1);
  await expect(tools.getByTestId('open-side-panel')).toBeVisible();
  await expect(page.getByTestId('rpanel-close')).toHaveCount(0);
  const moved = (await toggle.boundingBox())!;
  expect(Math.abs(moved.x - home.x)).toBeLessThanOrEqual(1);
  expect(Math.abs(moved.y - home.y)).toBeLessThanOrEqual(1);
  await toggle.click();
  await expect(tools).toBeHidden();
  await toggle.click();
  await expect(tools).toBeVisible();
  await switchTo('Thread panel');
  await expect(tools).toBeHidden();
  await expect(notes).toBeVisible();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
});

test('a widened thread panel responds immediately to the divider and remembers the new width', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 980 });
  await setupFileThread(page, workspaceId, false);
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().click();
  const panel = page.getByTestId('threads-inspector');
  const divider = page.getByRole('separator', { name: 'Resize Thread details' });
  const width = () => panel.evaluate(el => Math.round(el.getBoundingClientRect().width));
  const menu = panel.getByRole('button', { name: 'Thread details actions' });
  await menu.click();
  const initial = await width();
  await page.getByRole('menuitem', { name: 'Widen panel' }).click();
  await expect.poll(width).toBeGreaterThan(initial);
  const wide = await width();
  await expect(divider).toHaveAttribute('aria-valuenow', String(wide));
  await divider.press('ArrowRight');
  await expect.poll(width).toBe(wide - 10);
  await menu.click();
  await page.getByRole('menuitem', { name: 'Widen panel' }).click();
  await menu.click();
  await page.getByRole('menuitem', { name: 'Restore panel width' }).click();
  await expect.poll(width).toBe(wide - 10);
  await divider.press('Enter');
  await expect.poll(width).toBe(initial);
});

test('closing a report whose source was paged out lands in the composer', async ({ page }) => {
  await page.setViewportSize({ width: 1540, height: 920 });
  await setupFileThread(page, workspaceId, false);
  const link = page.locator('a.file-ref', { hasText: 'results/out.html' }).last();
  await link.press('Enter');
  const report = page.getByRole('tab', { name: 'out.html' });
  await expect(report).toBeFocused();
  await link.evaluate(el => el.remove());
  await report.press('Escape');
  await expect(page.getByTestId('threads-inspector')).toBeHidden();
  await expect(page.getByTestId('runtime-composer')).toBeFocused();
});

test('reading and working layouts keep independent places beside the same file and draft', async ({ page }, info) => {
  await page.setViewportSize({ width: 1680, height: 920 });
  const answer = Array.from({ length: 90 }, (_, i) =>
    'Paragraph ' + i + '. A queued change should keep the last edit and retry it when the connection returns to the device.\n\n').join('');
  await setupFileThread(page, workspaceId, false, answer);
  const draft = page.getByTestId('runtime-composer');
  await draft.fill('Keep my selection');
  await draft.evaluate((node: HTMLTextAreaElement) => node.setSelectionRange(5, 7));
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().press('Enter');
  const files = page.getByTestId('inspector-files-tab');
  await expect(files.getByTestId('file-preview-html-frame')).toBeVisible();
  await files.getByRole('button', { name: 'Source' }).click();
  const source = files.locator('.cm-scroller');
  await scrollSource(source, 2200);
  const scroll = page.locator('.rt-scroll');
  const toggle = async (on: boolean) => {
    await page.getByTestId('threads-thread-menu').click();
    await page.locator('.ctx-menu').first().getByRole('menuitem', { name: 'View', exact: true }).click();
    await page.locator('.ctx-submenu').getByRole('menuitemcheckbox', { name: on ? 'Reading layout' : 'Leave reading layout' }).click();
    await expect(page.locator('.tc-canvas.reading')).toHaveCount(on ? 1 : 0);
    await expect(draft).toHaveValue('Keep my selection');
    expect(await draft.evaluate((node: HTMLTextAreaElement) => [node.selectionStart, node.selectionEnd])).toEqual([5, 7]);
    await expect.poll(() => source.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
    await expectNoHorizontalOverflow(page);
  };
  const go = async (n: number) => {
    const p = scroll.getByText('Paragraph ' + n + '.', { exact: false }).last();
    const box = (await scroll.boundingBox())!;
    await scroll.hover();
    await page.mouse.wheel(0, Math.round((await p.boundingBox())!.y - box.y - box.height / 2));
    await expect(p).toBeInViewport();
    return scroll.evaluate(el => el.scrollTop);
  };
  const working = await go(28);
  const width = (await scroll.locator('.rt-col').boundingBox())!.width;
  await toggle(true);
  expect((await scroll.locator('.rt-col').boundingBox())!.width).toBeLessThan(width);
  await expect(scroll.getByText('Paragraph 28.').last()).toBeInViewport();
  const reading = await go(60);
  await page.screenshot({ path: info.outputPath('reading-layout.png'), animations: 'disabled' });
  await toggle(false);
  await expect.poll(() => scroll.evaluate(el => el.scrollTop)).toBeCloseTo(working, -1);
  await toggle(true);
  await expect.poll(() => scroll.evaluate(el => el.scrollTop)).toBeCloseTo(reading, -1);
});

test('duplicate filenames get distinct visible labels and separate file and panel actions', async ({ page }, info) => {
  await page.setViewportSize({ width: 1600, height: 920 });
  await page.addInitScript(() => localStorage.setItem('otto_threads_chrome_v1', JSON.stringify({ surfaces: ['files', 'changes'] })));
  await setupFileThread(page, workspaceId, false, 'See `results/retry.md` and `archive/retry.md`. ');
  const panel = page.getByTestId('threads-inspector');
  for (const name of ['results/retry.md', 'archive/retry.md']) {
    await page.locator('a.file-ref', { hasText: name }).last().press('Enter');
    await expect(panel.getByRole('heading', { name: 'Design notes' })).toBeVisible();
  }
  for (const name of ['results/retry.md', 'archive/retry.md']) {
    const tab = panel.getByRole('tab', { name });
    await expect(tab).toBeVisible();
    await expect(tab).toContainText(name);
  }
  await page.screenshot({ path: info.outputPath('report-tabs.png'), animations: 'disabled' });
  const fileMenu = panel.getByRole('button', { name: 'File actions' });
  await expect(fileMenu).toHaveText('File');
  const panelMenu = panel.getByRole('button', { name: 'Thread details actions' });
  await expect(panelMenu).toHaveText('Panel');
  await fileMenu.click();
  for (const name of ['Close file', 'Copy full path']) await expect(page.getByRole('menuitem', { name })).toBeVisible();
  await page.keyboard.press('Escape');
  await panelMenu.click();
  await expect(page.getByRole('menuitem', { name: 'Widen panel' })).toBeVisible();
});

test('the same link rechecks a regenerated report and keeps its source offset', async ({ page }) => {
  await page.setViewportSize({ width: 1580, height: 900 });
  await setupFileThread(page, workspaceId, false);
  let revision = 1;
  await page.route('**/api/v1/fs/read?*', route => route.fulfill({ json: {
    path: '/tmp/harbor/results/out.html', language: 'html', truncated: false,
    content: '<h1>Report ' + revision + '</h1>\n' + ('<!-- revision ' + revision + ' -->\n').repeat(revision === 4 ? 1 : 640),
  } }));
  const link = page.locator('a.file-ref', { hasText: 'results/out.html' }).last();
  const files = page.getByTestId('inspector-files-tab');
  await link.press('Enter');
  const report = files.getByTestId('file-preview-html-frame').contentFrame().getByRole('heading');
  await expect(report).toHaveText('Report 1');
  revision = 2;
  await link.press('Enter');
  await expect(report).toHaveText('Report 2');
  await files.getByRole('button', { name: 'Source' }).press('Enter');
  const scroll = files.locator('.cm-scroller');
  await scrollSource(scroll, 2200);
  await expect.poll(() => scroll.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
  revision = 3;
  await link.press('Enter');
  await expect(files.locator('.cm-content')).toContainText('revision 3');
  await expect.poll(() => scroll.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
  revision = 4;
  await link.press('Enter');
  await expect(files.locator('.cm-content')).toContainText('revision 4');
  await expect.poll(() => scroll.evaluate(el => el.scrollHeight - el.clientHeight)).toBeLessThanOrEqual(1);
  await expect.poll(() => scroll.evaluate(el => el.scrollTop)).toBe(0);
});

test('the narrow file view switch keeps focus while its action changes', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 820 });
  await setupFileThread(page, workspaceId, true);
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().press('Enter');
  const files = page.getByTestId('inspector-files-tab');
  const source = files.getByRole('button', { name: 'Source' });
  const preview = files.getByRole('button', { name: 'Preview' });
  await source.press('Enter');
  await expect(preview).toBeFocused();
  await expect(files.locator('.cm-scroller')).toBeVisible();
  await preview.press('Space');
  await expect(source).toBeFocused();
  await expect(files.getByTestId('file-preview-html-frame')).toBeVisible();
});
