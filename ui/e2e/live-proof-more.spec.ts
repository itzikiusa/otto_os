import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api, type Win } from './live-proof';
import { apiCtx, seedVaultDir, tempDir } from './seed';

// Further rows the audits call stale and a throwaway daemon can reach.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
let root = '';
test.beforeEach(async () => {
  api = await liveApi();
  root = realpathSync(tempDir('otto-e2e-live-'));
  ws = (await api.post('/workspaces', { name: 'Live more', root_path: root })).id;
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });
const shell = async (title: string, workspace = ws): Promise<string> =>
  (await api.post(`/workspaces/${workspace}/sessions`, { kind: 'agent', provider: 'shell', title, cwd: root, meta: { origin: 'e2e' } })).id;

test('Rooms: a room started elsewhere', async ({ browser }) => {
  const id = await shell('Shared session');
  const a = await openWindow(browser, 'rooms', ws);
  const page = a.page.locator('.rooms-page');
  await expect(page).toContainText('Recap archives', { timeout: 30_000 });
  const rows = page.locator('.room-list > *');
  let room = '';
  await prove({
    row: 'A/Rooms: lobby list', what: 'a room started over REST', a,
    change: async () => { room = (await api.post(`/sessions/${id}/room`, { name: 'E2E' })).room_id; },
    shows: async () => (await page.innerText()).includes('Shared session'),
    reads: async () => `${await rows.count()} rooms`,
    gap: 'A/Rooms: the lobby reads its list once',
  });
  await api.del(`/rooms/${room}`).catch(() => undefined);
  await a.close();
});

test('Settings > Sharing: a share link made elsewhere', async ({ browser }) => {
  const id = await shell('Linked session');
  const a = await openWindow(browser, 'settings/sharing', ws);
  await expect(a.page.getByText('Active links', { exact: true })).toBeVisible({ timeout: 30_000 });
  const mine = a.page.getByTestId('active-share-links').getByRole('row').filter({ hasText: 'Linked session' });
  await expect(a.page.getByText('No active share links').or(a.page.getByTestId('active-share-links'))).toBeVisible();
  await prove({
    row: 'C/76', what: 'a share link created over REST', a,
    change: () => api.post(`/sessions/${id}/share`, { role: 'viewer', ttl_secs: 600 }),
    shows: async () => (await mine.count()) > 0,
    reads: async () => `${await mine.count()} links for the session`,
    gap: 'C/76: share links send no event',
  });
  await api.post('/auth/shares/revoke-all').catch(() => undefined);
  await a.close();
});

test('MCP: a setting of Otto\'s own server changed elsewhere', async ({ browser }) => {
  const was = (await api.get('/mcp/otto-server')).code_mode_default as boolean;
  const a = await openWindow(browser, 'mcp/tools', ws);
  const box = a.page.getByTestId('mcp-code-mode').first();
  await expect(box).toBeAttached({ timeout: 30_000 });
  await expect(box).toBeChecked({ checked: was });
  await prove({
    row: 'B/M4', what: 'PATCH /mcp/otto-server {code_mode_default}', a,
    change: () => api.patch('/mcp/otto-server', { code_mode_default: !was }),
    shows: async () => (await box.isChecked()) === !was,
    reads: async () => `code mode: ${await box.isChecked()}`,
    reopen: () => expect(box).toBeAttached({ timeout: 30_000 }),
    gap: 'B/M4: the outward server settings send no event',
  }).finally(() => api.patch('/mcp/otto-server', { code_mode_default: was }));
  await a.close();
});

test('Vault: the trash view while a note is deleted elsewhere', async ({ browser }) => {
  const { ctx, base } = await apiCtx();
  const { vaultId } = await seedVaultDir(ctx, base, ws);
  await ctx.dispose();
  const a = await openWindow(browser, 'vault', ws, { [`otto_vault_last:${ws}`]: String(vaultId) });
  const trash = a.page.getByRole('region', { name: 'Vault trash' });
  const open = async (): Promise<void> => {
    await expect(a.page.locator('.tree')).toContainText('services', { timeout: 30_000 });
    if (!(await trash.isVisible())) {
      await a.page.getByRole('button', { name: 'More actions' }).first().click();
      await a.page.getByRole('menuitem', { name: 'Trash and restore' }).click();
    }
    await expect(trash).toBeVisible();
  };
  // The view says "empty" for 250 ms before it reads anything, so wait for the
  // read itself: a delete that beats it would look live.
  const firstRead = a.page.waitForResponse((r) => /\/trash(\?|$)/.test(r.url()) && r.ok(), { timeout: 30_000 });
  await open();
  await firstRead;
  await expect(trash).toContainText('The trash is empty', { timeout: 30_000 });
  await expect(trash.getByRole('button', { name: 'Refresh' })).toBeEnabled();
  const entries = trash.locator('.trash-entry');
  await prove({
    row: 'B/V2, trash', what: 'a note deleted over REST', a, reopen: open,
    change: () => api.del(`/workspaces/${ws}/vault/vaults/${vaultId}/note?path=${encodeURIComponent('services/orders-api.md')}`),
    shows: async () => (await entries.count()) > 0,
    reads: async () => `${await entries.count()} entries`,
    gap: 'B/V2: the trash view loads on opening only',
  });
  await a.close();
});

const repo = async (): Promise<string> => {
  const git = (...args: string[]) => { execFileSync('git', ['-C', root, '-c', 'commit.gpgsign=false', '-c', 'user.name=E2E', '-c', 'user.email=e2e@otto.local', ...args], { stdio: 'ignore' }); };
  writeFileSync(join(root, 'a.txt'), 'one\n');
  git('init', '-q', '-b', 'main');
  git('add', '.');
  git('commit', '-q', '-m', 'init');
  return (await api.post(`/workspaces/${ws}/repos`, { path: root, name: 'live-more' })).id;
};
const QUIET = { otto_git_auto_fetch: JSON.stringify({ enabled: false }) };

test('Git: the Remotes dialog while a remote is added on disk', async ({ browser }) => {
  const id = await repo();
  const a = await openWindow(browser, `git/${id}/graph`, ws, QUIET);
  const dialog = a.page.getByRole('dialog');
  const open = async (): Promise<void> => {
    await expect(a.page.locator('.graph-row').first()).toBeVisible({ timeout: 30_000 });
    await a.page.getByRole('button', { name: 'More actions' }).first().click();
    await a.page.getByRole('menuitem', { name: 'Remotes…', exact: true }).click();
    await expect(dialog).toContainText(/no remotes|origin/, { timeout: 30_000 });
  };
  await open();
  await prove({
    row: 'B/G9, remotes', what: 'git remote add in a terminal', a, reopen: open,
    change: async () => { execFileSync('git', ['-C', root, 'remote', 'add', 'origin', 'https://example.invalid/live.git']); },
    shows: async () => (await dialog.innerText()).includes('example.invalid'),
    reads: () => text(dialog),
    gap: 'B/G9: the dialog loads on opening only',
  });
  await a.close();
});

test('Git: the repository\'s review settings changed elsewhere', async ({ browser }) => {
  const id = await repo();
  const { config } = await api.get(`/repos/${id}/review-config`);
  const a = await openWindow(browser, `git/${id}/review`, ws, QUIET);
  await expect(a.page.locator('.rv-tabs')).toBeVisible({ timeout: 30_000 });
  const chip = a.page.locator('.lrp-cfg-chip');
  await prove({
    row: 'B/G19', what: 'PUT /repos/{id}/review-config', a,
    change: () => api.put(`/repos/${id}/review-config`, { config }),
    shows: async () => (await chip.count()) > 0,
    reads: () => text(chip),
    gap: 'B/G19: the write sends no cue',
  });
  await a.close();
});

test('Product: a note added elsewhere to the open story', async ({ browser }) => {
  const { id } = (await api.post(`/workspaces/${ws}/product/drafts`, { title: 'Noted story' })).story;
  const a = await openWindow(browser, 'product', ws, { 'otto.builtin.product': '1' });
  const open = async (): Promise<void> => {
    await a.page.locator('.story-row').filter({ hasText: 'Noted story' }).click({ timeout: 30_000 });
    const tab = a.page.getByRole('tab', { name: /^Notes/ });
    if (!(await tab.isVisible())) {
      for (const t of await a.page.locator('.product-main .tab-strip .st').all()) {
        await t.click();
        if (await tab.isVisible()) break;
      }
    }
    await tab.click();
    await expect(a.page.locator('.ntab')).toBeVisible({ timeout: 30_000 });
  };
  await open();
  const notes = a.page.locator('.ntab');
  await prove({
    row: 'C/7, notes', what: 'POST /product/stories/{id}/notes', a, reopen: open,
    change: () => api.post(`/product/stories/${id}/notes`, { body: 'Noted from elsewhere' }),
    shows: async () => (await notes.innerText()).includes('Noted from elsewhere'),
    reads: () => text(notes),
    gap: 'C/7: notes load with the story and send no event',
  });
  await a.close();
});

test('Skills Eval: a golden task added elsewhere', async ({ browser }) => {
  const a = await openWindow(browser, 'skills-eval/evaluator/golden', ws);
  const view = a.page.getByTestId('golden-tasks');
  await expect(view).toBeVisible({ timeout: 30_000 });
  await prove({
    row: 'C/80, golden tasks', what: 'POST /workspaces/{id}/golden-tasks', a,
    change: () => api.post(`/workspaces/${ws}/golden-tasks`, { name: 'Golden from elsewhere', prompt: 'Do it' }),
    shows: async () => (await view.innerText()).includes('Golden from elsewhere'),
    reads: async () => `${await view.getByTestId('golden-card').count()} tasks`,
    gap: 'C/80: golden tasks send no event',
  });
  await a.close();
});

test('Settings > Groups & access: a group added elsewhere', async ({ browser }) => {
  const a = await openWindow(browser, 'settings/access-groups', ws);
  const list = a.page.locator('.settings-section');
  await expect(list).toContainText('Groups', { timeout: 30_000 });
  const name = `Readers ${Date.now().toString(36)}`;
  await prove({
    row: 'C/100', what: 'POST /access/groups', a,
    change: () => api.post('/access/groups', { name }),
    shows: async () => (await list.innerText()).includes(name),
    reads: async () => `the group is ${(await list.innerText()).includes(name) ? 'listed' : 'not listed'}`,
    gap: 'C/100: group writes send no event',
  });
  await a.close();
});

test('Settings > Workspace context: the goal changed elsewhere', async ({ browser }) => {
  const a = await openWindow(browser, 'settings/context-soul', ws);
  const goal = a.page.locator('#cs-goal');
  await expect(goal).toBeVisible({ timeout: 30_000 });
  await expect(goal).toBeEnabled();
  const { context_version = 0 } = await api.get(`/workspaces/${ws}/context`);
  await prove({
    row: 'C/102, context', what: 'PUT /workspaces/{id}/context', a,
    change: () => api.put(`/workspaces/${ws}/context`, { context_version, goal_md: 'Goal from elsewhere' }),
    shows: async () => (await goal.inputValue()) === 'Goal from elsewhere',
    reads: async () => `goal: "${await goal.inputValue()}"`,
    gap: 'C/102: the context write sends no event',
  });
  await a.close();
});

test('Agents: a workspace restored elsewhere brings its sessions', async ({ browser }) => {
  const other = (await api.post('/workspaces', { name: 'Comes back', root_path: root })).id;
  const id = await shell('Session of the other', other);
  await api.patch(`/workspaces/${other}`, { archived: true });
  const here = await shell('Session of this one');
  const a = await openWindow(browser, 'agents', ws, { otto_nav_all_ws: '1' });
  await expect(a.page.getByTestId(`agents-row-${here}`)).toBeVisible({ timeout: 30_000 });
  const row = a.page.getByTestId(`agents-row-${id}`);
  await prove({
    row: 'A/Agents: sessions of a workspace that becomes visible', what: 'an archived workspace restored over REST', a,
    change: () => api.patch(`/workspaces/${other}`, { archived: false }),
    shows: async () => (await row.count()) > 0,
    reads: async () => `the session's row: ${await text(row)}`,
    gap: 'A/Agents: a workspace that appears does not have its sessions loaded',
  });
  await a.close();
});

test('Connections: a test made elsewhere', async ({ browser }) => {
  const conn = await api.post(`/workspaces/${ws}/connections`, { name: 'closed port', kind: 'mysql', params: { host: '127.0.0.1', port: 9 } });
  const a = await openWindow(browser, 'connections', ws);
  const b = await openWindow(browser, 'connections', ws);
  const rowOf = (w: Win) => w.page.locator('.conn-row', { hasText: 'closed port' });
  await expect(rowOf(a)).toContainText('Not checked', { timeout: 30_000 });
  await expect(rowOf(b)).toContainText('Not checked', { timeout: 30_000 });
  await prove({
    row: 'B/C3', what: 'Test pressed in window B', a,
    change: async () => {
      await rowOf(b).click({ button: 'right' });
      await b.page.getByRole('menuitem', { name: /^Test/ }).first().click();
      await expect(rowOf(b)).not.toContainText('Not checked', { timeout: 30_000 });
    },
    shows: async () => !(await rowOf(a).innerText()).includes('Not checked'),
    reads: () => text(rowOf(a)),
    // The result is kept in the window that made it: a reload of B still has it.
    proof: async () => {
      await b.page.reload();
      await expect(rowOf(b)).toBeVisible({ timeout: 60_000 });
      await expect(rowOf(b)).not.toContainText('Not checked');
    },
    gap: 'B/C3: a test result stays in the window that made it',
  });
  await b.close();
  await a.close();
});

test('MCP: an approval rule added elsewhere', async ({ browser }) => {
  const a = await openWindow(browser, 'mcp/home', ws);
  const line = a.page.getByTestId('mcp-sum-rules');
  await expect(line).toBeVisible({ timeout: 30_000 });
  const was = await text(line);
  let rule = '';
  await prove({
    row: 'B/M5, rule count', what: 'POST /mcp/auto-approve', a,
    change: async () => { rule = (await api.post('/mcp/auto-approve', { scope: 'workspace', workspace_id: ws, target_kind: 'tool', target: 'run_goal_loop', enabled: true })).id; },
    shows: async () => (await line.count()) > 0 && (await text(line)) !== was,
    reads: () => text(line),
    gap: 'B/M5: the summary reloads on Refresh only',
  }).finally(() => rule && api.del(`/mcp/auto-approve/${rule}`));
  await a.close();
});

test('API client: an automation run started elsewhere', async ({ browser }) => {
  const name = `Run elsewhere ${Date.now().toString(36)}`;
  // Nothing listens there: the run fails at once, and a failed run is listed too.
  const request = await api.post(`/workspaces/${ws}/api-client/requests`, { name: 'Closed port', method: 'GET', url: 'http://127.0.0.1:9/' });
  const auto = await api.post(`/workspaces/${ws}/api-client/automations`, { name, steps: [{ request_id: request.id }] });
  const a = await openWindow(browser, 'api', ws, { otto_api_side: 'automations' });
  const open = async (): Promise<void> => {
    await a.page.getByTestId('api-automation-row').filter({ hasText: name }).click({ timeout: 30_000 });
  };
  const loaded = a.page.waitForResponse((r) => r.url().includes(`/automation-runs?automation_id=${auto.id}`) && r.ok(), { timeout: 60_000 });
  await open();
  await loaded;
  const history = a.page.getByText(/^Run history \(\d+\)$/);
  await expect(history).toHaveText('Run history (0)', { timeout: 30_000 });
  await prove({
    row: 'B/A3', what: 'POST .../automations/{id}/runs', a, reopen: open,
    change: () => api.post(`/workspaces/${ws}/api-client/automations/${auto.id}/runs`, {}),
    shows: async () => (await history.innerText()) === 'Run history (1)',
    reads: () => text(history),
    gap: 'B/A3: runs this window did not start are ignored',
  });
  await a.close();
});

/** Browser tabs while the socket was down: made and closed. */
test('12: Browser tabs changed while the socket was down', async ({ browser }) => {
  const make = (n: number) => api.post(`/workspaces/${ws}/browser/tabs`, { url: `https://live-${n}.example.invalid/` });
  await make(1);
  const a: Win = await openWindow(browser, 'browser', ws);
  const tabs = a.page.getByRole('tablist', { name: 'Browser tabs' });
  await expect(tabs.getByRole('tab', { name: /live-1/ })).toBeVisible({ timeout: 30_000 });
  await prove({
    row: 'C/61', what: 'a tab opened over REST while the event socket was cut, then reconnected', a, watchMs: 60_000,
    change: () => a.whileCut(() => make(2)),
    shows: async () => (await tabs.getByRole('tab', { name: /live-2/ }).count()) > 0,
    reads: () => text(tabs),
    gap: 'C/61: the tab list has no resync',
  });
  await a.close();
});
