import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mcpApprovalResponse, validateMcpApprovalFixture } from '../e2e/mcp-fixture-contract.ts';
import { asPersonTeam } from '../src/lib/mcpApprovals.ts';
import { slackMessage } from '../src/lib/slackMessage.ts';
import type { McpApproval } from '../src/lib/api/types/mcp.ts';

const tool = 'otto.slack_post_message';
const catalog = {
  tools: [
    { name: tool, category: 'Channels', description: 'Post a Slack message', enabled: false, mutating: true },
  ],
};
const text = 'Line one\n' + '語'.repeat(39000) + ' — end';
const args = { workspace_id: 'demo', as: 'user', team: 'T1', channel: '#daily', thread_ts: '1.23', text };
const card: McpApproval = {
  id: 'a',
  workspace_id: 'demo',
  server_id: null,
  server_name: 'otto',
  tool,
  title: 'Slack post',
  kind: 'tool_call',
  risk_label: 'sensitive',
  status: 'pending',
  requested_by: 'fixture',
  requested_by_kind: 'mcp_server',
  detail: `Personal posts require consent. Post to Slack AS YOU in Slack workspace 'T1' in '#daily' (thread 1.23): ${text}`,
  args_redacted_json: JSON.stringify(args),
  decided_by: null,
  decision_note: null,
  created_at: '2026-01-01T00:00:00Z',
  decided_at: null,
  consumed_at: null,
  expires_at: null,
};
test('MCP walkthroughs reject gaps before mounting the generic fallback', () => {
  assert.deepEqual(mcpApprovalResponse('http://fixture/approvals?status=pending', [card]), [card]);
  assert.deepEqual(mcpApprovalResponse('http://fixture/approvals?paged=true', [card]), {
    rows: [card],
    next_offset: 1,
    has_more: false,
  });
  assert.equal(validateMcpApprovalFixture(catalog, card).name, tool);
  for (const defect of [
    { tool: 'otto.slack.post_message' },
    { workspace_id: undefined },
    { requested_by: null },
    { decided_at: undefined },
    { args_redacted_json: '{}' },
    { risk_label: 'dangerous' },
    { args_redacted_json: JSON.stringify({ ...args, team: undefined }) },
    { args_redacted_json: JSON.stringify({ ...args, workspace_id: undefined }) },
  ])
    assert.throws(() => validateMcpApprovalFixture(catalog, { ...card, ...defect }), /MCP fixture gap/);
});
test('Slack approval preserves the full thread reply, sender, reason and destination', () => {
  assert.deepEqual(slackMessage(card), {
    sender: 'You · T1',
    channel: '#daily',
    thread: '1.23',
    text,
    reason: 'Personal posts require consent.',
  });
  const bot = {
    ...card,
    args_redacted_json: JSON.stringify({ channel: '#daily', text: 'hello' }),
    detail: "Post to Slack as the workspace's Slack bot in '#daily': hello",
  };
  assert.equal(slackMessage(bot)?.sender, 'Workspace bot');
  assert.equal(slackMessage({ ...bot, detail: 'Another server format' }), null);
  assert.equal(slackMessage({ ...bot, server_id: 'external' }), null);
  assert.equal(slackMessage({ ...bot, args_redacted_json: 'broken' }), null);
});
test('only a post or reaction as the person offers the as-you permission', () => {
  const as = (args: object, name = tool) => asPersonTeam({ ...card, tool: name, args_redacted_json: JSON.stringify(args) });
  assert.equal(as(args), 'T1');
  assert.equal(as({ ...args, as: ' me ' }, 'slack_react'), 'T1');
  assert.equal(as({ ...args, as: 'bot' }), null);
  assert.equal(as({ ...args, as: undefined }), null);
  assert.equal(as({ ...args, team: undefined }), null);
  assert.equal(as(args, 'otto.slack_upload_file'), null);
  assert.equal(as(args, 'otto.slack_mark_unread'), null);
  assert.equal(asPersonTeam({ ...card, args_redacted_json: 'broken' }), null);
});
