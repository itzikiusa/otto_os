import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { McpApproval } from '../../lib/api/types';

/** Only carry the bound destination across. Never reuse the approval, server
 * digest or redacted comment. The caller must submit for a fresh review. */
export function replacementDraft(approval: McpApproval, workspace: string, root: string, path: string) {
  if (approval.status !== 'pending' || approval.workspace_id !== workspace ||
    !['slack_upload_file', 'otto.slack_upload_file'].includes(approval.tool ?? '')) return null;
  if (!root.startsWith('/') || !path.startsWith(root.replace(/\/+$/, '') + '/') || /[\p{Cc}\p{Cf}]/u.test(path)
    || path.split('/').some(s => s === '.' || s === '..') || path.endsWith('/')) return null;
  const args = safeJsonParseObject<Record<string, unknown> | null>(approval.args_redacted_json, null);
  if (args?.workspace_id !== workspace || typeof args.path !== 'string' || args.path === path
    || typeof args.channel !== 'string' || !/^[CDGUW][A-Z0-9]+$/.test(args.channel)
    || typeof args.team !== 'string' || !/^T[A-Z0-9]+$/.test(args.team)
    || typeof args.slack_member_id !== 'string' || !/^[UW][A-Z0-9]+$/.test(args.slack_member_id)
    || (args.thread_ts != null && (typeof args.thread_ts !== 'string' || !/^\d+\.\d+$/.test(args.thread_ts)))) return null;
  return {
    sender: args.slack_member_id,
    tool: 'otto.slack_upload_file',
    arguments: {
      workspace_id: workspace, team: args.team, channel: args.channel,
      ...(args.thread_ts ? {thread_ts: args.thread_ts} : {}), as: 'user', path,
    },
  };
}

/** Never replace text, image or context already owned by the chat, including
 * while the composer recovers its existing draft from the daemon. */
export function stageReplacement(
  request: {agent: string; workspace: string; chat: string; text: string},
  owner: {agent: string; workspace: string; chat: string},
  draft: {text: string; images: readonly unknown[]; context: readonly unknown[]; pendingAttachments?: number;
    sending: boolean; recovered: boolean; restoringTurn?: boolean; reopening: boolean; provider: string | null;
    freshContext: boolean; accountId: string | null},
): boolean {
  if (!request.chat || owner.agent !== request.agent || owner.workspace !== request.workspace || owner.chat !== request.chat
    || !draft.recovered || draft.sending || draft.reopening || draft.restoringTurn || draft.pendingAttachments
    || draft.text || draft.images.length || draft.context.length || draft.provider || draft.freshContext || draft.accountId !== null) return false;
  draft.text = request.text;
  return true;
}
