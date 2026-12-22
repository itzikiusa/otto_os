import { expect, test, type Locator } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api, type Win } from './live-proof';
import { daemonDataDir } from './insightsSeed';
import { apiCtx, seedVaultDir, tempDir } from './seed';

// The IDE and Vault rows a throwaway daemon can reach, beyond the two in the other files.
// Not here, because they need a debug adapter, a language server or a simulator:
// B/I3 (unit/ideDebugHub.test.ts), B/U3 (otto-ide fs_watch), B/I7 (unit/ideLiveUpdates.test.ts).
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
let root = '';
let target: Record<string, unknown> = {};
test.beforeEach(async () => {
  api = await liveApi();
  root = realpathSync(tempDir('otto-e2e-live-'));
  ws = (await api.post('/workspaces', { name: 'Live IDE', root_path: root })).id;
  target = { kind: 'local', workspace_id: ws, root, connection_id: null };
  writeFileSync(join(root, 'notes.txt'), 'first line\n');
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });

const ide = (browser: Parameters<typeof openWindow>[0], storage: Record<string, string> = {}): Promise<Win> =>
  openWindow(browser, `ide?root=${encodeURIComponent(root)}&file=${encodeURIComponent(join(root, 'notes.txt'))}`, ws, { otto_rail_expanded: '0', 'otto.ide.agentOpen': '0', ...storage });
const code = (w: Win): Locator => w.page.locator('.ide-editor-area .cm-content').first();
const saveConfig = (id: string, name: string, command = 'true', args: string[] = []): Promise<unknown> =>
  api.post('/ide/run-configs', { target, id, name, runner: 'shell', command, args, cwd: root });

test('IDE: a file changed on disk while this window was cut off', async ({ browser }) => {
  const a = await ide(browser);
  await expect(code(a)).toContainText('first line', { timeout: 40_000 });
  await prove({
    row: 'B/I1, socket down', what: 'the file rewritten on disk with the event socket cut, then back', a,
    change: () => a.whileCut(async () => { writeFileSync(join(root, 'notes.txt'), 'second line\n'); }),
    shows: async () => (await code(a).innerText()).includes('second line'),
    reads: () => text(code(a)),
  });
  await a.close();
});

test('IDE: a run started elsewhere shows in the Run panel', async ({ browser }) => {
  const id = `live-${Date.now()}`;
  await saveConfig(id, 'Echo service', 'echo', ['hello-from-another-window']);
  const a = await ide(browser, { 'otto.ide.dockOpen': '1', 'otto.ide.dockTab': 'run' });
  const panel = a.page.getByTestId('ide-run-panel');
  await expect(panel).toBeVisible({ timeout: 40_000 });
  const picker = a.page.getByTestId('ide-run-picker');
  await prove({
    row: 'B/I2', what: 'POST /ide/runs', a,
    change: () => api.post('/ide/runs', { target, config_id: id }),
    shows: async () => (await picker.count()) > 0 && (await picker.innerText()).includes('Echo service'),
    reads: () => text(picker),
  });
  // Nothing opened by itself; choosing the run shows its output.
  await expect(panel).not.toContainText('hello-from-another-window');
  await picker.selectOption({ index: 1 });
  await expect(panel).toContainText('hello-from-another-window', { timeout: 15_000 });
  await a.close();
});

test('IDE: a run configuration changed elsewhere, with and without unsaved edits here', async ({ browser }) => {
  const id = `live-${Date.now()}`;
  await saveConfig(id, 'Before');
  const a = await ide(browser);
  await expect(code(a)).toContainText('first line', { timeout: 40_000 });
  const open = async (): Promise<void> => {
    await a.page.getByTestId('ide-more-btn').click();
    await a.page.getByRole('menuitem', { name: /Run configurations/i }).click();
    await expect(a.page.locator('#cfg-name')).toBeVisible({ timeout: 15_000 });
  };
  await open();
  const name = a.page.locator('#cfg-name');
  await expect(name).toHaveValue('Before');
  await prove({
    row: 'B/I4, clean form', what: 'a run configuration renamed over REST', a, reopen: open,
    change: () => saveConfig(id, 'After'),
    shows: async () => (await name.inputValue()) === 'After',
    reads: () => name.inputValue(),
  });
  await name.fill('My unsaved name');
  const notice = a.page.getByTestId('ide-saved-elsewhere');
  await prove({
    row: 'B/I4, unsaved edits', what: 'the same configuration renamed again', a,
    change: () => saveConfig(id, 'After again'),
    shows: async () => (await notice.count()) > 0,
    reads: () => name.inputValue(),
  });
  await expect(name).toHaveValue('My unsaved name');
  await expect(name).toBeFocused();
  await a.page.screenshot({ path: test.info().outputPath('saved-elsewhere.png') });
  await notice.getByRole('button', { name: 'Load saved version' }).click();
  await expect(name).toHaveValue('After again');
  await a.close();
});

test('IDE: Local History while the file is saved elsewhere', async ({ browser }) => {
  const save = (content: string): Promise<unknown> => api.put('/ide/fs/file', { target, path: 'notes.txt', content });
  await save('first line\nv1\n');
  await save('first line\nv2\n');
  const a = await ide(browser);
  await expect(code(a)).toContainText('first line', { timeout: 40_000 });
  const rows = a.page.getByTestId('ide-local-history-row');
  const open = async (): Promise<void> => {
    await a.page.getByTestId('ide-tab-item').first().click({ button: 'right' });
    await a.page.locator('.ctx-menu').getByRole('menuitem', { name: 'Local History: Show History…' }).click();
    await expect(rows.first()).toBeVisible({ timeout: 15_000 });
  };
  await open();
  const count = await rows.count();
  const picked = await a.page.locator('.side-row.selected').innerText();
  await prove({
    row: 'B/I6', what: 'PUT /ide/fs/file', a, reopen: open,
    change: () => save('first line\nv3 is a longer one\n'),
    shows: async () => (await rows.count()) > count,
    reads: async () => `${await rows.count()} snapshots`,
  });
  expect(await a.page.locator('.side-row.selected').innerText(), 'the chosen snapshot stays chosen').toBe(picked);
  await a.close();
});

const vault = async (browser: Parameters<typeof openWindow>[0]): Promise<{ a: Win; id: number; view: (item: string) => Promise<void> }> => {
  const { ctx, base } = await apiCtx();
  const { vaultId } = await seedVaultDir(ctx, base, ws);
  await ctx.dispose();
  const a = await openWindow(browser, 'vault', ws, { [`otto_vault_last:${ws}`]: String(vaultId) });
  await expect(a.page.locator('.tree')).toContainText('services', { timeout: 30_000 });
  return { a, id: vaultId, view: async (item) => {
    await a.page.getByRole('button', { name: 'More actions' }).first().click();
    await a.page.getByRole('menuitem', { name: item }).click();
  } };
};

test('Vault: the edit history while a note is saved elsewhere', async ({ browser }) => {
  const { a, id, view } = await vault(browser);
  const note = `/workspaces/${ws}/vault/vaults/${id}/note`;
  const history = a.page.getByRole('region', { name: 'Vault edit history' });
  const open = async (): Promise<void> => {
    if (!(await history.isVisible())) await view('Edit history');
    await expect(history).toBeVisible();
    await expect(history.getByRole('button', { name: 'Refresh' })).toBeEnabled({ timeout: 15_000 });
  };
  await open();
  await prove({
    row: 'B/V2, history', what: 'a note created over REST', a, reopen: open,
    change: () => api.put(note, { path: 'services/live-history.md', content: '# Live history\n' }),
    shows: async () => (await history.innerText()).includes('live-history.md'),
    reads: () => text(history),
  });
  await a.close();
});

test('Vault: a docs run deleted elsewhere leaves the runs list', async ({ browser }) => {
  const { a, id, view: _ } = await vault(browser);
  // A finished run written straight to the database: a real one needs a paid agent.
  const run = `live-run-${Date.now()}`;
  const now = new Date().toISOString();
  const payload = JSON.stringify({ id: run, ws_id: ws, vault_id: id, kind: 'docs', prompt: 'Describe the live run', target_dir: '', note_path: '', state: 'done', agents: [],
    summarizer: { provider: '', model: null, state: 'skipped', session_id: null, error: null }, written: [], error: null, started_at: now, finished_at: now, skills: [] });
  execFileSync('sqlite3', ['-bail', '-cmd', '.timeout 5000', join(daemonDataDir(), 'otto.db'),
    `INSERT INTO vault_docs_runs (id, vault_id, ws_id, kind, state, prompt, payload, started_at, finished_at, updated_at) VALUES ('${run}', ${id}, '${ws}', 'docs', 'done', 'Describe the live run', '${payload}', '${now}', '${now}', '${now}');`]);
  const view = a.page.locator('.docs-agents');
  const row = view.locator('.run-row').filter({ hasText: 'Describe the live run' });
  await a.page.getByRole('button', { name: 'Docs agent', exact: true }).first().click();
  await expect(row).toBeVisible({ timeout: 15_000 });
  await prove({
    row: 'B/U2', what: 'DELETE /vault/docs-agents/runs/{id}', a,
    change: () => api.del(`/vault/docs-agents/runs/${run}`),
    shows: async () => (await view.isVisible()) && (await row.count()) === 0,
    reads: () => text(view.locator('.runs-section')),
  });
  await a.close();
});
