import { test, expect, type APIRequestContext, type APIResponse, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, renameSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';

// Where a work item works, against the REAL daemon, no mocked route: finding a
// repository nobody registered, never one of Otto's own work folders, and a
// folder or branch that does not exist.
const SHOTS = process.env.OTTO_E2E_SHOTS;
const shot = async (page: Page, name: string): Promise<void> => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' });
};
// eslint-disable-next-line @typescript-eslint/no-explicit-any
async function json(r: APIResponse): Promise<any> {
  expect(r.ok(), await r.text()).toBe(true);
  return r.json();
}

interface Place { ctx: APIRequestContext; api: string; ws: string; root: string; app: string; elsewhere: string; lib: string; errors: string[] }
async function place(page: Page): Promise<Place> {
  const base = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-factory-places-')));
  const id = base.slice(-6).toLowerCase();
  const repo = (path: string): string => {
    mkdirSync(path, { recursive: true });
    const git = (...args: string[]) => execFileSync('git', ['-C', path, ...args], { stdio: 'ignore' });
    git('init', '-q', '-b', 'main');
    git('config', 'user.email', 'e2e@otto.local');
    git('config', 'user.name', 'E2E');
    writeFileSync(join(path, 'README.md'), '# repo\n');
    writeFileSync(join(path, '.gitignore'), '.fake-claude/\n');
    git('add', '-A');
    git('commit', '-q', '-m', 'init');
    git('branch', 'develop');
    return path;
  };
  const root = join(base, 'ws');
  const app = repo(join(root, 'app'));
  // Deep enough that a search below the temporary folder, where other specs keep repositories, misses it.
  const elsewhere = join(base, 'a', 'b', 'elsewhere');
  const lib = repo(join(elsewhere, 'payments', `checkout-gateway-${id}`));
  const { ctx, base: at } = await apiCtx();
  const api = `${at}/api/v1`;
  const ws = (await json(await ctx.post(`${api}/workspaces`, { data: { name: 'Factory places', root_path: root } }))).id as string;
  await json(await ctx.post(`${api}/workspaces/${ws}/repos`, { data: { path: app, name: 'app' } }));
  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, ws);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  return { ctx, api, ws, root, app, elsewhere, lib, errors };
}
const done = async (p: Place): Promise<void> => {
  await p.ctx.dispose();
  expect(p.errors, p.errors.join('\n')).toEqual([]);
};

test('a repository nobody registered: where Otto looked, another folder to search, then it is there', async ({ page }) => {
  test.setTimeout(120_000);
  const p = await place(page);
  const name = p.lib.split('/').pop()!;
  await page.goto('/#/factory/new');
  const repo = page.getByTestId('factory-repo');
  await expect(repo).toContainText('app', { timeout: 20_000 });
  await repo.click();
  const list = page.getByTestId('factory-repo-list');
  await expect(list.getByRole('option').first()).toBeVisible({ timeout: 15_000 });
  await list.getByRole('combobox').fill(`gateway ${name.slice(-6)}`);
  await expect(list).toContainText('No repository matches', { timeout: 15_000 });
  await expect(page.getByTestId('factory-repo-searched')).toContainText('Searched in');
  await expect(page.getByTestId('factory-repo-searched')).toContainText('/ws');
  await shot(page, 'places-nothing');

  await page.getByTestId('factory-repo-add-folder').click();
  const browse = page.getByRole('dialog', { name: 'Look for repositories in' });
  await browse.getByLabel('Filter folders').fill(p.elsewhere);
  await browse.getByRole('button', { name: 'Use this folder' }).click();
  // The same words are asked again, in any order, and Settings lists the folder.
  await expect(list.getByRole('option')).toHaveCount(1, { timeout: 15_000 });
  await expect(list.getByRole('option')).toContainText(name);
  await expect(list.getByRole('combobox')).toHaveValue(`gateway ${name.slice(-6)}`);
  await shot(page, 'places-found');
  await list.getByRole('option').click();
  await expect(repo).toContainText(name);
  expect((await json(await p.ctx.get(`${p.api}/workspaces/${p.ws}/factory/settings`))).settings.scan_roots).toEqual([p.elsewhere]);

  // Open again: the last list is there before the daemon answers.
  let release = (): void => {};
  const held = new Promise<void>((r) => (release = r));
  await page.route('**/factory/repos*', async (r) => { await held; await r.continue(); });
  await repo.click();
  await expect(list.getByRole('option', { name: /app/ }).first()).toBeVisible({ timeout: 2_000 });
  await expect(list).toContainText('Still looking…');
  release();
  await expect(list).not.toContainText('Still looking…', { timeout: 15_000 });
  await done(p);
});

test('a folder or a base branch that does not exist blocks Create, said at its field', async ({ page }) => {
  test.setTimeout(120_000);
  const p = await place(page);
  await page.goto('/#/factory/new');
  const repo = page.getByTestId('factory-repo');
  const create = page.getByTestId('factory-create');
  await expect(repo).toContainText('app', { timeout: 20_000 });
  await page.getByLabel('What should change?').fill('Add a --json flag');
  await expect(create).toBeEnabled({ timeout: 15_000 });

  // Outside the workspace: its branches are listed, and nothing was registered for that.
  await repo.click();
  const list = page.getByTestId('factory-repo-list');
  await list.getByRole('combobox').fill(p.lib);
  await list.getByRole('option').click({ timeout: 15_000 });
  await page.getByTestId('factory-base').click();
  const branches = page.getByTestId('factory-base-list');
  await expect(branches.getByRole('option', { name: 'develop' })).toBeVisible({ timeout: 15_000 });
  await shot(page, 'places-branches-outside');
  await branches.getByRole('combobox').fill('develp');
  await branches.getByRole('option', { name: /Use “develp”/ }).click();
  const wrong = page.getByTestId('factory-base-problem');
  await expect(wrong).toContainText('There is no branch \'develp\'', { timeout: 15_000 });
  await expect(create).toBeDisabled();
  await expect(page.getByTestId('factory-create-hold')).toBeDisabled();
  await expect(page.getByTestId('how-it-will-run')).not.toContainText('Starts as soon as you create it');
  await expect(page.getByText('Couldn’t refresh this.')).toHaveCount(0);
  await shot(page, 'places-bad-branch');
  await page.getByTestId('factory-base').click();
  await branches.getByRole('combobox').fill('develop');
  await page.keyboard.press('Enter');
  await expect(wrong).toHaveCount(0, { timeout: 15_000 });
  await expect(create).toBeEnabled();
  const repos = await json(await p.ctx.get(`${p.api}/workspaces/${p.ws}/repos`));
  expect(repos.map((r: { path: string }) => r.path)).toEqual([p.app]);

  // The folder goes away while the form is open: the next look says so.
  renameSync(p.lib, `${p.lib}-moved`);
  await page.getByTestId('factory-kind').getByRole('button', { name: 'Bug' }).click();
  await expect(page.getByTestId('factory-repo-problem')).toContainText('This folder does not exist', { timeout: 15_000 });
  await expect(create).toBeDisabled();
  await shot(page, 'places-gone');
  await done(p);
});

test('an agent’s own work folder is never registered or handed over: /feat gets the repository, or says the folder is gone', async ({ page }) => {
  test.setTimeout(150_000);
  const p = await place(page);
  // One build step whose agent works for a while in the folder Otto made for it.
  const presets = `${p.api}/thread-flows/presets`;
  const { presets: flows } = await json(await p.ctx.get(`${presets}?workspace_id=${p.ws}`));
  const feat = flows.find((f: { id: string }) => f.id === 'feature-implementation');
  const claude = { provider: 'claude', model: null, effort: null };
  const task = { title: 'Say hello', description: 'One line.', owned_files: ['README.md'], checks: [] };
  const mine = await json(await p.ctx.post(presets, { data: { workspace_id: p.ws, name: 'Only builds', shortcut: '/only', category: 'feature', config: {
    ...feat.config, max_ram_percent: 100, min_free_disk_gb: 0,
    steps: feat.config.steps.filter((s: { key: string }) => ['task_list', 'implement', 'final_summary'].includes(s.key)),
    roles: Object.fromEntries(Object.keys(feat.config.roles).map((k) => [k, claude])),
    instructions: `Local test only.\nOTTO_FAKE: sleep 25000\nOTTO_FAKE: reply ${JSON.stringify({ goal: 'Hello', summary: 'One task.', tasks: [task], checklist: [] })}`,
  } } }));
  const item = await json(await p.ctx.post(`${p.api}/workspaces/${p.ws}/factory/items`, { data: { request: 'Say hello', path: p.app, flow_id: mine.id, autonomy: 'hands_off', config: { planner_picks_repos: false } } }));
  const sessions = async (): Promise<{ id: string; cwd: string }[]> => json(await p.ctx.get(`${p.api}/workspaces/${p.ws}/runtime-sessions`));
  let agent: { id: string; cwd: string } | undefined;
  await expect.poll(async () => (agent = (await sessions()).find((s) => s.cwd.includes('/thread-flow-worktrees/')))?.cwd ?? null, { timeout: 90_000 }).not.toBeNull();

  await page.goto(`/#/threads/${agent!.id}`);
  const thread = page.getByTestId(`runtime-thread-${agent!.id}`);
  await expect(thread).toBeVisible({ timeout: 30_000 });
  // It is named after its work, never after the task's id.
  await expect(page.getByTestId(`thread-row-${agent!.id}`)).toContainText(/Plan and checks|Build · Builder/);
  await expect(page.getByTestId(`thread-row-${agent!.id}`)).not.toContainText('task-');
  await expect(page.getByTestId('runtime-subagent-of')).toHaveText(/^\s*Subagent of Say hello\s*(Back to Say hello)?\s*$/);
  const box = thread.getByRole('textbox');
  // Its Changes say whose folder it is, as a fact: nothing to retry.
  await box.fill('/diff');
  await box.press('Enter');
  const changes = page.getByTestId('inspector-changes-tab');
  await expect(changes).toContainText('Otto’s own folder', { timeout: 15_000 });
  await expect(changes.getByRole('button', { name: /retry/i })).toHaveCount(0);
  await shot(page, 'places-agent-thread');
  // Another thread from here starts in the repository.
  await box.fill('/new');
  await box.press('Enter');
  await expect(page.getByTestId('new-thread-project')).toContainText('app', { timeout: 15_000 });
  await expect(page.getByTestId('new-thread-project')).not.toContainText('task-');
  await page.getByTestId(`thread-row-${agent!.id}`).click();
  await expect(thread).toBeVisible({ timeout: 30_000 });
  await box.fill('/feat Print totals at the end');
  await box.press('Enter');
  await page.getByRole('dialog').getByRole('button', { name: 'Send to Factory' }).click();
  await expect(page).toHaveURL(/#\/factory\/new/);
  await expect(page.getByTestId('factory-repo')).toContainText('app', { timeout: 15_000 });
  await expect(page.getByTestId('factory-repo')).not.toContainText('task-');
  await expect(page.getByTestId('factory-create')).toBeEnabled({ timeout: 15_000 });
  await shot(page, 'places-handover');
  const paths = (await json(await p.ctx.get(`${p.api}/workspaces/${p.ws}/repos`))).map((r: { path: string }) => r.path);
  expect(paths).toEqual([p.app]);

  // The next new thread starts in the repository, not in the agent's folder.
  await page.goto('/#/threads/new');
  await expect(page.getByTestId('new-thread-stage')).toContainText('app', { timeout: 20_000 });
  await expect(page.getByTestId('new-thread-stage')).not.toContainText('task-');
  await p.ctx.post(`${p.api}/factory/items/${item.id}/control`, { data: { action: 'stop' } });

  // Handed over from a thread whose folder is gone: empty, and why.
  const lost = await json(await p.ctx.post(`${p.api}/workspaces/${p.ws}/runtime-sessions`, { data: { provider: 'claude', cwd: p.lib } }));
  await page.goto(`/#/threads/${lost.id}`);
  const other = page.getByTestId(`runtime-thread-${lost.id}`);
  await expect(other).toBeVisible({ timeout: 30_000 });
  renameSync(p.lib, `${p.lib}-moved`);
  // The flows' shortcuts are known once the `/` popup lists them.
  await other.getByRole('textbox').fill('/fea');
  await expect(page.getByText('Send to Factory').first()).toBeVisible({ timeout: 15_000 });
  await other.getByRole('textbox').fill('/feat Print totals at the end');
  await other.getByRole('textbox').press('Enter');
  await page.getByRole('dialog').getByRole('button', { name: 'Send to Factory' }).click();
  await expect(page.getByTestId('factory-repo-problem')).toContainText('can’t be used any more', { timeout: 15_000 });
  await expect(page.getByTestId('factory-repo')).toContainText('Choose a repository');
  await expect(page.getByTestId('factory-create')).toBeDisabled();
  await shot(page, 'places-handover-gone');
  await done(p);
});
