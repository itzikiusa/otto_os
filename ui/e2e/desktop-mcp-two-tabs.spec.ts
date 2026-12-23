import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { openEveryTool } from './mcp-catalog-fixture';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport, expectNoHorizontalOverflow, openThreadPanel } from './helpers';

test.use({ serviceWorkers: 'block' });

interface ReloadCall {
  tab: 'A' | 'B';
  id: string;
  method: string;
  body: string | null;
}

interface WorkspaceCall {
  tab: 'A' | 'B';
  workspaceId: string;
  endpoint: 'servers' | 'gateway-tools' | 'session-attach';
}

function makeThreadRow(id: string, workspaceId: string, cwd: string, owner: string, time: string) {
  return {
    id,
    workspace_id: workspaceId,
    provider: 'codex',
    native_thread_id: 'native-' + id,
    title: 'Notes for ' + id,
    cwd,
    status: 'idle',
    access_mode: 'approval-required',
    created_by: owner,
    created_at: time,
    last_active_at: time,
    last_sequence: 3,
    meta: {},
    capabilities: { efforts: [] },
  };
}

function makeGovernedServer(id: string, workspaceId: string, name: string) {
  return {
    id,
    workspace_id: workspaceId,
    name,
    transport: 'stdio',
    enabled: true,
    managed: true,
    health_status: 'healthy',
    health_error: null,
  };
}

async function openMcpSheet(page: Page, url: string, threadId: string) {
  await page.goto(url, { waitUntil: 'domcontentloaded' });
  await expect(page.getByTestId('runtime-thread-' + threadId)).toBeVisible({ timeout: 25_000 });
  await (await openThreadPanel(page, 'more')).getByTestId('details-mcp').click();
  const sheet = page.getByRole('dialog', { name: 'MCP servers', exact: true });
  await expect(sheet).toBeVisible();
  return sheet;
}

test('Two simultaneous thread tabs on unrelated projects isolate unavailable/disabled MCP tools and manual reloads', async ({ page, context }) => {
  test.setTimeout(90_000);
  const { ctx, base } = await apiCtx();
  const wsA = await seedWorkspace(ctx, base, 'Project Harbor');
  const wsB = await seedWorkspace(ctx, base, 'Project Summit');
  const owner = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id as string;
  await ctx.dispose();

  const tabA = page;
  const tabB = await context.newPage();
  const pageErrors: string[] = [];
  tabA.on('pageerror', err => pageErrors.push(`tabA: ${err.message}`));
  tabB.on('pageerror', err => pageErrors.push(`tabB: ${err.message}`));

  const mcpHttpCalls: string[] = [];
  await context.route('**/api/v1/mcp/http*', route => {
    mcpHttpCalls.push(`${route.request().method()} ${route.request().url()}`);
    return route.abort();
  });

  await taskTheme(tabA);
  await taskTheme(tabB);

  // Two regular browser tabs in the same BrowserContext sharing localStorage:
  // Tab A boots on Project Harbor; Tab B later boots on Project Summit and
  // overwrites localStorage['otto_workspace'] in the shared storage area.
  await tabA.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.removeItem('otto_threads_v1');
  }, wsA);
  await tabB.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.removeItem('otto_threads_v1');
  }, wsB);

  const time = new Date().toISOString();
  const rowA = makeThreadRow('harbor-codex', wsA, '/projects/harbor', owner, time);
  const rowB = makeThreadRow('summit-codex', wsB, '/projects/summit', owner, time);
  const allRows = [rowA, rowB];

  const harborServer = makeGovernedServer('srv-harbor-docs', wsA, 'harbor-docs');
  const summitServer = makeGovernedServer('srv-summit-metrics', wsB, 'summit-metrics');

  let harborToolsMode: 'unavailable' | 'empty' | 'ready' = 'unavailable';
  const summitTools = [
    { server_name: 'summit-metrics', name: 'summit.list_dashboards' },
    { server_name: 'summit-metrics', name: 'summit.query_slo' },
  ];
  const harborReadyTools = [
    { server_name: 'harbor-docs', name: 'harbor.read_manifest' },
    { server_name: 'harbor-docs', name: 'harbor.search_specs' },
    { server_name: 'harbor-docs', name: 'harbor.list_notes' },
  ];

  const wsCalls: WorkspaceCall[] = [];
  const reloadCalls: ReloadCall[] = [];
  const unexpectedWrites: string[] = [];

  const socketsA: { send(data: string): void }[] = [];
  const socketsB: { send(data: string): void }[] = [];
  let seqA = 3;
  let seqB = 3;

  const pushMcpEvent = (
    tab: 'A' | 'B',
    state: 'connected' | 'failed' | 'disabled',
    reason?: string,
  ) => {
    const sockets = tab === 'A' ? socketsA : socketsB;
    const sessionId = tab === 'A' ? rowA.id : rowB.id;
    const sequence = tab === 'A' ? ++seqA : ++seqB;
    const event = {
      type: 'mcp_servers.updated',
      session_id: sessionId,
      sequence,
      ts: new Date().toISOString(),
      mcp_servers: [{ name: 'otto', source: 'otto', state, ...(reason ? { reason } : {}) }],
    };
    for (const socket of sockets) {
      socket.send(JSON.stringify({ type: 'agent_runtime_event', event }));
    }
  };

  let releaseHarborTimeout!: () => void;
  const harborTimeoutGate = new Promise<void>(resolve => { releaseHarborTimeout = resolve; });
  let harborReloadCount = 0;

  async function installTabRoutes(targetPage: Page, tab: 'A' | 'B') {
    await targetPage.routeWebSocket('**/ws/events*', socket => {
      (tab === 'A' ? socketsA : socketsB).push(socket);
      socket.onMessage(() => {
        socket.send(JSON.stringify({ type: 'hello_ack', boot_id: `sim-boot-${tab}` }));
      });
    });

    await targetPage.route(`**/api/v1/workspaces/${wsA}/runtime-sessions`, route => route.fulfill({ json: [rowA] }));
    await targetPage.route(`**/api/v1/workspaces/${wsB}/runtime-sessions`, route => route.fulfill({ json: [rowB] }));
    await targetPage.route('**/api/v1/runtime-sessions', route => route.fulfill({ json: allRows }));

    await targetPage.route('**/api/v1/workspaces/*/mcp/servers', route => {
      const pathname = new URL(route.request().url()).pathname;
      const match = /\/workspaces\/([^/]+)\/mcp\/servers$/.exec(pathname);
      const workspaceId = match ? decodeURIComponent(match[1]) : 'unknown';
      wsCalls.push({ tab, workspaceId, endpoint: 'servers' });
      if (workspaceId === wsA) return route.fulfill({ json: [harborServer] });
      if (workspaceId === wsB) return route.fulfill({ json: [summitServer] });
      return route.fulfill({ json: [] });
    });

    await targetPage.route('**/api/v1/mcp/gateway/tools?*', route => {
      const workspaceId = new URL(route.request().url()).searchParams.get('workspace_id') ?? 'unknown';
      wsCalls.push({ tab, workspaceId, endpoint: 'gateway-tools' });
      if (workspaceId === wsA) {
        if (harborToolsMode === 'unavailable') {
          return route.fulfill({
            status: 503,
            json: { code: 'unavailable', message: 'Harbor tool list unavailable.' },
          });
        }
        return route.fulfill({ json: { tools: harborToolsMode === 'empty' ? [] : harborReadyTools } });
      }
      if (workspaceId === wsB) {
        return route.fulfill({ json: { tools: summitTools } });
      }
      return route.fulfill({ json: { tools: [] } });
    });

    for (const row of allRows) {
      const initialOtto = row.id === rowA.id
        ? { name: 'otto', source: 'otto', state: 'failed', reason: 'Harbor MCP helper unavailable' }
        : { name: 'otto', source: 'otto', state: 'connected' };

      const basePath = `**/api/v1/runtime-sessions/${row.id}`;
      await targetPage.route(basePath, route => route.fulfill({ json: row }));
      await targetPage.route(basePath + '/**', async route => {
        const req = route.request();
        const url = new URL(req.url());
        const suffix = url.pathname.split('/' + row.id + '/')[1];
        if (suffix === 'draft') return route.fulfill({ json: { draft: null, revision: 0 } });
        if (suffix === 'events') {
          const after = Number(url.searchParams.get('after_sequence') ?? '0');
          if (after >= 3) {
            return route.fulfill({ json: { kind: 'events', events: [], last_sequence: row.id === rowA.id ? seqA : seqB } });
          }
          return route.fulfill({
            json: {
              kind: 'snapshot',
              snapshot_sequence: 3,
              snapshot: {
                provider_session: { status: 'ready', provider: 'codex', cwd: row.cwd, updated_at: time, last_error: null },
                provider_thread: { native_thread_id: row.native_thread_id, updated_at: time },
                turns: [],
                turn_items: [],
                runtime_requests: [],
                plans: [],
                mcp_servers: [initialOtto],
              },
            },
          });
        }
        if (suffix !== 'mcp/reload') {
          if (req.method() !== 'GET') unexpectedWrites.push(`${tab}:${row.id}:${req.method()}:${suffix}`);
          return route.fulfill({ json: [] });
        }

        reloadCalls.push({ tab, id: row.id, method: req.method(), body: req.postData() });
        if (row.id === rowA.id) {
          harborReloadCount++;
          if (harborReloadCount === 1) {
            await harborTimeoutGate;
            return route.fulfill({
              status: 502,
              json: { code: 'upstream', message: 'Harbor helper did not confirm in time.' },
            });
          }
          if (harborReloadCount === 2) {
            return route.fulfill({ json: { tool_count: 0 } });
          }
          return route.fulfill({ json: { tool_count: 3 } });
        }
        return route.fulfill({ json: { tool_count: 2 } });
      });
    }
  }

  try {
    await installTabRoutes(tabA, 'A');
    await installTabRoutes(tabB, 'B');

    // 1. Open Tab A on Project Harbor (failed Otto + 503 unavailable tool list).
    const sheetA = await openMcpSheet(tabA, '/#/threads/' + rowA.id, rowA.id);
    const ottoA = sheetA.locator('[data-testid="runtime-mcp-server"][data-name="otto"]');
    const governedA = sheetA.locator('[data-testid="runtime-mcp-server"][data-name="harbor-docs"]');
    const staleA = sheetA.getByTestId('load-stale');
    const statusA = sheetA.getByRole('status');
    const noteA = sheetA.locator('.ms-note');
    const reconnectA = sheetA.getByRole('button', { name: 'Reconnect Otto…' });

    await expect(staleA).toBeVisible();
    await expect(staleA).toContainText('Couldn’t refresh MCP tool counts — showing the last good load.');
    await expect(staleA).toContainText('Harbor tool list unavailable.');
    // During the six-second startup window daemonReads can retry a 503 up
    // to four times. Count those attempts before opening the other tab so
    // every subsequent request still has to match a specific user action.
    const initialHarborReads = wsCalls.filter(c => c.tab === 'A' && c.workspaceId === wsA && c.endpoint === 'gateway-tools').length;
    expect(initialHarborReads).toBeGreaterThanOrEqual(1);
    expect(initialHarborReads).toBeLessThanOrEqual(5);
    await expect(ottoA).toContainText('Failed');
    await expect(ottoA).toContainText('Harbor MCP helper unavailable');
    await expect(governedA).toContainText('Not available');
    await expect(governedA).toContainText('Through Otto · 0 tools');
    await expect(reconnectA).toBeEnabled();
    await expect.poll(() => socketsA.length).toBeGreaterThanOrEqual(1);
    await taskEvidence(tabA, 'two-tabs-harbor-unavailable');

    // 2. Simultaneously open Tab B on unrelated Project Summit (healthy Otto + 2 tools).
    const sheetB = await openMcpSheet(tabB, '/#/threads/' + rowB.id, rowB.id);
    const ottoB = sheetB.locator('[data-testid="runtime-mcp-server"][data-name="otto"]');
    const governedB = sheetB.locator('[data-testid="runtime-mcp-server"][data-name="summit-metrics"]');
    const statusB = sheetB.getByRole('status');
    const reconnectB = sheetB.getByRole('button', { name: 'Reconnect Otto…' });

    await expect(sheetB.getByTestId('load-stale')).toHaveCount(0);
    await expect(ottoB).toContainText('Connected');
    await expect(governedB).toContainText('Connected');
    await expect(governedB).toContainText('Through Otto · 2 tools');
    await expect(sheetB).not.toContainText('harbor-docs');
    await expect(sheetB).not.toContainText('Harbor MCP helper unavailable');
    await expect(reconnectB).toBeEnabled();
    await expect(statusB).toHaveText('');
    await expect.poll(() => socketsB.length).toBeGreaterThanOrEqual(1);
    await taskEvidence(tabB, 'two-tabs-summit-healthy');

    // Confirm opening Tab B (which writes wsB to shared localStorage['otto_workspace'])
    // did not disturb Tab A's Harbor view or leak Summit data into Tab A.
    await expect(staleA).toBeVisible();
    await expect(ottoA).toContainText('Harbor MCP helper unavailable');
    await expect(governedA).toContainText('harbor-docs');
    await expect(sheetA).not.toContainText('summit-metrics');

    // 3. Disabled Otto state on Tab A hides reconnect on Tab A only; Tab B stays healthy.
    pushMcpEvent('A', 'disabled', 'Disabled in Harbor workspace settings');
    await expect(ottoA).toContainText('Disabled');
    await expect(ottoA).toContainText('Disabled in Harbor workspace settings');
    await expect(governedA).toContainText('Not available');
    await expect(reconnectA).toHaveCount(0);

    await expect(ottoB).toContainText('Connected');
    await expect(governedB).toContainText('Connected');
    await expect(governedB).toContainText('Through Otto · 2 tools');
    await expect(reconnectB).toBeEnabled();
    await expect(statusB).toHaveText('');

    // 4. Restore Tab A to failed Otto + empty (0 enabled) gateway tool list and click Retry.
    pushMcpEvent('A', 'failed', 'Harbor helper restarting');
    await expect(ottoA).toContainText('Failed');
    await expect(ottoA).toContainText('Harbor helper restarting');
    await expect(reconnectA).toBeEnabled();

    const wsBServerCallsBeforeRetry = wsCalls.filter(c => c.workspaceId === wsB && c.endpoint === 'servers').length;
    const wsBToolCallsBeforeRetry = wsCalls.filter(c => c.workspaceId === wsB && c.endpoint === 'gateway-tools').length;
    const wsAServerCallsBeforeRetry = wsCalls.filter(c => c.workspaceId === wsA && c.endpoint === 'servers').length;
    const wsAToolCallsBeforeRetry = wsCalls.filter(c => c.workspaceId === wsA && c.endpoint === 'gateway-tools').length;
    expect(wsAToolCallsBeforeRetry).toBe(initialHarborReads);

    harborToolsMode = 'empty';
    await staleA.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(staleA).toHaveCount(0);
    expect(wsCalls.filter(c => c.workspaceId === wsA && c.endpoint === 'servers').length).toBe(wsAServerCallsBeforeRetry + 1);
    expect(wsCalls.filter(c => c.workspaceId === wsA && c.endpoint === 'gateway-tools').length).toBe(wsAToolCallsBeforeRetry + 1);
    expect(wsCalls.filter(c => c.workspaceId === wsB && c.endpoint === 'servers').length).toBe(wsBServerCallsBeforeRetry);
    expect(wsCalls.filter(c => c.workspaceId === wsB && c.endpoint === 'gateway-tools').length).toBe(wsBToolCallsBeforeRetry);
    expect(reloadCalls).toHaveLength(0);

    // 5. Manual reload #1 on Tab A: delayed 502 unconfirmed failure leaves Tab B untouched.
    const confirmA = tabA.getByRole('dialog', { name: 'Reconnect Otto to this thread?' });
    const submitA = confirmA.getByRole('button', { name: 'Reconnect', exact: true });
    await reconnectA.click();
    await expect(confirmA).toBeVisible();
    await submitA.click();
    const busyA = sheetA.getByRole('button', { name: 'Reconnecting…' });
    try {
      await expect(busyA).toBeDisabled();
      await expect(statusA).toHaveText('Checking Otto tools in Codex…');
      await expect.poll(() => reloadCalls.length).toBe(1);
      // While Tab A is mid-reconnect, Tab B remains idle and ready.
      await expect(reconnectB).toBeEnabled();
      await expect(statusB).toHaveText('');
    } finally {
      releaseHarborTimeout();
    }
    await expect(statusA).toHaveText('Couldn’t confirm the Otto connection. Harbor helper did not confirm in time.');
    await expect(statusA).toHaveClass(/\bms-danger\b/);
    await expect(noteA).toHaveText('This list shows the last report from Codex before the reconnect attempt.');
    await expect(ottoA).toContainText('Failed');
    await expect(reconnectA).toBeEnabled();
    await expectFullyInViewport(tabA, reconnectA);
    await taskEvidence(tabA, 'two-tabs-harbor-unconfirmed');

    // Tab B still completely unaffected.
    await expect(ottoB).toContainText('Connected');
    await expect(governedB).toContainText('Through Otto · 2 tools');
    await expect(statusB).toHaveText('');

    // 6. Manual reload #2 on Tab A: verified 0 tools shows empty/disabled governed tools state.
    await reconnectA.click();
    await submitA.click();
    await expect(statusA).toHaveText('Otto reconnected. No tools are available.');
    await expect(ottoA).toContainText('Connected');
    await expect(ottoA).not.toContainText('Harbor helper restarting');
    await expect(governedA).toContainText('No tools');
    await expect(governedA).toContainText('None of its tools is turned on');

    // 7. Enable Harbor tools, re-fail Otto on Tab A, and manually recover to verified 3 tools.
    harborToolsMode = 'ready';
    pushMcpEvent('A', 'failed', 'Harbor helper restarted for tool sync');
    await expect(ottoA).toContainText('Failed');
    await sheetA.getByRole('button', { name: 'Done', exact: true }).click();
    await expect(sheetA).toBeHidden();
    await tabA.getByTestId('details-mcp').first().click();
    await expect(sheetA).toBeVisible();
    await expect(governedA).toContainText('Through Otto · 3 tools');

    await reconnectA.click();
    await submitA.click();
    await expect(statusA).toHaveText('Otto reconnected. 3 tools are available.');
    await expect(ottoA).toContainText('Connected');
    await expect(governedA).toContainText('Connected');
    await expect(governedA).toContainText('Through Otto · 3 tools');
    await taskEvidence(tabA, 'two-tabs-harbor-recovered');

    // Tab B still has 0 reload calls and untouched state.
    expect(reloadCalls.filter(c => c.id === rowB.id)).toHaveLength(0);
    await expect(ottoB).toContainText('Connected');
    await expect(governedB).toContainText('Through Otto · 2 tools');
    await expect(statusB).toHaveText('');

    // 8. Independently fail and manually recover Tab B while Tab A stays recovered & intact.
    pushMcpEvent('B', 'failed', 'Summit bridge dropped');
    await expect(ottoB).toContainText('Failed');
    await expect(ottoB).toContainText('Summit bridge dropped');
    await expect(governedB).toContainText('Not available');

    // Tab A must remain completely undisturbed by Tab B's outage.
    await expect(ottoA).toContainText('Connected');
    await expect(governedA).toContainText('Connected');
    await expect(governedA).toContainText('Through Otto · 3 tools');
    await expect(statusA).toHaveText('Otto reconnected. 3 tools are available.');

    const confirmB = tabB.getByRole('dialog', { name: 'Reconnect Otto to this thread?' });
    const submitB = confirmB.getByRole('button', { name: 'Reconnect', exact: true });
    await reconnectB.click();
    await expect(confirmB).toBeVisible();
    await submitB.click();
    await expect(statusB).toHaveText('Otto reconnected. 2 tools are available.');
    await expect(ottoB).toContainText('Connected');
    await expect(ottoB).not.toContainText('Summit bridge dropped');
    await expect(governedB).toContainText('Connected');
    await expect(governedB).toContainText('Through Otto · 2 tools');
    await expectFullyInViewport(tabB, reconnectB);
    await taskEvidence(tabB, 'two-tabs-summit-recovered');

    // Final cross-tab isolation & exact route-count assertions.
    await expect(ottoA).toContainText('Connected');
    await expect(statusA).toHaveText('Otto reconnected. 3 tools are available.');
    await expectNoHorizontalOverflow(tabA);
    await expectNoHorizontalOverflow(tabB);

    expect(reloadCalls).toEqual([
      { tab: 'A', id: rowA.id, method: 'POST', body: null },
      { tab: 'A', id: rowA.id, method: 'POST', body: null },
      { tab: 'A', id: rowA.id, method: 'POST', body: null },
      { tab: 'B', id: rowB.id, method: 'POST', body: null },
    ]);
    // Zero cross-workspace leakage in workspace MCP fetches:
    expect(wsCalls.filter(c => c.tab === 'A' && c.workspaceId !== wsA)).toEqual([]);
    expect(wsCalls.filter(c => c.tab === 'B' && c.workspaceId !== wsB)).toEqual([]);
    expect(wsCalls.filter(c => c.tab === 'A' && c.workspaceId === wsA && c.endpoint === 'servers').length).toBe(3);
    // One successful Retry and one read when the sheet reopens.
    expect(wsCalls.filter(c => c.tab === 'A' && c.workspaceId === wsA && c.endpoint === 'gateway-tools').length).toBe(initialHarborReads + 2);
    expect(wsCalls.filter(c => c.tab === 'B' && c.workspaceId === wsB && c.endpoint === 'servers').length).toBe(1);
    expect(wsCalls.filter(c => c.tab === 'B' && c.workspaceId === wsB && c.endpoint === 'gateway-tools').length).toBe(1);

    expect(mcpHttpCalls).toEqual([]);
    expect(unexpectedWrites).toEqual([]);
    expect(pageErrors).toEqual([]);
  } finally {
    await tabB.close();
  }
});

test('Two simultaneous MCP Control Plane tabs (?win=) keep workspace tool lists and manual retries isolated across reload', async ({ page, context }) => {
  test.setTimeout(90_000);
  const { ctx, base } = await apiCtx();
  const wsA = await seedWorkspace(ctx, base, 'Project Harbor');
  const wsB = await seedWorkspace(ctx, base, 'Project Summit');
  await ctx.dispose();

  const tabA = page;
  const tabB = await context.newPage();
  const pageErrors: string[] = [];
  tabA.on('pageerror', err => pageErrors.push(`tabA: ${err.message}`));
  tabB.on('pageerror', err => pageErrors.push(`tabB: ${err.message}`));

  const mcpHttpCalls: string[] = [];
  const unexpectedWrites: string[] = [];
  await context.route('**/api/v1/mcp/http*', route => {
    mcpHttpCalls.push(`${route.request().method()} ${route.request().url()}`);
    return route.abort();
  });

  await taskTheme(tabA);
  await taskTheme(tabB);

  // Use Otto's per-window storage namespace (`?win=`) so each browser tab owns
  // its own `otto_workspace` key in shared localStorage even across reload.
  await tabA.addInitScript(ws => {
    localStorage.setItem('otto_win_harbor::otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, wsA);
  await tabB.addInitScript(ws => {
    localStorage.setItem('otto_win_summit::otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, wsB);

  let harborGatewayAvailable = false;
  const wsCalls: WorkspaceCall[] = [];

  const catalogStub = {
    enabled: true,
    has_token: false,
    require_approval_dangerous: true,
    tools: [
      {
        name: 'otto_list_workspaces',
        description: 'List workspaces',
        mutating: false,
        enabled: true,
        category: 'Workspaces',
      },
      {
        name: 'otto_search_memory',
        description: 'Search workspace memory',
        mutating: false,
        enabled: true,
        category: 'Memory',
      },
    ],
  };

  async function installControlPlaneRoutes(targetPage: Page, tab: 'A' | 'B') {
    await targetPage.route('**/api/v1/mcp/otto-server', route => {
      if (route.request().method() !== 'GET') {
        unexpectedWrites.push(`${tab}:otto-server:${route.request().method()}`);
        return route.abort();
      }
      return route.fulfill({ json: catalogStub });
    });
    await targetPage.route('**/api/v1/mcp/auto-approve*', route => {
      if (route.request().method() !== 'GET') {
        unexpectedWrites.push(`${tab}:auto-approve:${route.request().method()}`);
        return route.abort();
      }
      return route.fulfill({ json: { rules: [] } });
    });
    await targetPage.route('**/api/v1/mcp/approvals/count*', route => route.fulfill({ json: { count: 0 } }));
    await targetPage.route('**/api/v1/mcp/approvals?*', route =>
      route.fulfill({ json: { rows: [], has_more: false, next_offset: 0, next_cursor: null } }),
    );
    await targetPage.route('**/api/v1/workspaces/*/mcp/servers', route => {
      const match = /\/workspaces\/([^/]+)\/mcp\/servers$/.exec(new URL(route.request().url()).pathname);
      const workspaceId = match ? decodeURIComponent(match[1]) : 'unknown';
      wsCalls.push({ tab, workspaceId, endpoint: 'servers' });
      return route.fulfill({ json: [] });
    });
    await targetPage.route('**/api/v1/workspaces/*/mcp/session-attach', route => {
      const req = route.request();
      if (req.method() !== 'GET') {
        unexpectedWrites.push(`${tab}:session-attach:${req.method()}`);
        return route.abort();
      }
      const match = /\/workspaces\/([^/]+)\/mcp\/session-attach$/.exec(new URL(req.url()).pathname);
      const workspaceId = match ? decodeURIComponent(match[1]) : 'unknown';
      wsCalls.push({ tab, workspaceId, endpoint: 'session-attach' });
      return route.fulfill({ json: { attached: workspaceId === wsB } });
    });
    await targetPage.route('**/api/v1/mcp/gateway/tools?*', route => {
      const workspaceId = new URL(route.request().url()).searchParams.get('workspace_id') ?? 'unknown';
      wsCalls.push({ tab, workspaceId, endpoint: 'gateway-tools' });
      if (workspaceId === wsA) {
        if (!harborGatewayAvailable) {
          return route.fulfill({
            status: 503,
            json: { code: 'unavailable', message: 'Harbor gateway unavailable.' },
          });
        }
        return route.fulfill({
          json: { tools: [{ server_name: 'harbor-docs', name: 'harbor.read_manifest' }] },
        });
      }
      if (workspaceId === wsB) {
        return route.fulfill({
          json: {
            tools: [
              { server_name: 'summit-metrics', name: 'summit.list_dashboards' },
              { server_name: 'summit-metrics', name: 'summit.query_slo' },
            ],
          },
        });
      }
      return route.fulfill({ json: { tools: [] } });
    });
  }

  try {
    await installControlPlaneRoutes(tabA, 'A');
    await installControlPlaneRoutes(tabB, 'B');

    await tabA.goto('/?win=harbor#/mcp/otto', { waitUntil: 'domcontentloaded' });
    await tabB.goto('/?win=summit#/mcp/otto', { waitUntil: 'domcontentloaded' });

    const panelA = tabA.getByTestId('mcp-sessions-panel');
    const panelB = tabB.getByTestId('mcp-sessions-panel');

    await expect(tabA.getByTestId('mcp-every-tool')).toContainText('Give sessions in Project Harbor', { timeout: 20_000 });
    await expect(tabB.getByTestId('mcp-every-tool')).toContainText('Give sessions in Project Summit', { timeout: 20_000 });
    await openEveryTool(tabA, 'seen');
    await openEveryTool(tabB, 'seen');

    // Tab A: built-in tools not attached + gateway tool list unavailable (503).
    await expect(tabA.getByTestId('mcp-builtin-tools')).toContainText('Built-in tools: not attached');
    await expect(panelA.getByTestId('load-error')).toContainText('Couldn’t load the gateway tools.');
    await expect(panelA.getByTestId('load-error')).toContainText('Harbor gateway unavailable.');
    await expect(panelA).not.toContainText('summit.list_dashboards');

    // Tab B: built-in tools attached + healthy Summit tool list.
    await expect(tabB.getByTestId('mcp-builtin-tools')).toContainText('Built-in tools: attached');
    await expect(panelB.getByTestId('load-error')).toHaveCount(0);
    await expect(panelB).toContainText('Gateway tools from governed external servers: 2');
    await expect(panelB).toContainText('summit.list_dashboards');
    await expect(panelB).toContainText('summit.query_slo');
    await expect(panelB).not.toContainText('Harbor gateway unavailable.');
    await taskEvidence(tabA, 'two-tabs-control-plane-harbor-unavailable');

    const wsBGatewayBeforeRetry = wsCalls.filter(c => c.workspaceId === wsB && c.endpoint === 'gateway-tools').length;
    const wsAGatewayBeforeRetry = wsCalls.filter(c => c.workspaceId === wsA && c.endpoint === 'gateway-tools').length;

    // Manual Retry on Tab A recovers Project Harbor's tool list without touching Tab B.
    harborGatewayAvailable = true;
    await panelA.getByTestId('load-error').getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(panelA.getByTestId('load-error')).toHaveCount(0);
    await expect(panelA).toContainText('Gateway tools from governed external servers: 1');
    await expect(panelA).toContainText('harbor.read_manifest');
    await expect(tabA.getByTestId('mcp-builtin-tools')).toContainText('Built-in tools: not attached');
    expect(wsCalls.filter(c => c.workspaceId === wsA && c.endpoint === 'gateway-tools').length).toBe(wsAGatewayBeforeRetry + 1);
    expect(wsCalls.filter(c => c.workspaceId === wsB && c.endpoint === 'gateway-tools').length).toBe(wsBGatewayBeforeRetry);

    // Reload Tab A and confirm it stays pinned to Project Harbor (no workspace bleed from Tab B).
    await tabA.reload();
    await expect(tabA.getByTestId('mcp-every-tool')).toContainText('Give sessions in Project Harbor', { timeout: 20_000 });
    await expect(tabA.getByTestId('mcp-builtin-tools')).toContainText('Built-in tools: not attached');
    await expect(panelA).toContainText('Gateway tools from governed external servers: 1');
    await expect(panelA).toContainText('harbor.read_manifest');

    // Tab B remains completely independent on Project Summit.
    await expect(tabB.getByTestId('mcp-every-tool')).toContainText('Give sessions in Project Summit');
    await expect(tabB.getByTestId('mcp-builtin-tools')).toContainText('Built-in tools: attached');
    await expect(panelB).toContainText('Gateway tools from governed external servers: 2');
    await expect(panelB).toContainText('summit.list_dashboards');
    await expect(panelB).toContainText('summit.query_slo');
    await taskEvidence(tabB, 'two-tabs-control-plane-summit-isolated');

    await expectNoHorizontalOverflow(tabA);
    await expectNoHorizontalOverflow(tabB);

    // Zero cross-workspace requests from either tab:
    expect(wsCalls.filter(c => c.tab === 'A' && c.workspaceId !== wsA)).toEqual([]);
    expect(wsCalls.filter(c => c.tab === 'B' && c.workspaceId !== wsB)).toEqual([]);
    expect(wsCalls.filter(c => c.tab === 'A' && c.workspaceId === wsA && c.endpoint === 'gateway-tools').length).toBe(wsAGatewayBeforeRetry + 2);
    expect(wsCalls.filter(c => c.tab === 'B' && c.workspaceId === wsB && c.endpoint === 'gateway-tools').length).toBe(wsBGatewayBeforeRetry);

    expect(mcpHttpCalls).toEqual([]);
    expect(unexpectedWrites).toEqual([]);
    expect(pageErrors).toEqual([]);
  } finally {
    await tabB.close();
  }
});
