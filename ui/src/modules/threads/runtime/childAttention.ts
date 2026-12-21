// Pure helpers bridging child thread approvals & clarification questions into
// the unified RuntimeAttentionDock (OT-03.27) and dependency-based clarification
// prioritization (OT-03.09).

import type { RuntimeRequest, RuntimeSession } from '../../../lib/api/types.ts';
import type { ChildAttentionInput } from './attentionDock.ts';
import {
  prioritizeClarifications,
  type ClarificationPriorityPlan,
  type ClarificationRequestNode,
} from './clarificationPriority.ts';
import type { RuntimeProjection } from './projection.ts';
import { pendingApprovals, type PendingApproval } from './timeline.ts';

export interface ChildAttentionEntry {
  dockId: string;
  childId: string;
  childTitle: string;
  rawRequestId: string;
  kind: 'approval' | 'question';
  approval: PendingApproval | null;
  question: RuntimeRequest | null;
}

export interface CollectedChildAttention {
  inputs: ChildAttentionInput[];
  approvalsByDockId: Map<string, PendingApproval>;
  questionsByDockId: Map<string, { childId: string; childTitle: string; question: RuntimeRequest }>;
  entries: ChildAttentionEntry[];
  clarificationNodes: ClarificationRequestNode[];
  clarificationPlan: ClarificationPriorityPlan;
}

/** Parse a composite child dock ID (`child:<childThreadId>:<rawRequestId>`). */
export function parseChildAttentionId(
  dockId: string,
): { childId: string; rawRequestId: string } | null {
  if (!dockId.startsWith('child:')) return null;
  const rest = dockId.slice('child:'.length);
  const sep = rest.indexOf(':');
  if (sep <= 0 || sep >= rest.length - 1) return null;
  return {
    childId: rest.slice(0, sep),
    rawRequestId: rest.slice(sep + 1),
  };
}

/** Return comma-joined waiting child IDs for a parent thread, excluding council
 *  comparison peers when the comparison grid already renders them side-by-side. */
export function waitingChildIdsKey(opts: {
  sessionId: string;
  session: Pick<RuntimeSession, 'meta'> | null | undefined;
  children: readonly Pick<RuntimeSession, 'id' | 'status' | 'meta'>[];
  paneIds: readonly string[];
  getSession: (id: string) => Pick<RuntimeSession, 'meta'> | null | undefined;
  councilOf: (s: Pick<RuntimeSession, 'meta'> | null | undefined) => { id: string; role?: string } | null;
  hasMcpWaiting: (childId: string) => boolean;
}): string {
  const group = opts.councilOf(opts.session)?.id;
  const comparing = group && opts.paneIds.length > 1 && opts.paneIds.includes(opts.sessionId) &&
    opts.paneIds.every((id) => opts.councilOf(opts.getSession(id))?.id === group) ? group : null;
  return opts.children
    .filter((k) => (!comparing || opts.councilOf(k)?.role !== 'seat' || opts.councilOf(k)?.id !== comparing) && (k.status === 'awaiting_permission' || opts.hasMcpWaiting(k.id)))
    .map((k) => k.id)
    .join(',');
}

/** Extract dependency request IDs from a child session's metadata or question
 *  context so parent clarification ranking reflects real task dependencies. */
function extractChildQuestionDependencies(
  child: Pick<RuntimeSession, 'id' | 'meta'>,
  question: RuntimeRequest,
  requestIdsByChildId: ReadonlyMap<string, string>,
): { dependsOn: string[]; blockedTaskIds: string[] } {
  const dependsOn = new Set<string>();
  const blockedTaskIds = new Set<string>();
  const meta = child.meta as Record<string, unknown> | null | undefined;
  const rawDeps = meta?.depends_on ?? meta?.blocked_by ?? meta?.prerequisite_threads;
  if (Array.isArray(rawDeps)) {
    for (const d of rawDeps) {
      if (typeof d !== 'string') continue;
      const mapped = requestIdsByChildId.get(d);
      if (mapped && mapped !== question.id) dependsOn.add(mapped);
      else if (d !== question.id && d !== child.id) dependsOn.add(d);
    }
  }
  const rawBlocks = meta?.blocks_tasks ?? meta?.downstream_tasks;
  if (Array.isArray(rawBlocks)) {
    for (const b of rawBlocks) {
      if (typeof b === 'string' && b.trim()) blockedTaskIds.add(b.trim());
    }
  }
  // Also recognize explicit "blocked by <childId>" or "depends on <id>" hints in question text.
  const text = `${question.question_title ?? ''} ${question.questions?.map((q) => q.prompt).join(' ') ?? ''}`;
  for (const [otherChildId, otherReqId] of requestIdsByChildId) {
    if (otherChildId === child.id || otherReqId === question.id) continue;
    if (text.includes(otherChildId) && /\b(?:depends?\s+on|waiting\s+(?:for|on)|blocked\s+by|after)\b/i.test(text)) {
      dependsOn.add(otherReqId);
    }
  }
  return { dependsOn: [...dependsOn], blockedTaskIds: [...blockedTaskIds] };
}

/** Collect all pending approvals and questions across waiting child threads,
 *  ready for both `attentionItems(..., children)` (OT-03.27) and
 *  `prioritizeClarifications(...)` (OT-03.09). */
export function collectChildAttention(opts: {
  parentSessionId: string;
  children: readonly Pick<RuntimeSession, 'id' | 'title' | 'status' | 'meta'>[];
  projections: Readonly<Record<string, RuntimeProjection | undefined>>;
  mcpRowsFor: (childId: string) => readonly PendingApproval[];
  escalated: boolean;
  manualClarificationOrder?: readonly string[];
}): CollectedChildAttention {
  const inputs: ChildAttentionInput[] = [];
  const approvalsByDockId = new Map<string, PendingApproval>();
  const questionsByDockId = new Map<string, { childId: string; childTitle: string; question: RuntimeRequest }>();
  const entries: ChildAttentionEntry[] = [];

  // First pass: collect pending questions per child so cross-child dependencies can resolve.
  const pendingQuestionsByChild: { child: Pick<RuntimeSession, 'id' | 'title' | 'status' | 'meta'>; question: RuntimeRequest }[] = [];
  const firstQuestionIdByChild = new Map<string, string>();

  for (const child of opts.children) {
    const mcpRows = opts.mcpRowsFor(child.id);
    for (const approval of mcpRows) {
      const dockId = `child:${child.id}:${approval.requestId}`;
      const rekeyed: PendingApproval = { ...approval, requestId: dockId };
      approvalsByDockId.set(dockId, rekeyed);
      inputs.push({
        id: approval.requestId,
        childThreadId: child.id,
        childTitle: child.title,
        created_at: approval.createdAt ?? null,
        kind: approval.kind,
        sentence: `${child.title}: ${approval.sentence ?? 'Approval needed'}`,
      });
      entries.push({
        dockId,
        childId: child.id,
        childTitle: child.title,
        rawRequestId: approval.requestId,
        kind: 'approval',
        approval: rekeyed,
        question: null,
      });
    }

    const proj = opts.projections[child.id];
    if (!proj) continue;

    for (const approval of pendingApprovals(proj)) {
      if (approval.kind === 'question') continue;
      const dockId = `child:${child.id}:${approval.requestId}`;
      const rekeyed: PendingApproval = { ...approval, requestId: dockId };
      approvalsByDockId.set(dockId, rekeyed);
      inputs.push({
        id: approval.requestId,
        childThreadId: child.id,
        childTitle: child.title,
        created_at: approval.createdAt ?? null,
        kind: approval.kind,
        sentence: `${child.title} wants permission`,
      });
      entries.push({
        dockId,
        childId: child.id,
        childTitle: child.title,
        rawRequestId: approval.requestId,
        kind: 'approval',
        approval: rekeyed,
        question: null,
      });
    }

    const questions = proj.requests.filter(
      (r) => r.status === 'pending' && r.kind === 'question' && r.response_capability.type === 'live' && (opts.escalated || r.for_person),
    );
    for (const q of questions) {
      if (!firstQuestionIdByChild.has(child.id)) firstQuestionIdByChild.set(child.id, q.id);
      pendingQuestionsByChild.push({ child, question: q });
    }
  }

  const clarificationNodes: ClarificationRequestNode[] = pendingQuestionsByChild.map(({ child, question }) => {
    const { dependsOn, blockedTaskIds } = extractChildQuestionDependencies(child, question, firstQuestionIdByChild);
    const label = question.question_title || question.questions?.[0]?.prompt || 'Clarification needed';
    return {
      id: question.id,
      parentThreadId: opts.parentSessionId,
      childThreadId: child.id,
      childTitle: child.title,
      question: label,
      createdAt: question.created_at ?? new Date(0).toISOString(),
      dependsOn,
      blockedTaskIds,
      status: 'pending',
    };
  });

  const clarificationPlan = prioritizeClarifications(opts.parentSessionId, clarificationNodes, {
    manualOrder: opts.manualClarificationOrder,
  });

  // Add prioritized child questions into the dock in ranked order so root blockers surface first.
  const questionLookup = new Map(pendingQuestionsByChild.map((p) => [p.question.id, p] as const));
  for (const ranked of clarificationPlan.ordered) {
    const pair = questionLookup.get(ranked.request.id);
    if (!pair) continue;
    const { child, question } = pair;
    const dockId = `child:${child.id}:${question.id}`;
    questionsByDockId.set(dockId, { childId: child.id, childTitle: child.title, question });
    inputs.push({
      id: question.id,
      childThreadId: child.id,
      childTitle: child.title,
      created_at: question.created_at ?? null,
      kind: 'question',
      sentence: `${child.title} asks (${ranked.priorityBadge})`,
    });
    entries.push({
      dockId,
      childId: child.id,
      childTitle: child.title,
      rawRequestId: question.id,
      kind: 'question',
      approval: null,
      question,
    });
  }

  return {
    inputs,
    approvalsByDockId,
    questionsByDockId,
    entries,
    clarificationNodes,
    clarificationPlan,
  };
}
