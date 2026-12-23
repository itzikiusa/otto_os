import { test, expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { apiCtx, seedGitRepo, seedWorkspace } from './seed';
import { enableMcpFixtureCatalog, openAccessRules } from './mcp-catalog-fixture';

// MCP → Access → Rules: the opt-in rules that let a mutating
// otto.* tool (create_pr) run without a per-call approval. Pins the catalog
// switch (confirm → a global per-tool rule shown in the panel), the panel's
// delete, and the irreversible guardrail in the New-rule form (merge_pr can't
// be saved until the second toggle is ticked), and the approval card's
// "Approve & always allow…" (prefilled rule form → rule + approval).

let base = '';
let workspaceId = '';

test.describe.configure({ mode: 'serial' });

async function rules(ctx: APIRequestContext): Promise<{ id: string; target: string }[]> {
  const r = await ctx.get(`${base}/api/v1/mcp/auto-approve`);
  expect(r.ok(), `GET auto-approve → ${r.status()} ${await r.text()}`).toBeTruthy();
  return ((await r.json()) as { rules: { id: string; target: string }[] }).rules;
}

/** A tool's rule on the panel, which folds itself once it lists four. */
async function expectRule(page: Page, target: string): Promise<Locator> {
  const row = page.getByTestId(`mcp-auto-approve-rule-${target}`);
  const title = (await openAccessRules(page)).locator('button.title');
  await expect(async () => {
    if ((await title.getAttribute('aria-expanded')) === 'false') await title.click();
    await expect(row).toBeVisible({ timeout: 1_000 });
  }).toPass({ timeout: 20_000 });
  return row;
}

// Only the tools ruled on here: rules are global, and the Slack specs keep
// theirs on the same daemon.
const OWN = ['create_pr', 'merge_pr', 'update_workflow'];
async function clearRules(ctx: APIRequestContext): Promise<void> {
  for (const rule of (await rules(ctx)).filter((r) => OWN.includes(r.target))) await ctx.delete(`${base}/api/v1/mcp/auto-approve/${rule.id}`);
}

test.beforeAll(async () => {
  const seeded = await apiCtx();
  base = seeded.base;
  workspaceId = await seedWorkspace(seeded.ctx, base);
  await enableMcpFixtureCatalog(seeded.ctx, base);
  await clearRules(seeded.ctx);
  await seeded.ctx.dispose();
});

test.afterAll(async () => {
  const { ctx } = await apiCtx();
  await clearRules(ctx);
  await ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript((wsId) => {
    if (!sessionStorage.getItem('mcp-aa-seeded')) {
      localStorage.setItem('otto_workspace', wsId as string);
      sessionStorage.setItem('mcp-aa-seeded', '1');
    }
  }, workspaceId);
});

test('catalog switch auto-approves create_pr and the panel lists + deletes it', async ({ page }) => {
  // The empty panel first, whatever rules other specs hold; then the real list.
  const none = '**/api/v1/mcp/auto-approve';
  await page.route(none, (route) => route.fulfill({ json: { rules: [] } }));
  await page.goto('/#/mcp/otto');
  const panel = await openAccessRules(page);
  await expect(panel).toBeVisible({ timeout: 30_000 });
  await expect(panel.getByText('No auto-approve rules')).toBeVisible();
  await page.unroute(none);
  await page.reload();

  // The per-tool switch sits in the tool's own pane (the catalog row stays one line).
  await page.locator('.otto .filter').fill('create_pr');
  const details = page.getByTestId('mcp-tool-details-otto.create_pr');
  await details.click();
  const toggle = page.locator('input[data-testid="mcp-auto-otto.create_pr"]');
  await expect(toggle).not.toBeChecked();
  await toggle.click();
  const confirm = page.getByRole('dialog', { name: 'Auto-approve', exact: true });
  await expect(confirm).toContainText('otto.create_pr in all workspaces');
  await confirm.getByRole('button', { name: 'Auto-approve', exact: true }).click();
  await expect(toggle).toBeChecked();
  // The line and the pane say it too: this rule covers every call.
  await expect(page.locator('[data-tool="otto.create_pr"]').getByTestId('mcp-tool-why')).toContainText('Rule: ');
  await expect(page.getByTestId('mcp-rule-card').filter({ hasText: 'Everywhere' })).toHaveCount(1);
  await page.getByTestId('mcp-tool-pane-body-close').click();
  await expect(toggle).toHaveCount(0);
  const row = await expectRule(page, 'create_pr');
  await expect(row).toContainText('Everywhere');

  await row.getByRole('button', { name: /^Delete / }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(row).toHaveCount(0);
  await details.click();
  await expect(toggle).not.toBeChecked();
});

/** The tool list is long, so the form opens the searchable menu. */
async function pickTool(page: Page, name: string): Promise<void> {
  await page.getByTestId('mcp-auto-approve-tool').click();
  await page.getByPlaceholder('Find a tool or category…').fill(name);
  await page.getByRole('menuitemcheckbox', { name: new RegExp(`^otto\\.${name}\\b`) }).click();
}

test('an irreversible tool needs the second toggle in the New-rule form', async ({ page }) => {
  await page.goto('/#/mcp/otto');
  await openAccessRules(page);
  await page.locator('[data-testid="mcp-auto-approve-new"]').click();
  const form = page.locator('[data-testid="mcp-auto-approve-form"]');
  await expect(form).toBeVisible();
  await form.getByRole('radio', { name: 'One tool' }).check();
  await pickTool(page, 'merge_pr');
  const save = page.locator('[data-testid="mcp-auto-approve-save"]');
  await expect(save).toBeDisabled();
  await form.locator('[data-testid="mcp-auto-approve-ack"]').check();
  await expect(save).toBeEnabled();
  await pickTool(page, 'api_execute');
  await expect(save).toBeDisabled();
  await pickTool(page, 'merge_pr');
  await expect(save).toBeEnabled();
  await save.click();
  await expect((await expectRule(page, 'merge_pr')).getByText('Irreversible allowed')).toBeVisible();
});

test('a Slack rule cannot silently widen its arguments or cover a personal send', async ({ page }) => {
  await page.route(`**/workspaces/${workspaceId}/runtime-sessions`, (route) => route.fulfill({
    json: [{ id: 'rt_daily', title: 'Daily updates', provider: 'codex', status: 'idle' }],
  }));
  await page.goto('/#/mcp/otto');
  await openAccessRules(page);
  await page.getByTestId('mcp-auto-approve-new').click();
  const form = page.getByTestId('mcp-auto-approve-form');
  await form.getByRole('radio', { name: 'One tool' }).check();
  await pickTool(page, 'slack_post_message');
  const filter = form.getByTestId('mcp-auto-approve-only');
  const save = page.getByTestId('mcp-auto-approve-save');
  await filter.fill('channel=#daily, team');
  await expect(save).toBeDisabled();
  await expect(filter).toHaveAttribute('aria-invalid', 'true');
  await filter.fill('as=user');
  await expect(save).toBeDisabled();
  await expect(form).toContainText('For personal Slack actions, open the tool’s details and check its Slack approval rules.');
  await filter.fill('channel=#daily');
  await expect(save).toBeEnabled();
  await form.getByRole('radio', { name: 'One agent session' }).check();
  await expect(save).toBeDisabled();
  await form.getByLabel('Agent session', { exact: true }).selectOption('rt_daily');
  await expect(save).toBeEnabled();
  // Never submit a Slack grant in this test.
});

test('"Approve & always allow…" on a pending card creates the rule and approves it', async ({ page }) => {
  const { ctx } = await apiCtx();
  try {
    const { repoId } = await seedGitRepo(ctx, base, workspaceId);
    const args = { repo_id: repoId, title: 'E2E always allow', description: 'Body',
                   source_branch: 'e2e/always', target_branch: 'main' };
    const call = () => ctx.post(`${base}/api/v1/mcp/otto-tools/invoke`, {
      data: { tool: 'otto.create_pr', arguments: args },
    });
    const first = (await (await call()).json()) as { decision: string; approval_id?: string };
    expect(first.decision).toBe('pending_approval');
    // A retry reuses the waiting card instead of filing another.
    const again = (await (await call()).json()) as { approval_id?: string };
    expect(again.approval_id).toBe(first.approval_id);
  } finally {
    await ctx.dispose();
  }

  await page.goto('/#/mcp/activity');
  const queue = page.locator('[data-testid="mcp-approvals"]');
  await expect(queue).toBeVisible({ timeout: 30_000 });
  await expect(queue.getByTestId('mcp-approval').filter({ hasText: 'otto.create_pr' })).toHaveCount(1);
  await queue.locator('[data-testid="mcp-approve-always"]').first().click();
  const form = page.locator('[data-testid="mcp-auto-approve-form"]');
  await expect(form).toBeVisible();
  await expect(form.getByRole('radio', { name: 'One tool' })).toBeChecked();
  await expect(form.getByTestId('mcp-auto-approve-tool')).toContainText('otto.create_pr');
  await page.locator('[data-testid="mcp-auto-approve-save"]').click();
  await expect(form).toHaveCount(0);
  await expect(queue.getByTestId('mcp-approval').filter({ hasText: 'otto.create_pr' })).toHaveCount(0);
  const check = await apiCtx();
  expect((await rules(check.ctx)).some((r) => r.target === 'create_pr')).toBeTruthy();
  await check.ctx.dispose();
});

test('the workflow approval shows the stored prompt and proposed replacement', async ({ page }) => {
  const { ctx } = await apiCtx();
  const old = 'Gather the context.';
  const value = 'Gather Goals and latest decisions.\nInclude developer replies.';
  try {
    const graph = {
      nodes: [{ id: 'start', kind: 'manual_trigger' },
        { id: 'n4', kind: 'agent_prompt', name: 'Gather context', params: { prompt: old, provider: 'codex' } }],
      edges: [{ id: 'a', source: 'start', target: 'n4' }],
    };
    const created = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/workflows`, {
      data: { name: 'PR Reviewer copy', graph },
    });
    expect(created.ok(), await created.text()).toBeTruthy();
    const wf = await created.json();
    const edit = { workflow_id: wf.id, expected_version: wf.version, edits: [{ node_id: 'n4', field: 'prompt', value }] };
    const invoke = async (args: object) => (await ctx.post(`${base}/api/v1/mcp/otto-tools/invoke`, {
      data: { tool: 'otto.update_workflow', arguments: args },
    })).json();
    const preview = await invoke(edit);
    expect(preview.content?.preview_hash, JSON.stringify(preview)).toBeTruthy();
    const pending = await invoke({ ...edit, preview_hash: preview.content.preview_hash });
    expect(pending.decision).toBe('pending_approval');
    await page.goto('/#/mcp/activity');
    const diff = page.getByTestId('workflow-changes');
    await expect(diff).toContainText('PR Reviewer copy');
    await expect(diff).toContainText('Gather context (n4)');
    await expect(diff.locator('pre')).toHaveText([old, value]);
    const shots = process.env.OTTO_E2E_SHOTS;
    if (shots) {
      for (const colorScheme of ['light', 'dark'] as const) {
        await page.emulateMedia({ colorScheme });
        await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
        await page.screenshot({ path: `${shots}/workflow-approval-${colorScheme}.png`, animations: 'disabled' });
      }
    }
  } finally {
    await ctx.dispose();
  }
});

test('enabled workflow editing offers an explicit Auto-approve rule', async ({ page }) => {
  await page.goto('/#/mcp/otto');
  await page.locator('.otto .filter').fill('update_workflow');
  const details = page.getByTestId('mcp-tool-details-otto.update_workflow');
  await details.click();
  const toggle = page.getByTestId('mcp-auto-otto.update_workflow');
  await expect(toggle).toBeEnabled();
  await expect(toggle).not.toBeChecked();
  const shots = process.env.OTTO_E2E_SHOTS;
  if (shots) {
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
      await page.screenshot({ path: `${shots}/workflow-edit-${colorScheme}.png`, animations: 'disabled' });
    }
  }
  await toggle.click();
  await page.getByRole('dialog', { name: 'Auto-approve', exact: true }).getByRole('button', { name: 'Auto-approve', exact: true }).click();
  await expect(toggle).toBeChecked();
  await expectRule(page, 'update_workflow');
});
