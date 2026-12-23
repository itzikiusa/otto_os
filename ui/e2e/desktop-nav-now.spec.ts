import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

// The Navigator's pinned "Now" block (shell/NavNow.svelte): absent while
// nothing needs the person and nothing runs; up to three rows from the
// Triage list, each a jump; "+N more" opens the Triage bar; the head folds
// the block and the fold survives a reload. Approvals are mocked (the
// daemon has no way to raise one without an MCP server).

let wsId = '';

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const { ctx, base } = await apiCtx();
  wsId = await seedWorkspace(ctx, base, `Now ${Math.random().toString(36).slice(2, 7)}`);
  await ctx.dispose();
});

async function boot(page: Page, approvals: number): Promise<{ hits: number }> {
  const seen = { hits: 0 };
  await page.addInitScript((id) => {
    if (sessionStorage.getItem('e2e_seeded')) return;
    sessionStorage.setItem('e2e_seeded', '1');
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '1');
  }, wsId);
  await page.route((u) => u.pathname.endsWith('/api/v1/mcp/approvals'), (route) => {
    seen.hits++;
    return route.fulfill({
      json: Array.from({ length: approvals }, (_, i) => ({
        id: `ap${i}`,
        kind: 'tool_call',
        title: 'ledger MCP server → db.write',
        server_name: 'ledger-db',
        tool: 'db.write',
        args_redacted_json: JSON.stringify({ table: `table${i + 1}` }),
        status: 'pending',
        requested_by_kind: 'agent',
        workspace_id: wsId,
        created_at: new Date(Date.now() - i * 60_000).toISOString(),
      })),
    });
  });
  await page.goto('/#/home');
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
  return seen;
}

test('calm by default: no Now block while nothing needs you and nothing runs', async ({ page }) => {
  const seen = await boot(page, 0);
  await expect(page.getByTestId('nav-ws-switcher').filter({ visible: true })).toBeVisible();
  // The first approvals poll has landed (empty), and the block is still absent.
  await expect.poll(() => seen.hits).toBeGreaterThan(0);
  await expect(page.getByTestId('nav-now')).toHaveCount(0);
});

test('three rows, "+1 more" opens Triage, a row jumps, the fold is remembered', async ({ page }) => {
  await boot(page, 4);
  const now = page.getByTestId('nav-now');
  await expect(now).toBeVisible({ timeout: 15_000 });
  await expect(now.getByRole('button', { name: /^Now 4 need you/ })).toHaveAttribute('aria-expanded', 'true');
  await expect(now.getByTestId('nav-now-row')).toHaveCount(3);
  // Rows lead with what is asked (tool + target), so they differ.
  await expect(now.getByTestId('nav-now-row').first()).toContainText('Approve db.write on table1');
  await expect(now.getByTestId('nav-now-row').nth(1)).toContainText('Approve db.write on table2');

  await now.getByRole('button', { name: /^\+1 more/ }).click();
  await expect(page.getByRole('region', { name: 'Pending items across workspaces' })).toBeVisible();
  await page.keyboard.press('Escape');

  await now.getByTestId('nav-now-row').first().click();
  await expect(page).toHaveURL(/#\/mcp\/activity/);

  // Fold: the rows go, the head stays, and a reload keeps it folded.
  await now.getByRole('button', { name: /^Now/ }).click();
  await expect(now.getByTestId('nav-now-row')).toHaveCount(0);
  await page.reload();
  await expect(page.getByTestId('nav-now')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTestId('nav-now').getByRole('button', { name: /^Now/ })).toHaveAttribute('aria-expanded', 'false');
  await expect(page.getByTestId('nav-now-row')).toHaveCount(0);
});

test('its number is Home’s: a workflow that waits counts, another workspace is said beside it', async ({ page }) => {
  await page.route(`**/api/v1/workspaces/${wsId}/workflow-runs/active`, (r) => r.fulfill({ json: [
    { run_id: 'gate', workflow_id: 'nightly', workspace_id: wsId, workflow_name: 'Nightly check', status: 'running', started_at: new Date().toISOString(), nodes_total: 4, nodes_done: 2, waiting_approval: true },
  ] }));
  await boot(page, 1);
  await page.route((u) => u.pathname.endsWith('/api/v1/mcp/approvals'), (r) => r.fulfill({ json: ['here', 'there'].map((id) => ({
    id, kind: 'human_ask', title: 'Review ' + id, server_name: 'Accounting', tool: null, args_redacted_json: '{}', status: 'pending', requested_by_kind: 'agent',
    workspace_id: id === 'here' ? wsId : 'another-workspace', created_at: new Date().toISOString(),
  })) }));
  await page.reload();
  const now = page.getByTestId('nav-now');
  await expect(now.getByRole('button', { name: /^Now 2 need you/ })).toBeVisible({ timeout: 15_000 });
  await expect(page.locator('.hello')).toHaveText('2 things need you');
  await expect(now.getByTestId('nav-now-row')).toContainText(['Review here', 'Nightly check']);
  await expect(now.getByRole('button', { name: /^1 elsewhere/ })).toBeVisible();
  await now.getByTestId('nav-now-row').filter({ hasText: 'Nightly check' }).click();
  await expect(page).toHaveURL(/#\/workflows\/nightly\/runs\/gate/);
});
