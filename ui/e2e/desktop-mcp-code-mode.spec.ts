import { expect, test, request } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { enableMcpFixtureCatalog } from './mcp-catalog-fixture';
import { taskEvidence, taskTheme } from './task-evidence';

test('task search finds disabled switches without enabling them or widening token access', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Find tools');
  const url = base + '/api/v1/mcp/otto-server';
  const snapshot = async (): Promise<[string, boolean][]> => {
    const { tools, code_native, code_apis } = await (await ctx.get(url)).json();
    return [...tools, ...code_native, ...code_apis].map(t => [t.name, t.enabled]);
  };
  try {
    const before = await snapshot();
    await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace);
    await taskTheme(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/#/mcp/otto');
    const find = page.getByTestId('mcp-find');
    await find.locator('summary').click();
    const query = find.getByLabel('Describe a task');
    const scope = find.getByLabel('Where to search');
    const hits = find.getByRole('button', { name: /^Show switch for / });
    await query.fill('ussing otto create pr | create Jira story | query AWS STG database | open pull request screen');
    const expected = ['otto.create_pr', 'otto.create_issue', 'otto.query_db_readonly', 'otto.ui_git_tab'];
    const settings = new Map(before);
    for (const [i, key] of expected.entries()) {
      await expect(hits.nth(i)).toHaveAccessibleName('Show switch for ' + key);
      expect(settings.has(key)).toBe(true);
      await expect(hits.nth(i).locator('strong')).toHaveText(settings.get(key) ? 'On' : 'Off');
    }
    await find.locator('summary').evaluate(el => el.scrollIntoView({ block: 'start' }));
    await taskEvidence(page, 'find', true);
    await hits.first().click();
    const classic = page.getByRole('searchbox', { name: 'Search tools', exact: true });
    await expect(classic).toBeFocused();
    await expect(classic).toHaveValue('otto.create_pr');
    await expect(page.getByLabel('Agents may use otto.create_pr', { exact: true })).toBeVisible();
    await scope.selectOption('ui');
    await query.fill('open pull request screen');
    await expect(hits.first()).toHaveAccessibleName('Show switch for otto.ui_git_tab');
    await hits.first().click();
    await expect(classic).toHaveValue('otto.ui_git_tab');
    await scope.selectOption('native');
    await query.fill('create a drawing on canvas');
    await expect(hits.first()).toHaveAccessibleName('Show switch for canvas_create_scene');
    await hits.first().click();
    await expect(page.getByLabel('Search session tools')).toHaveValue('canvas_create_scene');
    await scope.selectOption('rest');
    await query.fill('create a design project');
    await expect(hits.first()).toHaveAccessibleName('Show switch for otto.rest_post_design_projects');
    await hits.first().click();
    await expect(page.getByLabel('Search REST operations')).toHaveValue('otto.rest_post_design_projects');
    await expect(page.getByLabel('Allow POST /design/projects', { exact: true })).not.toBeChecked();
    await query.fill('list projects');
    await find.getByRole('button', { name: 'Next' }).click();
    await expect(find.getByRole('status')).toHaveText(/^11–/);
    await query.fill('zxw09yy12unmatched');
    await expect(find.getByText('No matches.', { exact: false })).toBeVisible();
    await query.fill('x'.repeat(513));
    await expect(find.getByRole('button', { name: 'Retry' })).toBeVisible();
    await query.fill('look at docker images');
    await expect(hits.first()).toHaveAccessibleName('Show switch for otto.rest_get_containers_images');
    expect(await snapshot()).toEqual(before);
  } finally {
    await ctx.dispose();
  }
});

test('v2 persists separately, shows the operation and waits for one real approval', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Code Mode');
  await enableMcpFixtureCatalog(ctx, base);
  const api = base + '/api/v1';
  const name = 'otto.rest_post_design_projects';
  const status = async () => (await ctx.get(api + '/mcp/otto-server')).json();
  const before = (await status()).code_apis.filter((t: {enabled: boolean}) => t.enabled).map((t: {name: string}) => t.name);
  const token = await ctx.post(api + '/mcp/tokens', {
    data: { label: 'Code Mode proof', scope: { tools: [name, 'list_workspaces'], allow_writes: true } },
  });
  expect(token.ok()).toBeTruthy();
  const client = await request.newContext({ extraHTTPHeaders: { Authorization: 'Bearer ' + (await token.json()).token } });
  const invoke = async (tool: string, args: unknown) => {
    const response = await client.post(api + '/mcp/http?mode=code', {
      data: { id: 2, jsonrpc: '2.0', method: 'tools/call', params: { name: tool, arguments: args } },
    });
    expect(response.ok()).toBeTruthy();
    return JSON.parse((await response.json()).result.content[0].text);
  };
  try {
    await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace);
    await taskTheme(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/#/mcp/otto');
    const mode = page.getByTestId('mcp-code-mode');
    await expect(mode).toBeVisible();
    await expect(mode).not.toBeChecked();
    await mode.focus();
    await page.keyboard.press('Space');
    await expect(mode).toBeEnabled();
    await expect(mode).toBeChecked();
    await page.reload();
    await expect(mode).toBeChecked();
    await expect(page.getByTestId('mcp-tool-catalog')).toBeVisible();
    await page.getByTestId('mcp-expose-toggle').click();
    const snippets = page.getByLabel('Use Code Mode (v2) in the connection snippets');
    await snippets.check();
    await expect(page.getByTestId('mcp-http-url')).toHaveText(api + '/mcp/http?mode=code');
    await expect(page.getByTestId('mcp-expose-panel')).toContainText('--code-mode');
    await snippets.uncheck();
    await expect(page.getByTestId('mcp-http-url')).toHaveText(api + '/mcp/http');
    const forbidden = await client.post(api + '/mcp/otto-server/search', { data: { queries: ['create a design project'] } });
    expect(forbidden.status()).toBe(403);
    const search = () => invoke('otto_search', { names: [name], schemas: true });
    expect((await search()).content.total).toBe(0);
    const local = page.locator('summary').filter({ hasText: 'Code Mode · Session tools' });
    await local.click();
    const scratch = page.getByLabel('Allow Create or replace a scratch file', { exact: true });
    await expect(scratch).toBeChecked();
    await scratch.click();
    await expect(scratch).not.toBeChecked();
    await scratch.click();
    await page.getByRole('dialog').getByRole('button', { name: 'Enable', exact: true }).click();
    await expect(scratch).toBeChecked();
    await local.click();
    await page.locator('summary').filter({ hasText: 'Code Mode · REST API' }).click();
    await page.getByLabel('Search REST operations').fill('post dsgn prjcts | get wrkflws');
    await expect(page.getByLabel('Allow POST /design/projects', { exact: true })).toBeVisible();
    await expect(page.getByLabel('Allow GET /workflows/{id}', { exact: true })).toBeVisible();
    await page.getByLabel('Search REST operations').fill('post /design/projects');
    await page.getByLabel('Allow POST /design/projects', { exact: true }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Enable', exact: true }).click();
    await expect(page.getByLabel('Allow POST /design/projects', { exact: true })).toBeChecked();
    expect((await search()).content.tools[0].name).toBe(name);
    await mode.scrollIntoViewIfNeeded();
    await taskEvidence(page, 'code-mode', true);
    await page.getByTestId('mcp-new-token').click();
    await page.getByLabel(/Restrict to specific tools/).check();
    const operation = page.locator('.tool-pick').getByRole('checkbox', { name: /rest_post_design_projects/ });
    await expect(operation).toHaveCount(0);
    await snippets.check();
    await operation.check();
    const create = page.getByTestId('mcp-create-token');
    await expect(create).toBeEnabled();
    await page.locator('#mcp-token-workspace').selectOption(workspace);
    await expect(create).toBeDisabled();
    await page.locator('#mcp-token-workspace').selectOption('');
    await expect(create).toBeEnabled();
    await snippets.uncheck();
    await expect(create).toBeDisabled();
    const projects = async () => (await ctx.get(api + '/design/projects?workspace_id=' + workspace)).json();
    const code = `let p = call("${name}",{body:{name:"Proof", workspace_id:"${workspace}"}}); return p.name;`;
    const first = await invoke('otto_execute', { code });
    expect(first.decision, JSON.stringify(first)).toBe('pending_approval');
    expect(await projects()).toHaveLength(0);
    await page.goto('/#/mcp/activity');
    const queue = page.getByTestId('mcp-approvals');
    const title = queue.getByText('otto MCP server → ' + name, { exact: true });
    await expect(title).toBeVisible();
    await taskEvidence(page, 'approval');
    const card = title.locator('xpath=ancestor::*[.//button[normalize-space()="Approve"]][1]');
    await expect(card.getByTestId('mcp-approve-always')).toHaveCount(0);
    await card.getByRole('button', { name: 'Approve', exact: true }).click();
    await expect(title).toHaveCount(0);
    const done = await invoke('otto_execute', { code });
    expect(done.content, JSON.stringify(done)).toBe('Proof');
    expect(await projects()).toHaveLength(1);
    expect((await invoke('otto_execute', { code })).decision).toBe('pending_approval');
    expect(await projects()).toHaveLength(1);
    await expect(title).toBeVisible();
    await card.getByRole('button', { name: 'Deny', exact: true }).click();
    await expect(title).toHaveCount(0);
    await expect.poll(async () => (await projects()).length).toBe(1);
    const rows = await (await ctx.get(api + '/mcp/audit?tool=' + name)).json();
    expect(rows.some((r: {ok: boolean; tool: string}) => r.ok && r.tool === name)).toBe(true);
  } finally {
    await ctx.patch(api + '/mcp/otto-server', { data: { code_apis: before } });
    await client.dispose();
    await ctx.dispose();
  }
});
