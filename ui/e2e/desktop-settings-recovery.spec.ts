import { expect, test, type Page, type Route } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { holdResponse } from './controlled-transport';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

const fail = (route: Route) => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Fixture unavailable' } });
/** Counted reads: right after a boot the client itself repeats a GET that
 *  answers 5xx (lib/daemonReads.ts), so those tests refuse with a 400. */
const refuse = (route: Route) => route.fulfill({ status: 400, json: { code: 'unavailable', message: 'Fixture unavailable' } });
const body = (page: Page) => page.locator('.settings-body');
const open = (page: Page, section: string) => page.goto('/#/settings/' + section);
const select = (page: Page, id: string) => page.evaluate(async id => {
  const path = '/src/lib/stores/workspace.svelte.ts';
  const { ws } = await import(/* @vite-ignore */ path);
  await ws.select(id);
}, id);

async function recordClipboard(page: Page): Promise<string[]> {
  const copied: string[] = [];
  await page.exposeFunction('recordCopy', (value: string) => copied.push(value));
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
      writeText: (value: string) => (window as unknown as { recordCopy: (s: string) => Promise<void> }).recordCopy(value),
    } });
  });
  return copied;
}

async function workspaces(page: Page) {
  const { ctx, base } = await apiCtx();
  const a = await seedWorkspace(ctx, base, 'Team North');
  const b = await seedWorkspace(ctx, base, 'Team South');
  await ctx.dispose();
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), a);
  return { a, b };
}

test('late Slack writes cannot replace the current workspace or a failed read', async ({ page }) => {
  const { a, b } = await workspaces(page);
  const copied = await recordClipboard(page);
  const teams = ['North', 'South'].map(team => ({
    team, team_id: team, user: team + ' user', user_id: team, url: 'https://example.test', scopes: [], missing_scopes: [],
  }));
  await page.route('**/integrations/slack/me', r => r.fulfill({ json: teams }));
  let failA = false;
  let disconnected = false;
  const path = `**/workspaces/${a}/integrations/slack/as-me-default`;
  await page.route(path, r => failA ? fail(r) : r.fulfill({ json: { global: null, workspace: disconnected ? 'gone' : null, effective: null } }));
  await page.route(`**/workspaces/${b}/integrations/slack/as-me-default`, r =>
    r.fulfill({ json: { global: null, workspace: 'South', effective: 'South' } }));
  const held = await holdResponse(page, { path, scope: a, method: 'PUT' });
  await open(page, 'channels');
  const defaults = page.getByTestId('slack-as-me-defaults');
  await expect(defaults).toContainText('No Slack default');
  await defaults.getByLabel('In Team North').selectOption('North');
  await held.pending;
  await select(page, b);
  await expect(defaults).toContainText('South user');
  await held.release({ global: null, workspace: 'North', effective: 'North' });
  await expect(defaults.getByLabel('In Team South')).toBeEnabled();
  await expect(defaults).toContainText('South user');
  await expect(defaults).not.toContainText('North user');
  failA = true;
  await select(page, a);
  await expect(defaults.getByTestId('load-error')).toBeVisible();
  await expect(defaults.getByRole('combobox')).toHaveCount(0);
  await expect(defaults).not.toContainText('South user');
  failA = false;
  disconnected = true;
  await defaults.getByRole('button', { name: 'Retry' }).click();
  await expect(defaults).toContainText('That Slack workspace is disconnected');
  await page.getByTestId('slack-as-me-add').click();
  const dialog = page.getByRole('dialog');
  await dialog.getByText('Mark unread', { exact: true }).press('Enter');
  await expect(dialog.getByText('channels:write groups:write im:write mpim:write')).toBeVisible();
  await dialog.getByRole('button', { name: 'Copy mark unread scopes' }).press('Enter');
  await expect.poll(() => copied).toEqual(['channels:write groups:write im:write mpim:write']);
  await page.setViewportSize({ width: 320, height: 568 });
  await dialog.getByText('Upload files (optional)', { exact: true }).click();
  await expect(dialog.getByText('files:write', { exact: true })).toBeVisible();
  await dialog.getByText('Send messages and reactions', { exact: true }).click();
  const scopeButton = dialog.getByRole('button', { name: 'Copy send messages and reactions scopes' });
  await scopeButton.scrollIntoViewIfNeeded();
  expect(await dialog.locator('.sheet-body').evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
});

test('unknown alert preferences stay hidden while the workspace changes', async ({ page }) => {
  const { a, b } = await workspaces(page);
  let offline = true;
  await page.route('**/notifications/settings', r => offline ? fail(r) : r.fulfill({ json: {
    native_enabled: false, native_on_waiting: false, session_events: false, expiry_threshold_days: 12,
  } }));
  await page.route(`**/workspaces/${a}/integrations`, r => r.fulfill({ json: [
    { workspace_id: a, channel: 'slack', channel_id: 'north-review', has_bot_token: true, enabled: true },
  ] }));
  await page.route(`**/workspaces/${b}/integrations`, fail);
  await open(page, 'notifications');
  const area = body(page);
  const error = area.getByTestId('load-error').filter({ hasText: 'notification preferences' });
  await expect(error).toBeVisible();
  await expect(area.getByRole('switch', { name: /Native macOS/ })).toHaveCount(0);
  await expect(area).toContainText('Slack north-review');
  offline = false;
  await error.getByRole('button', { name: 'Retry' }).click();
  await expect(area.locator('#nt-threshold')).toHaveValue('12');
  await expect(area.getByRole('switch', { name: /Native macOS/ })).toHaveAttribute('aria-checked', 'false');
  await select(page, b);
  await expect(area).toContainText('notification recipients');
  await expect(area).not.toContainText('north-review');
});

test('usage search keeps current selection, query and Mac handoff visible', async ({ page }) => {
  await open(page, 'git-accounts');
  const search = page.getByRole('searchbox', { name: 'Filter settings' });
  await search.fill('usage');
  const nav = page.getByTestId('settings-nav');
  await expect(nav).toContainText('Current · Git accounts');
  await expect(nav).toContainText('Storage');
  await nav.getByRole('button', { name: 'Usage', exact: true }).click();
  await expect(page).toHaveURL(/#\/usage/);
  await page.goBack();
  await expect(search).toHaveValue('usage');
  await search.fill('clipboard');
  await expect(nav.locator('[data-target="clipboard"]')).toContainText('Mac app only');
  await search.press('Escape');
  await expect(nav.locator('[aria-current=page]')).toContainText('Git accounts');
});

test('MCP audit follows only the selected server and returns through Settings', async ({ page }) => {
  const { a } = await workspaces(page);
  const servers = ['Alpha', 'Bravo'].map(name => ({
    id: name, name, workspace_id: a, managed: true, transport: 'stdio', command: 'fixture', args: [], env: {},
    headers: {}, has_secret: false, enabled: true, health_status: 'healthy', tools_count: 0,
    all_workspaces: false, shared_workspace_ids: [], injection_risk: 'low', default_tool_access: 'deny',
  }));
  const seen: (string | null)[] = [];
  await page.route('**/workspaces/*/mcp/servers', r => r.fulfill({ json: servers }));
  await page.route('**/mcp/approvals?*', r => r.fulfill({ json: servers.map(s => ({
    id: s.id, server_id: s.id, server_name: s.name, status: 'pending', title: 'Review ' + s.name,
    created_at: '2026-05-01T12:01:00Z', requested_by_kind: 'user', tool: 'scan',
  })) }));
  await page.route('**/mcp/audit?*', r => {
    seen.push(new URL(r.request().url()).searchParams.get('server_id'));
    return r.fulfill({ json: [] });
  });
  await open(page, 'git-accounts');
  await page.getByRole('searchbox', { name: 'Filter settings' }).fill('mcp');
  await page.locator('[data-target="mcp-servers"]').click();
  await page.getByTestId('mcp-server-row').filter({ hasText: 'Bravo' }).locator('button').first().click();
  await page.getByRole('button', { name: 'More actions for Bravo' }).click();
  await page.getByText('View audit history', { exact: true }).click();
  await expect.poll(() => seen.at(-1)).toBe('Bravo');
  await page.getByRole('button', { name: 'Back to servers' }).click();
  await expect(page.getByTestId('mcp-server-row').filter({ hasText: 'Bravo' })).toHaveAttribute('data-selected', 'true');
  await page.getByRole('button', { name: 'More actions for Bravo' }).click();
  await page.getByText('View approvals', { exact: true }).click();
  await expect(page.getByTestId('mcp-approvals')).toContainText('Review Bravo');
  await expect(page.getByTestId('mcp-approvals')).not.toContainText('Review Alpha');
  await page.getByRole('button', { name: 'Back to servers' }).click();
  await expect(page.getByTestId('mcp-server-row').filter({ hasText: 'Bravo' })).toHaveAttribute('data-selected', 'true');
  await page.getByRole('tab', { name: /^Requests/ }).click();
  await page.getByRole('button', { name: 'Back to Settings' }).click();
  await expect(page).toHaveURL(/settings\/git-accounts/);
  await expect(page.getByRole('searchbox', { name: 'Filter settings' })).toHaveValue('mcp');
});

test('storage exposes incomplete measurement and one retry', async ({ page }) => {
  let reads = 0;
  await page.route('**/admin/storage*', r => {
    if (++reads !== 2) return refuse(r);
    return r.fulfill({ json: {
      data_dir_bytes: 12000, db_file_bytes: 2000, db_free_bytes: 0,
      computed_at: '2026-01-23T00:00:00Z', usage_store_note: 'Offline',
      categories: [{ id: 'usage', group: 'usage', label: 'Usage history', bytes: 0, parts: [], retention_days: 0, cleanable: true }],
    } });
  });
  await open(page, 'storage');
  await expect(page.getByRole('button', { name: 'Retry' })).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Refresh', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: 'Retry' }).click();
  await expect(body(page)).toContainText('Partial breakdown');
  await body(page).getByText('Usage history', { exact: true }).click();
  await expect(body(page)).toContainText('Skipped in cleanup');
  await expect(body(page).getByRole('button', { name: 'Preview' })).toHaveCount(0);
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect(body(page)).toContainText('Stale measurement');
  expect(reads).toBe(3);
});

test('archived session scope is requested once per toggle and retained on retry', async ({ page }) => {
  const reads: boolean[] = [];
  await page.route('**/admin/sessions*', r => {
    reads.push(new URL(r.request().url()).searchParams.has('include_archived'));
    return reads.length < 3 ? refuse(r) : r.fulfill({ json: { sessions: [] } });
  });
  await open(page, 'sessions');
  await expect(body(page).getByRole('button', { name: 'Retry' })).toBeVisible();
  await expect(body(page).getByRole('button', { name: 'Refresh', exact: true })).toHaveCount(0);
  await body(page).getByLabel('Include archived sessions').check();
  await body(page).getByRole('button', { name: 'Retry' }).click();
  await expect(body(page)).toContainText('Current and archived sessions · 0 loaded');
  expect(reads).toEqual([false, true, true]);
});

test('session actions explain history retention beside each identity on a phone', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  const sessions = ['Live', 'Closed'].map((title, i) => ({
    title, id: title, owner_username: 'owner', kind: 'agent', provider: 'claude', live: !i,
    status: i ? 'exited' : 'running', viewers: 1, archived: Boolean(i),
  }));
  await page.route('**/admin/sessions*', r => r.fulfill({ json: {
    sessions: r.request().url().includes('include_archived') ? sessions : sessions.slice(0, 1),
  } }));
  await open(page, 'sessions');
  await body(page).getByLabel('Include archived sessions').check();
  for (const { title, live } of sessions) {
    const trigger = body(page).getByRole('button', { name: 'Actions for ' + title });
    await trigger.click();
    await expect(page.getByText(title + ' · @owner', { exact: true })).toBeVisible();
    await expect(page.getByText('Terminate and keep history…')).toHaveCount(live ? 1 : 0);
    await expect(page.getByText('Delete session and transcript…')).toBeVisible();
    await page.keyboard.press('Escape');
  }
  await expectNoHorizontalOverflow(page);
});

test('role presets remain usable when groups fail', async ({ page }) => {
  let roleReads = 0;
  await page.route('**/access/groups', fail);
  await page.route('**/access/roles', r => { roleReads++; return r.fulfill({ json: [] }); });
  await open(page, 'access-groups');
  await expect(body(page)).toContainText('groups and members');
  await page.getByRole('button', { name: /Role presets/ }).click();
  await expect(body(page).getByTestId('load-error')).toHaveCount(0);
  await page.getByRole('button', { name: 'Groups', exact: true }).click();
  await body(page).getByRole('button', { name: 'Retry' }).click();
  await expect(body(page)).toContainText('groups and members');
  expect(roleReads).toBe(1);
});

test('a failed automation read still shows recent results', async ({ page }) => {
  await workspaces(page);
  await page.route('**/workspaces/*/self-improvement', fail);
  await page.route('**/workspaces/*/improvement/runs', r => r.fulfill({ json: [
    { id: 'finished', status: 'done', trigger: 'manual', summary: 'Reviewed yesterday', started_at: '2026-01-01T09:00:00Z', pending: 1 },
  ] }));
  await open(page, 'self-improvement');
  await expect(body(page)).toContainText('Scheduled improvements · Unknown');
  await expect(body(page)).toContainText('Reviewed yesterday');
});

test('phone setup errors are independent from paired device inventory', async ({ page }) => {
  const today = new Date().toISOString();
  let devices = 0;
  await page.route('**/phone/status', fail);
  await page.route('**/phone/devices', r => { devices++; return r.fulfill({ json: [{
    name: 'Fixture phone', id: 'fixture-phone', created_at: today, last_seen_at: today, idle_expires_at: today, expires_at: today,
  }] }); });
  await open(page, 'phone-access');
  await expect(body(page)).toContainText('Tailscale and pairing status');
  await body(page).getByRole('button', { name: 'Retry' }).click();
  await expect(body(page)).toContainText('Fixture phone');
  expect(devices).toBe(1);
});

test('capture errors persist with platform-specific next steps', async ({ page }) => {
  let attempts = 0;
  await page.route('**/snips/capture', r => ++attempts === 1
    ? r.fulfill({ status: 403, json: { code: 'denied', message: 'Screen Recording blocked by macOS' } }) : fail(r));
  await open(page, 'snipping');
  await body(page).getByRole('button', { name: 'Take a snip' }).click();
  await expect(body(page)).toContainText('grant Screen Recording');
  await body(page).getByRole('button', { name: /capture/i }).click();
  await expect(body(page)).toContainText('Screen capture is unavailable');
  expect(attempts).toBe(2);
});

test('the daemon log viewer restores its caller after a failed read', async ({ page }) => {
  await page.route('**/logs/daemon?*', fail);
  const copied = await recordClipboard(page);
  await open(page, 'daemon');
  await page.locator('details.advanced summary').click();
  const openLogs = page.getByRole('button', { name: 'Open log viewer' });
  await openLogs.click();
  await expect(body(page).getByRole('button', { name: 'Retry' })).toBeVisible();
  await expect(body(page).getByRole('button', { name: 'Refresh', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Copy folder path' })).toBeEnabled();
  await expect(page.getByRole('button', { name: 'Copy logs' })).toBeDisabled();
  await page.getByRole('button', { name: 'Copy folder path' }).click();
  await expect.poll(() => copied).toEqual(['~/Library/Logs/Otto']);
  await page.getByRole('button', { name: 'Daemon', exact: true }).first().click();
  await expect(openLogs).toBeFocused();
  await expect(page.locator('details.advanced')).toHaveAttribute('open', '');
});

test('on a narrow phone the subagent destination is read only', async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  await open(page, 'threads');
  await expect(body(page)).toContainText('Full screen on this phone');
  await expect(body(page).locator('[aria-labelledby="th-sub"]')).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
});

test('Git test results survive re-entry and invalidate only edited credentials on a phone', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 812 });
  const accounts = ['work', 'home'].map(id => ({
    id, user_id: 'fixture', provider: 'github', token_ref: 'reference', label: 'An unusually long account label for ' + id,
    username: 'this-is-a-synthetic-long-login-' + id, api_base_url: null, namespace: null, token_expires_at: null,
  }));
  await page.route('**/git/accounts', r => r.fulfill({ json: accounts }));
  await page.route('**/git/accounts/work/test', r => r.fulfill({ json: { ok: true, login: 'work' } }));
  await page.route('**/git/accounts/home/test', r => r.fulfill({ json: { ok: false, error: 'Synthetic token expired' } }));
  await page.route('**/git/accounts/work', r => r.fulfill({ json: { ...accounts[0], username: 'revised' } }));
  await open(page, 'git-accounts');
  const inside = body(page);
  const list = inside.locator('.acct');
  await expect(list).toHaveCount(2);
  for (const row of [list.first(), list.last()]) {
    const check = row.getByRole('button', { name: 'Test', exact: true });
    expect((await check.boundingBox())!.height).toBeGreaterThanOrEqual(36);
    await check.click();
    await expect(row.locator('.test-result')).toContainText('Checked');
    expect(await row.locator('.acct-name').evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  }
  await page.evaluate(() => { location.hash = '#/settings/browser'; });
  await expect(inside.getByText('Classic session browser')).toBeVisible();
  await page.evaluate(() => { location.hash = '#/settings/git-accounts'; });
  await expect(list.first()).toContainText('Connected as work');
  await expect(list.last()).toContainText('Synthetic token expired');
  await list.first().getByRole('button', { name: /Edit/ }).click();
  await page.locator('#ga-user').fill('revised');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(list.first()).toContainText('revised');
  await expect(list.first().locator('.test-result')).toHaveCount(0);
  await expect(list.last()).toContainText('Synthetic token expired');
  await expectNoHorizontalOverflow(page);
});

test('the last naming example is dated only after a successful read', async ({ page }) => {
  let available = false;
  await page.route('**/name-themes', r => available ? r.fulfill({ json: {
    active: 'towns', themes: [{ kind: 'builtin', id: 'towns', label: 'Towns', capacity: 12, sample: ['Porto'] }],
  } }) : fail(r));
  await open(page, 'session-names');
  await expect(body(page)).toContainText('Automatic naming is unknown');
  available = true;
  await body(page).getByRole('button', { name: 'Retry' }).click();
  await expect(body(page)).toContainText('Porto');
  available = false;
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect(body(page)).toContainText(/Last confirmed .* · Towns · Example Porto/);
});

test('a language and its actions stay together beside navigation rails and on phones', async ({ page }) => {
  const copied = await recordClipboard(page);
  const command = 'install-' + 'a'.repeat(90);
  await page.route('**/lsp/capabilities', r => r.fulfill({ json: {
    servers: [{ lang: 'rust', command: 'rust-analyzer', available: false, install_command: command }],
  } }));
  await open(page, 'language-servers');
  const area = body(page);
  const recheck = area.getByRole('button', { name: 'Recheck Rust' });
  await expect(recheck).toBeVisible();
  for (const width of [820, 390, 320]) {
    await page.setViewportSize({ width, height: 780 });
    await recheck.click();
    await expect(recheck).toBeEnabled();
    const table = area.locator('.table-wrap');
    expect(await table.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await expect(area.getByText('Rust', { exact: true })).toBeInViewport();
    await expect(area.getByRole('button', { name: 'Install Rust server' })).toBeInViewport();
    await expectNoHorizontalOverflow(page);
  }
  await area.getByRole('button', { name: command }).click();
  await expect.poll(() => copied).toEqual([command]);
});

test('remote discovery distinguishes a missing Tailscale installation from a signed-out Mac', async ({ page }) => {
  let installed = false;
  await page.route('**/phone/status', r => r.fulfill({ json: { installed, logged_in: false, devices: [] } }));
  await open(page, 'remote-computers');
  const toggle = body(page).getByText('Find a Mac on Tailscale');
  await toggle.click();
  await expect(body(page)).toContainText('Tailscale isn’t installed on the Mac running Otto');
  await toggle.click();
  installed = true;
  await toggle.click();
  await expect(body(page)).toContainText('Sign in to Tailscale on the Mac running Otto');
});

test('recheck updates only the requested language', async ({ page }) => {
  let online = false;
  let installed = false;
  await page.route('**/lsp/capabilities', r => online ? r.fulfill({ json: {
    servers: ['go', 'rust'].map(lang => ({ lang, command: lang + '-lsp', available: installed, install_command: null })),
  } }) : fail(r));
  await open(page, 'language-servers');
  await expect(body(page).getByRole('button', { name: 'Retry' })).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Refresh', exact: true })).toHaveCount(0);
  online = true;
  await body(page).getByRole('button', { name: 'Retry' }).click();
  await expect(body(page).getByRole('button', { name: /Recheck/ })).toHaveCount(2);
  installed = true;
  await body(page).getByRole('button', { name: 'Recheck Go' }).click();
  await expect(body(page).getByRole('button', { name: /Recheck/ })).toHaveCount(1);
  await expect(body(page).getByRole('button', { name: 'Recheck Rust' })).toBeVisible();
});

test('sharing on a small phone distinguishes local, remote and unavailable origins', async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  let domain = '';
  await page.route('**/email-sender', fail);
  await page.route('**/api/v1/settings', r => domain === 'failure' ? fail(r) : r.fulfill({ json: { share_base_url: domain } }));
  await open(page, 'sharing');
  await expect(body(page)).toContainText('Email · Unknown');
  await expect(body(page)).toContainText('local only');
  domain = 'https://test.example.org';
  await page.reload();
  await expect(body(page)).toContainText('https://test.example.org · Guest reachability unverified');
  domain = 'failure';
  await page.reload();
  await expect(body(page)).toContainText('Link · Unknown');
  await expect(page.locator('#es-base-url')).toBeDisabled();
  await expect(page.locator('#es-base-url')).toBeInViewport();
  await expectNoHorizontalOverflow(page);
});

test('a token labelled Read only still presents its inherited access before a write', async ({ page }) => {
  let wrote = false;
  await page.route('**/auth/tokens', r => {
    if (r.request().method() !== 'GET') wrote = true;
    return r.fulfill({ json: [] });
  });
  await open(page, 'tokens');
  await page.locator('#pat-label').fill('Read only');
  await page.getByRole('button', { name: 'Review token…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Review token access' });
  await expect(dialog).toContainText('Read only');
  await expect(dialog).toContainText('Root');
  await expect(dialog).toContainText('10 years');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(wrote).toBe(false);
});

test('security summary counts only failed reads and keeps audit dates', async ({ page }) => {
  await page.route('**/security-posture', fail);
  await page.route('**/admin/secrets/status', fail);
  await open(page, 'trust-safety');
  const summary = body(page).locator('.checks');
  await expect(summary).toContainText('secret storage · security posture');
  await body(page).getByText('Today', { exact: true }).click();
  const start = body(page).locator('input[type=date]').first();
  const today = await start.inputValue();
  expect(today).toMatch(/^\d{4}-\d\d-\d\d$/);
  await page.unroute('**/admin/secrets/status');
  await body(page).getByTestId('load-error').filter({ hasText: 'secret store' }).getByRole('button', { name: 'Retry' }).click();
  await expect(summary).not.toContainText('secret storage');
  await expect(summary).toContainText('security posture');
  await expect(start).toHaveValue(today);
});

test('phone account actions name the user while feature grants are unavailable', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.route('**/api/v1/users', r => r.fulfill({ json: [
    { id: 'fixture', username: 'demo', display_name: 'Example', is_root: false, disabled: false },
  ] }));
  await page.route('**/users/fixture/grants', fail);
  await open(page, 'users');
  await body(page).getByRole('button', { name: 'By user' }).click();
  await expect(body(page)).toContainText('Feature grants for @demo · Unknown');
  await body(page).getByRole('button', { name: 'Actions for @demo' }).click();
  await expect(page.locator('.ctx-menu')).toContainText('@demo');
  await expectNoHorizontalOverflow(page);
});

test('the browser panel and live engine vary independently', async ({ page }) => {
  let ready = false;
  await page.route('**/browser/live/status', r => r.fulfill({ json: {
    settings: { build: 'chrome', headed: false, downloads: 'block' },
    platform_supported: true, ready, builds: [], install: null,
  } }));
  await open(page, 'browser');
  const summary = body(page).getByRole('status').filter({hasText: 'Panel on this device'});
  await expect(summary).toContainText('Remote engine · missing');
  await expect(body(page).getByRole('radio', { name: /Classic session browser/ })).toBeDisabled();
  await expect(summary).toContainText('Browser module');
  await expect(summary).toContainText('Use Reader');
  ready = true;
  await page.reload();
  await expect(summary).toContainText('Remote engine · ready');
  await expect(body(page).getByRole('radio', { name: /The Browser module/ })).toBeChecked();
  await expect(summary).toContainText('Browser module');
  await expect(summary).toContainText('streamed live tabs are available');
});

test('device preferences stay instant while limit saves are pending', async ({ page }) => {
  const held = await holdResponse(page, { path: '**/api/v1/settings', method: 'PUT', scope: 'daemon' });
  await open(page, 'threads');
  const limit = page.getByTestId('threads-pref-max-linked');
  await expect(limit).toBeEnabled();
  await body(page).getByRole('radio', { name: 'Queue' }).click();
  await body(page).getByRole('radio', { name: 'Steer' }).click();
  await expect(body(page)).toContainText('No pending changes');
  await limit.fill('13');
  await expect(body(page)).toContainText('Unsaved shared limits');
  await page.getByTestId('threads-pref-caps-save').click();
  await held.pending;
  await expect(limit).toBeDisabled();
  await held.release({ thread_max_linked_open: 13 });
  await expect(body(page)).toContainText('Shared limits saved');
  await expect(limit).toHaveValue('13');
});

test('library explanations, backup choices and Mac instructions do not depend on stored entries', async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  await open(page, 'context-library');
  for (const [tab, text] of Object.entries({skills: 'Reusable tasks', souls: 'A persona', context: 'Shared instructions'})) {
    await page.locator('#lib-tab-' + tab).click();
    await expect(body(page)).toContainText(text);
    await expectNoHorizontalOverflow(page);
  }
  await page.evaluate(() => { location.hash = '#/settings/backup'; });
  await body(page).getByText('Compare backup and restore options').click();
  for (const term of ['preserves existing records', 'local Git repository', 'passwords readable', 'replaces included settings']) {
    await expect(body(page).locator('.compare')).toContainText(term);
  }
  await page.evaluate(() => { location.hash = '#/settings/keep-awake'; });
  await expect(body(page)).toContainText('the Mac running Otto to choose a duration');
});

test('tracker inventory fails independently of setting up an account', async ({page}) => {
  let offline = true;
  await page.route('**/api/v1/issue/accounts', r => offline ? fail(r) : r.fulfill({ json: [] }));
  await open(page, 'jira');
  await expect(body(page)).toContainText('Jira and Linear inventory unavailable');
  await expect(body(page).getByText('No Jira or Linear accounts yet')).toHaveCount(0);
  offline = false;
  await body(page).getByRole('button', { name: 'Retry' }).click();
  await expect(body(page).getByText('No Jira or Linear accounts yet')).toBeVisible();
});

test('token review names a non-root owner even if inventory is unavailable', async ({ page }) => {
  const { a } = await workspaces(page);
  const user = { id: 'reviewer', username: 'taylor', display_name: 'Taylor', is_root: false, disabled: false };
  await page.route('**/api/v1/auth/me', r => r.fulfill({ json: { user, real_user: user } }));
  await page.route('**/api/v1/auth/capabilities', r => r.fulfill({ json: { capabilities: { git: 'view' } } }));
  await page.route('**/api/v1/workspaces', r => r.fulfill({ json: [{
    id: a, name: 'Team North', my_role: 'editor', root_path: '/fixture', settings: {},
  }] }));
  let writes = 0;
  await page.route('**/api/v1/auth/tokens', r => {
    if (r.request().method() !== 'GET') writes++;
    return fail(r);
  });
  await open(page, 'tokens');
  await expect(body(page)).toContainText('Existing token inventory unknown');
  await expect(body(page)).toContainText('editor in Team North');
  await page.getByRole('button', { name: 'Review token…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Review token access' });
  await expect(dialog).toContainText('@taylor');
  await expect(dialog).toContainText('editor in Team North');
  await expect(dialog).toContainText('10 years');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(writes).toBe(0);
});

test('switching thread preferences keeps the next control stationary on phones and desktop', async ({ page }) => {
  await open(page, 'threads');
  const area = body(page);
  await expect(page.getByTestId('threads-pref-max-linked')).toBeVisible();
  for (const width of [1440, 810, 375, 320]) {
    await page.setViewportSize({ width, height: 900 });
    // Desktop and tablet both expose the subagent radio group. Wait for
    // the tablet rail to replace the sidebar before measuring text wrap.
    if (width === 810) await expect(page.locator('.shell.tablet')).toBeVisible();
    await expect(area.locator('[aria-labelledby="th-sub"]')).toHaveCount(width > 640 ? 1 : 0);
    const next = area.locator('#th-sub');
    const top = async () => (await next.boundingBox())!.y;
    const before = await top();
    for (const name of ['Queue', 'Steer', 'Hide successful', 'Hide all', 'Show all']) {
      const choice = area.getByRole('radio', { name, exact: true });
      await choice.click();
      await expect(choice).toHaveAttribute('aria-checked', 'true');
      expect(await top(), name + ' at ' + width).toBe(before);
    }
    await expectNoHorizontalOverflow(page);
  }
});

test('clipboard handoff names the desktop app on a phone', async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  await open(page, 'clipboard');
  await expect(body(page)).toContainText('open Otto and choose Settings → Clipboard history');
  await expect(body(page)).not.toContainText('this Mac');
  await expectNoHorizontalOverflow(page);
});

async function permissionsFixture(page: Page) {
  const { a } = await workspaces(page);
  const users = ['alice', 'bob'].map(username => ({
    id: username, username, display_name: username, is_root: false, disabled: false,
  }));
  await page.route('**/api/v1/users', r => r.fulfill({ json: users }));
  await page.route('**/api/v1/workspaces', r => r.fulfill({ json: [{
    id: a, name: 'Team North', my_role: 'admin', root_path: '/fixture', settings: {},
  }] }));
  await page.route('**/api/v1/users/*/grants', r => r.fulfill({ json: { grants: [] } }));
  const members = `**/api/v1/workspaces/${a}/members`;
  await page.route(members, r => r.fulfill({ json: [] }));
  return members;
}

test('late grant reads and saved feedback stay tied to the selected account', async ({ page }) => {
  await permissionsFixture(page);
  const path = '**/api/v1/users/alice/grants';
  const old = await holdResponse(page, { path, scope: 'alice' });
  await open(page, 'users');
  await old.pending;
  const picker = body(page).getByRole('combobox', { name: 'User to grant features to' });
  const group = body(page).getByRole('group', { name: 'Access to Git', exact: true });
  const none = group.getByRole('button', {name: 'None'});
  await picker.selectOption('bob');
  await expect(none).toHaveAttribute('aria-pressed', 'true');
  await picker.selectOption('alice');
  await expect(none).toHaveAttribute('aria-pressed', 'true');
  const finished = page.waitForEvent('requestfinished', r => r.url().endsWith('/users/alice/grants'));
  await old.release({ grants: [{ feature: 'git', capability: 'admin' }] });
  await finished;
  const held = await holdResponse(page, { path, method: 'PUT', scope: 'alice' });
  await body(page).getByTestId('membership-axis-user').click();
  await expect(none).toHaveAttribute('aria-pressed', 'true');
  await group.getByRole('button', { name: 'View' }).click();
  await held.pending;
  await expect(picker).toBeDisabled();
  await expect(body(page).getByRole('combobox', { name: 'User', exact: true })).toBeDisabled();
  await held.release({ grants: [{ feature: 'git', capability: 'view' }] });
  await expect(body(page).locator('.saved')).toBeVisible();
  await picker.selectOption('bob');
  await expect(body(page).locator('.saved')).toHaveCount(0);
  await expect(none).toHaveAttribute('aria-pressed', 'true');
});

test('changing the role view cannot overwrite an in-flight membership replacement', async ({ page }) => {
  const path = await permissionsFixture(page);
  type Member = {user_id: string; role: string};
  const writes: Member[][] = [];
  await page.route(path, r => {
    if (r.request().method() === 'PUT') writes.push(r.request().postDataJSON().members);
    return r.fulfill({ json: writes.at(-1) ?? [] });
  });
  await open(page, 'users');
  const area = body(page);
  const byUser = area.getByTestId('membership-axis-user');
  const byWorkspace = area.getByTestId('membership-axis-workspace');
  const editor = area.getByRole('group', { name: 'Role for @alice' }).getByRole('button', { name: 'Editor' });
  await expect(editor).toBeEnabled();
  const late = await holdResponse(page, { path, scope: 'Team North' });
  await byUser.click();
  await late.pending;
  await byWorkspace.click();
  const first = await holdResponse(page, { path, method: 'PUT', scope: 'Team North' });
  await editor.click();
  await first.pending;
  await expect(byUser).toBeDisabled();
  await first.release();
  await expect(editor).toHaveAttribute('aria-pressed', 'true');
  await late.release([]);
  await byUser.click();
  const role = area.getByRole('group', { name: 'Role in Team North' });
  await expect(role.getByRole('button', { name: 'Editor' })).toHaveAttribute('aria-pressed', 'true');
  await area.getByRole('combobox', { name: 'User', exact: true }).selectOption('bob');
  const second = await holdResponse(page, { path, method: 'PUT', scope: 'Team North' });
  await role.getByRole('button', { name: 'Viewer' }).click();
  await second.pending;
  await expect(byWorkspace).toBeDisabled();
  await second.release();
  await expect(role.getByRole('button', { name: 'Viewer' })).toHaveAttribute('aria-pressed', 'true');
  expect(writes).toEqual([
    [{ user_id: 'alice', role: 'editor' }],
    [{ user_id: 'alice', role: 'editor' }, { user_id: 'bob', role: 'viewer' }],
  ]);
});

test('a failed permissions read loads a visible notice and Retry restores access', async ({ page }) => {
  const user = { id: 'viewer', username: 'viewer', display_name: 'Viewer', is_root: false, disabled: false };
  await page.route('**/api/v1/auth/me', route => route.fulfill({ json: { user, real_user: user } }));
  let available = false;
  await page.route('**/api/v1/auth/capabilities', route => available
    ? route.fulfill({ json: { capabilities: { git: 'view' } } })
    : fail(route));
  await page.goto('/#/home');
  const notice = page.getByTestId('caps-banner');
  await expect(notice).toContainText('Some pages may be hidden.');
  available = true;
  await notice.getByRole('button', { name: 'Retry' }).click();
  await expect(notice).toBeHidden();
});
