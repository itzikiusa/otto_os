import { safeJsonParseResult } from './safeJson.ts';
import type { McpApproval } from './api/types.ts';

/** Review posts even if their redacted arguments can no longer be parsed. */
export function isSlackPost(a: McpApproval): boolean {
  return a.kind === 'tool_call' && !a.server_id && a.server_name === 'otto' &&
    a.tool?.replace(/^otto\./, '') === 'slack_post_message';
}

/** Only split the known server format when the copy agrees exactly with the
 * redacted arguments. If the format changes or message text was redacted,
 * show the original review detail, including its entire proposed message. */
export function slackMessage(a: McpApproval) {
  if (!isSlackPost(a)) return null;
  let args: Record<string, unknown>;
  const parsed = safeJsonParseResult(a.args_redacted_json);
  if (!parsed.ok || !parsed.value || typeof parsed.value !== 'object' || Array.isArray(parsed.value)) return null;
  args = parsed.value as Record<string, unknown>;
  if (
    !args ||
    typeof args.channel !== 'string' ||
    typeof args.text !== 'string' ||
    (args.as != null && typeof args.as !== 'string')
  )
    return null;
  const sender = args.as?.trim() || 'bot';
  if (!['me', 'user', 'bot'].includes(sender)) return null;
  const bot = sender === 'bot';
  const team = typeof args.team === 'string' ? args.team : '';
  const thread = typeof args.thread_ts === 'string' ? args.thread_ts : '';
  const suffix = ` in '${args.channel}'${thread ? ` (thread ${thread})` : ''}: ${args.text}`;
  if (a.detail && !a.detail.endsWith(suffix)) return null;
  const prefix = a.detail?.slice(0, -suffix.length) ?? '';
  const pos = prefix.lastIndexOf('Post to Slack ');
  const identity = prefix.slice(pos + 'Post to Slack '.length);
  const expected = bot
    ? /^as the workspace['’]s Slack bot$/.test(identity)
    : identity === (team ? `AS YOU in Slack workspace '${team}'` : 'AS YOU in your default Slack workspace');
  if (a.detail && (pos < 0 || !expected)) return null;
  const reason =
    prefix.slice(0, pos).trim() || (bot ? '' : 'Posting as you requires approval. Bot rules do not apply.');
  return {
    sender: bot ? 'Workspace bot' : `You · ${team || 'default Slack workspace'}`,
    channel: args.channel,
    thread,
    text: args.text,
    reason,
  };
}
