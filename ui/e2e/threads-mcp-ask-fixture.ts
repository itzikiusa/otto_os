import { expect, type Page } from '@playwright/test';
import { expectFullyInViewport } from './helpers';
import { checkApprovalFixture } from './mcp-catalog-fixture';

// ─────────────────────────────────────────────────────────────────────────────
// An app's (MCP) approval in a thread's dock (MOCK mode; the pending card is
// seeded as `window.__mockMcpAsks`): a plain sentence first, the reason, the
// arguments folded behind "Details", and the same buttons as every other
// approval — Allow once (primary) · Always allow · Deny. Used by
// desktop-threads-mcp-ask.spec.ts and threads-mcp-ask-mobile.spec.ts.
// ─────────────────────────────────────────────────────────────────────────────

const CARD = {
  id: 'apr_1', workspace_id: 'wsp_otto', kind: 'tool_call', server_id: null, server_name: 'otto', tool: 'otto.create_pr',
  title: 'otto MCP server → create_pr', detail: 'Opens a pull request on itzik/otto from fix/cache.',
  args_redacted_json: JSON.stringify({ repo: 'itzik/otto', head: 'fix/cache', base: 'main', title: 'Cache the plan' }),
  risk_label: 'dangerous', status: 'pending', requested_by: 'u1', requested_by_kind: 'mcp_server', requested_by_session_id: 'rt_mcp',
  decided_by: null, decision_note: null, created_at: '2026-11-23T10:00:00Z', decided_at: null, consumed_at: null, expires_at: null,
};

async function open(page: Page, request = CARD): Promise<void> {
  await checkApprovalFixture(request);
  await page.addInitScript((card) => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
    (window as unknown as { __mockMcpAsks: unknown[] }).__mockMcpAsks = [card];
  }, request);
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: { seed?: unknown } }).__mockRuntime?.seed === 'function');
  await page.evaluate(() => {
    (window as unknown as { __mockRuntime: { seed: (r: Record<string, unknown>) => string } }).__mockRuntime.seed({ id: 'rt_mcp', title: 'Open the PR', provider: 'claude', status: 'working', last_active_at: '2026-11-23T10:00:00Z' });
    location.hash = '#/threads/rt_mcp';
  });
}

/** The whole check; `tag` names the screenshots (`1600` / `phone`). */
export async function checkMcpAsk(page: Page, tag: string): Promise<void> {
  await open(page);
  const card = page.getByTestId('runtime-approval-dock-mcp:apr_1');
  await expect(card).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTestId('runtime-attention')).toContainText('Otto needs approval to open a pull request');
  await expect(card).toContainText('Opens a pull request on itzik/otto');
  const args = card.locator('.ra-detail');
  await expect(args).toBeHidden();
  const buttons = card.locator('.ra-actions button');
  // An MCP admin (the mock user) may also add a workspace rule.
  await expect(buttons).toHaveText([/^Allow once/, /^Always allow in workspace$/, /^Deny/]);
  await expect(card.getByRole('button', { name: 'Always allow' })).toHaveAttribute('title', 'Always allow in this workspace');
  await expect(card.getByRole('button', { name: 'Allow once' })).toHaveClass(/primary/);
  await expectFullyInViewport(page, card, 'MCP approval card');
  const dir = process.env.OTTO_E2E_SHOTS;
  if (dir) await page.screenshot({ path: `${dir}/mcp-ask-${tag}-light.png`, animations: 'disabled' });
  await card.getByText('Details', { exact: true }).click();
  await expect(args).toBeVisible();
  await expect(args).toContainText('"head": "fix/cache"');
  if (dir) {
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.screenshot({ path: `${dir}/mcp-ask-${tag}-details-dark.png`, animations: 'disabled' });
  }
}

export async function checkPersonalSlackAsk(page: Page): Promise<void> {
  await open(page, {
    ...CARD, tool: 'otto.slack_post_message', title: 'Slack post',
    detail: 'Post as you in Slack to #daily. This needs your approval.',
    args_redacted_json: JSON.stringify({ workspace_id: CARD.workspace_id, as: 'user', team: 'T00000001', text: 'Test only', channel: '#daily' }),
    risk_label: 'sensitive',
  });
  const card = page.getByTestId('runtime-approval-dock-mcp:apr_1');
  await expect(page.getByTestId('runtime-attention')).toContainText('Otto needs approval to post to Slack');
  await expect(card).toContainText('Post as you in Slack to #daily');
  await expect(card.locator('.ra-actions button')).toHaveText([/^Allow once/, /^Deny/]);
  await expectFullyInViewport(page, card, 'Slack approval card');
  await page.evaluate(() => { location.hash = '#/mcp/activity'; });
  const queue = page.getByTestId('mcp-approvals');
  await expect(queue).toContainText('Post as you in Slack to #daily');
  await expect(queue.getByTestId('mcp-approve-always')).toHaveCount(0);
  await queue.getByTestId('mcp-approval-session').click();
  await expect(page).toHaveURL(/#\/threads\/rt_mcp$/);
  await expect(card).toBeVisible();
}

export async function checkSlackUpload(page: Page, tag: string): Promise<void> {
  const path = '/Projects/engineering/weekly-results/reports/weekly-review.pdf';
  await open(page, {
    ...CARD, tool: 'otto.slack_upload_file', title: 'Upload a file',
    detail: `Slack file uploads need your approval. Slack workspace Acme (T00000001). Upload '${path}' (16384 bytes) as you to D00000001. Weekly review`,
    args_redacted_json: JSON.stringify({ workspace_id: CARD.workspace_id, as: 'user', team: 'T00000001', path, size_bytes: 16384, initial_comment: 'Weekly review', slack_member_id: 'U00000001', channel: 'D00000001', sha256: 'a'.repeat(64) }),
    risk_label: 'sensitive',
  });
  const card = page.getByTestId('runtime-approval-dock-mcp:apr_1');
  await expect(page.getByTestId('runtime-attention')).toContainText('Upload file to Slack?');
  await expect(card).toContainText('weekly-review.pdf');
  await expect(card).toContainText('D00000001');
  await expect(card.locator('.ra-actions button')).toHaveText([/^Allow once/, /^Deny/]);
  await expectFullyInViewport(page, card, 'Slack file approval');
  const dir = process.env.OTTO_E2E_SHOTS;
  if (dir) await page.screenshot({ path: `${dir}/upload-${tag}-light.png`, animations: 'disabled' });
  await card.getByText('Details', { exact: true }).click();
  await expect(card).toContainText('a'.repeat(64));
  await expectFullyInViewport(page, card, 'Slack file approval details');
  if (dir) {
    await page.emulateMedia({ colorScheme: 'dark' });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');
    await page.screenshot({ path: `${dir}/upload-${tag}-dark.png`, animations: 'disabled' });
  }
}
