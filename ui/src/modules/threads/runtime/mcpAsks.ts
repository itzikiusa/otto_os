import { safeJsonParseResult } from '../../../lib/safeJson.ts';
import { getCollator } from '../../../lib/intlCache.ts';
// An approval-gated MCP call from a thread's own agent — an `otto.*` tool
// or a governed server's tool waiting on an `mcp_approvals` card — as a
// request of the thread's attention dock: answered there, and the waiting
// call then runs (it holds for `GOVERNED_WAIT_SECS`; only an unanswered card
// falls back to "resubmit after approval"). Pure (unit/threadsMcpAsks.test.ts);
// the live list is `mcpAsks.svelte.ts`.
import type { ApprovalDecision, McpApproval } from '../../../lib/api/types.ts';
import { canOfferRule } from '../../../lib/mcpApprovals.ts';
import type { PendingApproval } from './timeline.ts';

/** Dock ids of MCP asks carry this prefix (never a `runtime_requests` id). */
export const MCP_ASK = 'mcp:';

export const isMcpAsk = (id: string): boolean => id.startsWith(MCP_ASK);

const MCP_ASK_COLLATOR = getCollator();

/** This thread's pending cards, oldest first. */
export function threadAsks(all: readonly McpApproval[], sessionId: string): McpApproval[] {
  return all
    .filter((a) => a.status === 'pending' && a.requested_by_session_id === sessionId)
    .sort((a, b) => MCP_ASK_COLLATOR.compare(a.created_at, b.created_at));
}

const bare = (tool: string): string => tool.replace(/^otto\./, '');

/** "otto · create_pr", "github · create_issue". */
export function askTool(a: Pick<McpApproval, 'server_name' | 'tool' | 'title'>): string {
  return a.tool ? `${a.server_name ?? 'MCP'} · ${bare(a.tool)}` : a.title;
}

/** Name the actual action for common outward writes. Keep the original
 *  server and tool name for unfamiliar or external tools. */
export function askSentence(a: Pick<McpApproval, 'kind' | 'server_id' | 'server_name' | 'tool' | 'title'>): string {
  if (a.kind === 'human_ask') return `${a.server_name ?? 'MCP'} asks: ${a.title}`;
  if (!a.server_id && a.server_name === 'otto' && a.tool) {
    switch (bare(a.tool)) {
      case 'slack_post_message': return 'Otto needs approval to post to Slack';
      case 'slack_upload_file': return 'Upload file to Slack?';
      case 'slack_react': return 'Otto needs approval to react in Slack';
      case 'slack_mark_unread': return 'Otto needs approval to mark Slack messages unread';
      case 'create_pr': return 'Otto needs approval to open a pull request';
      case 'merge_pr': return 'Otto needs approval to merge a pull request';
      case 'comment_pr': return 'Otto needs approval to comment on a pull request';
    }
  }
  return a.tool ? `${askTool(a)} wants to ${bare(a.tool).replace(/[_.]+/g, ' ')}` : a.title;
}

/** The arguments in full — the card's redacted copy, pretty-printed: the
 *  person approves what they can read (the block scrolls, height-capped). */
export function argsText(json: string): string | null {
  const raw = json.trim();
  if (!raw || raw === '{}' || raw === 'null') return null;
  const parsed = safeJsonParseResult(raw);
  return parsed.ok ? JSON.stringify(parsed.value, null, 2) : raw;
}

/** The dock row for a card. "Always" (a workspace auto-approve rule) is
 *  offered only where one can apply: an `otto.*` tool that is not in the
 *  irreversible tier, in a workspace, for an MCP admin. */
export function askAsPending(a: McpApproval, opts: { canDecide: boolean; always: boolean }): PendingApproval {
  const options: PendingApproval['options'] = [
    { decision: 'decline', label: 'Deny' },
    { decision: 'accept', label: 'Allow once' },
  ];
  if (opts.always) options.push({ decision: 'accept_always', label: 'Always allow in this workspace' });
  return {
    requestId: MCP_ASK + a.id,
    createdAt: a.created_at,
    sentence: askSentence(a),
    kind: 'permission',
    // The dock's headline says what it wants (`askSentence`); the arguments sit behind Details.
    folded: true,
    prompt: argsText(a.args_redacted_json),
    reason: a.detail,
    options,
    canRespond: opts.canDecide,
  };
}

/** Whether "Always" can be offered for this card (see {@link askAsPending}). */
export function canAlways(a: McpApproval, reversible: ReadonlySet<string>, isAdmin: boolean): boolean {
  return isAdmin && !!a.workspace_id && !!a.tool && canOfferRule(a) && reversible.has(bare(a.tool));
}

/** What an answer does: approve (after adding the rule, for "Always") or deny. */
export function askDecision(d: ApprovalDecision): { approved: boolean; always: boolean } {
  return { approved: d !== 'decline' && d !== 'cancel', always: d === 'accept_always' };
}
