// Pure timeline insights adapters connecting live RuntimeProjection data to:
// - OT-03.12: toolAccessDiff.ts (`compareConsecutiveTurnToolAccess`)
// - OT-03.16: attachmentAudit.ts (`auditTurnAttachments`)
// - OT-03.18: threadSplit.ts (`planConversationSplit`, `buildSplitThreadSeed`)

import type { ProviderTurn, RuntimeAccessMode, RuntimeRequest, TurnItem } from '../../../lib/api/types.ts';
import {
  auditTurnAttachments,
  type AttachmentAuditReport,
  type ProviderToolReadSignal,
  type SentAttachmentMeta,
} from './attachmentAudit.ts';
import {
  compareConsecutiveTurnToolAccess,
  type ConsecutiveTurnAccessDiff,
  type ToolAccessMode,
  type TurnToolAccessSnapshot,
  type TurnToolCallRecord,
} from './toolAccessDiff.ts';
import {
  buildSplitThreadSeed,
  planConversationSplit,
  type ConversationSplitPlan,
  type SplittableTurn,
  type SplitThreadSeed,
} from '../threadSplit.ts';

const READ_TOOL_NAME_RE = /(?:^|[_.:/-])(?:read|open|view|inspect|cat|attachment|file_read|get_file|load_file|read_file)(?:$|[_.:/-])/i;

/** OT-03.16: Derive per-user-message attachment audit reports from the live
 *  thread's attachments and provider tool-read signals, correlating each
 *  attachment strictly with its owning turn / attachment ID and never treating
 *  command-input filename mentions as proof of reading. */
export function deriveAttachmentAuditByItemId(
  threadId: string,
  provider: string,
  items: readonly TurnItem[],
): Map<string, AttachmentAuditReport> {
  const out = new Map<string, AttachmentAuditReport>();
  const readSignals: ProviderToolReadSignal[] = [];

  // Assign deterministic 1-based turn ordinals in appearance order.
  const turnOrdinalById = new Map<string, number>();
  const ensureTurnOrdinal = (turnId: string | null | undefined): number | undefined => {
    if (!turnId) return undefined;
    let ord = turnOrdinalById.get(turnId);
    if (ord === undefined) {
      ord = turnOrdinalById.size + 1;
      turnOrdinalById.set(turnId, ord);
    }
    return ord;
  };
  for (const it of items) ensureTurnOrdinal(it.turn_id ?? (it.type === 'user_message' ? it.id : null));

  for (const it of items) {
    const turnId = it.turn_id ?? '';
    const turnOrdinal = ensureTurnOrdinal(turnId);
    if (it.type === 'dynamic_tool') {
      if (it.status === 'failed' || it.error) continue;
      const input = it.input && typeof it.input === 'object' ? (it.input as Record<string, unknown>) : null;
      const argPath = input && typeof input.path === 'string' ? input.path
        : input && typeof input.file_path === 'string' ? input.file_path
        : input && typeof input.file === 'string' ? input.file : null;
      const openedId = input && typeof input.attachment_id === 'string' ? input.attachment_id : null;
      const isReadTool = READ_TOOL_NAME_RE.test(it.tool_name);
      if (!openedId && (!isReadTool || !argPath)) continue;
      readSignals.push({
        threadId,
        turnId,
        turnOrdinal,
        toolName: it.tool_name,
        targetPath: argPath,
        openedAttachmentId: openedId,
        isExplicitRead: true,
      });
    }
  }

  // Collect all sent attachments across turns in order so same-name attachments
  // on later turns are audited independently without inheriting turn-1 reads.
  const allAttachments: { itemId: string; meta: SentAttachmentMeta }[] = [];
  for (const it of items) {
    if (it.type !== 'user_message' || !it.attachments?.length) continue;
    const tid = it.turn_id ?? it.id;
    const tOrd = ensureTurnOrdinal(tid);
    it.attachments.forEach((att, idx) => {
      allAttachments.push({
        itemId: it.id,
        meta: {
          id: att.id || `${it.id}-att-${idx}`,
          name: att.name || `attachment-${idx + 1}`,
          mime: att.mime || 'application/octet-stream',
          turnId: tid,
          turnOrdinal: tOrd,
          pathHint: att.name || null,
        },
      });
    });
  }

  if (allAttachments.length === 0) return out;

  const fullReport = auditTurnAttachments({
    threadId,
    provider,
    attachments: allAttachments.map((a) => a.meta),
    readSignals,
  });

  // Partition rows back per user_message itemId.
  const rowsByItemId = new Map<string, AttachmentAuditReport['rows']>();
  allAttachments.forEach((entry, idx) => {
    const row = fullReport.rows[idx];
    if (!row) return;
    let list = rowsByItemId.get(entry.itemId);
    if (!list) {
      list = [];
      rowsByItemId.set(entry.itemId, list);
    }
    list.push(row);
  });

  for (const [itemId, rows] of rowsByItemId) {
    const unopenedCount = rows.filter((r) => r.status === 'unopened').length;
    const summary = !fullReport.providerSupportsInspection
      ? null
      : unopenedCount === 0
        ? null
        : unopenedCount === 1
          ? `1 attachment was never opened by ${provider}`
          : `${unopenedCount} attachments were never opened by ${provider}`;
    out.set(itemId, {
      threadId,
      provider,
      providerSupportsInspection: fullReport.providerSupportsInspection,
      rows,
      unopenedCount,
      summary,
    });
  }

  return out;
}

const PERMISSION_DENIAL_RE = /permission\s+denied|not\s+allowed|forbidden|declined|policy\s+blocked|sandbox\s+denied|approval\s+(?:denied|declined|rejected)|access\s+denied|operation\s+not\s+permitted/i;

function classifyToolOutcome(item: TurnItem): TurnToolCallRecord['outcome'] {
  if (item.status === 'failed') {
    const errText = ('error' in item && typeof item.error === 'string' ? item.error : '').trim();
    // Distinguish permission/policy denial from an authorized command or tool
    // that simply exited nonzero (e.g. a failing test run) (OT-03.12).
    return PERMISSION_DENIAL_RE.test(errText) ? 'denied' : 'failed';
  }
  if (item.status === 'cancelled' || item.status === 'interrupted') {
    // User interruption is not a permission denial.
    return 'failed';
  }
  return 'allowed';
}

/** OT-03.12: Derive consecutive-turn tool access comparisons keyed by `toTurnId`
 *  from observed turn tool calls and access modes in `threadId`. */
export function deriveToolAccessDiffByTurnId(
  threadId: string,
  defaultMode: RuntimeAccessMode | string | null | undefined,
  items: readonly TurnItem[],
  turns: readonly ProviderTurn[],
  requests: readonly RuntimeRequest[] = [],
): Map<string, ConsecutiveTurnAccessDiff> {
  const out = new Map<string, ConsecutiveTurnAccessDiff>();
  if (turns.length < 2) return out;

  const decisions = new Map(requests.map((r) => [r.id, r.decision]));
  const callsByTurn = new Map<string, TurnToolCallRecord[]>();
  for (const it of items) {
    const tid = it.turn_id;
    if (!tid) continue;
    let rec: TurnToolCallRecord | null = null;
    if (it.type === 'command_execution') {
      rec = { toolName: 'command', outcome: classifyToolOutcome(it), category: 'exec' };
    } else if (it.type === 'file_change') {
      rec = { toolName: 'edit_file', outcome: classifyToolOutcome(it), category: 'write' };
    } else if (it.type === 'dynamic_tool') {
      rec = { toolName: it.tool_name, outcome: classifyToolOutcome(it), category: 'mcp' };
    } else if (it.type === 'web_search') {
      rec = { toolName: 'web_search', outcome: classifyToolOutcome(it), category: 'network' };
    } else if (it.type === 'approval_request' && it.status !== 'pending') {
      const decision = decisions.get(it.request_id);
      const kind = it.request_kind;
      rec = {
        toolName: kind === 'file_change' ? 'edit_file' : kind === 'command' ? 'command' : kind,
        outcome: decision === 'decline' || decision === 'decline_always' ? 'denied'
          : decision === 'cancel' ? 'blocked' : classifyToolOutcome(it),
        category: kind === 'file_change' ? 'write' : kind === 'command' ? 'exec' : 'read',
      };
    }
    if (!rec) continue;
    let list = callsByTurn.get(tid);
    if (!list) {
      list = [];
      callsByTurn.set(tid, list);
    }
    list.push(rec);
  }

  let runningMode: ToolAccessMode = (defaultMode as ToolAccessMode) || 'approval-required';
  const snapshots: TurnToolAccessSnapshot[] = turns.map((turn, idx) => {
    const explicitMode = turn.input?.access_mode;
    if (explicitMode) runningMode = explicitMode;
    return {
      threadId,
      turnId: turn.id,
      turnNumber: turn.ordinal ?? idx + 1,
      accessMode: runningMode,
      calls: callsByTurn.get(turn.id) ?? [],
    };
  });

  for (const diff of compareConsecutiveTurnToolAccess(threadId, snapshots)) {
    out.set(diff.toTurnId, diff);
  }
  return out;
}

/** OT-03.18: Convert runtime timeline items into `SplittableTurn[]` and build a
 *  validated split plan + sibling thread seed for the selected message/turn. */
export function buildRuntimeSplitPlan(params: {
  sourceThreadId: string;
  sourceTitle: string;
  items: readonly TurnItem[];
  turns: readonly ProviderTurn[];
  selectedItemId: string;
}): { plan: ConversationSplitPlan; seed: SplitThreadSeed | null } {
  const inFlightTurnIds = new Set(
    params.turns
      .filter((t) => t.status === 'running' || t.status === 'pending')
      .map((t) => t.id),
  );
  const splittable: SplittableTurn[] = [];
  let ord = 0;
  for (const it of params.items) {
    if (it.parent_item_id) continue;
    if (it.type !== 'user_message' && it.type !== 'assistant_message') continue;
    ord++;
    const inFlight = Boolean(
      (it.turn_id && inFlightTurnIds.has(it.turn_id)) ||
      (it.type === 'assistant_message' && it.streaming) ||
      it.status === 'running' ||
      it.status === 'pending',
    );
    splittable.push({
      id: it.id,
      threadId: params.sourceThreadId,
      ordinal: ord,
      role: it.type === 'user_message' ? 'user' : 'assistant',
      text: it.text,
      inFlight,
      createdAt: it.started_at ?? it.updated_at ?? null,
    });
  }

  // Select the clicked message plus its immediately paired response/question in the same turn.
  const clicked = params.items.find((i) => i.id === params.selectedItemId);
  const selectedIds = new Set<string>([params.selectedItemId]);
  if (clicked?.turn_id) {
    for (const it of params.items) {
      if (it.turn_id === clicked.turn_id && (it.type === 'user_message' || it.type === 'assistant_message')) {
        selectedIds.add(it.id);
      }
    }
  }

  const plan = planConversationSplit({
    sourceThreadId: params.sourceThreadId,
    sourceTitle: params.sourceTitle,
    turns: splittable,
    selectedTurnIds: [...selectedIds],
  });
  return { plan, seed: buildSplitThreadSeed(plan) };
}
