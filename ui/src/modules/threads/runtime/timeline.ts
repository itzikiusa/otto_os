// What a runtime thread's view derives from its projection (projection.ts).
// Ported from T3 Code (MIT, Copyright (c) 2026 T3 Tools Inc.):
// - packages/client-runtime/src/state/threadRequests.ts
//   (`derivePendingThreadRequests`) — a pending request pairs with the last
//   `approval_request` item naming it, answerable only while `live`;
// - apps/web/src/session-logic.ts (`derivePhase`, `projectedWorkEntry`) —
//   the running phase and the one-line work-log labels;
// - apps/web/src/components/chat/MessagesTimeline.logic.ts + packages/
//   client-runtime/src/work-log/presentation.ts (`summarizeToolGroup`) — tool
//   calls grouped under one summary line, approvals folded into their tool.

import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import type {
  ApprovalDecision,
  ApprovalOption,
  ContextHandoff,
  MessageAttachment,
  ProviderTurn,
  RequestKind,
  RuntimeRequest,
  TurnItem,
} from '../../../lib/api/types';
import { getItemsDelta, getItemsRev, getItemsSubagentRev, type RuntimeProjection } from './projection.ts'; import { getDateTimeFormat } from '../../../lib/intlCache.ts';
import { settingsChangeOf, type SettingsChange } from './settingsChange.ts';
import { perfCount } from '../../../lib/perfCount.ts';
import { keepIfSame, sameItems } from './stableMap.ts';

export interface PendingApproval {
  requestId: string;
  createdAt?: string;
  sentence?: string;
  kind: RequestKind;
  prompt: string | null;
  reason: string | null;
  /** `prompt` folds under "Details" (an app's request: the dock's headline already says what it wants). */
  folded?: boolean;
  options: ApprovalOption[];
  /** False once the provider process is gone (`not_resumable`). */
  canRespond: boolean;
}

export function pendingApprovals(p: RuntimeProjection): PendingApproval[] {
  const pending = p.requests.filter((r) => r.status === 'pending');
  if (pending.length === 0) return [];
  const byReqId = pending.length > 1 ? new Map<string, ApprovalItem>() : null;
  if (byReqId) for (const it of p.items) if (it.type === 'approval_request') byReqId.set(it.request_id, it);
  return pending.map((r) => {
    const approval = byReqId ? byReqId.get(r.id)
      : p.items.findLast((i): i is ApprovalItem => i.type === 'approval_request' && i.request_id === r.id);
    return {
      requestId: r.id, createdAt: r.created_at, kind: r.kind, prompt: approval?.prompt ?? null, reason: approval?.reason ?? null,
      options: (approval?.options ?? []).map((o) => (o.always ? { ...o, decision: 'decline_always' as const } : o)),
      canRespond: r.response_capability.type === 'live',
    };
  });
}

/** The newest turn (by ordinal). */
export function latestTurn(p: RuntimeProjection): ProviderTurn | null {
  let best: ProviderTurn | null = null;
  for (const t of p.turns) if (!best || t.ordinal > best.ordinal) best = t;
  return best;
}

/** A turn is in flight: Stop shows and the composer queues nothing. */
export function isRunning(p: RuntimeProjection): boolean {
  const t = latestTurn(p);
  return t !== null && (t.status === 'pending' || t.status === 'running');
}

type ApprovalItem = Extract<TurnItem, { type: 'approval_request' }>;

/** A work-log item, with the approval that gated it folded in (T3's
 *  TimelineWorkEntryRow: the approval lives on its tool's row). */
export interface WorkEntry {
  item: TurnItem;
  approval?: ApprovalItem;
}

/** One entry, or tool calls that ran at the same time (T3's work-log group). */
export type WorkPart = { kind: 'item'; entry: WorkEntry } | { kind: 'group'; id: string; entries: WorkEntry[] };

/** One timeline row: a chat message, or a run of consecutive work items
 *  (T3's work-log group between messages). */
export type TimelineRow =
  | { kind: 'message'; item: Extract<TurnItem, { type: 'user_message' | 'assistant_message' }> }
  | { kind: 'work'; id: string; parts: WorkPart[] }
  /** A date separator, only in a thread that spans more than one day. */
  | { kind: 'day'; id: string; label: string }
  /** `handoff`: a provider switch ("Context handoff · Claude Code → Codex"). */
  | { kind: 'session'; id: string; handoff?: ContextHandoff }
  /** Subtle divider before an autonomous/reactive agent wakeup turn (`origin === 'agent'`). */
  | { kind: 'agent_turn'; id: string; label: string }
  /** A quiet line where a model / effort / access switch took effect or was refused (settingsChange.ts). */
  | { kind: 'setting'; id: string; change: SettingsChange };

const TOOL_TYPES: ReadonlySet<TurnItem['type']> = new Set(['command_execution', 'dynamic_tool', 'web_search', 'file_change']);
const isTool = (i: TurnItem): boolean => TOOL_TYPES.has(i.type);

/** Tool calls whose run times overlap (started before every earlier member
 *  ended; a running one hasn't ended) form one group. */
function groupParallel(entries: WorkEntry[]): WorkPart[] {
  const parts: WorkPart[] = [];
  let run: WorkEntry[] = [];
  let end = -Infinity;
  const flush = (): void => {
    if (run.length > 1) parts.push({ kind: 'group', id: `group:${run[0].item.id}`, entries: run });
    else if (run.length === 1) parts.push({ kind: 'item', entry: run[0] });
    run = [];
    end = -Infinity;
  };
  for (const e of entries) {
    const start = isTool(e.item) && e.item.started_at ? Date.parse(e.item.started_at) : NaN;
    if (Number.isNaN(start)) {
      flush();
      parts.push({ kind: 'item', entry: e });
      continue;
    }
    if (start >= end) flush();
    run.push(e);
    // A call still running hasn't ended; one that stopped without an end time ended when last updated.
    const live = e.item.status === 'running' || e.item.status === 'pending' || e.item.status === 'waiting';
    end = Math.max(end, Date.parse(e.item.completed_at ?? (live ? '' : e.item.updated_at)) || Infinity);
  }
  flush();
  return parts;
}

const EMPTY_SUBAGENT_CHILDREN: ReadonlyMap<string, TurnItem[]> = new Map();

const childrenMemo = new WeakMap<readonly TurnItem[], Map<string, TurnItem[]>>();

/** A subagent's own activity (items with `parent_item_id`), by card id —
 *  once per items array, shared by the conversation and the tasks list. The
 *  last Map is kept per thread (keyed by its first item), not in one slot
 *  two streaming threads would trade on every flush. */
const lastChildren = new WeakMap<TurnItem, { rev: number; subagentRev: number; map: Map<string, TurnItem[]>; childIds: Set<string> }>();
export function subagentChildren(items: readonly TurnItem[]): Map<string, TurnItem[]> {
  let hit = childrenMemo.get(items);
  if (!hit) {
    const first = items[0], prev = first ? lastChildren.get(first) : undefined, rev = getItemsRev(items), subagentRev = getItemsSubagentRev(items);
    if (prev && prev.subagentRev === subagentRev) { prev.rev = rev; childrenMemo.set(items, prev.map); return prev.map; }
    const delta = getItemsDelta(items);
    if (prev && delta && delta.prevRev === prev.rev) {
      let affects = false;
      for (let i = delta.firstMutatedIdx; i < items.length; i++) if (items[i].parent_item_id || prev.childIds.has(items[i].id)) { affects = true; break; }
      if (!affects) { prev.rev = rev; prev.subagentRev = subagentRev; childrenMemo.set(items, prev.map); return prev.map; }
    }
    const nextMap = keepIfSame(prev?.map, groupSubagentChildren(items), sameItems);
    hit = nextMap;
    if (first) {
      const childIds = prev && nextMap === prev.map ? prev.childIds : new Set([...nextMap.values()].flatMap((l) => l.map((it) => it.id)));
      lastChildren.set(first, { rev, subagentRev, map: nextMap, childIds });
    }
    childrenMemo.set(items, hit);
  }
  return hit;
}

function groupSubagentChildren(items: readonly TurnItem[]): Map<string, TurnItem[]> {
  perfCount('subagentChildren');
  let hasParent = false;
  for (let idx = 0; idx < items.length; idx++) {
    if (items[idx].parent_item_id) {
      hasParent = true;
      break;
    }
  }
  if (!hasParent) return EMPTY_SUBAGENT_CHILDREN as Map<string, TurnItem[]>;
  const out = new Map<string, TurnItem[]>();
  for (const i of items) {
    if (!i.parent_item_id) continue;
    const list = out.get(i.parent_item_id);
    if (list) list.push(i);
    else out.set(i.parent_item_id, [i]);
  }
  return out;
}

/** How a finished turn went, for its status line: `partial` = it answered
 *  but a step failed (Details / Retry), `stopped` = interrupted (neutral, not
 *  an error), `stalled` = the watchdog stopped it, `failed` = terminated with
 *  an error. Null while running or when it simply completed. */
export type TurnOutcome =
  | {
      kind: 'partial';
      failed: TurnItem[];
      retryText: string | null;
      retryAttachments?: MessageAttachment[];
    }
  | {
      kind: 'stopped' | 'stalled' | 'failed';
      retryText?: string;
      retryAttachments?: MessageAttachment[];
    };

export function turnOutcome(p: RuntimeProjection, turn: ProviderTurn | null): TurnOutcome | null {
  if (!turn || turn.status === 'running' || turn.status === 'pending') return null;
  const own = p.items.filter((i) => i.turn_id === turn.id && !i.parent_item_id);
  const first = own.find((i): i is Extract<TurnItem, { type: 'user_message' }> => i.type === 'user_message');
  const retryFields = first
    ? {
        ...(first.text ? { retryText: first.text } : {}),
        ...(first.attachments?.length ? { retryAttachments: first.attachments } : {}),
      }
    : {};
  if (turn.status === 'interrupted' || turn.status === 'cancelled') {
    const kind = own.some((i) => i.id === `${turn.id}:stalled`) ? 'stalled' : 'stopped';
    return { kind, ...retryFields };
  }
  if (turn.status === 'failed') {
    return { kind: 'failed', ...retryFields };
  }
  if (turn.status !== 'completed') return null;
  const answered = own.some((i) => i.type === 'assistant_message' && i.text.trim() !== '');
  // A refused steer has its own retry. Never offer to resend the original prompt for it.
  const failed = own.filter((i) => i.type !== 'user_message' && i.type !== 'system_notice' && !isLostConversation(i) && (i.status === 'failed' || i.type === 'error'));
  if (!answered || failed.length === 0) return null;
  // Retry re-sends the message that started it (none for the agent's own turn).
  return {
    kind: 'partial',
    failed,
    retryText: first ? first.text : null,
    ...(first?.attachments?.length ? { retryAttachments: first.attachments } : {}),
  };
}

/** The provider no longer has this thread's conversation (Claude's "No
 *  conversation found with session ID …" after a restart). Nothing the
 *  person can act on: the daemon starts a fresh conversation on the next
 *  message and says so in its own notice, so the row is not shown. */
export function isLostConversation(item: TurnItem): boolean {
  return item.type === 'error' && /no conversation found/i.test(item.failure.message);
}

/** An error message without raw session / thread ids (UUIDs and ULIDs). */
export function errorText(message: string): string {
  return message
    .replace(/\s*(?:with )?(?:session|thread)(?: id)?:?\s*[0-9a-f]{8}-[0-9a-f-]{27}/gi, '')
    .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi, '…')
    .trim();
}

/** Tool calls that are plumbing, not work (Claude's deferred-tool lookup). */
const HIDDEN_TOOLS: ReadonlySet<string> = new Set(['ToolSearch']);

/** Otto's own tools in words; anything else from an MCP server reads as
 *  "<tool words> (<server>)". */
const OTTO_TOOL_WORDS: Record<string, string> = {
  routine_create: 'Created a routine', routine_update: 'Updated a routine', routine_delete: 'Deleted a routine',
  routine_list: 'Checked its routines', personality_set: 'Changed its personality', instructions_propose: 'Proposed new instructions',
  personal_agent_create: 'Created an agent', personal_agent_delegate: 'Handed work to an agent', personal_agent_list: 'Checked your agents',
  thread_open: 'Opened a thread', thread_message: 'Messaged a thread', thread_read: 'Read a thread',
  search_memory: 'Searched its memory', send_message: 'Sent a message',
};

/** An MCP tool call's server and tool from each provider's spelling:
 *  Claude / Muse `mcp__github__list_pulls`, Codex `github.list_pulls`, grok
 *  `github__list_pulls`, Antigravity `Run mcp_github_list_pulls` (its server
 *  ends at the first `_`). `null` for any other tool. */
export function mcpToolName(name: string): { server: string; tool: string } | null {
  const m =
    /^mcp__([^_]+(?:_[^_]+)*?)__(.+)$/.exec(name) ??
    /^([A-Za-z0-9-]+)__([A-Za-z0-9_-]+)$/.exec(name) ??
    // Not a file name (`README.md` is an ACP tool title, not a server).
    (/\.(?:md|txt|json|[cm]?[jt]sx?|rs|py|go|toml|ya?ml|lock|html?|s?css|sh|svelte|vue|java|kt|swift|gradle|properties|xml|php|cs|c|h|cpp|rb|sql|csv|log|png|jpe?g|pdf)$/i.test(name)
      ? null
      : /^([A-Za-z0-9_-]+)\.([A-Za-z0-9_-]+)$/.exec(name)) ??
    /^(?:Run )?mcp_([A-Za-z0-9-]+)_([A-Za-z0-9_-]+)$/.exec(name);
  return m ? { server: m[1], tool: m[2] } : null;
}

/** A tool's name as people say it: `mcp__otto__otto_routine_create` →
 *  "Created a routine", `mcp__github__list_pulls` → "github · list_pulls"
 *  (every provider's MCP spelling, `mcpToolName`). */
export function toolWords(name: string): string {
  const m = mcpToolName(name);
  if (!m) return name;
  const { server, tool } = m;
  if (server === 'otto') {
    const bare = tool.replace(/^otto_/, '');
    const words = OTTO_TOOL_WORDS[bare] ?? bare.replaceAll('_', ' ');
    return words.charAt(0).toUpperCase() + words.slice(1);
  }
  return `${server} · ${tool}`;
}

type MessageTurnItem = Extract<TurnItem, { type: 'user_message' | 'assistant_message' }>;
type MessageTimelineRow = Extract<TimelineRow, { kind: 'message' }>;
type WorkTimelineRow = Extract<TimelineRow, { kind: 'work' }>;
type SessionTimelineRow = Extract<TimelineRow, { kind: 'session' }>;
type AgentTurnTimelineRow = Extract<TimelineRow, { kind: 'agent_turn' }>;
type DayTimelineRow = Extract<TimelineRow, { kind: 'day' }>;

const messageRowCache = new WeakMap<MessageTurnItem, MessageTimelineRow>();
const workRowCache = new WeakMap<TurnItem, { entries: WorkEntry[]; row: WorkTimelineRow }>();
const workEntriesCache = new WeakMap<WorkTimelineRow, WorkEntry[]>();
const sessionRowCache = new WeakMap<TurnItem, SessionTimelineRow>();
const rowAnchorItem = new WeakMap<TimelineRow, TurnItem>();
const itemDayCache = new WeakMap<TurnItem, { time: number; day: string }>();
const agentTurnRowCache = new Map<string, AgentTurnTimelineRow>();
const dayRowCache = new Map<string, DayTimelineRow>();
const agentTurnsMemo = new WeakMap<readonly ProviderTurn[], Set<string> | null>();

const EMPTY_ROWS: TimelineRow[] = [];

interface TimelineCheckpoint {
  itemCount: number; rawRowCount: number; finalRowCount: number; shownAgentCount: number;
  firstDay: string; lastDay: string; multiDay: boolean;
}
interface TimelineMemo {
  items: readonly TurnItem[]; rev: number; agentTurnIds: Set<string> | null; todayKey: string;
  rawRows: TimelineRow[]; finalRows: TimelineRow[]; shownAgentOrder: string[];
  toolIdxById: Map<string, number>; maxToolIdx: number;
  approvalIdxByToolId: Map<string, number> | null;
  approvalLinkSpans: Array<[number, number]> | null; checkpoints: TimelineCheckpoint[];
}
const lastTimeline = new WeakMap<TurnItem, TimelineMemo>();

function getAgentTurnIds(turns: readonly ProviderTurn[]): Set<string> | null {
  if (turns.length === 0) return null;
  let hit = agentTurnsMemo.get(turns);
  if (hit !== undefined) return hit;
  let ids: Set<string> | null = null;
  for (const t of turns) if (t.origin === 'agent') (ids ??= new Set()).add(t.id);
  agentTurnsMemo.set(turns, ids);
  return ids;
}
const sameStringSet = (a: Set<string> | null, b: Set<string> | null): boolean =>
  a === b || (!!a && !!b && a.size === b.size && [...a].every((k) => b.has(k)));
const isTimelineVisible = (i: TurnItem): boolean =>
  !i.parent_item_id && !isLostConversation(i) && !(i.type === 'dynamic_tool' && HIDDEN_TOOLS.has(i.tool_name));
function getOrCreateDayRow(day: string, time: number, now: Date): DayTimelineRow {
  const label = dayLabel(time, now), cacheKey = `${day}\0${label}`;
  let dayRow = dayRowCache.get(cacheKey);
  if (!dayRow) {
    if (dayRowCache.size >= 256) dayRowCache.clear();
    dayRowCache.set(cacheKey, (dayRow = { kind: 'day', id: `day:${day}`, label }));
  }
  return dayRow;
}
function updateIndexMap(prev: Map<string, number> | null, prevMax: number, startIdx: number, tail: Map<string, number>): { map: Map<string, number>; max: number } {
  if (!prev) { let max = -1; for (const idx of tail.values()) if (idx > max) max = idx; return { map: tail, max }; }
  if (tail.size === 0 && prevMax < startIdx) return { map: prev, max: prevMax };
  const next = new Map<string, number>(); let max = -1;
  for (const [k, idx] of prev) if (idx < startIdx) { next.set(k, idx); if (idx > max) max = idx; }
  for (const [k, idx] of tail) { if (!next.has(k)) next.set(k, idx); if (idx > max) max = idx; }
  return { map: next, max };
}
function crossCutLimit(memo: TimelineMemo, items: readonly TurnItem[], cut: number): number {
  let limit = cut;
  if (memo.approvalLinkSpans) for (const [lo, hi] of memo.approvalLinkSpans) if (lo < cut && hi >= cut && lo < limit) limit = lo;
  for (let i = cut; i < items.length; i++) {
    const it = items[i];
    if (!isTimelineVisible(it)) continue;
    const refIdx = it.type === 'approval_request' && it.tool_item_id ? memo.toolIdxById.get(it.tool_item_id) : isTool(it) ? memo.approvalIdxByToolId?.get(it.id) : undefined;
    if (refIdx !== undefined && refIdx < cut && refIdx < limit) limit = refIdx;
  }
  return limit;
}

/** Flat `WorkEntry[]` for a `work` row, memoized per row object reference. */
export function workRowEntries(row: WorkTimelineRow): WorkEntry[] {
  let flat = workEntriesCache.get(row);
  if (!flat) {
    flat = row.parts.flatMap((part) => (part.kind === 'group' ? part.entries : [part.entry]));
    workEntriesCache.set(row, flat);
  }
  return flat;
}

function getOrCreateWorkRow(workId: string, work: WorkEntry[]): WorkTimelineRow {
  const lead = work[0].item, cached = workRowCache.get(lead);
  if (cached && cached.row.id === workId && cached.entries.length === work.length && cached.entries.every((e, i) => e.item === work[i].item && e.approval === work[i].approval)) return cached.row;
  const row: WorkTimelineRow = { kind: 'work', id: workId, parts: groupParallel(work) };
  workEntriesCache.set(row, work); rowAnchorItem.set(row, lead); workRowCache.set(lead, { entries: work, row });
  return row;
}

export function timelineRows(items: readonly TurnItem[], turns: readonly ProviderTurn[] = []): TimelineRow[] {
  perfCount('timelineRows');
  if (items.length === 0) return [];
  const agentTurnIds = getAgentTurnIds(turns), now = new Date(), todayKey = now.toDateString();
  const rev = getItemsRev(items);
  const firstItem = items[0], memo = lastTimeline.get(firstItem);
  let reuseCp: TimelineCheckpoint | null = null;
  if (memo && memo.todayKey === todayKey && sameStringSet(memo.agentTurnIds, agentTurnIds) && memo.checkpoints.length > 0) {
    const delta = getItemsDelta(items);
    let firstDiff = delta && delta.prevRev === memo.rev ? delta.firstMutatedIdx : Math.min(items.length, memo.items.length);
    if (!delta || delta.prevRev !== memo.rev) {
      for (let i = 0; i < firstDiff; i++) if (items[i] !== memo.items[i]) { firstDiff = i; break; }
    }
    let lo = 0, hi = memo.checkpoints.length - 1, best = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (memo.checkpoints[mid].itemCount <= firstDiff) { best = mid; lo = mid + 1; } else hi = mid - 1;
    }
    while (best >= 0) {
      const cand = memo.checkpoints[best], limit = crossCutLimit(memo, items, cand.itemCount);
      if (limit === cand.itemCount) { reuseCp = cand; break; }
      while (best >= 0 && memo.checkpoints[best].itemCount > limit) best--;
    }
  }

  const startIdx = reuseCp ? reuseCp.itemCount : 0;
  let folded: Map<string, ApprovalItem> | null = null, foldedIds: Set<string> | null = null, hasTailApproval = false, hasTailAgentTurn = false;
  const tailTools = new Map<string, number>(), tailApprovals = new Map<string, number>();
  let tailSpans: Array<[number, number]> | null = null;
  for (let i = startIdx; i < items.length; i++) {
    const it = items[i];
    // Prepending keeps the old first item alive. Release its superseded
    // full timeline instead of retaining a copy for every previous page.
    if (!memo && i > 0) lastTimeline.delete(it);
    if (!isTimelineVisible(it)) continue;
    if (isTool(it) && !tailTools.has(it.id)) tailTools.set(it.id, i);
    else if (it.type === 'approval_request') hasTailApproval = true;
    if (!hasTailAgentTurn && it.turn_id && agentTurnIds?.has(it.turn_id) && it.type !== 'session_boundary') hasTailAgentTurn = true;
  }
  if (hasTailApproval) {
    folded = new Map(); foldedIds = new Set();
    for (let i = startIdx; i < items.length; i++) {
      const cand = items[i];
      if (!isTimelineVisible(cand) || cand.type !== 'approval_request' || !cand.tool_item_id) continue;
      if (!tailApprovals.has(cand.tool_item_id)) tailApprovals.set(cand.tool_item_id, i);
      const tIdx = tailTools.get(cand.tool_item_id);
      if (tIdx !== undefined) {
        folded.set(cand.tool_item_id, cand); foldedIds.add(cand.id);
        (tailSpans ??= []).push(i < tIdx ? [i, tIdx] : [tIdx, i]);
      }
    }
  }
  const prefixRawLen = reuseCp ? reuseCp.rawRowCount : 0, prefixFinalLen = reuseCp ? reuseCp.finalRowCount : 0, alreadyMultiDay = Boolean(reuseCp?.multiDay);
  const shownAgentOrder: string[] = reuseCp ? memo!.shownAgentOrder : [];
  if (reuseCp) shownAgentOrder.length = reuseCp.shownAgentCount;
  const shownAgentTurns = hasTailAgentTurn ? new Set(shownAgentOrder) : null;
  const checkpoints: TimelineCheckpoint[] = reuseCp ? memo!.checkpoints : [];
  if (reuseCp) { let keep = checkpoints.length; while (keep > 0 && checkpoints[keep - 1].itemCount > reuseCp.itemCount) keep--; checkpoints.length = keep; }
  const { map: toolIdxById, max: maxToolIdx } = updateIndexMap(reuseCp ? memo!.toolIdxById : null, reuseCp ? memo!.maxToolIdx : -1, startIdx, tailTools);
  let approvalIdxByToolId: Map<string, number> | null = reuseCp ? memo!.approvalIdxByToolId : null;
  if (tailApprovals.size > 0 || (approvalIdxByToolId && reuseCp)) {
    const nextA = new Map<string, number>();
    if (approvalIdxByToolId) for (const [k, idx] of approvalIdxByToolId) if (idx < startIdx) nextA.set(k, idx);
    for (const [k, idx] of tailApprovals) if (!nextA.has(k)) nextA.set(k, idx);
    approvalIdxByToolId = nextA.size > 0 ? nextA : null;
  }
  let approvalLinkSpans: Array<[number, number]> | null = reuseCp ? memo!.approvalLinkSpans : null;
  if (tailSpans || (approvalLinkSpans && reuseCp)) {
    const kept = approvalLinkSpans ? approvalLinkSpans.filter(([, hi]) => hi < startIdx) : [];
    if (tailSpans) kept.push(...tailSpans);
    approvalLinkSpans = kept.length > 0 ? kept : null;
  }
  let firstDay = reuseCp ? reuseCp.firstDay : '', lastDay = reuseCp ? reuseCp.lastDay : '', multiDay = alreadyMultiDay, promotedToMultiDay = false;
  const tailRawRows: TimelineRow[] = [], tailFinalRows: TimelineRow[] = alreadyMultiDay ? [] : tailRawRows;

  const trackRowDay = (row: TimelineRow): void => {
    const anchor = rowAnchorItem.get(row), info = anchor ? cachedItemDay(anchor) : null, day = info?.day ?? '';
    if (!multiDay) { if (day) { if (!firstDay) firstDay = lastDay = day; else if (day !== firstDay) { multiDay = true; promotedToMultiDay = true; } } return; }
    if (!promotedToMultiDay) { if (day && day !== lastDay) { lastDay = day; tailFinalRows.push(getOrCreateDayRow(day, info!.time, now)); } tailFinalRows.push(row); }
  };
  const pushCheckpoint = (itemCount: number): void => {
    const rawRowCount = prefixRawLen + tailRawRows.length;
    checkpoints.push({ itemCount, rawRowCount, finalRowCount: multiDay && !promotedToMultiDay ? prefixFinalLen + tailFinalRows.length : rawRowCount, shownAgentCount: shownAgentOrder.length, firstDay, lastDay, multiDay });
  };
  const pushRow = (row: TimelineRow): void => { if (!alreadyMultiDay) tailRawRows.push(row); trackRowDay(row); };

  let work: WorkEntry[] = [], workId = '';
  const flush = (): void => { if (work.length) pushRow(getOrCreateWorkRow(workId, work)); work = []; };
  for (let i = startIdx; i < items.length; i++) {
    const item = items[i];
    if (!isTimelineVisible(item)) continue;
    if (item.turn_id && shownAgentTurns && agentTurnIds?.has(item.turn_id) && !shownAgentTurns.has(item.turn_id) && item.type !== 'session_boundary') {
      shownAgentTurns.add(item.turn_id); shownAgentOrder.push(item.turn_id); flush();
      const divId = `agent-turn:${item.turn_id}`;
      let divRow = agentTurnRowCache.get(divId);
      if (!divRow) { if (agentTurnRowCache.size >= 512) agentTurnRowCache.clear(); agentTurnRowCache.set(divId, (divRow = { kind: 'agent_turn', id: divId, label: 'Background update' })); }
      pushRow(divRow);
    }
    if (item.type === 'session_boundary') {
      flush();
      let sRow = sessionRowCache.get(item);
      if (!sRow) { sRow = { kind: 'session', id: item.id, ...(item.handoff ? { handoff: item.handoff } : {}) }; rowAnchorItem.set(sRow, item); sessionRowCache.set(item, sRow); }
      pushRow(sRow); pushCheckpoint(i + 1);
    } else if (item.type === 'user_message' || item.type === 'assistant_message') {
      flush();
      let mRow = messageRowCache.get(item);
      if (!mRow) { mRow = { kind: 'message', item }; rowAnchorItem.set(mRow, item); messageRowCache.set(item, mRow); }
      pushRow(mRow); pushCheckpoint(i + 1);
    } else if (settingsChangeOf(item)) {
      flush();
      pushRow({ kind: 'setting', id: item.id, change: settingsChangeOf(item)! }); pushCheckpoint(i + 1);
    } else if (!foldedIds?.has(item.id)) {
      if (!work.length) workId = item.id;
      work.push({ item, approval: folded?.get(item.id) });
    }
  }
  flush();

  let rawRows: TimelineRow[], finalRows: TimelineRow[];
  if (promotedToMultiDay) {
    const fullRaw = reuseCp ? memo!.rawRows.slice(0, prefixRawLen) : [];
    for (let i = 0; i < tailRawRows.length; i++) fullRaw.push(tailRawRows[i]);
    finalRows = withDays(fullRaw, items, now); rawRows = EMPTY_ROWS;
    let curFinalIdx = 0, curDay = '', cpIdx = 0;
    for (let rawIdx = 0; rawIdx < fullRaw.length && cpIdx < checkpoints.length; rawIdx++) {
      const r = fullRaw[rawIdx];
      while (curFinalIdx < finalRows.length && finalRows[curFinalIdx] !== r) curFinalIdx++;
      if (curFinalIdx < finalRows.length) curFinalIdx++;
      const a = rowAnchorItem.get(r);
      if (a) { const d = cachedItemDay(a).day; if (d) curDay = d; }
      while (cpIdx < checkpoints.length && checkpoints[cpIdx].rawRowCount === rawIdx + 1) {
        checkpoints[cpIdx] = { ...checkpoints[cpIdx], finalRowCount: curFinalIdx, lastDay: curDay, multiDay: true };
        cpIdx++;
      }
    }
  } else if (reuseCp) {
    const prevFinal = memo!.finalRows;
    let same = prevFinal.length === prefixFinalLen + tailFinalRows.length;
    for (let i = 0; same && i < tailFinalRows.length; i++) if (prevFinal[prefixFinalLen + i] !== tailFinalRows[i]) same = false;
    if (same) finalRows = prevFinal;
    else {
      finalRows = prevFinal.slice(0, prefixFinalLen);
      for (let i = 0; i < tailFinalRows.length; i++) finalRows.push(tailFinalRows[i]);
    }
    rawRows = alreadyMultiDay ? EMPTY_ROWS : finalRows;
  } else {
    finalRows = tailFinalRows; rawRows = multiDay ? EMPTY_ROWS : finalRows;
  }
  lastTimeline.set(firstItem, { items, rev, agentTurnIds, todayKey, rawRows, finalRows, shownAgentOrder, toolIdxById, maxToolIdx, approvalIdxByToolId, approvalLinkSpans, checkpoints });
  return finalRows;
}

const itemTime = (i: TurnItem): number => Date.parse(i.started_at ?? i.updated_at);
const dayKey = (ms: number): string => new Date(ms).toDateString();

function cachedItemDay(i: TurnItem): { time: number; day: string } {
  let hit = itemDayCache.get(i);
  if (!hit) {
    const time = itemTime(i);
    hit = { time, day: Number.isFinite(time) ? dayKey(time) : '' };
    itemDayCache.set(i, hit);
  }
  return hit;
}

const DAY_LABEL_FMT = getDateTimeFormat(undefined, { weekday: 'short', month: 'short', day: 'numeric' });
const DAY_LABEL_YEAR_FMT = getDateTimeFormat(undefined, { weekday: 'short', month: 'short', day: 'numeric', year: 'numeric' });
/** "Today", "Yesterday", "Wed, Nov 4" (a past year adds it: "Mon, Dec 29, 2025"). */
export function dayLabel(ms: number, now: Date = new Date()): string {
  const d = new Date(ms);
  if (d.toDateString() === now.toDateString()) return 'Today';
  const y = new Date(now);
  y.setDate(now.getDate() - 1);
  if (d.toDateString() === y.toDateString()) return 'Yesterday';
  return (d.getFullYear() !== now.getFullYear() ? DAY_LABEL_YEAR_FMT : DAY_LABEL_FMT).format(d);
}

/** Date separators before the first row of each day — only when the thread
 *  spans more than one calendar day (a one-day chat stays uncluttered). */
function withDays(rows: TimelineRow[], _items: readonly TurnItem[], now: Date = new Date()): TimelineRow[] {
  let firstDay = '';
  let multiDay = false;
  for (let i = 0; i < rows.length; i++) {
    const anchor = rowAnchorItem.get(rows[i]);
    if (!anchor) continue;
    const { day } = cachedItemDay(anchor);
    if (!day) continue;
    if (!firstDay) firstDay = day;
    else if (day !== firstDay) {
      multiDay = true;
      break;
    }
  }
  if (!multiDay) return rows;
  const out: TimelineRow[] = [];
  let last = '';
  for (const r of rows) {
    const anchor = rowAnchorItem.get(r);
    if (anchor) {
      const { time, day } = cachedItemDay(anchor);
      if (day && day !== last) {
        last = day;
        const label = dayLabel(time, now);
        const cacheKey = `${last}\0${label}`;
        let dayRow = dayRowCache.get(cacheKey);
        if (!dayRow) {
          if (dayRowCache.size >= 256) dayRowCache.clear();
          dayRow = { kind: 'day', id: `day:${last}`, label };
          dayRowCache.set(cacheKey, dayRow);
        }
        out.push(dayRow);
      }
    }
    out.push(r);
  }
  return out;
}

/** Who a framed message came from — an agent's feed turn (`[Message from
 *  Scheduled · Brief (t-1)]: body`), a linked thread (`[Message from
 *  thread "Fix CI" (claude, id …). Answer it with …]\n\nbody`), or a child
 *  thread's answer woken into its parent (`[Reply from subagent "Fix CI"
 *  (codex, id …): its turn finished. …]\n\nbody`, otto-agent-protocol
 *  runtime/children.rs `wake_text`; `reply: true`; stored history may
 *  still read `[Reply from thread …]` / `[Opened by thread …]`), or a
 *  subagent's task (`[Subagent task from thread "Fix CI" (…). …]`). The header is the whole
 *  first line, so a `]` in a title does not end it early. Null for a message
 *  the user typed. */
export function messageAttribution(text: string): { from: string; body: string; reply?: true; task?: true } | null {
  const thread = /^\[(Message from thread|Opened by thread|Subagent task from thread|Reply from thread|Reply from subagent) "(.*?)" \([^\n]*\]\s*\n\n?([\s\S]*)$/.exec(text);
  if (thread) {
    const kind = thread[1].startsWith('Reply from') ? { reply: true as const } : thread[1] === 'Message from thread' ? {} : { task: true as const };
    return { from: thread[2] || 'the parent thread', body: thread[3], ...kind };
  }
  const feed = /^\[Message from ([^\]]+?)(?: \([^()\]]*\))?\]: ([\s\S]*)$/.exec(text);
  return feed ? { from: feed[1], body: feed[2] } : null;
}

/** The daemon handing a finished routine's report to its agent
 *  (`[Message from Scheduled · Brief (t)]: Otto: "Brief" ran …`). The result
 *  card above already shows the run, and the agent's reply is the brief, so
 *  the chat hides this context message. */
export function isRunHandoff(text: string): boolean {
  const a = messageAttribution(text);
  return !!a && a.body.startsWith('Otto: "');
}

/** T3's `summarizeToolGroup` sentence: "Ran 2 commands and searched the web 3 times". */
export function groupSummary(entries: readonly WorkEntry[]): string {
  const counts = new Map<string, number>();
  for (const { item } of entries) {
    const key =
      item.type === 'web_search' && /fetch/i.test(item.title ?? '') ? 'fetch' : item.type;
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  const labels = [...counts].map(([k, n]) => {
    const s = (one: string, many: string): string => (n === 1 ? one : many);
    switch (k) {
      case 'command_execution':
        return `Ran ${n} ${s('command', 'commands')}`;
      case 'file_change':
        return `Edited ${n} ${s('file', 'files')}`;
      case 'web_search':
        return `Searched the web ${n} ${s('time', 'times')}`;
      case 'fetch':
        return `Fetched ${n} web ${s('page', 'pages')}`;
      default:
        return `Used ${n} ${s('tool', 'tools')}`;
    }
  });
  const parts = labels.map((l, i) => (i === 0 ? l : l.charAt(0).toLowerCase() + l.slice(1)));
  return parts.length < 3 ? parts.join(' and ') : `${parts.slice(0, -1).join(', ')}, and ${parts.at(-1)}`;
}

const decisionLabels: Record<ApprovalDecision, string> = {
  accept: 'Allowed once', accept_for_session: 'Allowed for this thread', accept_always: 'Always allowed',
  decline: 'Denied', decline_always: 'Always denied', cancel: 'Denied and stopped',
};

/** The recorded permission decision, independent of the tool result. */
export function approvalOutcome(item: ApprovalItem, request: RuntimeRequest | undefined, agent: string): string | null {
  const reason = item.cancel_reason ?? request?.cancel_reason;
  if (item.status === 'cancelled' || request?.status === 'cancelled') {
    if (reason === 'agent') return `Withdrawn by ${agent}`;
    if (reason === 'interrupt') return 'Canceled when the turn stopped';
    return reason === 'closed' ? 'Canceled when the thread closed' : 'Canceled';
  }
  if (request?.status === 'expired') return 'Expired';
  return request?.decision ? decisionLabels[request.decision] ?? null : null;
}

/** A failed tool's error text (`error` on tool items). */
export function toolError(item: TurnItem): string | null {
  return 'error' in item && typeof item.error === 'string' && item.error ? plainToolError(item.error) : null;
}

/** A tool error in words: a governance refusal (`{"decision":"denied",
 *  "reason":…}`) reads "Not allowed: <reason>", a JSON error its message;
 *  anything else as is (session ids stripped). */
export function plainToolError(raw: string): string {
  const t = raw.trim();
  if (t.startsWith('{')) {
    try {
      const v = safeJsonParseObject<Record<string, unknown>>(t, {});
      const reason = [v.reason, v.message, v.error].find((x): x is string => typeof x === 'string' && x.trim() !== '');
      if (v.decision === 'denied') return `Not allowed${reason ? `: ${errorText(reason)}` : ''}`;
      if (reason) return errorText(reason);
    } catch {
      /* not JSON — fall through */
    }
  }
  return errorText(t);
}

/** A personal agent's run result posted into its chat: the daemon ends the
 *  notice with ` [otto-run:<id>]` (personal_agent_feed.rs `run_post`) so the
 *  chat can open that run's report. Null for any other notice. */
export interface RunNotice {
  text: string;
  runId: string;
  outcome: 'ok' | 'failed' | 'stopped';
}
export function runNoticeOf(message: string): RunNotice | null {
  const m = /\s*\[otto-run:([A-Za-z0-9_-]+)\]\s*$/.exec(message);
  if (!m) return null;
  const text = message.slice(0, m.index).trim();
  const outcome = /\swas stopped(\s·|$)/.test(text) ? 'stopped' : /\sfailed(\s·|$)/.test(text) ? 'failed' : 'ok';
  return { text, runId: m[1], outcome };
}

/** T3's one-line work-log label (`projectedWorkEntry`). */
export function workLabel(item: TurnItem): string {
  const title = item.title?.trim() || null;
  switch (item.type) {
    case 'reasoning': return title ?? 'Thinking';
    case 'command_execution': return item.input || title || 'Ran command';
    case 'file_change': return title ?? `Changed ${item.file_name}`;
    case 'web_search': return title ?? (item.patterns?.length ? `Searched ${item.patterns.join(', ')}` : 'Searched the web');
    case 'dynamic_tool': return toolWords(title ?? item.tool_name);
    case 'todo_list': {
      const done = item.steps.filter((s) => s.status === 'completed').length;
      const current = item.steps.find((s) => s.status === 'running') ?? item.steps.find((s) => s.status === 'pending');
      return `Tasks ${done}/${item.steps.length}${current ? ` · ${current.text}` : ''}`;
    }
    case 'approval_request': return title ?? item.prompt ?? 'Approval requested';
    case 'system_notice': return (runNoticeOf(item.message)?.text ?? item.message).replace(/(^|\s)#{1,6}\s+/g, '$1');
    case 'subagent': return title ?? item.description ?? item.subagent_type ?? 'Subagent';
    case 'error': return item.failure.class === 'usage_limit' ? 'Usage limit reached' : title || 'Provider error';
    default: return title ?? item.type.replaceAll('_', ' ');
  }
}

/** What an Otto session/thread tool call points at, for the quick link under
 *  its row: the thread `otto.thread_open` opened (or `open_session`, which a
 *  thread's agent is given as a linked thread), the peer a
 *  `thread_message` / `thread_read` spoke to, or the terminal session an
 *  `open_session` from elsewhere started. Null for anything else. */
export interface OpenedTarget {
  kind: 'thread' | 'session';
  id: string;
}

const ULID = /"id"\s*:\s*"([0-9A-HJKMNP-TV-Z]{26})"/;

export function openedTarget(item: TurnItem): OpenedTarget | null {
  if (item.type !== 'dynamic_tool' || item.error) return null;
  const tool = item.tool_name.replace(/^.*otto[._]/, '');
  const input = (item.input && typeof item.input === 'object' ? item.input : {}) as Record<string, unknown>;
  const str = (v: unknown): string | null => (typeof v === 'string' && v ? v : null);
  if (tool === 'thread_message') return idOr(str(input.to_session_id), 'thread');
  if (tool === 'thread_read') return idOr(str(input.peer_session_id), 'thread');
  if (tool !== 'thread_open' && tool !== 'open_session') return null;
  const id = item.output?.match(ULID)?.[1] ?? null;
  // A runtime thread's row carries `access_mode`; a terminal session's doesn't.
  const kind = tool === 'thread_open' || item.output?.includes('"access_mode"') ? 'thread' : 'session';
  return idOr(id, kind);
}

const idOr = (id: string | null, kind: OpenedTarget['kind']): OpenedTarget | null => (id ? { kind, id } : null);
const SHORT_CLOCK_FMT = getDateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
const pad2 = (n: number): string => String(n).padStart(2, '0');
const fmtLocalDate = (d: Date): string => `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
const fmtLocalClockSec = (d: Date): string => `${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
const fmtLocalDateTime = (d: Date): string => `${fmtLocalDate(d)} ${fmtLocalClockSec(d)}`;

/** "820ms", "14s", "2m 14s", "1h 3m". */
export function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return '';
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const s = Math.floor(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  return m < 60 ? `${m}m ${s % 60}s` : `${Math.floor(m / 60)}h ${m % 60}m`;
}

/** Local short `HH:mm` clock for message rows, or `""` when invalid/absent. */
export function formatMessageClock(iso: string | null | undefined): string {
  if (!iso) return '';
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? '' : SHORT_CLOCK_FMT.format(d);
}

/** Full local date + seconds tooltip for sent, streaming, and settled messages. */
export function formatMessageTooltip(startedAt: string | null | undefined, completedAt?: string | null, streaming?: boolean): string {
  const start = startedAt ? new Date(startedAt) : null, startOk = start !== null && !Number.isNaN(start.getTime());
  const end = completedAt ? new Date(completedAt) : null, endOk = end !== null && !Number.isNaN(end.getTime());
  if (streaming) { const d = startOk ? start! : endOk ? end! : null; return d ? `Streaming since ${fmtLocalClockSec(d)}` : ''; }
  if (completedAt !== undefined) {
    if (startOk && endOk) {
      const elapsedMs = end!.getTime() - start!.getTime();
      const span = Number.isFinite(elapsedMs) && elapsedMs >= 1000 ? formatDuration(elapsedMs) : '';
      return `Started ${fmtLocalClockSec(start!)} · Completed ${fmtLocalClockSec(end!)}${span ? ` (${span})` : ''} · ${fmtLocalDate(end!)}`;
    }
    if (endOk) return `Completed ${fmtLocalDateTime(end!)}`;
    return startOk ? `Started ${fmtLocalDateTime(start!)}` : '';
  }
  return startOk ? `Sent ${fmtLocalDateTime(start!)}` : '';
}
