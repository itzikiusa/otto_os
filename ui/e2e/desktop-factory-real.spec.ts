import { test, expect, type Page, type APIResponse } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';

// Factory against the REAL daemon — no mocked routes. The mocked spec
// (desktop-factory.spec.ts) proves the page's states; this one proves the page
// reads what the daemon really sends: a wrong field name or a missing array
// would throw while drawing and leave a blank pane.
// The item is created with `start: false`, so no agent session is spawned.
const SHOTS = process.env.OTTO_E2E_SHOTS;
const shot = async (page: Page, name: string): Promise<void> => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' });
};

/** An API answer's body; any shape, since each test reads its own few fields. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
async function json(r: APIResponse): Promise<any> {
  expect(r.ok(), await r.text()).toBe(true);
  return r.json();
}

test('a real queued item lists, opens, stops and deletes without a page error', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  // A flow's checkout must sit inside its workspace, so the repo is made there.
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-ws-')));
  const dir = join(root, 'app');
  mkdirSync(dir);
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' });
  git('init', '-q');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  writeFileSync(join(dir, 'README.md'), '# app\n');
  git('add', '-A');
  git('commit', '-q', '-m', 'init');
  const post = async (url: string, data: unknown) => {
    const r = await ctx.post(url, { data });
    expect(r.ok(), await r.text()).toBe(true);
    return r.json();
  };
  const ws = (await post(`${base}/api/v1/workspaces`, { name: 'Factory real', root_path: root })).id as string;
  const repoId = (await post(`${base}/api/v1/workspaces/${ws}/repos`, { path: dir, name: 'app' })).id as string;

  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));

  const created = await ctx.post(`${base}/api/v1/workspaces/${ws}/factory/items`, {
    data: { request: 'Add a --dry-run flag to the export command.', title: 'Export: add --dry-run', repo_id: repoId, start: false },
  });
  expect(created.status(), await created.text()).toBe(201);
  const item = await created.json();
  expect(item.key).toBe('F-1');
  expect(item.state).toBe('queued');

  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w as string);
  }, ws);
  await page.goto('/#/factory');
  const row = page.getByTestId('queue-row-F-1');
  await expect(row).toBeVisible({ timeout: 20_000 });
  await expect(row).toContainText('Export: add --dry-run');
  await shot(page, 'real-queue');

  await row.locator('button.tr-main').click();
  await expect(page.getByRole('heading', { name: /Export: add --dry-run/ })).toBeVisible();
  await expect(page.getByText('Spec', { exact: true }).first()).toBeVisible();
  await expect(page.getByText('Ship', { exact: true }).first()).toBeVisible();
  // A queued item has no run: it offers Start, and never a Pause the daemon refuses.
  await expect(page.getByTestId('item-start')).toBeVisible();
  await shot(page, 'real-item-queued');

  // The detail the page just drew is the daemon's own shape.
  const detail = await (await ctx.get(`${base}/api/v1/factory/items/${item.id}`)).json();
  expect(Array.isArray(detail.gates)).toBe(true);
  expect(Array.isArray(detail.stage_info)).toBe(true);
  expect(detail.stage_info).toHaveLength(6);

  // Stop it; the page follows the daemon's event without a reload.
  const stopped = await ctx.post(`${base}/api/v1/factory/items/${item.id}/control`, { data: { action: 'stop' } });
  expect(stopped.ok(), await stopped.text()).toBe(true);
  await expect(page.getByText(/Stopped/i).first()).toBeVisible({ timeout: 15_000 });
  await shot(page, 'real-item-stopped');

  const gone = await ctx.delete(`${base}/api/v1/factory/items/${item.id}`);
  expect(gone.ok(), await gone.text()).toBe(true);
  await page.goto('/#/factory');
  await expect(page.getByTestId('queue-row-F-1')).toHaveCount(0, { timeout: 15_000 });
  await shot(page, 'real-empty');

  await ctx.dispose();
  expect(errors, errors.join('\n')).toEqual([]);
});

// ── Factory v2, end to end on the real daemon ─────────────────────────────

/** A workspace folder with one repository, and two folders outside it. */
function folders(): { root: string; elsewhere: string; lib: string; tool: string } {
  const base = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-factory-')));
  const id = base.slice(-6);
  const repo = (path: string): string => {
    mkdirSync(path, { recursive: true });
    const git = (...args: string[]) => execFileSync('git', ['-C', path, ...args], { stdio: 'ignore' });
    git('init', '-q', '-b', 'main');
    git('config', 'user.email', 'e2e@otto.local');
    git('config', 'user.name', 'E2E');
    writeFileSync(join(path, 'README.md'), '# repo\n');
    git('add', '-A');
    git('commit', '-q', '-m', 'init');
    git('branch', 'develop');
    return path;
  };
  repo(join(base, 'ws', 'app'));
  return { root: join(base, 'ws'), elsewhere: join(base, 'elsewhere'), lib: repo(join(base, 'elsewhere', `lib-${id}`)), tool: repo(join(base, 'elsewhere', `tool-${id}`)) };
}

test('pick any repository, customise, create, edit while queued, own flow, settings, queue order', async ({ page }) => {
  test.setTimeout(180_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  const f = folders();
  const name = (p: string): string => p.split('/').pop()!;
  const { ctx, base } = await apiCtx();
  const ws = (await json(await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Factory v2', root_path: f.root } }))).id as string;
  await json(await ctx.post(`${base}/api/v1/workspaces/${ws}/repos`, { data: { path: join(f.root, 'app'), name: 'app' } }));
  const settings = async () => (await json(await ctx.get(`${base}/api/v1/workspaces/${ws}/factory/settings`))).settings;
  const items = async (): Promise<any[]> => (await json(await ctx.get(`${base}/api/v1/workspaces/${ws}/factory/items`))).items;
  const item = async (id: string) => json(await ctx.get(`${base}/api/v1/factory/items/${id}`));
  await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), ws);

  // Settings: another folder to search. The picker opens; the folder itself is
  // named over the API (home is a throwaway one, far from this test's folders).
  await page.goto('/#/factory/settings');
  await expect(page.getByTestId('factory-limits-now')).toContainText('0 of 3', { timeout: 20_000 });
  await page.getByTestId('settings-add-root').click();
  const picker = page.getByRole('dialog', { name: 'Look for repositories in' });
  await expect(picker).toBeVisible();
  await page.keyboard.press('Escape');
  await json(await ctx.put(`${base}/api/v1/workspaces/${ws}/factory/settings`, { data: { ...(await settings()), scan_roots: [f.elsewhere] } }));
  // The page follows the change made elsewhere, without a reload.
  await expect(page.getByTestId('settings-roots')).toContainText('elsewhere', { timeout: 15_000 });
  await shot(page, 'real-settings');

  // Search finds a repository no workspace knows.
  await page.getByRole('tab', { name: 'Work' }).click();
  await page.getByRole('button', { name: 'New work item' }).first().click();
  await expect(page.getByTestId('factory-repo')).toContainText('app', { timeout: 20_000 });
  await page.getByTestId('factory-repo').click();
  await page.keyboard.type(name(f.lib));
  const list = page.getByTestId('factory-repo-list');
  await expect(list.getByRole('option')).toHaveCount(1, { timeout: 15_000 });
  await expect(list).toContainText('On this Mac');
  await shot(page, 'real-repo-search');
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('factory-repo')).toContainText(name(f.lib));

  // The plan is the daemon's; a changed value shows there, with what it was.
  const plan = page.getByTestId('how-it-will-run');
  await expect(plan.getByTestId('factory-team')).toBeVisible({ timeout: 15_000 });
  await page.getByLabel('What should change?').fill('Add a dry run to the export command');
  await page.getByTestId('factory-customize').click();
  const modal = page.getByTestId('factory-customize-modal');
  await modal.getByTestId('flow-tab-limits').click();
  await modal.getByTestId('field-review_fix_iterations').fill('5');
  await modal.getByTestId('field-review_fix_iterations').blur();
  await page.getByTestId('customize-done').click();
  await expect(plan.locator('[data-limit="review_fix_iterations"]')).toContainText('5', { timeout: 15_000 });
  await expect(plan.getByTestId('factory-changes')).toContainText('Review and fix rounds');
  await shot(page, 'real-new');
  await page.getByTestId('factory-create-hold').click();

  // The item opens; its Setup shows the same, and is edited while it waits.
  await expect(page.getByTestId('item-state')).toHaveText('On hold', { timeout: 20_000 });
  const first = page.url().split('/').pop()!;
  await page.getByTestId('stage-row-setup').click();
  const changes = page.getByTestId('item-setup').getByTestId('factory-changes');
  await expect(changes).toContainText('5', { timeout: 15_000 });
  await expect(changes).toContainText('was');
  await shot(page, 'real-setup');
  await page.getByTestId('change-reset-review_fix_iterations').click();
  await expect(changes).toHaveCount(0, { timeout: 15_000 });
  expect((await item(first)).config_changes).toEqual([]);
  await page.getByTestId('setup-depth').getByRole('button', { name: 'Deep' }).click();
  await expect.poll(async () => (await item(first)).depth).toBe('deep');

  // A flow of the person's own, made from a built-in one, then used.
  await page.goto('/#/factory/flows');
  await expect(page.getByTestId('flow-detail')).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('flow-new').click();
  await page.getByTestId('flow-from-feature-implementation').click();
  await expect(page.getByTestId('flow-edit-name')).toBeFocused();
  await expect(page.getByTestId('flow-edit-name')).toHaveValue('My flow');
  await page.keyboard.type('Careful fixes');
  await page.getByTestId('flow-tab-limits').click();
  await page.getByTestId('field-max_parallel_agents').fill('2');
  await page.getByTestId('field-max_parallel_agents').blur();
  await page.getByTestId('flow-save').click();
  await expect(page.getByTestId('flow-list')).toContainText('Careful fixes', { timeout: 15_000 });
  await expect(page.getByTestId('flow-use')).toBeVisible();
  await shot(page, 'real-flow');
  await page.getByTestId('flow-use').click();
  await expect(page.getByTestId('factory-flow')).toContainText('Careful fixes', { timeout: 15_000 });
  await expect(page.locator('[data-limit="max_parallel_agents"]')).toContainText('2', { timeout: 15_000 });

  // Browse… opens around the repository picked last, with it selected, and takes any folder.
  await page.getByTestId('factory-repo-browse').click();
  const browse = page.getByRole('dialog').filter({ hasText: 'Use this folder' });
  await expect(browse.getByTestId('folder-target')).toContainText(name(f.lib));
  await browse.getByRole('gridcell').filter({ hasText: name(f.tool) }).locator('button.row').click();
  await expect(browse.getByRole('navigation', { name: 'Folder path' })).toHaveAttribute('data-path', f.tool);
  await browse.getByRole('button', { name: 'Use this folder' }).click();
  await expect(page.getByTestId('factory-repo')).toContainText(name(f.tool));
  await page.getByLabel('What should change?').fill('Second item');

  // One at a time: automatic start off, so both wait in the order they joined.
  await json(await ctx.put(`${base}/api/v1/workspaces/${ws}/factory/settings`, { data: { ...(await settings()), max_running_items: 1, auto_start: false } }));
  await page.getByTestId('factory-kind').getByRole('button', { name: 'Chore' }).click();
  await expect(page.getByTestId('factory-when')).toContainText('Automatic start is off', { timeout: 15_000 });
  await page.getByTestId('factory-create').click();
  await expect(page.getByTestId('item-state')).toHaveText('Queued', { timeout: 20_000 });
  const second = await item(page.url().split('/').pop()!);
  expect(second.flow.name).toBe('Careful fixes');
  expect(second.repo_name).toBe(name(f.tool));
  expect(second.config.max_parallel_agents).toBe(2);
  expect(second.position).toBe(1);

  // The held one joins behind it.
  await page.goto(`/#/factory/${first}`);
  await page.getByTestId('item-queue').click();
  await expect.poll(async () => (await item(first)).position).toBe(2);
  await page.goto('/#/factory');
  await expect(page.getByTestId('queue-row-F-1')).toContainText('2nd in the queue', { timeout: 15_000 });
  await expect(page.getByTestId('queue-row-F-2')).toContainText('1st in the queue');
  await shot(page, 'real-queue-v2');

  // With one slot, the first in line starts and the other says why it waits.
  await json(await ctx.put(`${base}/api/v1/workspaces/${ws}/factory/settings`, { data: { ...(await settings()), auto_start: true } }));
  await expect.poll(async () => {
    const all = await items();
    const at = (k: string) => all.find((i) => i.key === k);
    return at('F-2')?.state !== 'queued' && at('F-1')?.position === 1 ? at('F-1').queue_reason : null;
  }, { timeout: 30_000 }).toBe('Waiting for a free slot: 1 of 1 running');
  await expect(page.getByTestId('queue-row-F-1')).toContainText('1st in the queue · Waiting for a free slot: 1 of 1 running', { timeout: 15_000 });
  await shot(page, 'real-queue-one-slot');

  for (const r of await items()) await ctx.post(`${base}/api/v1/factory/items/${r.id}/control`, { data: { action: 'stop' } });
  await ctx.dispose();
  expect(errors, errors.join('\n')).toEqual([]);
});

test('a started item: files, the workspace’s models, its fixed set-up and the whole run; an earlier run opens too', async ({ page }) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  const f = folders();
  const { ctx, base } = await apiCtx();
  const other = (await json(await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Other team', root_path: f.elsewhere } }))).id as string;
  await json(await ctx.post(`${base}/api/v1/workspaces/${other}/repos`, { data: { path: f.lib, name: 'shared-lib' } }));
  const ws = (await json(await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Factory run', root_path: f.root } }))).id as string;
  await json(await ctx.post(`${base}/api/v1/workspaces/${ws}/repos`, { data: { path: join(f.root, 'app'), name: 'app' } }));
  const { settings } = await json(await ctx.get(`${base}/api/v1/workspaces/${ws}/factory/settings`));
  await json(await ctx.put(`${base}/api/v1/workspaces/${ws}/factory/settings`, { data: { ...settings, roles: { ...settings.roles, implementer: { provider: 'claude', model: 'sonnet', effort: null } } } }));
  await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), ws);

  // The old hand-over address opens the form.
  await page.goto('/#/factory?new=1');
  await expect(page).toHaveURL(/factory\/new$/, { timeout: 20_000 });
  const plan = page.getByTestId('how-it-will-run');
  await expect(plan.locator('[data-role="implementer"]')).toContainText('Workspace settings', { timeout: 15_000 });
  await expect(plan.locator('[data-role="implementer"]')).toContainText(/sonnet/i);
  await page.getByTestId('factory-repo').click();
  await expect(page.getByTestId('factory-repo-list')).toContainText('Other workspaces');
  await expect(page.getByTestId('factory-repo-list')).toContainText('Other team');
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('factory-repo')).toBeFocused();
  // The base branch is one of the repository's own.
  await page.getByTestId('factory-base').click();
  await page.getByTestId('pick-develop').click();
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
  await page.getByTestId('factory-file-input').setInputFiles({ name: 'screen.png', mimeType: 'image/png', buffer: png });
  await expect(page.getByTestId('factory-attachments')).toContainText('screen.png');
  await page.getByLabel('What should change?').fill('Make the README say hello');
  await page.getByTestId('factory-create').click();

  await expect(page.getByTestId('stage-row-run')).toBeVisible({ timeout: 40_000 });
  const id = page.url().split('/').pop()!;
  const d = await json(await ctx.get(`${base}/api/v1/factory/items/${id}`));
  expect(d.base_branch).toBe('develop');
  await page.getByTestId('stage-row-run').click();
  await expect(page.getByTestId('thread-flow-monitor')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTestId('flow-monitor-tabs')).toBeVisible({ timeout: 15_000 });
  await shot(page, 'real-run-details');
  await page.getByTestId('stage-row-setup').click();
  await expect(page.getByTestId('item-setup')).toContainText('These settings were fixed when the run started.');
  await expect(page.getByTestId('factory-customize')).toHaveCount(0);
  await expect(page.getByTestId('factory-team')).toBeVisible();
  await shot(page, 'real-setup-started');
  await ctx.post(`${base}/api/v1/factory/items/${id}/control`, { data: { action: 'stop' } });

  // A run started without Factory is history under the queue, with a page of its own.
  const run = await json(await ctx.post(`${base}/api/v1/workspaces/${ws}/thread-flows/start`, { data: { preset_id: 'pr-review-readonly', prompt: 'Look at the last change', title: 'An earlier review', cwd: join(f.root, 'app') } }));
  const runId = (run.run ?? run).id as string;
  await page.goto('/#/factory');
  await page.reload();
  await page.getByTestId('factory-earlier-fold').click({ timeout: 20_000 });
  await page.getByTestId(`run-row-${runId}`).locator('button.tr-main').click();
  await expect(page).toHaveURL(new RegExp(`factory/run/${runId}`));
  await expect(page.getByTestId('thread-flow-monitor')).toBeVisible({ timeout: 15_000 });
  await shot(page, 'real-earlier-run');
  await ctx.post(`${base}/api/v1/thread-flows/${runId}/control`, { data: { action: 'cancel' } });
  await ctx.dispose();
  expect(errors, errors.join('\n')).toEqual([]);
});

test('a security review is set up in the form, and its run gets the confirmed target', async ({ page }) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  const target = createServer((_req, res) => { res.writeHead(200, { 'content-type': 'application/json', connection: 'close' }); res.end('{"ok":true}'); });
  await new Promise<void>((done) => target.listen(0, '127.0.0.1', done));
  const { ctx, base } = await apiCtx();
  try {
    const f = folders();
    const app = join(f.root, 'app');
    const ws = (await json(await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Factory security', root_path: f.root } }))).id as string;
    await json(await ctx.post(`${base}/api/v1/workspaces/${ws}/repos`, { data: { path: app, name: 'app' } }));
    const url = `http://127.0.0.1:${(target.address() as AddressInfo).port}`;
    const t = await json(await ctx.post(`${base}/api/v1/workspaces/${ws}/security-targets`, { data: { name: 'shop', base_url: url, repo_path: app, environment: 'local', unsafe_methods_ok: false, path_excludes: [], expected: [], rate_rps: 20 } }));
    await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), ws);
    await page.goto('/#/factory/new');
    await page.getByLabel('What should change?').fill('Review the shop service');
    await page.getByTestId('factory-flow').click({ timeout: 20_000 });
    await page.getByTestId('pick-security-audit').click();
    const card = page.getByTestId('factory-security');
    await expect(card).toContainText('no live targets');
    await card.getByRole('button', { name: 'Set up…' }).click();
    const wizard = page.getByTestId('security-review-setup');
    for (const key of ['sast', 'deps', 'secrets', 'iac']) await wizard.getByTestId(`srs-check-${key}`).uncheck();
    await page.getByTestId('srs-next').click();
    const row = wizard.getByTestId(`srs-target-${t.id}`);
    await row.getByLabel('Include shop').check();
    await row.getByTestId(`srs-review-${t.id}`).click();
    const panel = wizard.getByTestId('srs-confirm-panel');
    await panel.getByLabel(/private/).check();
    await panel.getByTestId('srs-confirm').click();
    await expect(row.getByTestId(`srs-target-state-${t.id}`)).toHaveText('Confirmed');
    await page.getByTestId('srs-next').click();
    await page.getByTestId('srs-next').click();
    await page.getByTestId('srs-start').click();
    // Nothing starts from the set-up: it goes back to the form.
    await expect(wizard).toHaveCount(0);
    await expect(card).toContainText('1 target');
    await shot(page, 'real-security');
    await page.getByTestId('factory-create').click();
    await expect(page.getByTestId('stage-row-run')).toBeVisible({ timeout: 40_000 });
    const id = page.url().split('/').pop()!;
    const d = await json(await ctx.get(`${base}/api/v1/factory/items/${id}`));
    const run = (await json(await ctx.get(`${base}/api/v1/thread-flows/${d.flow_run_id}`))).run;
    expect(JSON.stringify(run.config.security), 'the run got the target').toContain(t.id);
    await ctx.post(`${base}/api/v1/factory/items/${id}/control`, { data: { action: 'stop' } });
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    target.close();
    await ctx.dispose();
  }
});

/** The page's event socket, still the daemon's own, that a test can cut. */
async function cuttableSocket(page: Page): Promise<{ cut: () => Promise<void>; mend: () => void }> {
  const open = new Set<{ close: () => Promise<void> }>();
  let down = false;
  await page.routeWebSocket('**/ws/events*', (socket) => {
    if (down) return void socket.close();
    socket.connectToServer();
    open.add(socket);
  });
  return {
    cut: async () => {
      down = true;
      await Promise.all([...open].map((s) => s.close()));
      open.clear();
    },
    mend: () => (down = false),
  };
}

test('an open item follows the daemon from every way in: a link, the form, another workspace, after a lost socket', async ({ page }) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  const f = folders();
  const { ctx, base } = await apiCtx();
  const api = `${base}/api/v1`;
  const ws = (await json(await ctx.post(`${api}/workspaces`, { data: { name: 'Live items', root_path: f.root } }))).id as string;
  const elsewhere = (await json(await ctx.post(`${api}/workspaces`, { data: { name: 'Another one', root_path: f.elsewhere } }))).id as string;
  const repo = (await json(await ctx.post(`${api}/workspaces/${ws}/repos`, { data: { path: join(f.root, 'app'), name: 'app' } }))).id as string;
  const held = async (title: string): Promise<string> =>
    (await json(await ctx.post(`${api}/workspaces/${ws}/factory/items`, { data: { request: title, title, repo_id: repo, start: false } }))).id;
  const control = async (id: string, action: string) => json(await ctx.post(`${api}/factory/items/${id}/control`, { data: { action } }));
  const rename = async (id: string, title: string) => json(await ctx.patch(`${api}/factory/items/${id}`, { data: { title } }));
  // Events, not the 30 s poll of a page whose socket is down, must bring each change.
  const soon = { timeout: 8_000 };
  const state = page.getByTestId('item-state');
  const socket = await cuttableSocket(page);
  await page.addInitScript((w) => { if (!localStorage.getItem('otto_workspace')) localStorage.setItem('otto_workspace', w as string); }, ws);

  // A link opened (or the page reloaded): no queue was ever on screen.
  const linked = await held('Opened from a link');
  await page.goto(`/#/factory/${linked}`);
  await expect(page.getByTestId('item-start')).toBeVisible({ timeout: 20_000 });
  await control(linked, 'stop');
  await expect(state).toHaveText('Stopped', soon);

  // Created from the form, opened straight away.
  await page.goto('/#/factory/new');
  await page.reload();
  await expect(page.getByTestId('factory-repo')).toContainText('app', { timeout: 20_000 });
  await page.getByLabel('What should change?').fill('Made in the form');
  await expect(page.getByTestId('factory-create-hold')).toBeEnabled({ timeout: 15_000 });
  await page.getByTestId('factory-create-hold').click();
  await expect(page.getByTestId('item-start')).toBeVisible({ timeout: 20_000 });
  const made = page.url().split('/').pop()!;
  await control(made, 'stop');
  await expect(state).toHaveText('Stopped', soon);

  // An item of one workspace while another one is current, its queue on screen before.
  await page.evaluate((w) => localStorage.setItem('otto_workspace', w), elsewhere);
  await page.goto('/#/factory');
  await page.reload();
  await expect(page.getByText('No work items yet')).toBeVisible({ timeout: 20_000 });
  const foreign = await held('Of another workspace');
  await page.goto(`/#/factory/${foreign}`);
  await expect(page.getByRole('heading', { name: 'Of another workspace' })).toBeVisible({ timeout: 20_000 });
  await rename(foreign, 'Renamed meanwhile');
  await expect(page.getByRole('heading', { name: 'Renamed meanwhile' })).toBeVisible(soon);

  // A change made while the socket was down shows once it is back.
  await socket.cut();
  await expect(page.locator('.statusbar')).toContainText('Reconnecting', { timeout: 15_000 });
  await rename(foreign, 'Renamed while offline');
  socket.mend();
  await expect(page.getByRole('heading', { name: 'Renamed while offline' })).toBeVisible({ timeout: 25_000 });
  await expect(page.locator('.statusbar')).not.toContainText('Reconnecting', { timeout: 25_000 });
  await control(foreign, 'stop');
  await expect(state).toHaveText('Stopped', soon);

  await ctx.dispose();
  expect(errors, errors.join('\n')).toEqual([]);
});

test('the queue is managed from its rows: run next, hold, put back, and Start now over the limit', async ({ page }) => {
  test.setTimeout(120_000);
  const f = folders();
  const { ctx, base } = await apiCtx();
  const ws = (await json(await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Factory queue', root_path: f.root } }))).id as string;
  const repo = (await json(await ctx.post(`${base}/api/v1/workspaces/${ws}/repos`, { data: { path: join(f.root, 'app'), name: 'app' } }))).id as string;
  const items = `${base}/api/v1/workspaces/${ws}/factory/items`;
  const { settings } = await json(await ctx.get(`${base}/api/v1/workspaces/${ws}/factory/settings`));
  await json(await ctx.put(`${base}/api/v1/workspaces/${ws}/factory/settings`, { data: { ...settings, max_running_items: 1 } }));
  // The first one works for as long as the test; the others wait for its slot.
  const ids: string[] = [];
  for (const title of ['Holds the slot', 'Second', 'Third', 'Fourth'])
    ids.push((await json(await ctx.post(items, { data: { title, request: `${title}\nOTTO_FAKE: sleep 100000`, repo_id: repo, config: { max_ram_percent: 100, min_free_disk_gb: 0 } } }))).id);
  const item = async (n: number) => json(await ctx.get(`${base}/api/v1/factory/items/${ids[n - 1]}`));
  const waiting = page.getByTestId('queue-group-waiting');
  const held = page.getByTestId('queue-group-held');
  const order = (keys: string[]) => expect(waiting.locator('[data-testid^="queue-row-"]')).toHaveText(keys.map((k) => new RegExp(`${k} `)), { timeout: 15_000 });

  await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), ws);
  await page.goto('/#/factory');
  await expect(page.getByTestId('queue-row-F-1')).toContainText('Working', { timeout: 30_000 });
  await order(['F-2', 'F-3', 'F-4']);
  // The first in line is already next; the others can be moved there.
  await expect(page.getByTestId('queue-run_next-F-2')).toHaveCount(0);
  await page.getByTestId('queue-run_next-F-4').click();
  await order(['F-4', 'F-2', 'F-3']);
  expect((await item(4)).position).toBe(1);

  // Hold is in the row's menu: the item leaves the line, and says so.
  await page.getByTestId('queue-more-F-2').click();
  await page.getByRole('menuitem', { name: 'Hold' }).click();
  await expect(held.getByTestId('queue-row-F-2')).toContainText('On hold', { timeout: 15_000 });
  await order(['F-4', 'F-3']);
  expect(await item(2)).toMatchObject({ held: true, position: null });
  await shot(page, 'real-queue-managed');
  await page.getByTestId('queue-queue-F-2').click();
  await order(['F-4', 'F-3', 'F-2']);
  await expect(held).toHaveCount(0);

  // The same from the item's page, which says what Start now would go over.
  await expect(page.getByTestId('queue-start-F-3')).toHaveAttribute('title', /over the limit of 1: 1 working/);
  await page.goto(`/#/factory/${ids[2]}`);
  await expect(page.getByTestId('item-queued')).toContainText('Start now would go over that limit', { timeout: 20_000 });
  await page.getByTestId('item-run_next').click();
  await expect.poll(async () => (await item(3)).position).toBe(1);
  await expect(page.getByTestId('item-run_next')).toHaveCount(0);
  await shot(page, 'real-item-waiting');
  await page.getByTestId('item-start').click();
  await expect(page.getByTestId('item-state')).toHaveText('Working', { timeout: 20_000 });
  // Both work now, one over the limit, and the status bar counts them.
  await expect(page.locator('.statusbar')).toContainText('2 working', { timeout: 20_000 });

  for (const id of ids) await ctx.post(`${base}/api/v1/factory/items/${id}/control`, { data: { action: 'stop' } });
  await ctx.dispose();
});
