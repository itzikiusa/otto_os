import { expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { validateMcpApprovalFixture } from './mcp-fixture-contract';
import type { McpOttoServerStatus } from '../src/lib/api/types/mcp';
import { apiCtx } from './seed';

/** Uses only the test slot's disposable daemon, before any mock interception. */
export async function checkApprovalFixture(fixture: unknown): Promise<McpOttoServerStatus> {
  const { ctx, base } = await apiCtx();
  try {
    const response = await ctx.get(`${base}/api/v1/mcp/otto-server`);
    expect(response.ok(), 'MCP fixture gap — isolated catalog unavailable').toBeTruthy();
    const catalog = await response.json() as McpOttoServerStatus;
    validateMcpApprovalFixture(catalog, fixture);
    return catalog;
  } finally {
    await ctx.dispose();
  }
}

// All real catalog writers on the shared isolated daemon add the SAME set.
// PATCH replaces the catalog, so separate read/union/write calls with different
// additions could erase another worker's tools even while preserving defaults.
const REQUIRED_TOOLS = [
  'otto.create_pr', 'otto.comment_pr', 'otto.merge_pr',
  'otto.list_repos', 'otto.list_workflows', 'otto.run_workflow', 'otto.update_workflow',
  'otto.broadcast_message',
];

/** Enable fixture tools without changing token scopes or approval policy. */
export async function enableMcpFixtureCatalog(ctx: APIRequestContext, base: string): Promise<void> {
  const response = await ctx.get(`${base}/api/v1/mcp/otto-server`);
  expect(response.ok(), 'read the isolated daemon MCP catalog').toBeTruthy();
  const status = await response.json() as { tools: { name: string; enabled: boolean }[] };
  const enabled = status.tools.filter(tool => tool.enabled).map(tool => tool.name);
  const patched = await ctx.patch(`${base}/api/v1/mcp/otto-server`, {
    data: { enabled: true, tools: [...new Set([...enabled, ...REQUIRED_TOOLS])] },
  });
  expect(patched.ok(), `enable fixture catalog → ${patched.status()} ${await patched.text()}`).toBeTruthy();
}

/** One line of "For every tool" in MCP → Access, opened: the pane beside the
 *  list, a sheet behind its button where there is no room for it. */
export async function openEveryTool(page: Page, line: 'sessions' | 'outside' | 'code' | 'seen'): Promise<Locator> {
  const summary = page.getByTestId(`mcp-every-${line}`);
  await expect(async () => {
    if (!(await summary.isVisible())) await page.getByTestId('mcp-tool-pane').click({ timeout: 1_000 });
    await expect(summary).toBeVisible({ timeout: 2_000 });
  }).toPass({ timeout: 30_000 });
  const details = summary.locator('..');
  if (!(await details.evaluate((el) => (el as HTMLDetailsElement).open))) await summary.click();
  return details;
}

/** The rules list of MCP → Access, behind its Rules button. */
export async function openAccessRules(page: Page): Promise<Locator> {
  const button = page.getByTestId('mcp-access-rules');
  await expect(button).toBeVisible({ timeout: 30_000 });
  if ((await button.getAttribute('aria-expanded')) !== 'true') await button.click();
  return page.getByTestId('mcp-auto-approve-panel');
}
