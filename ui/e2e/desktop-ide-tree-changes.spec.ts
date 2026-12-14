import { expect, test, type Page } from '@playwright/test';
import { idePane } from './ide-panes';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';

test.use({ serviceWorkers: 'block' });

const root = '/synthetic/orchard';
const wid = '01ARZ3NDEKTSV4RRFFQ69G5FAV';
const project = 'example-project';
const repo = { id: 'example-repo', name: 'orchard', path: root, workspace_id: wid };
const changes = [
  { path: 'src/deep/notes.txt', kind: 'modified' },
  { path: 'src/deep/draft.txt', kind: 'untracked' },
  { path: 'src/now.txt', kind: 'renamed', orig_path: 'src/then.txt' },
  { path: 'src/deep/removed.txt', kind: 'deleted' },
  { path: 'src-other/notes.txt', kind: 'added' },
];

async function mockTree(page: Page) {
  const reads: string[] = [], writes: string[] = [], listings: string[] = [], diffs: string[] = [];
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  const folders: Record<string, string[]> = {
    [root]: ['README.txt', 'src', 'src-other', 'clean'],
    [root + '/src']: ['deep', 'now.txt'],
    [root + '/src/deep']: ['notes.txt', 'draft.txt'],
    [root + '/src-other']: ['notes.txt'],
  };
  await taskTheme(page);
  await page.addInitScript(({ wid, project }) => Object.assign(localStorage, {
    otto_workspace: wid, otto_bar_pref: 'hidden', otto_firstrun_dismissed: '1',
    otto_git_auto_fetch: JSON.stringify({ enabled: false }),
    'otto.ide.agentOpen': '0', 'otto.ide.activeProjectId.v1': project,
  }), { wid, project });
  await page.route('**/api/v1/**', route => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown) => route.fulfill({ json });
    if (path === '/workspaces') return send([{ id: wid, name: 'Sample', root_path: root, settings: {}, archived: false, my_role: 'admin' }]);
    if (path === '/ide/projects') return send({ projects: [{ id: project, name: 'Orchard', primary_root: root, folders: [root], pinned: true }] });
    if (path === '/ide/fs/watch') return send({ watched: [] });
    if (path === '/ide/fs/tree') {
      const dir = url.searchParams.get('path') || root;
      listings.push(dir);
      return send({ root, path: dir, entries: (folders[dir] ?? []).map(name =>
        ({ name, path: dir + '/' + name, kind: name.endsWith('.txt') ? 'file' : 'dir' })) });
    }
    if (path === '/ide/fs/file' && req.method() === 'GET') {
      const file = url.searchParams.get('path')!;
      reads.push(file);
      return send({ path: file, content: 'Example\n', sha256: '0'.repeat(64), size: 8, line_count: 1, truncated: false, read_only: false });
    }
    if (path === '/workspaces/' + wid + '/repos/detect') return send(repo);
    if (path === '/workspaces/' + wid + '/repos' || path === '/repos') return send([repo]);
    if (path === '/repos/' + repo.id + '/status') return send({
      branch: 'main', untracked_truncated: true, changes: changes.map(item => ({ staged: false, unstaged: true, ...item })),
    });
    if (path === '/repos/' + repo.id + '/diff') {
      diffs.push(url.searchParams.get('path')!);
      return send({ files: [] });
    }
    if (/^\/(ide\/fs|repos|git|workspaces)\//.test(path) && req.method() !== 'GET') writes.push(req.method() + ' ' + path);
    if (path.endsWith('/thread-flows')) return send({ runs: [] });
    if (/^\/(ide|repos|git|workspaces|fs)\//.test(path)) return send([]);
    return route.fallback();
  });
  await page.goto('/#/ide');
  const tree = page.getByTestId('ide-project-tree');
  await expect(page.getByTestId('ide-page')).toBeVisible();
  if (page.viewportSize()!.width < 600) {
    await expect(page.getByRole('textbox', { name: 'Code editor for README.txt' })).toBeVisible();
    await idePane(page, 'files');
  }
  await expect(tree).toBeVisible();
  return { tree, reads, writes, listings, diffs, errors };
}

test('IDE changed files reach unopened descendants and preserve exact Git paths', async ({ page, browserName }) => {
  const { tree, reads, writes, listings, diffs, errors } = await mockTree(page);
  const dot = (folder: string) => tree.getByRole('button', { name: 'Show changed files in ' + folder, exact: true });
  const top = tree.getByTestId('ide-tree-root-node').getByRole('treeitem');
  await expect(dot('orchard')).toBeVisible();
  await expect(top).toHaveAccessibleDescription(/Contains changes/);
  await top.press('ArrowRight');
  await expect(dot('src')).toBeVisible();
  await expect(dot('clean')).toHaveCount(0);
  await expect(tree.getByRole('tree').locator('[tabindex="0"]')).toHaveCount(1);
  // Hovering the row exposes its actions. The original target must stay under the pointer.
  const mark = dot('src');
  const bounds = (await mark.boundingBox())!;
  const x = bounds.x + bounds.width / 2, y = bounds.y + bounds.height / 2;
  await page.mouse.move(x, y);
  await expect.poll(() => mark.evaluate((el, point) =>
    el.contains(document.elementFromPoint(point.x, point.y)), { x, y })).toBe(true);
  await page.mouse.click(x, y);
  const dialog = page.getByRole('dialog', { name: 'Changed files' });
  const filter = dialog.getByRole('searchbox');
  await expect(filter).toBeFocused();
  await expect(dialog).toContainText('4 of 4 changed files');
  await expect(dialog).toContainText('Git limited the list of untracked files');
  await expect(dialog).not.toContainText('src-other');
  await expect(dialog.getByRole('button', { name: /deep\/draft.txt.*Untracked/ })).toBeVisible();
  expect(listings).not.toContain(root + '/src/deep');
  // The IDE may open a welcome file automatically. The dialog must not read any changed file.
  expect(reads.filter(path => path !== root + '/README.txt')).toEqual([]);
  await expectFullyInViewport(page, dialog);
  await taskEvidence(page, 'changed-files');
  await filter.fill('then.txt');
  await expect(dialog).toContainText('1 of 4 changed files');
  await expect(dialog.getByRole('button', { name: /now.txt.*Renamed.*then.txt/ })).toBeVisible();
  await filter.fill('notes.txt');
  // macOS WebKit includes buttons in the tab sequence with Option-Tab.
  await filter.press(browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab');
  const target = dialog.getByRole('button', { name: /deep\/notes.txt.*Modified/ });
  await expect(target).toBeFocused();
  await target.press('Enter');
  await expect(dialog).toBeHidden();
  await expect.poll(() => reads).toContain(root + '/src/deep/notes.txt');
  const active = tree.getByRole('treeitem', { selected: true });
  await expect(active).toContainText('notes.txt');
  await expect(active.getByTestId('ide-tree-git-status')).toHaveText('M');
  await expect(active).toHaveAccessibleDescription('Modified');
  await expect(active).toHaveAttribute('tabindex', '0');
  await expect(dot('deep')).toBeVisible();
  await taskEvidence(page, 'changed-revealed');
  const deep = tree.locator('[data-tree-key="' + root + '/src/deep"]');
  await deep.press('Shift+F10');
  await page.getByRole('menuitem', { name: 'Show changed files…' }).press('Enter');
  await expect(dialog).toContainText('3 of 3 changed files');
  await dialog.getByRole('button', { name: /removed.txt.*Deleted.*Show in Git/ }).press('Enter');
  await expect(page.locator('.gc-diff-path')).toHaveText('src/deep/removed.txt');
  expect(reads.some(file => file.endsWith('/removed.txt'))).toBe(false);
  await expect.poll(() => diffs).toContain('src/deep/removed.txt');
  expect(writes).toEqual([]);
  expect(errors).toEqual([]);
});

test.describe('phone Files pane', () => {
  test.use({ hasTouch: true, viewport: { width: 390, height: 844 } });
  test('a changed file pushes the editor and Back shows the exact untracked file', async ({ page }) => {
    const { tree, reads, writes, errors } = await mockTree(page);
    await tree.getByRole('button', { name: 'Show changed files in orchard' }).tap();
    const dialog = page.getByRole('dialog', { name: 'Changed files' });
    await dialog.getByRole('button', { name: /src\/deep\/draft.txt.*Untracked/ }).tap();
    await expect(page.getByRole('textbox', { name: 'Code editor for draft.txt' })).toBeVisible();
    await idePane(page, 'files');
    const current = tree.getByRole('treeitem', { selected: true });
    await expect(current).toHaveAccessibleDescription('Untracked');
    await expect(current).toContainText('draft.txt');
    await expect(current.getByTestId('ide-tree-git-status')).toHaveText('?');
    expect(reads).toContain(root + '/src/deep/draft.txt');
    expect(writes).toEqual([]);
    expect(errors).toEqual([]);
    await taskEvidence(page, 'changed-phone-revealed');
  });

  test('a changed root opens from its mark without expanding and deleted files reach Git', async ({ page }) => {
    const { tree, reads, writes, errors } = await mockTree(page);
    const top = tree.getByTestId('ide-tree-root-node').getByRole('treeitem');
    const mark = tree.getByRole('button', { name: 'Show changed files in orchard' });
    await expect(mark).toBeVisible();
    if (await top.getAttribute('aria-expanded') === 'true') await top.tap();
    await expect(top).toHaveAttribute('aria-expanded', 'false');
    await mark.tap();
    const dialog = page.getByRole('dialog', { name: 'Changed files' });
    await expect(dialog).toContainText('5 of 5 changed files');
    await expectFullyInViewport(page, dialog);
    await expect(top).toHaveAttribute('aria-expanded', 'false');
    await taskEvidence(page, 'changed-phone');
    await dialog.getByRole('button', { name: /src\/deep\/removed.txt.*Deleted/ }).tap();
    await expect(page.locator('.gc-diff-path')).toBeVisible();
    await expect(page.locator('.gc-diff-path')).toHaveText('src/deep/removed.txt');
    await taskEvidence(page, 'changed-phone-diff');
    expect(reads.some(file => file.endsWith('/removed.txt'))).toBe(false);
    expect(writes).toEqual([]);
    expect(errors).toEqual([]);
  });
});
