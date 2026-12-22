import { safeJsonParse, safeJsonParseObject } from './safeJson.ts';
import type { McpApproval, McpUpdateWorkflowResult } from './api/types.ts';

/** Dual-identity tools. General approval rules cover only the bot. */
export function slackBotTool(name: string): boolean {
  const bare = name.replace(/^otto\./, '');
  return bare === 'slack_post_message' || bare === 'slack_react';
}

export function personalSlackTool(name: string): boolean {
  const bare = name.replace(/^otto\./, '');
  return bare === 'slack_upload_file' || bare === 'slack_mark_unread' || bare === 'set_personal_agent_slack_as_me';
}

/** The Slack team of a post or reaction that acts AS THE PERSON (the daemon
 *  resolved it before asking); null for the bot and every other tool. */
export function asPersonTeam(a: McpApproval): string | null {
  if (!a.tool || !slackBotTool(a.tool)) return null;
  const args = safeJsonParseObject<Record<string, unknown>>(a.args_redacted_json, {});
  const as = typeof args.as === 'string' ? args.as.trim() : '';
  return (as === 'user' || as === 'me') && typeof args.team === 'string' && args.team ? args.team : null;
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
    const args: unknown = safeJsonParse<unknown>(a.args_redacted_json, null);
    return !!args && typeof args === 'object' && !Array.isArray(args) &&
      (!('as' in args) || (typeof args.as === 'string' && args.as.trim() === 'bot'));
  } catch {
    return false;
  }
}

// Only the built-in tool has a server-computed diff in the detail. Preserve
// any policy explanation before it. Older cards use the plain text fallback.
export function workflowApproval(a: McpApproval) {
  if (a.kind !== 'tool_call' || a.server_id || a.server_name !== 'otto' ||
      a.tool?.replace(/^otto\./, '') !== 'update_workflow' || !a.detail) return null;
  const start = a.detail.indexOf('{');
  if (start < 0) return null;
  try {
    const diff = safeJsonParseObject<Record<string, unknown>>(a.detail.slice(start), {}) as unknown as McpUpdateWorkflowResult;
    if (diff.saved || !diff.preview_hash || !Array.isArray(diff.changes) || !diff.changes.length) return null;
    return { message: a.detail.slice(0, start).trim(), diff };
  } catch {
    return null;
  }
}
