import { test, expect } from '@playwright/test';
import { apiCtx, seedGitRepo, seedWorkspace } from './seed';
import { enableMcpFixtureCatalog } from './mcp-catalog-fixture';
import { expectNoHorizontalOverflow } from './helpers';

// MCP → Access: each tool's line says what a call leads to and why, and it is
// what the daemon then does. A rule is added and edited beside the tool it
// affects; the older addresses of the page open the part they named.

let base = '';
let workspace = '';
let repoId = '';
const NAME = `Access proof ${Date.now().toString(36)}`;

test.describe.configure({ mode: 'serial' });
test.use({ serviceWorkers: 'block' });

async function dropRules(): Promise<void> {
  const { ctx } = await apiCtx();
  const { rules } = (await (await ctx.get(`${base}/api/v1/mcp/auto-approve`)).json()) as { rules: { id: string; workspace_id?: string | null }[] };
  for (const r of rules.filter((x) => x.workspace_id === workspace)) await ctx.delete(`${base}/api/v1/mcp/auto-approve/${r.id}`);
  await ctx.dispose();
}

test.beforeAll(async () => {
  const seeded = await apiCtx();
  base = seeded.base;
  workspace = await seedWorkspace(seeded.ctx, base, 'Access proof');
  await enableMcpFixtureCatalog(seeded.ctx, base);
  repoId = (await seedGitRepo(seeded.ctx, base, workspace)).repoId;
  await seeded.ctx.dispose();
});
test.afterAll(dropRules);

test.beforeEach(async ({ page }) => {
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id as string), workspace);
});

test('the line says what the daemon does, before and after a rule', async ({ page }) => {
  const { ctx } = await apiCtx();
  const call = async (title: string) => (await (await ctx.post(`${base}/api/v1/mcp/otto-tools/invoke`, {
    data: { tool: 'otto.comment_pr', arguments: { repo_id: repoId, number: 1, body: title } },
  })).json()) as { decision: string };

  await page.goto('/#/mcp/access');
  const search = page.getByRole('searchbox', { name: 'Search tools' });
  await search.fill('otto.list_repos');
  const reads = page.locator('[data-tool="otto.list_repos"]');
  await expect(reads.getByTestId('mcp-tool-what')).toHaveText('Runs', { timeout: 30_000 });
  await expect(reads.getByTestId('mcp-tool-why')).toHaveText('Read-only');

  await search.fill('otto.comment_pr');
  const line = page.locator('[data-tool="otto.comment_pr"]');
  await expect(line.getByTestId('mcp-tool-what')).toHaveText('Asks you');
  await expect(line.getByTestId('mcp-tool-why')).toHaveText(/^Default/);
  expect((await call('before the rule')).decision).toBe('pending_approval');

  // A rule for this workspace, added from the tool's own pane.
  await page.getByTestId('mcp-tool-details-otto.comment_pr').click();
  const pane = page.getByTestId('mcp-tool-detail');
  await pane.getByTestId('mcp-tool-add-rule').click();
  const form = page.getByTestId('mcp-auto-approve-form');
  await expect(form.getByTestId('mcp-auto-approve-tool')).toContainText('otto.comment_pr');
  await form.getByRole('radio', { name: 'One workspace' }).check();
  await form.getByLabel('Workspace', { exact: true }).selectOption(workspace);
  await page.getByTestId('mcp-auto-approve-save').click();
  await expect(form).toHaveCount(0);
  await expect(line.getByTestId('mcp-tool-what')).toHaveText('Runs in 1 workspace');
  await expect(line.getByTestId('mcp-tool-why')).toContainText('Rule: ');
  const card = pane.getByTestId('mcp-rule-card').filter({ hasText: 'Only in Access proof' });
  await expect(card).toHaveCount(1);

  // Edited there too: another name shows on the line, off puts the default back.
  await card.getByRole('button', { name: /^Edit rule/ }).click();
  const editor = page.getByTestId('mcp-rule-editor');
  await editor.getByLabel('Name', { exact: true }).fill(NAME);
  await page.getByRole('dialog', { name: 'Edit rule' }).getByRole('button', { name: 'Save', exact: true }).click();
  await expect(editor).toHaveCount(0);
  await expect(line.getByTestId('mcp-tool-why')).toContainText(`Rule: ${NAME}`);
  await pane.getByRole('button', { name: `Edit rule ${NAME}` }).click();
  await editor.getByLabel('In effect').uncheck();
  await page.getByRole('dialog', { name: 'Edit rule' }).getByRole('button', { name: 'Save', exact: true }).click();
  await expect(line.getByTestId('mcp-tool-what')).toHaveText('Asks you');
  await expect(card).toContainText('off');
  expect((await call('after the rule is off')).decision).toBe('pending_approval');
  await ctx.dispose();
  await expectNoHorizontalOverflow(page);
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.screenshot({ path: test.info().outputPath(`mcp-access-${colorScheme}.png`), animations: 'disabled' });
  }
});

test('the page title starts where every page’s title starts', async ({ page }) => {
  const left = async (route: string, name: string) => {
    await page.goto(`/#/${route}`);
    const title = page.getByTestId('page-header').getByRole('heading', { name, exact: true });
    await expect(title).toBeVisible({ timeout: 30_000 });
    return (await title.boundingBox())!.x;
  };
  expect(Math.abs(await left('mcp/access', 'MCP') - await left('usage', 'Usage'))).toBeLessThan(1);
});

test('categories, the profile menu and the search narrow one list', async ({ page }) => {
  await page.goto('/#/mcp/access');
  const git = page.getByTestId('mcp-cat-Git');
  await git.getByRole('button').first().click({ timeout: 30_000 });
  await expect(page.locator('[data-tool="otto.create_pr"]')).toBeVisible();
  await expect(page.locator('[data-tool="otto.list_workflows"]')).toHaveCount(0);
  // A search looks in every category.
  await page.getByRole('searchbox', { name: 'Search tools' }).fill('list_workflows');
  await expect(page.locator('[data-tool="otto.list_workflows"]')).toBeVisible();
  await page.getByTestId('mcp-profile-menu').click();
  await page.getByRole('menuitem', { name: 'Manage profiles…' }).click();
  await expect(page).toHaveURL(/#\/mcp\/profiles$/);
  await page.getByTestId('mcp-profiles-back').click();
  await expect(page).toHaveURL(/#\/mcp\/access$/);
});

test('older MCP addresses open the part they named', async ({ page }) => {
  for (const [route, nav, part] of [
    ['approvals', 'requests', 'mcp-approvals'], ['activity', 'requests', 'mcp-approvals'], ['home', 'requests', 'mcp-requests'], ['audit', 'requests', 'mcp-audit'],
    ['tools', 'access', 'mcp-tool-catalog'], ['otto', 'access', 'mcp-tool-catalog'], ['profiles', 'access', 'mcp-profiles'],
    ['servers', 'connections', 'mcp-servers-section'], ['servers/rules', 'connections', 'mcp-rules-drawer'],
  ]) {
    await page.goto(`/#/mcp/${route}`);
    await expect(page.getByTestId(`mcp-nav-${nav}`), route).toHaveAttribute('aria-selected', 'true', { timeout: 30_000 });
    await expect(page.getByTestId(part), route).toBeVisible({ timeout: 30_000 });
  }
});
