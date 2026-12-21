// What a runtime thread is waiting on the person for — a pending approval, a
// question form or a private secret request — as ONE ordered list the
// attention dock (RuntimeAttentionDock.svelte) steps through, directly above
// the composer. The live answer controls exist once, in the dock; the
// timeline keeps the historical row. Pure (unit/threadsAttentionDock.test.ts).
import type { ApprovalDecision, ApprovalOption, McpApproval, RequestKind, RuntimeRequest } from '../../../lib/api/types.ts';
import { askSentence, MCP_ASK } from './mcpAsks.ts';

export type AttentionKind = 'approval' | 'question' | 'secret';

/** OT-03.27: Explicit origin classification so keyboard users can distinguish
 *  the active thread's own agent, delegated child threads, and MCP servers. */
export type AttentionOrigin = 'agent' | 'child' | 'mcp';

export interface AttentionItem {
  kind: AttentionKind;
  /** The request id (`runtime_requests` id, or the secret's `request_id`). */
  id: string;
  /** When the agent asked (ISO), or null when unknown (a secret). */
  at: string | null;
  /** Approvals: the request kind (command, file_change …). */
  requestKind?: RequestKind;
  /** An MCP approval card (`mcpAsks.ts`): what it wants, as the headline. */
  sentence?: string;
  /** OT-03.27: Origin of this approval/request (`agent` | `child` | `mcp`). */
  origin?: AttentionOrigin;
  /** Owning thread ID (parent or child) so sibling thread focus switches stay safe. */
  threadId?: string | null;
  /** Child thread display title when `origin === 'child'`. */
  childTitle?: string | null;
}

export interface ChildAttentionInput {
  id: string;
  childThreadId: string;
  childTitle: string;
  created_at: string | null;
  kind?: RequestKind;
  sentence?: string;
}

export function classifyAttentionOrigin(item: Pick<AttentionItem, 'id' | 'origin' | 'requestKind' | 'sentence' | 'childTitle'>): AttentionOrigin {
  if (item.origin) return item.origin;
  if (item.id.startsWith(MCP_ASK) || item.requestKind === 'mcp_elicitation') return 'mcp';
  if (item.childTitle) return 'child';
  return 'agent';
}

export function attentionOriginLabel(origin: AttentionOrigin): string {
  if (origin === 'mcp') return 'MCP';
  if (origin === 'child') return 'Child agent';
  return 'Agent';
}

export function attentionKeyboardAnnouncement(
  item: AttentionItem,
  agent: string,
  index: number,
  total: number,
): string {
  const origin = classifyAttentionOrigin(item);
  const source = origin === 'child' && item.childTitle
    ? `Child agent ${item.childTitle}`
    : origin === 'mcp'
      ? 'MCP request'
      : `Agent ${agent}`;
  const headline = attentionHeadline(item, origin === 'child' && item.childTitle ? item.childTitle : agent);
  return `${source} (${index + 1} of ${total}): ${headline}`;
}

/** Everything pending, in the order it should be answered: a secret first
 *  (it blocks a tool call outright), then approvals and questions oldest
 *  first — the agent asked them in that order. */
export function attentionItems(
  requests: readonly Pick<RuntimeRequest, 'id' | 'kind' | 'status' | 'created_at' | 'response_capability'>[],
  secret: { request_id: string } | null,
  mcp: readonly Pick<McpApproval, 'id' | 'created_at' | 'kind' | 'server_id' | 'server_name' | 'tool' | 'title'>[] = [],
  children: readonly ChildAttentionInput[] = [],
): AttentionItem[] {
  const out: AttentionItem[] = mcp.map((a) => ({
    kind: 'approval',
    id: MCP_ASK + a.id,
    at: a.created_at,
    requestKind: 'permission',
    sentence: askSentence(a),
    origin: 'mcp',
  }));
  for (const ch of children) {
    out.push({
      kind: ch.kind === 'question' ? 'question' : 'approval',
      id: `child:${ch.childThreadId}:${ch.id}`,
      at: ch.created_at ?? null,
      requestKind: ch.kind ?? 'permission',
      sentence: ch.sentence,
      origin: 'child',
      threadId: ch.childThreadId,
      childTitle: ch.childTitle,
    });
  }
  for (const r of requests) {
    if (r.status !== 'pending') continue;
    if (r.kind === 'question') {
      // A question that can no longer be answered (agent gone) is not shown as a form.
      if (r.response_capability.type !== 'live') continue;
      out.push({ kind: 'question', id: r.id, at: r.created_at ?? null, origin: 'agent' });
    } else {
      out.push({
        kind: 'approval',
        id: r.id,
        at: r.created_at ?? null,
        requestKind: r.kind,
        origin: r.kind === 'mcp_elicitation' ? 'mcp' : 'agent',
      });
    }
  }
  if (out.length > 1) {
    const keyed = out.map((item, idx) => ({ item, idx, ts: item.at ? (Date.parse(item.at) || Infinity) : Infinity }));
    keyed.sort((a, b) => (a.ts - b.ts) || (a.idx - b.idx));
    // Keep child clarifications in dependency/manual priority order within
    // their chronological slots. Approvals and parent questions retain theirs.
    const childQuestions = out.filter((item) => item.origin === 'child' && item.kind === 'question');
    let next = 0;
    for (let i = 0; i < keyed.length; i++) {
      const { item } = keyed[i];
      out[i] = item.origin === 'child' && item.kind === 'question' ? childQuestions[next++] : item;
    }
  }
  return secret ? [{ kind: 'secret', id: secret.request_id, at: null, origin: 'agent' }, ...out] : out;
}

/** Which item the dock shows: the one the person picked while it is still
 *  pending, else the first. -1 when nothing waits. */
export function currentIndex(items: readonly AttentionItem[], picked: string | null): number {
  if (items.length === 0) return -1;
  const at = picked ? items.findIndex((i) => i.id === picked) : -1;
  return at >= 0 ? at : 0;
}

/** The id one step forward / back (wrapping), for the dock's ‹ › stepper. */
export function stepId(items: readonly AttentionItem[], picked: string | null, delta: 1 | -1): string | null {
  const at = currentIndex(items, picked);
  if (at < 0) return null;
  return items[(at + delta + items.length) % items.length].id;
}

const VERBS: Record<RequestKind, string> = {
  command: 'run',
  file_change: 'change',
  file_read: 'read',
  permission: 'use',
  mcp_elicitation: 'access',
  question: 'ask',
};

/** The dock's one-line headline: "Codex wants to run" (the target shows next
 *  to it in mono), "Claude asks" or "Claude asks for a secret". */
export function attentionHeadline(item: AttentionItem, agent: string): string {
  if (item.kind === 'secret') return `${agent} asks for a secret`;
  if (item.kind === 'question') return `${agent} asks`;
  if (item.sentence) return item.sentence;
  return `${agent} wants to ${VERBS[item.requestKind ?? 'permission']}`;
}

/** The follow pill's words when the reader is scrolled away from a request. */
export function attentionPillText(items: readonly AttentionItem[]): string | null {
  if (items.length === 0) return null;
  return items.some((i) => i.kind !== 'approval') ? 'Needs your answer' : 'Approval needed';
}

/** What a key press does in the dock. Keys only answer when they cannot be
 *  typing: the composer is empty, or focus is on the dock's own buttons. A
 *  question form takes ⌘↵ / Ctrl+↵ as "Send answer" from anywhere inside it. */
export type DockKeyAction = 'accept' | 'decline' | 'send' | 'next' | 'prev' | 'first' | 'last' | 'jump-agent' | 'jump-child' | 'jump-mcp' | null;

export interface DockKeyEvent {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  isComposing?: boolean;
}

export function dockKeyAction(
  e: DockKeyEvent,
  ctx: { kind: AttentionKind | null; composerEmpty: boolean; inDock: boolean; inTextField: boolean; count: number },
): DockKeyAction {
  if (!ctx.kind || e.isComposing || e.altKey) return null;
  const mod = e.metaKey || e.ctrlKey;
  if (ctx.kind === 'question') {
    if (ctx.inDock && mod && e.key === 'Enter') return 'send';
    if (ctx.inDock && !ctx.inTextField && !mod && ctx.count > 1) {
      if (e.key === '1') return 'jump-agent';
      if (e.key === '2') return 'jump-child';
      if (e.key === '3') return 'jump-mcp';
    }
    return null;
  }
  if (ctx.kind !== 'approval') return null;
  // Never while the person is typing: from the composer only when it is
  // empty, inside the dock only from its buttons.
  if (ctx.inDock ? ctx.inTextField : !ctx.composerEmpty) return null;
  if (mod && !e.shiftKey && e.key === 'Enter') return 'accept';
  if (mod && !e.shiftKey && e.key === 'Backspace') return 'decline';
  if (ctx.inDock && !mod && ctx.count > 1) {
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') return 'next';
    if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') return 'prev';
    if (e.key === 'Home') return 'first';
    if (e.key === 'End') return 'last';
    if (e.key === '1') return 'jump-agent';
    if (e.key === '2') return 'jump-child';
    if (e.key === '3') return 'jump-mcp';
  }
  return null;
}

/** Jump to the next pending approval matching `origin` (wrapping around). */
export function nextItemIdByOrigin(
  items: readonly AttentionItem[],
  picked: string | null,
  origin: AttentionOrigin,
): string | null {
  if (items.length === 0) return null;
  const start = currentIndex(items, picked);
  for (let offset = 1; offset <= items.length; offset++) {
    const candidate = items[(start + offset) % items.length];
    if (classifyAttentionOrigin(candidate) === origin) return candidate.id;
  }
  return null;
}

/** Counts of pending dock items broken down by origin (Agent / Child / MCP). */
export function attentionOriginCounts(items: readonly AttentionItem[]): Record<AttentionOrigin, number> {
  const counts: Record<AttentionOrigin, number> = { agent: 0, child: 0, mcp: 0 };
  for (const item of items) counts[classifyAttentionOrigin(item)]++;
  return counts;
}

/** The decision a keyboard answer sends: the agent's own accept / decline
 *  option when it offers one, else the plain decision (the row's defaults). */
export function keyDecision(options: readonly ApprovalOption[], action: 'accept' | 'decline'): ApprovalDecision | null {
  if (options.length === 0) return action;
  return options.some((o) => o.decision === action) ? action : null;
}

/** "⌘↵" on a Mac, "Ctrl+↵" elsewhere — the dock's keyboard hints. */
export function keyHint(action: 'accept' | 'decline' | 'send', mac: boolean): string {
  const mod = mac ? '⌘' : 'Ctrl+';
  return `${mod}${action === 'decline' ? '⌫' : '↵'}`;
}
