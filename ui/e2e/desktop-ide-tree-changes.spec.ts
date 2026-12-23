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

/** More project folders beside the first, all closed, each its own repository. Only one has a change. */
const plots = Array.from({ length: 30 }, (_, i) => '/synthetic/plot-' + String(i + 1).padStart(2, '0'));
const changedPlot = plots[28];

async function mockTree(page: Page, many = false) {
  const reads: string[] = [], writes: string[] = [], listings: string[] = [], diffs: string[] = [];
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  const folders: Record<string, string[]> = {
    [root]: ['README.txt', 'src', 'src-other', 'clean'],
    [root + '/src']: ['deep', 'now.txt'],
    [root + '/src/deep']: ['notes.txt', 'draft.txt'],
    [root + '/src-other']: ['notes.txt'],
    ...Object.fromEntries(plots.map(plot => [plot, ['api', 'read.txt']])),
    [changedPlot + '/api']: ['v1'],
    [changedPlot + '/api/v1']: ['handler.txt', 'other.txt'],
  };
  const repos = [repo, ...(many ? plots.map(plot => ({ ...repo, id: plot.slice(11), name: plot.slice(11), path: plot })) : [])];
  let checking = 0, mostChecking = 0;
  const detected: string[] = [];
  await taskTheme(page);
  const named = [{ id: project, name: 'Orchard', primary_root: root, folders: repos.map(r => r.path), pinned: true }];
  await page.addInitScript(({ wid, project, named }) => Object.assign(localStorage, {
    otto_workspace: wid, otto_bar_pref: 'hidden', otto_firstrun_dismissed: '1',
    otto_git_auto_fetch: JSON.stringify({ enabled: false }),
    'otto.ide.agentOpen': '0', 'otto.ide.activeProjectId.v1': project,
    // The project list a returning browser has: without it the IDE opens the workspace's folder.
    'otto.ide.projects.v1': JSON.stringify(named),
  }), { wid, project, named });
  await page.route('**/api/v1/**', route => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown) => route.fulfill({ json });
    if (path === '/workspaces') return send([{ id: wid, name: 'Sample', root_path: root, settings: {}, archived: false, my_role: 'admin' }]);
    if (path === '/ide/projects') return send({ projects: named });
    if (path === '/ide/fs/watch') return send({ watched: [] });
    if (path === '/ide/fs/tree') {
      const dir = url.searchParams.get('path') || url.searchParams.get('root') || root;
      listings.push(dir);
      return send({ root: url.searchParams.get('root') || root, path: dir, entries: (folders[dir] ?? []).map(name =>
        ({ name, path: dir + '/' + name, kind: name.endsWith('.txt') ? 'file' : 'dir' })) });
    }
    if (path === '/ide/fs/file' && req.method() === 'GET') {
      const file = url.searchParams.get('path')!;
      reads.push(file);
      if (file.endsWith('/handler.txt')) {
        return send({ path: file, content: 'one\ntwo\nnew\nfour\n', sha256: '1'.repeat(64), size: 17, line_count: 4, truncated: false, read_only: false });
      }
      return send({ path: file, content: 'Example\n', sha256: '0'.repeat(64), size: 8, line_count: 1, truncated: false, read_only: false });
    }
    if (path === '/ide/fs/git-base' && url.searchParams.get('path')?.endsWith('/handler.txt')) {
      return send({ in_repo: true, head_exists: true, content: 'one\ntwo\nthree\nfour\n', binary: false, truncated: false });
    }
    if (path === '/workspaces/' + wid + '/repos/detect') {
      const asked = (req.postDataJSON() as { path?: string } | null)?.path;
      detected.push(asked ?? '');
      mostChecking = Math.max(mostChecking, ++checking);
      setTimeout(() => { checking--; void send(repos.find(r => r.path === asked) ?? repo); }, many ? 25 : 0);
      return;
    }
    if (path === '/workspaces/' + wid + '/repos' || path === '/repos') return send([repo]);
    const plot = many && path.endsWith('/status') ? repos.find(r => path === '/repos/' + r.id + '/status') : undefined;
    if (plot) return send({ branch: 'main', changes: plot.path === changedPlot ? [{ path: 'api/v1/handler.txt', kind: 'modified', staged: false, unstaged: true }] : [] });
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
  return { tree, reads, writes, listings, diffs, errors, detected, mostChecking: () => mostChecking };
}

test('IDE changed files reach unopened descendants and preserve exact Git paths', async ({ page, browserName }) => {
  const { tree, reads, writes, listings, diffs, errors } = await mockTree(page);
  // A closed folder says what changed below it: how many files, or the one file's path.
  const dot = (folder: string) => tree.getByRole('button', { name: new RegExp('(files|file .+) in ' + folder + '$'), includeHidden: true });
  const top = tree.getByTestId('ide-tree-root-node').getByRole('treeitem');
  await expect(dot('orchard').or(dot('src')).first()).toBeVisible();
  await expect(top).toHaveAccessibleDescription(/Contains changes/);
  await top.press('ArrowRight');
  await expect(dot('src')).toHaveText('4+ changed');
  await expect(dot('src-other')).toHaveText('notes.txt');
  await expect(dot('clean')).toHaveCount(0);
  await expect(dot('orchard')).toHaveCount(0);
  await expect(tree.getByRole('tree').locator('[tabindex="0"]')).toHaveCount(1);
  // Hovering the row exposes its actions. The original target must stay under the pointer.
  const mark = dot('src');
  const bounds = (await mark.boundingBox())!;
  const x = bounds.x + bounds.width / 2, y = bounds.y + bounds.height / 2;
  await page.mouse.move(x, y);
  await expect.poll(() => mark.evaluate((el, point) =>
    el.contains(document.elementFromPoint(point.x, point.y)), { x, y })).toBe(true);
  await tree.locator('[data-tree-key="' + root + '/src"]').press('Shift+F10');
  await page.getByRole('menuitem', { name: 'Show changed files…' }).press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Changed files' });
  const filter = dialog.getByRole('searchbox');
  await expect(filter).toBeFocused();
  await expect(dialog).toContainText('4 of 4 changed files');
  await expect(dialog).toContainText('Git limited the list of untracked files');
  await expect(dialog).not.toContainText('src-other');
  await expect(dialog.getByRole('button', { name: /deep\/draft.txt.*Untracked/ })).toBeVisible();
  expect(listings).not.toContain(root + '/src/deep');
  // The IDE may open a welcome file automatically. The dialog must not read any changed file.
  expect(reads.filter(path => path !== root + '/README.txt' && !path.endsWith('/.gitmodules'))).toEqual([]);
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
  // Its other files have rows of their own now; the deleted one can only be named here.
  await expect(dot('deep')).toHaveText('removed.txtdeleted');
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

test('one changed repository among many closed ones says what changed, and one click goes there', async ({ page }) => {
  const { tree, reads, writes, listings, errors, detected, mostChecking } = await mockTree(page, true);
  const total = tree.getByTestId('ide-tree-change-total');
  const scroller = tree.locator('.tree-scroll');
  // The changed row is far below the fold: the line above the tree says so, and it is only
  // the whole answer once every repository was looked into.
  await expect(total).toHaveText('1 changed in 1 repository', { timeout: 20_000 });
  expect(new Set(detected.filter(path => plots.includes(path))).size).toBe(plots.length);
  expect(detected.filter(path => path === changedPlot)).toHaveLength(1);
  // The project's own detection may run beside the two background ones.
  expect(mostChecking()).toBeLessThanOrEqual(4);
  const before = detected.length;
  const row = tree.getByTestId('ide-tree-attached-root').filter({ hasText: 'plot-29' });
  await expect(async () => {
    await scroller.hover();
    await page.mouse.wheel(0, 200);
    await expect(row).toBeVisible({ timeout: 300 });
  }).toPass({ timeout: 10_000 });
  // The file's path stands right after the name, in place of the folder's own path.
  const mark = row.getByTestId('ide-tree-change-mark');
  await expect(mark).toHaveText('api/v1/handler.txt');
  await expect(row.locator('.tree-root-path')).toHaveCount(0);
  await expect(row.getByRole('treeitem')).toHaveAccessibleDescription(/\/synthetic\/plot-29\. Contains changes: api\/v1\/handler\.txt/);
  const name = (await row.locator('.tree-name').boundingBox())!, place = (await mark.boundingBox())!;
  expect(place.x - (name.x + name.width)).toBeLessThan(16);
  const quiet = tree.getByTestId('ide-tree-attached-root').filter({ hasText: 'plot-28' });
  await expect(quiet.getByTestId('ide-tree-change-mark')).toHaveCount(0);
  await expect(quiet).toContainText('/synthetic/plot-28');
  // The full path opens beside the pane, over no other row's name.
  await row.getByRole('treeitem').hover();
  const tip = page.getByTestId('ide-tree-tip');
  await expect(tip).toContainText('/synthetic/plot-29');
  await expectFullyInViewport(page, tip);
  const pane = (await scroller.boundingBox())!;
  expect((await tip.boundingBox())!.x).toBeGreaterThanOrEqual(pane.x + pane.width);
  await taskEvidence(page, 'changed-many-roots');
  // Nothing was opened, listed or asked twice by looking and scrolling.
  expect(detected.length).toBe(before);
  expect(listings.some(dir => dir.startsWith(changedPlot))).toBe(false);
  await expect(row.getByRole('treeitem')).toHaveAttribute('aria-expanded', 'false');

  await mark.click();
  const current = tree.getByRole('treeitem', { selected: true });
  await expect(current).toContainText('handler.txt');
  await expect(current).toBeInViewport();
  await expect(tree.locator('[data-tree-key="' + changedPlot + '/api/v1"]')).toHaveAttribute('aria-expanded', 'true');
  expect(reads).toContain(changedPlot + '/api/v1/handler.txt');
  await expect(page.getByTestId('ide-status-cursor')).toContainText('Ln 3');
  // Its file row shows the change now, so no folder above repeats it.
  await expect(tree.getByTestId('ide-tree-change-mark')).toHaveCount(0);

  // The line above the tree goes there too, from anywhere.
  await scroller.evaluate(el => { el.scrollTop = 0; });
  await expect(current).not.toBeInViewport();
  await total.getByRole('button', { name: '1 changed in 1 repository' }).click();
  await expect(current).toContainText('handler.txt');
  await expect(current).toBeInViewport();
  expect(writes).toEqual([]);
  expect(errors).toEqual([]);
});

test.describe('phone Files pane', () => {
  test.use({ hasTouch: true, viewport: { width: 390, height: 844 } });
  test('a changed file pushes the editor and Back shows the exact untracked file', async ({ page }) => {
    const { tree, reads, writes, errors } = await mockTree(page);
    await tree.getByTestId('ide-tree-root-node').getByRole('treeitem').press('Shift+F10');
    await page.getByRole('menuitem', { name: 'Show changed files…' }).tap();
    const dialog = page.getByRole('dialog', { name: 'Changed files' });
    await dialog.getByRole('button', { name: /src\/deep\/draft.txt.*Untracked/ }).tap();
    await expect(page.getByRole('textbox', { name: 'Code editor for draft.txt' })).toBeVisible();
    await idePane(page, 'files');
    const current = tree.getByRole('treeitem', { selected: true });
    await expect(current).toHaveAccessibleDescription('Untracked');
    await expect(current).toContainText('draft.txt');
    await expect(current.getByTestId('ide-tree-git-status')).toHaveText('A');
    expect(reads).toContain(root + '/src/deep/draft.txt');
    expect(writes).toEqual([]);
    expect(errors).toEqual([]);
    await taskEvidence(page, 'changed-phone-revealed');
  });

  test('a changed root lists its files without expanding and deleted files reach Git', async ({ page }) => {
    const { tree, reads, writes, errors } = await mockTree(page);
    const top = tree.getByTestId('ide-tree-root-node').getByRole('treeitem');
    const mark = tree.getByRole('button', { name: 'Go to 5 changed files in orchard', includeHidden: true });
    if (await top.getAttribute('aria-expanded') === 'true') await top.tap();
    await expect(top).toHaveAttribute('aria-expanded', 'false');
    await expect(mark).toHaveText('5+ changed');
    await top.press('Shift+F10');
    await page.getByRole('menuitem', { name: 'Show changed files…' }).tap();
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
