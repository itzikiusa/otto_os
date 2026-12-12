import type { McpApproval } from './api/types.ts';

/** These tools support a Slack bot and a personal identity. Only the bot's
 *  calls can use an auto-approve rule from an agent session. */
export function slackBotTool(name: string): boolean {
  const bare = name.replace(/^otto\./, '');
  return bare === 'slack_post_message' || bare === 'slack_react';
}

export function personalSlackTool(name: string): boolean {
  const bare = name.replace(/^otto\./, '');
  return bare === 'slack_mark_unread' || bare === 'set_personal_agent_slack_as_me';
}

/** A mandatory decision cannot be remembered. Keep the Slack argument check
 *  for pending cards from daemons that labelled personal actions dangerous. */
export function canOfferRule(a: McpApproval): boolean {
  if (a.kind !== 'tool_call' || a.status !== 'pending' || a.server_id ||
    !a.tool || a.server_name !== 'otto' || a.risk_label !== 'dangerous') return false;
  // The governed route accepts either an otto. prefix or a bare tool name.
  if (!/^(?:otto\.)?[a-z0-9_]+$/.test(a.tool)) return false;
  if (personalSlackTool(a.tool)) return false;
  if (!slackBotTool(a.tool)) return true;
  try {
    const args: unknown = JSON.parse(a.args_redacted_json);
    return !!args && typeof args === 'object' && !Array.isArray(args) &&
      (!('as' in args) || (typeof args.as === 'string' && args.as.trim() === 'bot'));
  } catch {
    return false;
  }
}
