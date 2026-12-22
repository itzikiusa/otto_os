import { test, expect, type APIRequestContext, type APIResponse, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { runBarCommand } from './helpers';
import { apiCtx } from './seed';

// Setting up Factory work against the REAL daemon, no mocked route: any
// folder by its path, flows made and edited, and what an unfinished edit keeps.
const SHOTS = process.env.OTTO_E2E_SHOTS;
const shot = async (page: Page, name: string): Promise<void> => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' });
};
// eslint-disable-next-line @typescript-eslint/no-explicit-any
async function json(r: APIResponse): Promise<any> {
  expect(r.ok(), await r.text()).toBe(true);
  return r.json();
}
const last = (p: string): string => p.split('/').pop()!;

interface Place { ctx: APIRequestContext; api: string; ws: string; app: string; lib: string; plain: string; file: string; errors: string[] }
/** A workspace with one repository; outside it a repository and a folder without Git. */
async function place(page: Page, branches: string[] = ['develop']): Promise<Place> {
  const base = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-factory-setup-')));
  const id = base.slice(-6).toLowerCase();
  const repo = (path: string, more: string[]): string => {
    mkdirSync(path, { recursive: true });
    const git = (args: string[], input?: string) => execFileSync('git', ['-C', path, ...args], { stdio: [input ? 'pipe' : 'ignore', 'pipe', 'ignore'], input }).toString().trim();
    git(['init', '-q', '-b', 'main']);
    git(['config', 'user.email', 'e2e@otto.local']);
    git(['config', 'user.name', 'E2E']);
    writeFileSync(join(path, 'README.md'), '# repo\n');
    git(['add', '-A']);
    git(['commit', '-q', '-m', 'init']);
    const head = git(['rev-parse', 'HEAD']);
    git(['update-ref', '--stdin'], more.map((b) => `create refs/heads/${b} ${head}\n`).join(''));
    return path;
  };
  const app = repo(join(base, 'ws', 'app'), branches);
  const lib = repo(join(base, 'elsewhere', `lib-${id}`), ['develop']);
  const plain = join(base, 'elsewhere', `notes-${id}`);
  mkdirSync(join(plain, 'drafts'), { recursive: true });
  const file = join(plain, 'todo.md');
  writeFileSync(file, 'x\n');
  const { ctx, base: at } = await apiCtx();
  const api = `${at}/api/v1`;
  const ws = (await json(await ctx.post(`${api}/workspaces`, { data: { name: 'Factory set-up', root_path: join(base, 'ws') } }))).id as string;
  await json(await ctx.post(`${api}/workspaces/${ws}/repos`, { data: { path: app, name: 'app' } }));
  await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), ws);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  return { ctx, api, ws, app, lib, plain, file, errors };
}
const done = async (p: Place): Promise<void> => {
  await p.ctx.dispose();
  expect(p.errors, p.errors.join('\n')).toEqual([]);
};
const flows = async (p: Place): Promise<{ id: string; name: string; shortcut: string | null; builtin: boolean; config: { checks: { title: string; command: string }[]; max_worktrees: number } }[]> =>
  (await json(await p.ctx.get(`${p.api}/thread-flows/presets?workspace_id=${p.ws}`))).presets;

test('any folder by its path: the search and Browse… both take it, and say why not', async ({ page }) => {
  test.setTimeout(120_000);
  const p = await place(page);
  await page.goto('/#/factory/new');
  const repo = page.getByTestId('factory-repo');
  await expect(repo).toContainText('app', { timeout: 20_000 });
  const list = page.getByTestId('factory-repo-list');
  const paste = async (text: string): Promise<void> => {
    if (!(await list.isVisible())) await repo.click();
    await list.getByRole('combobox').fill(text);
  };

  // Not there, a file, and not allowed are three different answers.
  await paste(`${p.lib}-gone`);
  await expect(list).toContainText('This folder does not exist', { timeout: 15_000 });
  await shot(page, '05-search-missing');
  await expect(list.getByRole('option')).toHaveCount(0);
  await paste(p.file);
  await expect(list).toContainText('This is a file, not a folder');
  await paste('/');
  await expect(list).toContainText('Not allowed:');
  await expect(list).toContainText('not one project');
  await shot(page, '05-search-refused');

  // A repository no list knows, pasted the way a terminal quotes it.
  await paste(`'${p.lib}/'`);
  await expect(list.getByRole('option')).toHaveCount(1);
  await expect(list).toContainText('Use this folder');
  await expect(list).toContainText('A Git repository');
  await shot(page, '05-search-git');
  await page.keyboard.press('Enter');
  await expect(repo).toContainText(last(p.lib));
  await expect(page.getByTestId('how-it-will-run').getByTestId('factory-team')).toBeVisible({ timeout: 15_000 });

  // Browse… opens around the chosen one, with it selected.
  await page.getByTestId('factory-repo-browse').click();
  const browse = page.getByRole('dialog', { name: 'Choose a repository or folder' });
  await expect(browse.getByRole('navigation', { name: 'Folder path' })).toHaveAttribute('data-path', join(p.lib, '..'), { timeout: 15_000 });
  await expect(browse.getByTestId('folder-target')).toContainText(last(p.lib));
  await expect(browse).toContainText(last(p.plain));
  await expect(browse).not.toContainText('No matches.');
  await shot(page, '06-browse-selected');

  // A path that leads nowhere leaves nothing to use: not the folder before it.
  const use = browse.getByRole('button', { name: 'Use this folder' });
  const box = browse.getByLabel('Filter folders');
  await box.fill(`${p.plain}-gone`);
  await expect(browse.getByTestId('folder-typed')).toContainText('This folder does not exist');
  await expect(use).toBeDisabled();
  await expect(browse.getByTestId('folder-target')).toHaveCount(0);
  await shot(page, '05-browse-missing');
  await box.fill('nothing-is-called-this');
  await expect(browse).toContainText('No matches.');
  await expect(use).toBeDisabled();
  await box.fill('/');
  await expect(browse.getByTestId('folder-verdict')).toContainText('Not allowed:');
  await expect(use).toBeDisabled();

  // Without Git: usable, and it says what that means before and after.
  await box.fill(p.plain);
  await expect(browse.getByTestId('folder-verdict')).toContainText('Not a Git repository. You can still use it');
  await shot(page, '05-browse-plain');
  await use.click();
  await expect(repo).toContainText(last(p.plain));
  await expect(page.getByTestId('factory-no-git')).toContainText('Straight into the files', { timeout: 15_000 });
  await expect(page.getByText('Base branch', { exact: true })).toHaveCount(0);
  await shot(page, '07-no-git');

  // A folder inside a repository, and the item the daemon then makes of the plain one.
  await paste(join(p.plain, 'drafts'));
  await expect(list).toContainText('Not a Git repository');
  await page.keyboard.press('Escape');
  await page.keyboard.press('Escape');
  await page.getByLabel('What should change?').fill('Sort my notes');
  await page.getByTestId('factory-create-hold').click();
  await expect(page.getByTestId('item-state')).toHaveText('On hold', { timeout: 20_000 });
  const item = await json(await p.ctx.get(`${p.api}/factory/items/${page.url().split('/').pop()}`));
  expect(item.folder).toBe(p.plain);
  await done(p);
});

test('a new flow asks what to start from; its shortcut and a half-typed check are kept and saved', async ({ page }) => {
  test.setTimeout(120_000);
  const p = await place(page);
  await page.goto('/#/factory/flows');
  await expect(page.getByTestId('flow-detail')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('flow-row-bug-hunt-fix')).toContainText('/bugfix');
  await expect(page.getByTestId('flow-new')).toHaveText('New flow');
  await shot(page, '15-flows');
  await page.getByTestId('flow-new').click();
  const start = page.getByTestId('flow-start');
  await expect(start).toContainText('What should it start from?');
  await shot(page, '15-start-from');
  await start.getByLabel('Filter flows to start from').fill('bug');
  await start.getByTestId('flow-from-bug-hunt-fix').click();
  const name = page.getByTestId('flow-edit-name');
  await expect(name).toBeFocused();
  await page.keyboard.type('Careful bugs');

  // Shortcut: taken, Otto's own, malformed, then a free one.
  const key = page.getByTestId('flow-edit-shortcut');
  const save = page.getByTestId('flow-save');
  await expect(key).toHaveValue('');
  for (const [typed, why] of [['/bugfix', 'already starts “'], ['clear', 'Otto’s own'], ['/no!', 'letters, digits']] as const) {
    await key.fill(typed);
    await expect(page.getByTestId('flow-detail')).toContainText(why);
    await expect(save).toBeDisabled();
  }
  await shot(page, '13-shortcut-problem');
  await key.fill('careful');
  await key.blur();
  await expect(key).toHaveValue('/careful');

  // A check begun on its tab outlives a look at another tab, and blocks Save while it is not whole.
  await page.getByTestId('flow-tab-checks').click();
  await page.getByTestId('flow-check-add').click();
  await page.getByTestId('flow-check-command').fill('npm test');
  await page.getByTestId('flow-tab-limits').click();
  await expect(save).toBeDisabled();
  await expect(page.getByTestId('flow-detail')).toContainText('Unfinished check:');
  await shot(page, '09-check-unfinished');
  await page.getByTestId('flow-tab-checks').click();
  await expect(page.getByTestId('flow-check-command')).toHaveValue('npm test');
  await page.getByTestId('flow-check-title').fill('All tests pass');
  await page.getByTestId('flow-tab-limits').click();
  await save.click();
  await expect(page.getByTestId('flow-list')).toContainText('Careful bugs', { timeout: 15_000 });
  await expect(page.getByTestId('flow-list')).toContainText('/careful');
  const mine = (await flows(p)).find((f) => f.name === 'Careful bugs')!;
  expect(mine.shortcut).toBe('/careful');
  expect(mine.config.checks.at(-1)).toMatchObject({ title: 'All tests pass', command: 'npm test' });
  await shot(page, '13-shortcut-list');

  // On a saved flow the open check is an unsaved change, asked about before leaving.
  await page.getByTestId('flow-tab-checks').click();
  await page.getByTestId('flow-check-add').click();
  await expect(save).toHaveCount(0);
  await page.getByTestId('flow-check-title').fill('Half a check');
  await expect(page.getByTestId('flow-detail')).toContainText('Unfinished check:');
  await page.getByTestId('flow-row-bug-hunt-fix').click();
  const ask = page.getByRole('dialog', { name: 'Discard unsaved changes?' });
  await expect(ask).toBeVisible();
  await ask.getByRole('button', { name: 'Keep editing' }).click();
  await expect(page.getByTestId('flow-check-title')).toHaveValue('Half a check');
  await page.getByTestId('flow-discard').click();
  await expect(page.getByTestId('flow-check-title')).toHaveCount(0);

  // A change made for one item, kept as a flow, with the check typed there too.
  await page.getByTestId('flow-use').click();
  await expect(page.getByTestId('factory-flow')).toContainText('Careful bugs', { timeout: 15_000 });
  await page.getByTestId('factory-customize').click({ timeout: 15_000 });
  const modal = page.getByRole('dialog', { name: /Customize Careful bugs/ });
  await modal.getByTestId('flow-tab-limits').click();
  await modal.getByTestId('field-max_worktrees').fill('5');
  await modal.getByTestId('flow-tab-checks').click();
  await modal.getByTestId('flow-check-add').click();
  await modal.getByTestId('flow-check-title').fill('It builds');
  await modal.getByTestId('flow-check-command').fill('npm run build');
  await modal.getByTestId('customize-save-as').click();
  const prompt = page.getByRole('dialog', { name: 'Save as a new flow' });
  await expect(prompt).toBeVisible();
  await shot(page, '15-save-as');
  await prompt.getByRole('textbox').fill('Careful and wide');
  await prompt.getByRole('button', { name: 'Save flow' }).click();
  await expect(modal).toHaveCount(0, { timeout: 15_000 });
  await expect(page.getByTestId('factory-flow')).toContainText('Careful and wide');
  await expect(page.locator('[data-limit="max_worktrees"]')).toContainText('5', { timeout: 15_000 });
  await expect(page.getByTestId('factory-changes')).toHaveCount(0);
  const wide = (await flows(p)).find((f) => f.name === 'Careful and wide')!;
  expect(wide.config.max_worktrees).toBe(5);
  expect(wide.shortcut).toBeNull();
  expect(wide.config.checks.map((c) => c.title)).toEqual(expect.arrayContaining(['All tests pass', 'It builds']));
  await done(p);
});

test('the draft survives a reload; numbers out of range are said; 1,500 branches stay searchable', async ({ page }) => {
  test.setTimeout(120_000);
  const p = await place(page, Array.from({ length: 1500 }, (_, i) => `team/feature-${String(i).padStart(4, '0')}`));
  // From another page ⌘K knows Factory's screens.
  for (const [words, to] of [['Show Factory flows', /factory\/flows/], ['Factory settings', /factory\/settings/]] as const) {
    await page.goto('/#/home');
    await expect(page.getByRole('heading', { name: 'Needs you' })).toBeVisible({ timeout: 20_000 });
    await runBarCommand(page, words);
    await expect(page).toHaveURL(to);
  }

  // Settings: the range is on screen; 99 stays 99 and is not saved.
  const items = page.getByTestId('field-max_running_items');
  await expect(items).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('[data-field="max_running_items"]')).toContainText('1 to 20');
  for (const bad of ['99', '0', 'many']) {
    await items.fill(bad);
    await items.blur();
    await expect(items).toHaveValue(bad);
    await expect(page.getByTestId('problem-max_running_items')).toContainText('1 to 20');
    await expect(page.getByTestId('settings-save')).toBeDisabled();
  }
  await shot(page, '19-range');
  await items.fill('4');
  await page.getByTestId('settings-save').click();
  await expect(page.getByTestId('settings-save')).toHaveCount(0, { timeout: 15_000 });

  await page.goto('/#/home');
  await expect(page.getByRole('heading', { name: 'Needs you' })).toBeVisible();
  await runBarCommand(page, 'New work item');
  await expect(page.getByTestId('factory-repo')).toContainText('app', { timeout: 20_000 });
  await page.getByTestId('factory-base').click();
  const branches = page.getByTestId('factory-base-list');
  await expect(branches).toContainText('Showing 200 of 1,501 branches', { timeout: 15_000 });
  await shot(page, '20-branches');
  await page.keyboard.type('1499');
  await expect(branches.getByRole('option')).toHaveCount(2);
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('factory-base')).toContainText('team/feature-1499');

  await page.getByLabel('What should change?').fill('Keep me over a reload');
  await page.getByTestId('factory-kind').getByRole('button', { name: 'Performance' }).click();
  const goals = page.getByTestId('factory-performance');
  await expect(goals).toContainText('Search passes', { timeout: 15_000 });
  await expect(goals).toContainText('Candidates to look for');
  await shot(page, '18-goals');
  await goals.getByTestId('factory-perf-example').click();
  await expect(goals.getByTestId('field-discovery_passes')).toHaveValue('5');
  await expect(goals.getByTestId('factory-perf-example')).toHaveCount(0);
  await expect(page.getByTestId('factory-changes')).toContainText('Search passes');
  await shot(page, '18-example');
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
  await page.getByTestId('factory-file-input').setInputFiles({ name: 'screen.png', mimeType: 'image/png', buffer: png });
  await expect(page.getByTestId('factory-attachments')).toContainText('screen.png');
  await page.locator('summary', { hasText: 'More: links' }).click();
  const links = page.getByTestId('factory-links').getByRole('textbox');
  await links.fill('https://tickets.test/1 https://design.test/a,b');
  await links.press('Enter');
  await links.fill('not a link');
  await links.press('Enter');
  await expect(page.getByTestId('factory-links')).toContainText('A link starts with');
  await links.fill('');

  await page.reload();
  await expect(page.getByLabel('What should change?')).toHaveValue('Keep me over a reload', { timeout: 20_000 });
  await expect(page.getByText('Not kept over the reload: 1 file.')).toBeVisible();
  await expect(page.getByTestId('factory-base')).toContainText('team/feature-1499');
  await expect(page.getByTestId('factory-links').getByRole('listitem')).toHaveCount(2);
  await expect(goals.getByTestId('field-finding_target')).toHaveValue('100', { timeout: 15_000 });
  await shot(page, '19-draft-back');

  // Fewer worktrees than agents: one press makes them match.
  await goals.getByTestId('field-verify_fix_rounds').fill('99');
  await goals.getByTestId('field-verify_fix_rounds').blur();
  await expect(goals.getByTestId('problem-verify_fix_rounds')).toContainText('0 to 20');
  await expect(page.getByTestId('factory-create')).toBeDisabled();
  await goals.getByTestId('field-verify_fix_rounds').fill('2');
  await page.getByTestId('factory-customize').click();
  await page.getByTestId('factory-customize-modal').getByTestId('flow-tab-limits').click();
  await page.getByTestId('factory-customize-modal').getByTestId('field-max_worktrees').fill('2');
  await page.getByTestId('customize-done').click();
  await page.getByTestId('factory-raise-worktrees').click({ timeout: 15_000 });
  await expect(page.getByTestId('factory-raise-worktrees')).toHaveCount(0, { timeout: 15_000 });

  await page.getByTestId('factory-create-hold').click();
  await expect(page.getByTestId('item-state')).toHaveText('On hold', { timeout: 20_000 });
  const item = await json(await p.ctx.get(`${p.api}/factory/items/${page.url().split('/').pop()}`));
  expect(item.base_branch).toBe('team/feature-1499');
  expect(item.links).toEqual(['https://tickets.test/1', 'https://design.test/a,b']);
  expect(item.config.max_worktrees).toBe(item.config.max_parallel_agents);
  // Created: the draft is gone for good.
  await page.goto('/#/factory/new');
  await page.reload();
  await expect(page.getByTestId('factory-repo')).toContainText('app', { timeout: 20_000 });
  await expect(page.getByLabel('What should change?')).toHaveValue('');
  await done(p);
});
