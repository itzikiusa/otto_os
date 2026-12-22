import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';

test.use({ serviceWorkers: 'block' });

// Only the disposable workspace and the test user's id come from the E2E daemon.
// All thread data, MCP statuses and reload replies are local browser fixtures.
async function fixture(page: Page, heldReply = 3) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Codex reconnect');
  const owner = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id as string;
  await ctx.dispose();
  await taskTheme(page);
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.removeItem('otto_threads_v1');
  }, workspace);
  const time = new Date().toISOString();
  const rows = ['garden', 'orchard', 'other'].map(id => ({
    id, workspace_id: workspace, provider: 'codex', native_thread_id: 'native-' + id,
    title: 'Notes for ' + id, cwd: '/sample', status: 'idle', access_mode: 'approval-required',
    created_by: id === 'other' ? 'someone-else' : owner, created_at: time, last_active_at: time,
    last_sequence: 3, meta: {}, capabilities: { efforts: [] },
  }));
  await page.route(`**/api/v1/workspaces/${workspace}/runtime-sessions`, route => route.fulfill({ json: rows }));
  await page.route('**/api/v1/runtime-sessions', route => route.fulfill({ json: rows }));
  await page.route(`**/api/v1/workspaces/${workspace}/mcp/servers`, route => route.fulfill({ json: [] }));
  await page.route('**/api/v1/mcp/gateway/tools?*', route => route.fulfill({ json: { tools: [] } }));
  const requests: { id: string; method: string; body: string | null }[] = [];
  const unexpected: string[] = [];
  const sockets: { send(data: string): void }[] = [];
  await page.routeWebSocket('**/ws/events*', socket => { sockets.push(socket); });
  let sequence = 3;
  const report = (state: 'connected' | 'failed' | 'disabled', namesake = false) => {
    const reason = state === 'connected' ? undefined : 'New report from Codex';
    const event = {
      type: 'mcp_servers.updated', session_id: 'garden', sequence: ++sequence, ts: new Date().toISOString(),
      mcp_servers: [
        ...(namesake ? [{ name: 'otto', source: 'cli', state: 'connected' }] : []),
        { name: 'otto', source: 'otto', state, reason },
      ],
    };
    for (const socket of sockets) socket.send(JSON.stringify({ type: 'agent_runtime_event', event }));
  };
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  let finish!: () => void;
  const last = new Promise<void>(resolve => { finish = resolve; });
  for (const row of rows) {
    const path = `**/api/v1/runtime-sessions/${row.id}`;
    await page.route(path, route => route.fulfill({ json: row }));
    await page.route(path + '/**', async route => {
      const req = route.request();
      const suffix = new URL(req.url()).pathname.split('/' + row.id + '/')[1];
      if (suffix === 'draft') return route.fulfill({ json: { draft: null, revision: 0 } });
      if (suffix === 'events') return route.fulfill({ json: {
        kind: 'snapshot', snapshot_sequence: 3, snapshot: {
          provider_session: { status: 'ready', provider: 'codex', cwd: row.cwd, updated_at: time, last_error: null },
          provider_thread: { native_thread_id: row.native_thread_id, updated_at: time },
          turns: [], turn_items: [], runtime_requests: [], plans: [],
          mcp_servers: [{ name: 'otto', source: 'otto', state: 'failed', reason: 'Helper unavailable for ' + row.id }],
        },
      } });
      if (suffix !== 'mcp/reload') {
        if (req.method() !== 'GET') unexpected.push(suffix);
        return route.fulfill({ json: [] });
      }
      requests.push({ id: row.id, method: req.method(), body: req.postData() });
      if (requests.length === 1) {
        await delayed;
        return route.fulfill({ status: 409, json: { code: 'conflict', message: 'Wait for the active turn to finish.' } });
      }
      if (requests.length === heldReply) await last;
      return route.fulfill({ json: { tool_count: requests.length === 2 ? 0 : 3 } });
    });
  }
  return { requests, unexpected, release, finish, report };
}

async function openSheet(page: Page, id: string) {
  await page.goto('/#/threads/' + id);
  await expect(page.getByTestId('runtime-thread-' + id)).toBeVisible();
  const details = page.getByTestId('details-mcp').first();
  const toggle = page.getByTestId('open-side-panel');
  await expect(details.or(toggle).first()).toBeVisible();
  if (!await details.isVisible()) await toggle.click();
  await details.click();
  const sheet = page.getByRole('dialog', { name: 'MCP servers', exact: true });
  await expect(sheet.getByTestId('runtime-mcp-server')).toContainText('Helper unavailable for ' + id);
  return sheet;
}

test('Codex reconnect asks first, tracks one in-flight request and reports verified counts including zero', async ({ page }) => {
  const { requests, unexpected, release, finish, report } = await fixture(page);
  const sheet = await openSheet(page, 'garden');
  const action = sheet.getByRole('button', { name: 'Reconnect Otto…' });
  const confirm = page.getByRole('dialog', { name: 'Reconnect Otto to this thread?' });
  const submit = confirm.getByRole('button', { name: 'Reconnect', exact: true });
  await action.click();
  await expect(confirm).toContainText('restart other MCP helpers');
  await expect(confirm).toContainText('Your chat stays open and no commands are replayed');
  await taskEvidence(page, 'reconnect-confirm');
  await confirm.getByRole('button', { name: 'Cancel' }).click();
  await expect(confirm).toBeHidden();
  expect(requests).toHaveLength(0);
  await action.click();
  await submit.click();
  const busy = sheet.getByRole('button', { name: 'Reconnecting…' });
  try {
    await expect(busy).toBeDisabled();
    await expect.poll(() => requests.length).toBe(1);
    await sheet.getByRole('button', { name: 'Done' }).click();
    await expect(sheet).toBeHidden();
    await page.getByTestId('details-mcp').first().click();
    await expect(busy).toBeDisabled();
  } finally {
    release();
  }
  const status = sheet.getByRole('status');
  await expect(status).toContainText('Wait for the active turn to finish.');
  await taskEvidence(page, 'reconnect-conflict');
  await action.click();
  await submit.click();
  await expect(status).toHaveText('Otto reconnected. No tools are available.');
  const row = sheet.getByTestId('runtime-mcp-server');
  // An immediate reply arrives before any live event. Stale failure text must disappear.
  await expect(row).toContainText('Connected');
  await expect(row).not.toContainText('Helper unavailable');
  await page.setViewportSize({ width: 320, height: 760 });
  await expectFullyInViewport(page, action);
  await taskEvidence(page, 'reconnect-empty');
  report('failed');
  await expect(row).toContainText('New report from Codex');
  await expect(status).toContainText('Codex reported a different Otto status');
  await action.click();
  await submit.click();
  try {
    // Here the live event wins the race. Counts still require the verified reply.
    await expect.poll(() => requests.length).toBe(3);
    report('connected');
    await expect(row).toContainText('Connected');
    await expect(busy).toBeDisabled();
    await expect(status).toHaveText('Checking Otto tools in Codex…');
  } finally {
    finish();
  }
  await expect(status).toHaveText('Otto reconnected. 3 tools are available.');
  await taskEvidence(page, 'reconnect-success');
  await action.click();
  await expect(confirm).toBeVisible();
  report('disabled');
  await expect(page.getByTestId('runtime-mcp-server')).toContainText('Disabled');
  await submit.click();
  await expect(confirm).toBeHidden();
  await expect(action).toHaveCount(0);
  report('connected');
  await expect(action).toBeEnabled();
  await expect(status).toHaveText('');
  expect(requests).toEqual(Array(3).fill({ id: 'garden', method: 'POST', body: null }));
  expect(unexpected).toEqual([]);
});

test.describe('MCP server disclosure', () => {
  test.use({ hasTouch: true });

  test('a narrow sheet shows the full workspace name and keeps keyboard focus through reconnect', async ({ page }) => {
    const { requests, unexpected, release, finish, report } = await fixture(page, 2);
    const name = 'CalendarForTheEntireWorkspaceIncludingAllRegionalOfficeLocations';
    let offline = true;
    await page.route('**/api/v1/workspaces/*/mcp/servers', route => offline
      ? route.fulfill({ status: 503, json: { message: 'Service unavailable.' } })
      : route.fulfill({ json: [{ name, managed: true, enabled: true, health_status: 'healthy' }] }));
    await page.route('**/api/v1/mcp/gateway/tools?*', route => route.fulfill({ json: { tools: [{ server_name: name }] } }));
    const sheet = await openSheet(page, 'garden');
    await page.setViewportSize({ width: 320, height: 760 });
    const retry = sheet.getByRole('button', { name: 'Retry', exact: true });
    await expectFullyInViewport(page, retry);
    await taskEvidence(page, 'mcp-retry-touch');
    offline = false;
    await retry.press('Enter');
    report('connected');
    const row = sheet.locator('[data-name="' + name + '"]');
    const label = row.locator('.ms-name');
    await expect(row.locator('.ms-status')).toHaveText('Connected');
    await expect(label).toHaveText(name);
    await expect(sheet.getByRole('list', { name: 'Thread MCP servers' })).toBeFocused();
    const action = sheet.getByRole('button', { name: 'Reconnect Otto…' });
    const confirm = page.getByRole('dialog', { name: 'Reconnect Otto to this thread?' });
    await action.press('Enter');
    await expect(confirm).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(action).toBeFocused();
    expect(requests).toHaveLength(0);
    await page.keyboard.press('Enter');
    await confirm.getByRole('button', { name: 'Reconnect', exact: true }).press('Enter');
    const busy = sheet.getByRole('button', { name: 'Reconnecting…' });
    try {
      await expect(busy).toBeDisabled();
      await expect.poll(() => requests.length).toBe(1);
      await expect(busy).toBeFocused();
      await page.keyboard.press('Enter');
      await page.keyboard.press('Space');
      await expect(confirm).toBeHidden();
    } finally {
      release();
    }
    await expect(row.locator('.ms-status')).toHaveText('Last reported connected');
    await expect(row).toContainText('Configured in this workspace. Tools loaded in this thread may differ.');
    await taskEvidence(page, 'mcp-long-name');
    expect(await label.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await expectFullyInViewport(page, row);
    await expect(action).toBeFocused();
    expect(requests).toHaveLength(1);
    await page.keyboard.press('Enter');
    await confirm.getByRole('button', { name: 'Reconnect', exact: true }).press('Enter');
    const states = sheet.locator('.ms-status');
    try {
      await expect.poll(() => requests.length).toBe(2);
      await expect(busy).toBeFocused();
      await expect(busy).toBeDisabled();
      await expect(sheet.getByRole('status')).toHaveText('Checking Otto tools in Codex…');
      await taskEvidence(page, 'mcp-pending-retry');
      await expect(states).toHaveText(['Last reported connected', 'Last reported connected']);
      await expect(busy).toHaveCSS('opacity', '1');
      await expect(busy).toHaveCSS('outline-width', '2px');
    } finally {
      finish();
    }
    await expect(sheet.getByRole('status')).toHaveText('Otto reconnected. No tools are available.');
    await expect(states).toHaveText(['Connected', 'Connected']);
    await expect(action).toBeFocused();
    await expect(row).toContainText('Through Otto · 1 tool');
    await expect(row).toContainText('Configured in this workspace. Tools loaded in this thread may differ.');
    await taskEvidence(page, 'mcp-configured-zero');
    await sheet.getByRole('button', { name: 'Done' }).press('Enter');
    await expect(sheet).toBeHidden();
    await page.getByTestId('details-mcp').first().press('Enter');
    await expect(states).toHaveText(['Connected', 'Connected']);
    await expect(sheet.getByRole('status')).toHaveText('');
    expect(requests).toEqual(Array(2).fill({ id: 'garden', method: 'POST', body: null }));
    expect(unexpected).toEqual([]);
  });
});

test('Reopening after a conflict keeps the prior Otto report qualified and focus in the sheet', async ({ page }) => {
  const { requests, unexpected, release, finish, report } = await fixture(page, 2);
  const sheet = await openSheet(page, 'garden');
  const action = sheet.getByRole('button', { name: 'Reconnect Otto…' });
  const busy = sheet.getByRole('button', { name: 'Reconnecting…' });
  const done = sheet.getByRole('button', { name: 'Done' });
  const status = sheet.getByRole('status');
  const submit = page.getByRole('button', { name: 'Reconnect', exact: true });
  const states = sheet.locator('.ms-status');
  report('connected', true);
  await expect(states).toHaveText(['Connected', 'Connected']);
  await action.press('Enter');
  await submit.press('Enter');
  release();
  await expect(status).toContainText('Wait for the active turn to finish.');
  await expect(states).toHaveText(['Last reported connected', 'Connected']);
  await done.press('Enter');
  await expect(sheet).toBeHidden();

  // A fresh workspace lookup is not a new connection report from Codex.
  await page.route('**/api/v1/workspaces/*/mcp/servers', route => route.fulfill({
    json: [{ name: 'Calendar', managed: true, enabled: true, health_status: 'healthy' }],
  }));
  await page.route('**/api/v1/mcp/gateway/tools?*', route => route.fulfill({
    json: { tools: [{ server_name: 'Calendar' }] },
  }));
  await page.getByTestId('details-mcp').first().press('Enter');
  await expect(status).toHaveText('');
  await expect(sheet.locator('[data-name="Calendar"]')).toBeVisible();
  const prior = ['Last reported connected', 'Last reported connected', 'Connected'];
  await expect.soft(states).toHaveText(prior);
  await action.press('Enter');
  await submit.press('Enter');
  const list = sheet.getByRole('list', { name: 'Thread MCP servers' });
  try {
    await expect.poll(() => requests.length).toBe(2);
    await expect(busy).toBeFocused();
    await taskEvidence(page, 'mcp-reopened-retry');
    await expect.soft(states).toHaveText(prior);
    report('disabled', true);
    await expect(busy).toHaveCount(0);
    await expect(sheet.locator('[data-name="Calendar"] .ms-status')).toHaveText('Not available');
    await expect(list).toBeFocused();
    await expect(list).toHaveCSS('outline-offset', '2px');
    await taskEvidence(page, 'mcp-reconnect-unavailable');
  } finally {
    const reply = page.waitForResponse(resp => resp.url().endsWith('/garden/mcp/reload'));
    finish();
    await reply;
  }
  await done.focus();
  report('connected', true);
  await expect(states).toHaveText(['Connected', 'Connected', 'Connected']);
  await expect(action).toBeEnabled();
  await expect(status).toHaveText('');
  report('disabled', true);
  await expect(action).toHaveCount(0);
  await expect(done).toBeFocused();
  expect(requests).toEqual(Array(2).fill({ id: 'garden', method: 'POST', body: null }));
  expect(unexpected).toEqual([]);
});

test('Closing a reload does not show its failure in a different thread or offer it to a non-owner', async ({ page }) => {
  const { requests, release, unexpected } = await fixture(page);
  const first = await openSheet(page, 'garden');
  await first.getByRole('button', { name: 'Reconnect Otto…' }).click();
  await page.getByRole('button', { name: 'Reconnect', exact: true }).click();
  const completed = page.waitForResponse(resp => resp.url().endsWith('/garden/mcp/reload'));
  try {
    await expect.poll(() => requests.length).toBe(1);
    await first.getByRole('button', { name: 'Done' }).click();
    const second = await openSheet(page, 'orchard');
    await expect(second.getByRole('button', { name: 'Reconnect Otto…' })).toBeEnabled();
  } finally {
    release();
  }
  expect((await completed).status()).toBe(409);
  await expect(first.getByRole('status')).toHaveText('');
  await expect(first.getByTestId('runtime-mcp-server')).toContainText('orchard');
  await first.getByRole('button', { name: 'Done' }).click();
  const other = await openSheet(page, 'other');
  await expect(other.getByRole('button', { name: /Reconnect/ })).toHaveCount(0);
  await expect(other.getByRole('button', { name: 'Done' })).toBeEnabled();
  expect(requests).toHaveLength(1);
  expect(unexpected).toEqual([]);
});

test('Manual refresh shows an unconfirmed Otto connection after simulated service return', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Codex reconnect return');
  const owner = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id as string;
  await ctx.dispose();
  await taskTheme(page);
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.removeItem('otto_threads_v1');
  }, workspace);
  const time = new Date().toISOString();
  const row = {
    id: 'garden', workspace_id: workspace, provider: 'codex', native_thread_id: 'native-garden',
    title: 'Notes for garden', cwd: '/sample', status: 'idle', access_mode: 'approval-required',
    created_by: owner, created_at: time, last_active_at: time,
    last_sequence: 3, meta: {}, capabilities: { efforts: [] },
  };
  let serviceAvailable = true;
  let eventsAvailable = true;
  let wsConnections = 0;
  let eventReplays = 0;
  const requests: { id: string; method: string; body: string | null }[] = [];
  const unexpected: string[] = [];
  const sockets: { close(): void; send(data: string): void }[] = [];

  await page.route('**/api/v1/mcp/http*', route => {
    unexpected.push('mcp/http');
    return route.abort();
  });
  await page.route(`**/api/v1/workspaces/${workspace}/runtime-sessions`, route => route.fulfill({ json: [row] }));
  await page.route('**/api/v1/runtime-sessions', route => route.fulfill({ json: [row] }));
  await page.route(`**/api/v1/workspaces/${workspace}/mcp/servers`, route => serviceAvailable
    ? route.fulfill({ json: [] })
    : route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Simulated service outage.' } }));
  await page.route('**/api/v1/mcp/gateway/tools?*', route => serviceAvailable
    ? route.fulfill({ json: { tools: [] } })
    : route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Simulated service outage.' } }));
  await page.routeWebSocket('**/ws/events*', socket => {
    if (!eventsAvailable) {
      socket.close();
      return;
    }
    const generation = ++wsConnections;
    sockets.push(socket);
    socket.onMessage(() => {
      socket.send(JSON.stringify({ type: 'hello_ack', boot_id: 'simulated-boot-' + generation }));
    });
  });

  let releaseTimeout!: () => void;
  const delayedTimeout = new Promise<void>(resolve => { releaseTimeout = resolve; });
  const path = `**/api/v1/runtime-sessions/${row.id}`;
  await page.route(path, route => route.fulfill({ json: row }));
  await page.route(path + '/**', async route => {
    const req = route.request();
    const url = new URL(req.url());
    const suffix = url.pathname.split('/' + row.id + '/')[1];
    if (suffix === 'draft') return route.fulfill({ json: { draft: null, revision: 0 } });
    if (suffix === 'events') {
      if (!serviceAvailable) {
        return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Simulated service outage.' } });
      }
      const after = Number(url.searchParams.get('after_sequence') ?? '0');
      if (after >= 3) {
        eventReplays++;
        return route.fulfill({ json: { kind: 'events', events: [], last_sequence: 3 } });
      }
      return route.fulfill({ json: {
        kind: 'snapshot', snapshot_sequence: 3, snapshot: {
          provider_session: { status: 'ready', provider: 'codex', cwd: row.cwd, updated_at: time, last_error: null },
          provider_thread: { native_thread_id: row.native_thread_id, updated_at: time },
          turns: [], turn_items: [], runtime_requests: [], plans: [],
          mcp_servers: [{ name: 'otto', source: 'otto', state: 'failed', reason: 'Helper unavailable for garden' }],
        },
      } });
    }
    if (suffix !== 'mcp/reload') {
      if (req.method() !== 'GET') unexpected.push(suffix);
      return route.fulfill({ json: [] });
    }
    requests.push({ id: row.id, method: req.method(), body: req.postData() });
    if (requests.length === 1) {
      await delayedTimeout;
      return route.fulfill({
        status: 502,
        json: { code: 'upstream', message: 'Codex did not confirm the connection in time.' },
      });
    }
    return route.fulfill({ json: {} });
  });

  const sheet = await openSheet(page, 'garden');
  await expect.poll(() => wsConnections).toBeGreaterThanOrEqual(1);
  const note = sheet.locator('.ms-note');
  const status = sheet.getByRole('status');
  const serverRow = sheet.getByTestId('runtime-mcp-server');
  const action = sheet.getByRole('button', { name: 'Reconnect Otto…' });
  const confirm = page.getByRole('dialog', { name: 'Reconnect Otto to this thread?' });
  const submit = confirm.getByRole('button', { name: 'Reconnect', exact: true });

  await expect(note).toHaveText('Servers last reported by Codex for this thread.');
  await expect(serverRow).toContainText('Failed');
  await expect(serverRow).toContainText('Helper unavailable for garden');
  await expect(action).toBeEnabled();
  await expect(status).toHaveText('');

  // Simulate a transient service outage while the thread remains open.
  await sheet.getByRole('button', { name: 'Done', exact: true }).click();
  await expect(sheet).toBeHidden();
  serviceAvailable = false;
  eventsAvailable = false;
  for (const socket of sockets.splice(0)) socket.close();
  await page.getByTestId('details-mcp').first().click();
  await expect(sheet).toBeVisible();
  const stale = sheet.getByTestId('load-stale');
  await expect(stale).toContainText('Couldn’t refresh workspace MCP servers — showing the last good load.');
  await expect(stale).toContainText('Simulated service outage.');
  expect(requests).toHaveLength(0);

  // Simulate service return: workspace reads, then the socket, recover without
  // automatically reconnecting or confirming Otto's MCP connection. The reads
  // come first: a returned socket refreshes this list by itself (resource
  // sync), which would take the Retry button away before it is pressed.
  serviceAvailable = true;
  await stale.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(stale).toHaveCount(0);
  eventsAvailable = true;
  await expect.poll(() => wsConnections).toBeGreaterThanOrEqual(2);
  await expect.poll(() => eventReplays).toBeGreaterThanOrEqual(1);
  await expect(stale).toHaveCount(0);
  expect(requests).toHaveLength(0);
  await expect(status).toHaveText('');
  await expect(note).toHaveText('Servers last reported by Codex for this thread.');
  await expect(serverRow).toContainText('Failed');
  await expect(serverRow).toContainText('Helper unavailable for garden');
  await expect(serverRow).not.toContainText('Connected');

  // Explicit manual refresh #1: upstream 502 leaves the connection unconfirmed.
  await action.click();
  await expect(confirm).toBeVisible();
  await submit.click();
  const busy = sheet.getByRole('button', { name: 'Reconnecting…' });
  try {
    await expect(busy).toBeDisabled();
    await expect(status).toHaveText('Checking Otto tools in Codex…');
    await expect.poll(() => requests.length).toBe(1);
  } finally {
    releaseTimeout();
  }
  await expect(status).toHaveText('Couldn’t confirm the Otto connection. Codex did not confirm the connection in time.');
  await expect(status).toHaveClass(/\bms-danger\b/);
  await expect(note).toHaveText('This list shows the last report from Codex before the reconnect attempt.');
  await expect(serverRow).toContainText('Failed');
  await expect(serverRow).toContainText('Helper unavailable for garden');
  await expect(serverRow).not.toContainText('Connected');
  await expect(action).toBeEnabled();
  await expectFullyInViewport(page, action);
  await taskEvidence(page, 'reconnect-unconfirmed');

  // Explicit manual refresh #2: a 200 reply missing tool_count is also unconfirmed.
  await action.click();
  await submit.click();
  await expect(status).toHaveText('Couldn’t confirm the Otto connection. Codex didn’t confirm the tool count.');
  await expect(status).toHaveClass(/\bms-danger\b/);
  await expect(note).toHaveText('This list shows the last report from Codex before the reconnect attempt.');
  await expect(serverRow).toContainText('Failed');
  await expect(serverRow).toContainText('Helper unavailable for garden');
  await expect(serverRow).not.toContainText('Connected');
  await expect(action).toBeEnabled();

  expect(requests).toEqual([
    { id: 'garden', method: 'POST', body: null },
    { id: 'garden', method: 'POST', body: null },
  ]);
  expect(unexpected).toEqual([]);
});
