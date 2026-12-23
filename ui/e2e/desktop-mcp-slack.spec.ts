import { test, expect, type Page } from '@playwright/test';
import { checkApprovalFixture, openAccessRules, openEveryTool } from './mcp-catalog-fixture';
import { mcpApprovalResponse } from './mcp-fixture-contract';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport } from './helpers';
import type { McpApproval, McpAutoApproveRule } from '../src/lib/api/types/mcp';

const tool = 'otto.slack_post_message';
const text = 'Daily update\n' + '文'.repeat(1200) + ' — review to the end.';
const now = new Date().toISOString();

async function fixture(page: Page) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Studio');
  const me = await (await ctx.get(`${base}/api/v1/auth/me`)).json();
  await ctx.dispose();
  const approval: McpApproval = {
    id: 'personal',
    workspace_id: workspace,
    server_id: null,
    server_name: 'otto',
    kind: 'tool_call',
    tool,
    title: 'Post a Slack message',
    status: 'pending',
    requested_by: me.user.id,
    requested_by_kind: 'mcp_server',
    risk_label: 'sensitive',
    created_at: now,
    decided_at: null,
    consumed_at: null,
    expires_at: null,
    decided_by: null,
    decision_note: null,
    detail: `Agents must ask each time they act as you in Slack. Post to Slack AS YOU in Slack workspace 'T00000001' in '#daily' (thread 1.23): ${text}`,
    args_redacted_json: JSON.stringify({
      workspace_id: workspace,
      as: 'user',
      team: 'T00000001',
      slack_member_id: 'U00000001',
      channel: '#daily',
      thread_ts: '1.23',
      text,
    }),
  };
  const status = await checkApprovalFixture(approval);
  const rules: McpAutoApproveRule[] = Array.from({ length: 20 }, (_, i) => ({
    id: 'rule' + i,
    name: i === 0 ? 'Daily bot' : 'Channel ' + i,
    enabled: true,
    scope: 'workspace',
    workspace_id: workspace,
    workspace_name: 'Studio',
    target_kind: 'tool',
    target: 'slack_post_message',
    allow_irreversible: false,
    created_by: 'fixture',
    created_at: now,
    updated_at: now,
    args_match: { channel: i === 0 ? '#daily' : '#channel-' + i, as: 'bot' },
  }));
  const posts: Record<string, unknown>[] = [];
  const audit: URL[] = [];
  const writes: string[] = [];
  await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), workspace);
  await page.route('**/api/v1/mcp/otto-server', (route) =>
    route.fulfill({
      json: {
        ...status,
        enabled: true,
        tools: status.tools.map((t) =>
          t.name === tool
            ? {
                ...t,
                enabled: true,
                auto_approved_by: rules.map(({ id, name, scope, workspace_id, target_kind, target }) => ({
                  id,
                  name,
                  scope,
                  workspace_id,
                  target_kind,
                  target,
                  narrowed: true,
                })),
              }
            : t,
        ),
      },
    }),
  );
  await page.route('**/api/v1/mcp/auto-approve', (route) => {
    if (route.request().method() === 'POST') {
      posts.push(route.request().postDataJSON());
      return route.fulfill({ status: 201, json: rules[0] });
    }
    return route.fulfill({ json: { rules, categories: [] } });
  });
  await page.route('**/api/v1/mcp/auto-approve/slack-preview', (route) => {
    const { arguments: a } = route.request().postDataJSON();
    expect(a).not.toHaveProperty('slack_member_id');
    return route.fulfill({
      json:
        a.as === 'user'
          ? { decision: 'mandatory', reason: 'Your account needs a channel rule.',
              personal_target: { team: 'T00000001', slack_member_id: 'U00000001', channel: 'C00000001' } }
          : {
              decision: 'ask',
              reason: 'No bot rule matched. The sender was omitted.',
              bot_channel_id: 'C00000001',
            },
    });
  });
  await page.route('**/api/v1/mcp/audit?*', (route) => {
    audit.push(new URL(route.request().url()));
    return route.fulfill({ json: { rows: [], has_more: false, next_offset: 0 } });
  });
  const feed = { available: true, rows: [approval] };
  await page.route('**/api/v1/mcp/approvals?*', (route) => {
    const url = route.request().url();
    const pending = new URL(url).searchParams.get('status') === 'pending';
    if (pending && !feed.available) return route.fulfill({ status: 503, json: { message: 'Unavailable' } });
    return route.fulfill({ json: mcpApprovalResponse(url, pending ? feed.rows : []) });
  });
  await page.route('**/api/v1/mcp/approvals/count*', (route) => route.fulfill({ json: { count: feed.rows.length } }));
  await page.route(
    /\/api\/v1\/(?:mcp\/otto-tools\/invoke|mcp\/approvals\/[^/]+\/decide|workspaces\/[^/]+\/integrations\/slack\/)/,
    (route) => {
      writes.push(route.request().url());
      return route.abort();
    },
  );
  return { workspace, posts, audit, writes, feed };
}
for (const width of [1360, 320]) {
  test(`Home opens the exact Slack request for review at ${width}px`, async ({ page }, info) => {
    const { feed, writes } = await fixture(page);
    const subject = feed.rows[0];
    feed.rows.unshift({
      ...subject, id: 'different', title: 'Another post',
      detail: subject.detail!.replace('#daily', '#other'),
      args_redacted_json: subject.args_redacted_json.replace('#daily', '#other'),
    });
    await page.setViewportSize({ width, height: width === 320 ? 568 : 840 });
    await page.goto('/#/home');
    const row = page.getByTestId('home-row-approval:personal');
    await expect(row).toBeVisible();
    const actions = row.locator('..');
    await expect(actions.getByRole('button', { name: 'Approve', exact: true })).toHaveCount(0);
    if (width === 320) await row.click();
    else await actions.getByRole('button', { name: 'Review message' }).click();
    // The queue lists both; the one asked for has the focus.
    const card = page.locator('[data-approval-id="personal"]');
    await expect(card).toBeFocused();
    await expect(page.locator('.ap-card.triage-focus')).toContainText('#daily');
    const review = card.getByTestId('slack-message-review');
    await expect(review).toContainText('You · T00000001');
    await expect(review).toContainText('#daily');
    await expect(review).toContainText('review to the end.');
    const approve = card.getByRole('button', { name: 'Approve', exact: true });
    await approve.scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, approve, 'Approve');
    await page.screenshot({ path: info.outputPath('home-review.png'), animations: 'disabled' });
    expect(writes).toEqual([]);
  });
}

test('Home never substitutes a new request for one that is no longer pending', async ({ page }) => {
  const { feed, writes } = await fixture(page);
  await page.goto('/#/home');
  const review = page.getByRole('button', { name: 'Review message' });
  await expect(review).toBeVisible();
  feed.rows = [{ ...feed.rows[0], id: 'new-request' }];
  await review.click();
  await expect(page.getByText('This request is no longer in the pending list.').first()).toBeVisible();
  // The queue shows what does wait, and does not pass it off as the one asked for.
  await expect(page.locator('[data-approval-id="personal"]')).toHaveCount(0);
  await expect(page.locator('[data-approval-id="new-request"]')).toBeVisible();
  await expect(page.locator('[data-approval-id="new-request"]')).not.toBeFocused();
  // Nor do the keys decide it: they act only on a card that has the focus.
  await page.keyboard.press('a');
  await page.keyboard.press('d');
  expect(writes).toEqual([]);
});

test('Requests withdraws stale empty and actionable states and shows a personal Slack post before approval', async ({ page }, info) => {
  const { writes, feed } = await fixture(page);
  const rows = feed.rows;
  feed.rows = [];
  await page.goto('/#/mcp/home');
  const home = page.getByTestId('mcp-requests');
  const outage = home.getByTestId('mcp-outage');
  async function failRefresh() {
    feed.available = false;
    await page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Refresh', exact: true }).click();
    await expect(outage).toContainText('approvals');
    await expect(home).not.toContainText('No pending approvals');
    await expect(home).not.toContainText('Nothing waits on you');
    await expect(page.getByTestId('mcp-nav-requests').locator('.otab-count')).toHaveCount(0);
  }
  await expect(home).toContainText('Nothing waits on you');
  await failRefresh();
  feed.available = true;
  feed.rows = rows;
  await outage.getByRole('button', { name: 'Retry' }).click();
  const row = home.getByTestId('mcp-approval');
  const review = row.getByTestId('slack-message-review');
  await expect(review).toContainText('You · T00000001');
  await expect(review).toContainText('#daily');
  await expect(review).toContainText('1.23');
  // The whole message stands above the decision.
  await expect(review).toContainText('review to the end.');
  await expect(row.getByRole('button', { name: 'Approve', exact: true })).toBeVisible();
  await page.screenshot({ path: info.outputPath('desktop-overview.png'), animations: 'disabled' });
  await failRefresh();
  await expect(row).toHaveCount(0);
  await expect(page.getByTestId('mcp-approvals').getByTestId('load-error')).toBeVisible();
  await expect(page.getByTestId('mcp-approvals')).not.toContainText('0 pending');
  expect(writes).toEqual([]);
});
test.describe('Small touch screen', () => {
  test.use({ hasTouch: true, isMobile: true, colorScheme: 'dark', viewport: { width: 320, height: 568 } });
  test('A phone shows the whole Slack message with its decision under it', async ({ page }, info) => {
    const { writes } = await fixture(page);
    await page.goto('/#/mcp/home');
    const row = page.getByTestId('mcp-approval');
    const card = row.getByTestId('slack-message-review');
    await expect(card).toContainText('review to the end.');
    const approve = row.getByRole('button', { name: 'Approve', exact: true });
    await approve.scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, approve, 'Approve');
    await card.getByText('Redacted arguments').scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, card.locator('summary'), 'Redacted arguments');
    await page.screenshot({ path: info.outputPath('phone-overview.png'), animations: 'disabled' });
    expect(writes).toEqual([]);
  });
});
test('Phone search stays above twenty rules, scoped details lead to exact audit and back', async ({
  page,
}, info) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const { audit, writes } = await fixture(page);
  await page.goto('/#/mcp/otto');
  const search = page.getByRole('searchbox', { name: 'Search tools' });
  await expect(search).toBeVisible();
  await expectFullyInViewport(page, search, 'Tool search');
  // The settings for every tool and the rules stay out of the way until asked for.
  await expect(page.getByTestId('mcp-session-attach')).toBeHidden();
  await openEveryTool(page, 'sessions');
  await expect(page.getByTestId('mcp-session-attach')).toBeVisible();
  await page.getByTestId('mcp-tool-pane-body-close').click();
  await expect(page.getByTestId('mcp-session-attach')).toBeHidden();
  const panel = await openAccessRules(page);
  const title = panel.getByRole('button', { name: /Auto-approve.*20 of 20/ });
  await expect(title).toHaveAttribute('aria-expanded', 'true');
  await expectFullyInViewport(page, search, 'Tool search');
  await search.fill('slack_post');
  await page.getByTestId('mcp-tool-details-' + tool).click();
  const dialog = page.getByTestId('mcp-tool-pane-body');
  const cards = dialog.getByTestId('mcp-rule-card');
  await expect(cards).toHaveCount(20);
  await expect(cards.first()).toContainText('Only in Studio');
  await expect(cards.first()).toContainText('channel = #daily');
  await expect(dialog).toContainText('#channel-1');
  await expect(dialog.getByRole('switch', { name: 'As the bot: send without asking' })).not.toBeChecked();
  await page.screenshot({ path: info.outputPath('phone-details.png'), animations: 'disabled' });
  await dialog.getByRole('button', { name: 'Edit rule Daily bot' }).click();
  const editor = page.getByRole('dialog', { name: 'Edit rule' });
  await expect(editor.getByLabel('Name', { exact: true })).toHaveValue('Daily bot');
  await editor.getByRole('button', { name: 'Cancel', exact: true }).click();
  await page.getByTestId('mcp-tool-pane-body-close').click();
  const selected = page.locator('[data-rule-id="rule0"]');
  await expect(selected).toContainText('Bot only');
  await page.screenshot({ path: info.outputPath('phone-rule.png'), animations: 'disabled' });
  await selected.getByRole('button', { name: 'Audit Daily bot' }).click();
  await expect(page.getByRole('button', { name: 'Back to tools' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Remove rule filter Daily bot' })).toBeVisible();
  await expect(page.getByLabel('Filter by tool')).toHaveValue(tool);
  await page.screenshot({ path: info.outputPath('phone-audit.png'), animations: 'disabled' });
  await expect.poll(() => audit.at(-1)?.searchParams.get('rule_id')).toBe('rule0');
  expect(audit.at(-1)?.searchParams.get('tool')).toBe(tool);
  await page.getByRole('button', { name: 'Back to tools' }).click();
  await expect(search).toHaveValue('slack_post');
  await expect(selected).toBeVisible();
  expect(writes).toEqual([]);
});
test('Slack preview creates nothing before explicit confirmation and never approves a call', async ({
  page,
}, info) => {
  await page.setViewportSize({ width: 834, height: 1112 });
  await page.emulateMedia({ colorScheme: 'dark' });
  const { workspace, posts, writes } = await fixture(page);
  await page.goto('/#/mcp/otto');
  await page.getByRole('searchbox', { name: 'Search tools' }).fill('slack_post');
  await page.getByTestId('mcp-tool-details-' + tool).click();
  const dialog = page.getByTestId('mcp-tool-pane-body');
  await dialog.getByText('Check Slack approval rules').click();
  await dialog.getByLabel('Channel', { exact: true }).fill('daily');
  await dialog.getByRole('button', { name: 'Check policy' }).click();
  await expect(dialog).toContainText('sender was omitted');
  await page.screenshot({ path: info.outputPath('tablet-preview.png'), animations: 'disabled' });
  await dialog.getByLabel('Sender', { exact: true }).selectOption('user');
  await expect(dialog.getByText('Allow this bot channel…')).toHaveCount(0);
  await dialog.getByRole('button', { name: 'Check policy' }).click();
  await expect(dialog).toContainText('Your account needs a channel rule');
  await dialog.getByText('Allow this channel as you…').click();
  const personal = page.getByRole('dialog', { name: 'Allow this channel as you?' });
  await expect(personal).toContainText('U00000001 in T00000001');
  await expect(personal).toContainText('C00000001');
  await personal.getByRole('button', { name: 'Cancel' }).click();
  expect(posts).toEqual([]);
  await dialog.getByLabel('Sender', { exact: true }).selectOption('');
  await dialog.getByRole('button', { name: 'Check policy' }).click();
  await dialog.getByText('Allow this bot channel…').click();
  const confirm = page.getByRole('dialog', { name: 'Auto-approve this bot channel?' });
  await expect(confirm).toContainText('C00000001');
  expect(posts).toEqual([]);
  await page.screenshot({ path: info.outputPath('confirm.png'), animations: 'disabled' });
  await confirm.getByRole('button', { name: 'Create rule' }).click();
  await expect.poll(() => posts.length).toBe(1);
  expect(posts[0]).toMatchObject({
    scope: 'workspace',
    workspace_id: workspace,
    target: tool,
    args_match: { slack_bot_channel_id: 'C00000001' },
  });
  await dialog.getByLabel('Sender', { exact: true }).selectOption('user');
  await dialog.getByRole('button', { name: 'Check policy' }).click();
  await dialog.getByText('Allow this channel as you…').click();
  await personal.getByRole('button', { name: 'Create rule' }).click();
  await expect.poll(() => posts.length).toBe(2);
  expect(posts[1]).toMatchObject({
    scope: 'workspace', workspace_id: workspace, target: tool,
    args_match: { team: 'T00000001', slack_member_id: 'U00000001', channel: 'C00000001' },
  });
  expect(writes).toEqual([]);
});
test('Approval review shows full personal thread reply and keeps technical data available', async ({
  page,
}, info) => {
  const { writes } = await fixture(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/mcp/approvals');
  const card = page.getByTestId('slack-message-review');
  await expect(card).toContainText('You · T00000001');
  await expect(card).toContainText('#daily');
  await expect(card).toContainText('1.23');
  await expect(card).toContainText('review to the end.');
  expect(await card.evaluate((el) => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await page.screenshot({ path: info.outputPath('phone-message.png'), animations: 'disabled' });
  await card.getByText('Redacted arguments').click();
  await expect(card.locator('pre')).toContainText('thread_ts');
  await expect(page.getByTestId('mcp-approve-always')).toHaveCount(0);
  await page.getByText('Check Slack approval rules').click();
  await page.getByRole('button', { name: 'Check policy' }).click();
  await page.getByRole('button', { name: 'Allow this channel as you…' }).click();
  const confirm = page.getByRole('dialog', { name: 'Allow this channel as you?' });
  await expect(confirm).toContainText('U00000001 in T00000001');
  await expectFullyInViewport(page, confirm, 'Personal confirmation');
  await page.screenshot({ path: info.outputPath('personal-confirm.png'), animations: 'disabled' });
  await confirm.getByRole('button', { name: 'Cancel' }).click();
  expect(writes).toEqual([]);
});
