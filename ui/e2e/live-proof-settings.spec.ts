import { expect, test, type BrowserContextOptions, type Locator } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, realpathSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, record, text, watch, type Api } from './live-proof';
import { tempDir } from './seed';

// Settings pages (and a guest's page) while the change is made elsewhere.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
let root = '';
test.beforeEach(async () => {
  api = await liveApi();
  root = realpathSync(tempDir('otto-e2e-live-'));
  ws = (await api.post('/workspaces', { name: 'Live settings', root_path: root })).id;
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });
const unique = (name: string): string => `${name}-${Date.now().toString(36)}`;
const pressed = (group: Locator): Promise<string> => text(group.locator('button[aria-pressed=true]'));

test('Settings > Sessions: a loaded list keeps its selection while sessions come and go', async ({ browser }) => {
  const make = async (title: string): Promise<string> =>
    (await api.post(`/workspaces/${ws}/sessions`, { kind: 'agent', provider: 'shell', title, cwd: root, meta: { origin: 'e2e' } })).id;
  const kept = await make('Kept one');
  const gone = await make('Gone one');
  const a = await openWindow(browser, 'settings/sessions', ws);
  const rows = a.page.locator('.session-row');
  const box = rows.filter({ hasText: 'Kept one' }).getByRole('checkbox');
  await box.check({ timeout: 30_000 });
  await prove({
    row: 'C/98', what: 'a session deleted over REST; the selection stays', a,
    change: () => api.del(`/sessions/${gone}`),
    shows: async () => (await rows.filter({ hasText: 'Gone one' }).count()) === 0 && (await box.isChecked()),
    reads: async () => `${await rows.count()} rows; selected: ${await box.isChecked()}`,
  });
  await api.del(`/sessions/${kept}`).catch(() => undefined);
  await a.close();
});

test('Settings > Sharing: a link made while the socket was down', async ({ browser }) => {
  const id = (await api.post(`/workspaces/${ws}/sessions`, { kind: 'agent', provider: 'shell', title: 'Cut off', cwd: root, meta: { origin: 'e2e' } })).id;
  const a = await openWindow(browser, 'settings/sharing', ws);
  await expect(a.page.getByText('Active links', { exact: true })).toBeVisible({ timeout: 30_000 });
  const mine = a.page.getByTestId('active-share-links').getByRole('row').filter({ hasText: 'Cut off' });
  const shows = async (): Promise<boolean> => (await mine.count()) > 0;
  await prove({
    row: 'C/76, resync', what: 'a share link created while the event socket was cut', a,
    change: () => a.whileCut(() => api.post(`/sessions/${id}/share`, { role: 'viewer', ttl_secs: 600 }), shows),
    shows,
    reads: async () => `${await mine.count()} links for the session`,
  });
  await api.post('/auth/shares/revoke-all').catch(() => undefined);
  await a.close();
});

test('Settings > Sharing: the public link domain, with and without typed text', async ({ browser }) => {
  await api.put('/settings', { share_base_url: '' });
  const a = await openWindow(browser, 'settings/sharing', ws);
  const field = a.page.locator('#es-base-url');
  await expect(field).toBeEnabled({ timeout: 30_000 });
  await prove({
    row: 'C/107', what: 'PUT /settings {share_base_url}', a,
    change: () => api.put('/settings', { share_base_url: 'https://one.example.com' }),
    shows: async () => (await field.inputValue()) === 'https://one.example.com',
    reads: async () => `domain: "${await field.inputValue()}"`,
  });
  await field.fill('https://typed.example.com');
  const notice = a.page.getByTestId('saved-elsewhere');
  await prove({
    row: 'C/107, typed text', what: 'the domain changed again under typed text', a,
    change: () => api.put('/settings', { share_base_url: 'https://two.example.com' }),
    shows: async () => (await notice.count()) > 0,
    reads: async () => `domain: "${await field.inputValue()}"; notice: ${await text(notice)}`,
  });
  await expect(field).toHaveValue('https://typed.example.com');
  await expect(field).toBeFocused();
  await notice.getByRole('button', { name: 'Show saved version' }).click();
  await expect(field).toHaveValue('https://two.example.com');
  await expect(notice).toHaveCount(0);
  await api.put('/settings', { share_base_url: '' });
  await a.close();
});

test('Settings > Users: a role and a grant changed elsewhere', async ({ browser }) => {
  const username = unique('dana');
  const user = (await api.post('/users', { username, display_name: username, password: 'throwaway-e2e-1' })).id;
  const a = await openWindow(browser, 'settings/users', ws);
  await a.page.getByLabel('User to grant features to').selectOption(user, { timeout: 30_000 });
  const git = a.page.getByRole('group', { name: 'Access to Git', exact: true });
  await expect(git).toBeVisible();
  await prove({
    row: 'C/99, grants', what: 'PUT /users/{id}/grants', a,
    change: () => api.put(`/users/${user}/grants`, { grants: [{ feature: 'git', capability: 'edit' }] }),
    shows: async () => (await pressed(git)) === 'Edit',
    reads: async () => `Git: ${await pressed(git)}`,
    reopen: async () => { await a.page.getByLabel('User to grant features to').selectOption(user, { timeout: 30_000 }); },
  });
  const role = a.page.locator('.matrix-row').filter({ hasText: username }).getByRole('group');
  const pick = async (): Promise<void> => { await a.page.getByLabel('Workspace', { exact: true }).selectOption(ws, { timeout: 30_000 }); };
  await pick();
  await expect(role).toBeVisible();
  await prove({
    row: 'C/99, roles', what: 'PUT /workspaces/{id}/members', a,
    change: () => api.put(`/workspaces/${ws}/members`, { members: [{ user_id: user, role: 'editor' }] }),
    shows: async () => (await pressed(role)) === 'Editor',
    reads: async () => `role: ${await pressed(role)}`,
    reopen: pick,
  });
  await api.del(`/users/${user}`).catch(() => undefined);
  await a.close();
});

test('Settings > Groups & access: a group renamed under typed text', async ({ browser }) => {
  const name = unique('Editors');
  const group = (await api.post('/access/groups', { name })).id;
  const a = await openWindow(browser, 'settings/access-groups', ws);
  await a.page.getByText(name, { exact: true }).first().click({ timeout: 30_000 });
  const field = a.page.locator('#ag-name');
  await expect(field).toHaveValue(name);
  await field.fill('My own words');
  const notice = a.page.getByTestId('saved-elsewhere');
  await prove({
    row: 'C/100, typed text', what: 'the open group renamed over REST', a,
    change: () => api.put(`/access/groups/${group}`, { name: `${name}-2` }),
    shows: async () => (await notice.count()) > 0,
    reads: async () => `name: "${await field.inputValue()}"; notice: ${await text(notice)}`,
  });
  await expect(field).toHaveValue('My own words');
  await expect(field).toBeFocused();
  await api.del(`/access/groups/${group}`).catch(() => undefined);
  await a.close();
});

test('Settings > Channels: a webhook set up elsewhere, and changed under its open form', async ({ browser }) => {
  const put = (enabled: boolean, channel_id: string): Promise<unknown> => api.put(`/workspaces/${ws}/integrations/webhook`, {
    enabled, channel_id, allowed_users: '', open_to_all: false, agent_reply: false, reply_instructions: '', preferred_cli: '', bot_token: 'e2e-webhook-key',
  });
  const a = await openWindow(browser, 'settings/channels', ws);
  const card = a.page.locator('.channel-card').filter({ hasText: 'Webhook' });
  await expect(card).toContainText('Not set up', { timeout: 30_000 });
  await prove({
    row: 'C/101', what: 'PUT /workspaces/{id}/integrations/webhook', a,
    change: () => put(false, ''),
    shows: async () => !(await card.innerText()).includes('Not set up'),
    reads: () => text(card),
  });
  await card.getByRole('button', { name: /Edit/ }).click();
  const notice = a.page.getByTestId('saved-elsewhere');
  await prove({
    row: 'C/101, open form', what: 'the same webhook changed over REST', a,
    change: () => put(false, 'http://127.0.0.1:9/reply'),
    shows: async () => (await notice.count()) > 0,
    reads: () => text(notice),
    // The form closes with a reload; the card is what a reload shows.
    proof: async () => { await expect(card).toContainText('127.0.0.1:9'); },
  });
  await a.close();
});

test('Settings > Workspace context: typed text stays; remembered material follows', async ({ browser }) => {
  const a = await openWindow(browser, 'settings/context-soul', ws);
  const goal = a.page.locator('#cs-goal');
  await expect(goal).toBeEnabled({ timeout: 30_000 });
  await goal.fill('My half-written goal');
  const { context_version = 0 } = await api.get(`/workspaces/${ws}/context`);
  const notice = a.page.getByTestId('saved-elsewhere');
  await prove({
    row: 'C/102, typed text', what: 'PUT /workspaces/{id}/context under typed text', a,
    change: () => api.put(`/workspaces/${ws}/context`, { context_version, goal_md: 'Goal from elsewhere' }),
    shows: async () => (await notice.count()) > 0,
    reads: async () => `goal: "${await goal.inputValue()}"; notice: ${await text(notice)}`,
  });
  await expect(goal).toHaveValue('My half-written goal');
  await expect(goal).toBeFocused();
  await notice.getByRole('button', { name: 'Show saved version' }).click();
  await expect(goal).toHaveValue('Goal from elsewhere');

  const review = async (): Promise<void> => {
    await a.page.getByTestId('cs-memory-review').click({ timeout: 30_000 });
    await expect(a.page.getByTestId('mr-list')).toBeVisible({ timeout: 30_000 });
  };
  await review();
  const list = a.page.getByTestId('mr-list');
  await prove({
    row: 'C/102, memory', what: 'POST /workspaces/{id}/memories', a,
    change: () => api.post(`/workspaces/${ws}/memories`, { scope: 'workspace', kind: 'fact', title: 'From elsewhere', body: 'Staging is read-only.', source_kind: 'manual' }),
    shows: async () => (await list.innerText()).includes('From elsewhere'),
    reads: () => text(list),
    reopen: review,
  });
  await a.close();
});

test('Settings > Self-improvement: the schedule saved elsewhere, with and without typed text', async ({ browser }) => {
  const saved = { cadence_minutes: 120, lookback_hours: 24, skill_allowlist: [], autonomy: 'propose', providers: ['claude'], live_evolve: false };
  const put = (over: Record<string, unknown>): Promise<unknown> => api.put(`/workspaces/${ws}/self-improvement`, { ...saved, ...over });
  await put({ enabled: false });
  const a = await openWindow(browser, 'settings/self-improvement', ws);
  await expect(a.page.getByText('Self-improvement is off')).toBeVisible({ timeout: 30_000 });
  const every = a.page.locator('#si-cadence');
  await prove({
    row: 'final, self-improvement', what: 'PUT /workspaces/{id}/self-improvement turns it on', a,
    change: () => put({ enabled: true }),
    shows: async () => (await every.count()) > 0 && (await every.inputValue()) === '120',
    reads: async () => ((await every.count()) ? `every ${await every.inputValue()} minutes` : 'off'),
  });
  await every.fill('45');
  const notice = a.page.getByTestId('saved-elsewhere');
  await prove({
    row: 'final, self-improvement, typed text', what: 'the look-back changed over REST', a,
    change: () => put({ enabled: true, lookback_hours: 72 }),
    shows: async () => (await notice.count()) > 0,
    reads: async () => `every: "${await every.inputValue()}"; notice: ${await text(notice)}`,
  });
  await expect(every).toHaveValue('45');
  await expect(every).toBeFocused();
  await notice.getByRole('button', { name: 'Show saved version' }).click();
  await expect(every).toHaveValue('120');
  await expect(a.page.locator('#si-lookback')).toHaveValue('72');
  await put({ enabled: false });
  await a.close();
});

test('Settings > Agent accounts: an account added elsewhere', async ({ browser }) => {
  const a = await openWindow(browser, 'settings/agent-accounts', ws);
  const tool = a.page.getByLabel('Provider', { exact: true });
  const pick = async (): Promise<void> => { await tool.selectOption('codex', { timeout: 30_000 }); };
  await pick();
  const label = unique('Work');
  const option = a.page.locator('.account-picker option', { hasText: label });
  await prove({
    row: 'C/103', what: 'POST /auth/provider-accounts', a,
    change: () => api.post('/auth/provider-accounts', { provider: 'codex', label }),
    shows: async () => (await option.count()) > 0,
    reads: async () => `the account is ${(await option.count()) ? 'listed' : 'not listed'}`,
    reopen: pick,
  });
  await a.close();
});

test('Settings > Providers: automatic updates switched elsewhere', async ({ browser }) => {
  const was = (await api.get('/settings')).cli_auto_update ?? {};
  await api.put('/settings', { cli_auto_update: { ...was, enabled: false } });
  const a = await openWindow(browser, 'settings/providers', ws);
  const time = a.page.locator('input[type=time]');
  await expect(a.page.getByRole('switch').first()).toBeVisible({ timeout: 30_000 });
  await prove({
    row: 'C/104', what: 'PUT /settings {cli_auto_update}', a,
    // Off again at once below: nothing may run a CLI update here.
    change: () => api.put('/settings', { cli_auto_update: { ...was, enabled: true, time_of_day: '03:00' } }),
    shows: async () => (await time.count()) > 0,
    reads: async () => `the time field is ${(await time.count()) ? 'shown' : 'hidden'}`,
  }).finally(() => api.put('/settings', { cli_auto_update: { ...was, enabled: false } }));
  await a.close();
});

test('Settings > Storage: automatic clean-up set elsewhere', async ({ browser }) => {
  const a = await openWindow(browser, 'settings/storage', ws);
  const open = async (): Promise<void> => {
    const row = a.page.locator('button.cat-row').filter({ hasText: /^\s*Logs/ });
    await expect(row).toBeVisible({ timeout: 60_000 });
    if ((await a.page.locator('#auto-logs').count()) === 0) await row.click();
    await expect(a.page.locator('#auto-logs')).toBeVisible();
  };
  await open();
  const measured = await text(a.page.locator('.summary'));
  await prove({
    row: 'C/105', what: 'PUT /admin/storage/logs/retention', a,
    change: () => api.put('/admin/storage/logs/retention', { days: 30 }),
    shows: async () => (await a.page.locator('#auto-logs').inputValue()) === '30',
    reads: async () => `automatic clean-up: ${await a.page.locator('#auto-logs').inputValue()}`,
    reopen: open,
  }).finally(() => api.put('/admin/storage/logs/retention', { days: 0 }));
  expect(await text(a.page.locator('.summary')), 'nothing was measured again').toBe(measured);
  await a.close();
});

test('Settings > Trust & safety: the audit log grows', async ({ browser }) => {
  const a = await openWindow(browser, 'settings/trust-safety', ws);
  const minted = a.page.locator('.audit-table tbody tr').filter({ hasText: 'API token minted' });
  await expect(a.page.locator('.audit-table tbody tr').first()).toBeVisible({ timeout: 30_000 });
  const before = await minted.count();
  await prove({
    row: 'C/106', what: 'an API token minted over REST', a, watchMs: 35_000,
    change: () => api.post('/auth/tokens', { label: unique('audit') }),
    shows: async () => (await minted.count()) > before,
    reads: async () => `${await minted.count()} tokens minted`,
  });
  await a.close();
});

test('Settings > Backup: a scheduled compaction and a commit in the backup repository', async ({ browser }) => {
  const repo = join(root, 'backup');
  mkdirSync(repo);
  const git = (...args: string[]): void => { execFileSync('git', ['-C', repo, '-c', 'user.name=e2e', '-c', 'user.email=e2e@example.com', ...args]); };
  git('init', '-q', '-b', 'main');
  git('commit', '-q', '--allow-empty', '-m', 'first');
  const a = await openWindow(browser, 'settings/backup', ws);
  const card = a.page.getByRole('region', { name: 'Database storage' });
  await expect(card.getByText('Reclaimable')).toBeVisible({ timeout: 30_000 });
  await prove({
    row: 'C/109, database', what: 'a compaction scheduled over REST', a,
    change: () => api.post('/admin/db/compact', { confirm: true, at: 'next_restart' }),
    shows: async () => (await card.innerText()).includes('Scheduled for the next restart'),
    reads: () => text(card.locator('.facts')),
  }).finally(() => api.post('/admin/db/compact', { confirm: true, at: 'cancel' }));
  await a.page.locator('#backup-git-repo').fill(repo);
  await a.page.getByRole('button', { name: 'Check repository' }).click();
  const line = a.page.locator('.git-backup .status-line');
  await expect(line).toContainText('main');
  await prove({
    row: 'C/109, Git backup', what: 'a branch switched in a terminal', a, watchMs: 45_000,
    change: async () => git('checkout', '-q', '-b', 'elsewhere'),
    shows: async () => (await line.innerText()).includes('elsewhere'),
    reads: () => text(line),
    reopen: async () => { await a.page.getByRole('button', { name: 'Check repository' }).click({ timeout: 30_000 }); },
  });
  await a.close();
});

test('Shared session: the guest sees a new title', async ({ browser }) => {
  const id = (await api.post(`/workspaces/${ws}/sessions`, { kind: 'agent', provider: 'shell', title: 'Before', cwd: root, meta: { origin: 'e2e' } })).id;
  const share = await api.post(`/sessions/${id}/share`, { role: 'viewer', ttl_secs: 600 });
  // A guest: knows where the daemon is, but has no sign-in, only the link.
  const use = test.info().project.use;
  const state = JSON.parse(readFileSync(use.storageState as string, 'utf8')) as Exclude<BrowserContextOptions['storageState'], string | undefined>;
  for (const o of state.origins) o.localStorage = o.localStorage.filter((l) => l.name !== 'otto_token');
  const ctx = await browser.newContext({ baseURL: use.baseURL, storageState: state, serviceWorkers: 'block' });
  try {
    const page = await ctx.newPage();
    await page.goto(`/#/s/${id}/${share.token}`);
    await expect(page.getByText('Before').first()).toBeVisible({ timeout: 60_000 });
    await api.patch(`/sessions/${id}`, { title: 'After' });
    const ms = await watch(async () => (await page.getByText('After', { exact: true }).count()) > 0, 30_000);
    record({ row: 'C/75', what: 'the shared session renamed over REST', ms, verdict: ms === null ? 'STALE' : 'LIVE' });
    expect(ms, 'the guest never saw the new title').not.toBeNull();
  } finally {
    await ctx.close();
    await api.post('/auth/shares/revoke-all').catch(() => undefined);
    await api.del(`/sessions/${id}`).catch(() => undefined);
  }
});
