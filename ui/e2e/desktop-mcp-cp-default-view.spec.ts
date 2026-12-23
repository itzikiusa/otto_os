import { test, expect, type APIRequestContext } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { openEveryTool } from './mcp-catalog-fixture';

// Desktop coverage for the MCP shell: Requests is the landing view, the other
// capabilities live on stable sub-routes, and the session switch updates one
// workspace without flattening the settings map.

let base = '';
let workspaceA = '';
let workspaceB = '';

test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
  const seeded = await apiCtx();
  base = seeded.base;
  workspaceA = await seedWorkspace(seeded.ctx, base);
  workspaceB = await seedWorkspace(seeded.ctx, base);
  await seeded.ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript((wsId) => {
    // addInitScript runs after every navigation; seed the selection once and
    // let subsequent sub-route navigations preserve the browser's own state.
    if (!sessionStorage.getItem('mcp-cp-workspace-seeded')) {
      localStorage.setItem('otto_workspace', wsId as string);
      localStorage.setItem('otto_rail_expanded', '0');
      sessionStorage.setItem('mcp-cp-workspace-seeded', '1');
    }
  }, workspaceA);
});

async function attached(ctx: APIRequestContext, workspaceId: string): Promise<boolean> {
  const response = await ctx.get(`${base}/api/v1/workspaces/${workspaceId}/mcp/session-attach`);
  expect(
    response.ok(),
    `session attach GET → ${response.status()} ${await response.text()}`,
  ).toBeTruthy();
  return ((await response.json()) as { attached: boolean }).attached;
}

test('landing says what waits on you; Access holds Otto’s server and catalog', async ({ page }) => {
  // Nothing pending here, whatever another spec left waiting on the shared daemon.
  await page.route(/\/api\/v1\/mcp\/approvals\?.*status=pending/, (route) => route.fulfill({ json: [] }));
  await page.route('**/api/v1/mcp/approvals/count?status=pending', route => route.fulfill({ json: { count: 0 } }));
  await page.goto('/#/mcp');
  await expect(page.locator('[data-testid="mcp-nav-requests"]')).toHaveAttribute('aria-selected', 'true');
  const summary = page.getByTestId('mcp-summary');
  await expect(summary).toContainText('Nothing waits on you.', { timeout: 30_000 });
  await expect(summary.getByTestId('mcp-sum-tools')).toContainText(/Agents may use \d+ of Otto’s \d+ tools; \d+ of them can change things\./);
  await expect(summary.getByTestId('mcp-sum-denials')).toContainText('denied in the last 7 days');
  await summary.getByTestId('mcp-sum-tools').getByRole('button', { name: 'Review tools' }).click();

  await expect(page.locator('.otto')).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('[data-testid="mcp-nav-access"]')).toHaveAttribute('aria-selected', 'true');
  await openEveryTool(page, 'sessions');
  await expect(page.locator('input[data-testid="mcp-session-attach"]')).toBeVisible();
  await expect(page.locator('[data-testid="mcp-sessions-panel"]')).toBeVisible();
  await expect(page.getByTestId('mcp-cat-Workflows')).toBeVisible();

  await expect(page.locator('[data-testid="mcp-expose-panel"]')).toHaveCount(0);
  await page.getByTestId('mcp-nav-connections').click();
  await expect(page.getByTestId('mcp-clients-row')).toContainText('Connect a client');
  await page.getByTestId('mcp-clients-row').locator('button').first().click();
  await expect(page.locator('[data-testid="mcp-expose-panel"]')).toBeVisible();
  await expect(page.locator('[data-testid="mcp-http-url"]')).toContainText('/api/v1/mcp/http');
});

test('sub-routes expose external servers and activity', async ({ page }) => {
  await page.goto('/#/mcp/servers');
  await expect(page.getByTestId('page-header').getByRole('button', { name: 'Add server', exact: true })).toBeVisible({ timeout: 30_000 });

  await page.goto('/#/mcp/activity');
  await expect(page.locator('[data-testid="mcp-approvals"]')).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('[data-testid="mcp-audit"]')).toBeVisible();
  await page.locator('[data-testid="mcp-audit-bytool"]').click();
  await expect(page.locator('[data-testid="mcp-stats"]')).toBeVisible();
});

test('session attach writes the per-workspace map', async ({ page }) => {
  const { ctx } = await apiCtx();
  try {
    const seed = await ctx.put(`${base}/api/v1/settings`, {
      data: { otto_mcp_enabled: { [workspaceB]: false } },
    });
    expect(seed.ok(), `seed settings → ${seed.status()} ${await seed.text()}`).toBeTruthy();

    await page.goto('/#/mcp/otto');
    await openEveryTool(page, 'sessions');
    const toggle = page.locator('input[data-testid="mcp-session-attach"]');
    await expect(toggle).toBeChecked({ timeout: 30_000 });
    await toggle.uncheck();

    await expect.poll(() => attached(ctx, workspaceA)).toBe(false);
    expect(await attached(ctx, workspaceB), 'workspace B remains detached').toBe(false);

    const settingsResponse = await ctx.get(`${base}/api/v1/settings`);
    expect(
      settingsResponse.ok(),
      `settings GET → ${settingsResponse.status()} ${await settingsResponse.text()}`,
    ).toBeTruthy();
    const settings = (await settingsResponse.json()) as { otto_mcp_enabled?: unknown };
    expect(settings.otto_mcp_enabled).not.toBeNull();
    expect(typeof settings.otto_mcp_enabled).toBe('object');
    expect(Array.isArray(settings.otto_mcp_enabled)).toBe(false);

    await toggle.check();
    await expect.poll(() => attached(ctx, workspaceA)).toBe(true);
    expect(await attached(ctx, workspaceB), 'workspace B stays detached').toBe(false);
  } finally {
    const restore = await ctx.put(`${base}/api/v1/settings`, {
      data: { otto_mcp_enabled: true },
    });
    expect(restore.ok(), `restore settings → ${restore.status()} ${await restore.text()}`).toBeTruthy();
    await ctx.dispose();
  }
});

// The pending badge reads the count, and the audit log pages with offset + "Load more".
test('pending badge reads the pending count and the audit log pages', async ({ page }) => {
  const row = (i: number) => ({
    id: `call-${i}`, workspace_id: workspaceA, server_id: null, server_name: 'otto', tool: `otto.tool_${i}`,
    direction: 'inbound', caller_user_id: null, caller_kind: 'agent', args_redacted_json: '{}',
    decision: 'allowed', decision_reason: null, risk_label: 'read', injection_risk: 'low', dry_run: false,
    ok: true, error: null, latency_ms: 3, bytes: 120, rows: null, approval_id: null, caller_session_id: null,
    created_at: new Date(Date.now() - i * 1000).toISOString(),
  });
  const offsets: number[] = [];
  await page.route('**/api/v1/mcp/approvals/count?status=pending', (route) => route.fulfill({ json: { count: 7 } }));
  const pending = (i: number) => ({ id: `appr-${i}`, workspace_id: workspaceA, server_id: null, server_name: null, kind: 'tool_call', tool: 'otto.git_push', title: `Push ${i}`, detail: null, args_redacted_json: '{}', risk_label: 'write', status: 'pending', requested_by: null, requested_by_kind: 'agent', decided_by: null, decision_note: null, created_at: new Date().toISOString(), decided_at: null, consumed_at: null, expires_at: null });
  await page.route('**/api/v1/mcp/approvals?*', (route) => {
    expect(new URL(route.request().url()).searchParams.get('status')).toBe('pending');
    return route.fulfill({ json: [0, 1, 2, 3].map(pending) });
  });
  await page.route('**/api/v1/mcp/audit?*', (route) => {
    const params = new URL(route.request().url()).searchParams;
    expect(params.get('paged')).toBe('true');
    expect(params.get('limit')).toBe('200');
    const offset = Number(params.get('offset') ?? '0');
    offsets.push(offset);
    const n = offset === 0 ? 200 : 3;
    return route.fulfill({ json: {
      rows: Array.from({ length: n }, (_, i) => row(offset + i)),
      next_offset: offset + 200, has_more: offset === 0,
    } });
  });
  // The server list answers last: it must not reload the rows already paged in.
  let answerServers!: () => void;
  const serversAsked = new Promise<void>((resolve) => { answerServers = resolve; });
  await page.route('**/api/v1/workspaces/*/mcp/servers', async (route) => { await serversAsked; await route.continue(); });
  await page.goto('/#/mcp/activity');
  await expect(page.getByTestId('mcp-nav-requests').locator('.otab-count')).toHaveText('7', { timeout: 30_000 });
  const audit = page.locator('[data-testid="mcp-audit"]');
  await expect(audit.locator('.count')).toHaveText('200+ rows');
  await expect(audit.locator('.arow')).toHaveCount(200);
  await audit.locator('[data-testid="mcp-audit-more"]').click();
  await expect(audit.locator('.count')).toHaveText('203 rows');
  const window = audit.getByRole('group', { name: 'Visible audit rows' });
  await expect(window).toContainText('Showing 4–203 of 203');
  const servers = page.waitForResponse('**/api/v1/workspaces/*/mcp/servers');
  answerServers();
  await (await servers).finished();
  // The answer has reached the page before the rows are read again.
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await expect(audit.locator('.arow')).toHaveCount(200);
  await expect(audit.locator('.arow').last()).toContainText('otto.tool_202');
  await window.getByRole('button', { name: 'Newer' }).click();
  await expect(window).toContainText('Showing 1–200 of 203');
  await expect(audit.locator('.arow').first()).toContainText('otto.tool_0');
  await expect(audit.locator('[data-testid="mcp-audit-more"]')).toHaveCount(0);
  expect(offsets).toContain(200);
});
