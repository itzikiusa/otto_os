// End-to-end for "expose all Otto features over the otto MCP server". Three real
// flows against the isolated test daemon (which MUST be the freshly-built ottod
// from THIS worktree so the expanded otto.* / otto_* tools exist):
//
//   1. Governed OUTWARD path: enable the Otto MCP server + two feature tools, then
//      drive the governed choke point POST /mcp/otto-tools/invoke — a read tool
//      (otto.list_workflows) executes and returns a seeded workflow; a dangerous
//      write tool (otto.run_workflow) is blocked on a pending approval.
//   2. Per-session INWARD path: Muse writes .mcp.json; the REAL
//      `ottod mcp-tools` subprocess advertises the new read tools over stdio and
//      otto_list_workflows returns the seeded workflow.
//   3. UI: the Otto Server control-plane tab lists the new tools, grouped by
//      category, with a working filter.
//
// Runs once (gated to a single Playwright project) so we don't 5× the work.

import { test, expect } from '@playwright/test';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { enableMcpFixtureCatalog } from './mcp-catalog-fixture';
import { McpStdio, withMcpSession } from './mcp-session-fixture';

test.beforeEach(({}, testInfo) => {
  test.skip(testInfo.project.name !== 'iphone-portrait', 'otto-features MCP runs once');
});

test('governed outward: a feature read executes, a feature write needs approval', async () => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();

  // A workspace + a workflow to read back through the tool.
  const root = mkdtempSync(join(tmpdir(), 'otto-feat-'));
  const ws = (await (await ctx.post(`${base}/api/v1/workspaces`, {
    data: { name: 'OttoMCP Features', root_path: root },
  })).json()).id as string;
  const wf = (await (await ctx.post(`${base}/api/v1/workspaces/${ws}/workflows`, {
    data: { name: 'E2E Feature Flow' },
  })).json()) as { id: string };
  expect(wf.id, 'workflow created').toBeTruthy();

  await enableMcpFixtureCatalog(ctx, base);

  // Status reflects the new tools + their feature category.
  const status = (await (await ctx.get(`${base}/api/v1/mcp/otto-server`)).json()) as {
    enabled: boolean;
    tools: { name: string; enabled: boolean; category?: string; mutating: boolean }[];
  };
  expect(status.enabled).toBe(true);
  const lw = status.tools.find((t) => t.name === 'otto.list_workflows')!;
  expect(lw.enabled, 'list_workflows enabled').toBe(true);
  expect(lw.category, 'list_workflows is categorised').toBe('Workflows');
  const rw = status.tools.find((t) => t.name === 'otto.run_workflow')!;
  expect(rw.mutating, 'run_workflow is mutating').toBe(true);

  // Read tool: allowed + executed; returns the seeded workflow.
  const inv1 = await ctx.post(`${base}/api/v1/mcp/otto-tools/invoke`, {
    data: { tool: 'otto.list_workflows', arguments: { workspace_id: ws } },
  });
  expect(inv1.ok(), `invoke list_workflows → ${inv1.status()} ${await inv1.text()}`).toBeTruthy();
  const r1 = (await inv1.json()) as { decision: string; executed: boolean; content: unknown };
  expect(r1.decision).toBe('allowed');
  expect(r1.executed).toBe(true);
  expect(JSON.stringify(r1.content), 'workflow list contains the seeded workflow').toContain(wf.id);

  // Dangerous write tool: blocked on a pending approval (default approval-on).
  const inv2 = await ctx.post(`${base}/api/v1/mcp/otto-tools/invoke`, {
    data: { tool: 'otto.run_workflow', arguments: { workflow_id: wf.id } },
  });
  expect(inv2.ok()).toBeTruthy();
  const r2 = (await inv2.json()) as { decision: string; executed: boolean; approval_id?: string };
  expect(r2.decision).toBe('pending_approval');
  expect(r2.executed).toBe(false);
  expect(r2.approval_id, 'pending invoke returns an approval id').toBeTruthy();

  await ctx.dispose();
});

test('per-session mcp-tools advertises + returns the new feature reads', async () => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();

  const root = mkdtempSync(join(tmpdir(), 'otto-feat-ps-'));
  const ws = (await (await ctx.post(`${base}/api/v1/workspaces`, {
    data: { name: 'OttoMCP PerSession', root_path: root },
  })).json()).id as string;
  const wf = (await (await ctx.post(`${base}/api/v1/workspaces/${ws}/workflows`, {
    data: { name: 'PS Feature Flow' },
  })).json()) as { id: string };

  await enableMcpFixtureCatalog(ctx, base);
  await withMcpSession(ctx, base, ws, root, async (mcp) => {
    const listed = await mcp.request('tools/list');
    const names = ((listed.result as { tools: { name: string }[] }).tools ?? []).map((t) => t.name);
    for (const t of [
      'otto_list_workflows',
      'otto_list_broker_clusters',
      'otto_search_memory',
      'otto_list_findings',
      'otto_list_improvement_edits',
    ]) {
      expect(names, `tools/list must advertise ${t}`).toContain(t);
    }

    const call = await mcp.request('tools/call', { name: 'otto_list_workflows', arguments: {} });
    expect(McpStdio.isError(call), `otto_list_workflows errored: ${McpStdio.rawText(call)}`).toBeFalsy();
    expect(McpStdio.rawText(call), 'returns the seeded workflow').toContain(wf.id);
  });

  await ctx.dispose();
});

test('Otto Server tab lists the new tools, grouped + filterable', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  // Ensure the catalog is populated + a workspace is selected (the page gates on one).
  const ws = (await (await ctx.post(`${base}/api/v1/workspaces`, {
    data: { name: 'OttoMCP UI', root_path: mkdtempSync(join(tmpdir(), 'otto-feat-ui-')) },
  })).json()).id as string;
  await ctx.dispose();

  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);

  await page.goto('/#/mcp/otto');
  await expect(page.locator('.mcp-page')).toBeVisible({ timeout: 30_000 });

  // The searchable catalog opens collapsed by category; opening one lists its tools.
  const filter = page.locator('.otto .filter');
  await expect(filter).toBeVisible({ timeout: 20_000 });
  await expect(page.locator('.otto .grp-name', { hasText: 'Workflows' })).toBeVisible();
  await page.locator('.otto .tc-fold', { hasText: 'Workflows' }).click();
  await expect(page.locator('.otto .t-name', { hasText: 'otto.list_workflows' })).toBeVisible();

  // Filtering narrows the list to message-broker tools.
  await filter.fill('broker');
  await expect(page.locator('.otto .t-name', { hasText: 'otto.list_broker_clusters' })).toBeVisible();
  await expect(page.locator('.otto .t-name', { hasText: 'otto.list_workflows' })).toHaveCount(0);
});
