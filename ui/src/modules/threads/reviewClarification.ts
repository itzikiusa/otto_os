// OT-03.22: Let a reviewer request clarification on a quoted result, routing
// the clarification draft strictly to the owning thread without auto-sending
// and anchoring late replies back to the original request.
import { buildThreadSourceLink } from './childQuoteRelay.ts';

export interface ReviewerClarificationRequest {
  id: string;
  targetThreadId: string;
  sourceThreadId: string;
  sourceTurnId: string;
  sourceLink: string;
  quotedResult: string;
  reviewerName: string;
  question: string;
  createdAt: string;
  status: 'open' | 'answered';
  answerTurnId: string | null;
  answerExcerpt: string | null;
  /** Draft-only until the author explicitly sends it. */
  sent: boolean;
  /** Turn ID created when this clarification draft was actually submitted (OT-03.22). */
  submittedTurnId?: string | null;
  /** Timestamp when the clarification draft was submitted. */
  submittedAt?: string | null;
  /** Turns already present before submission that must never answer this request. */
  baselineTurnIds?: readonly string[];
}

export function createClarificationOnQuotedResult(params: {
  targetThreadId: string;
  sourceThreadId: string;
  sourceTurnId: string;
  quotedResult: string;
  reviewerName?: string;
  question: string;
  createdAt?: string;
}): ReviewerClarificationRequest {
  const quoted = params.quotedResult.replace(/\r\n?/g, '\n').trim();
  const question = params.question.trim();
  const createdAt = params.createdAt ?? new Date().toISOString();
  const sourceLink = buildThreadSourceLink(params.sourceThreadId, params.sourceTurnId);
  const id = `clarify:${params.targetThreadId}:${params.sourceThreadId}:${params.sourceTurnId}:${question.length}`;

  return {
    id,
    targetThreadId: params.targetThreadId,
    sourceThreadId: params.sourceThreadId,
    sourceTurnId: params.sourceTurnId,
    sourceLink,
    quotedResult: quoted,
    reviewerName: params.reviewerName?.trim() || 'Reviewer',
    question,
    createdAt,
    status: 'open',
    answerTurnId: null,
    answerExcerpt: null,
    sent: false,
    submittedTurnId: null,
    submittedAt: null,
    baselineTurnIds: [],
  };
}

/** Mark a clarification draft as submitted and bind its baseline / submitted turn
 *  so pre-existing assistant replies can never prematurely resolve it (OT-03.22). */
export function markClarificationSubmitted(
  req: ReviewerClarificationRequest,
  params?: {
    submittedTurnId?: string | null;
    submittedAt?: string;
    baselineTurnIds?: readonly string[];
  },
): ReviewerClarificationRequest {
  return {
    ...req,
    sent: true,
    submittedTurnId: params?.submittedTurnId ?? req.submittedTurnId ?? null,
    submittedAt: params?.submittedAt ?? new Date().toISOString(),
    baselineTurnIds: params?.baselineTurnIds ? [...new Set(params.baselineTurnIds)] : (req.baselineTurnIds ?? []),
  };
}

/** Bind a sent clarification request to the concrete turn created by sending it. */
export function bindClarificationTurn(
  req: ReviewerClarificationRequest,
  turnId: string,
): ReviewerClarificationRequest {
  if (!req.sent || req.status !== 'open' || req.submittedTurnId) return req;
  const clean = turnId.trim();
  if (!clean || clean === req.sourceTurnId || req.baselineTurnIds?.includes(clean)) return req;
  return { ...req, submittedTurnId: clean };
}

export function formatClarificationDraft(req: ReviewerClarificationRequest): string {
  const quoteLines = req.quotedResult
    .split('\n')
    .map((line) => (line ? `> ${line}` : '>'))
    .join('\n');
  return [
    `Clarification requested by ${req.reviewerName} on [result](${req.sourceLink}):`,
    quoteLines,
    '',
    `Question: ${req.question}`,
    '',
  ].join('\n');
}

/** Attach a reviewer clarification into the target thread's draft text without
 *  sending automatically or leaking into sibling threads. */
export function attachClarificationToThreadDraft(params: {
  activeDraftThreadId: string;
  draftText: string;
  attachedIds: readonly string[];
  request: ReviewerClarificationRequest;
}): { attached: boolean; nextText: string; nextIds: string[]; reason?: string } {
  if (params.activeDraftThreadId !== params.request.targetThreadId) {
    return {
      attached: false,
      nextText: params.draftText,
      nextIds: [...params.attachedIds],
      reason: 'Clarification belongs to a different thread',
    };
  }
  if (params.attachedIds.includes(params.request.id)) {
    return {
      attached: false,
      nextText: params.draftText,
      nextIds: [...params.attachedIds],
      reason: 'Clarification already attached to draft',
    };
  }
  const body = formatClarificationDraft(params.request);
  const prefix = params.draftText.trim() ? `${params.draftText.trimEnd()}\n\n` : '';
  return {
    attached: true,
    nextText: `${prefix}${body}`,
    nextIds: [...params.attachedIds, params.request.id],
  };
}

/** Mark a clarification request answered ONLY when the request was actually
 *  submitted (`req.sent === true`), the reply arrives on the exact
 *  `targetThreadId`, is NOT a pre-existing baseline/source turn, and matches
 *  `req.submittedTurnId` when bound (OT-03.22). */
export function resolveClarificationWithReply(
  req: ReviewerClarificationRequest,
  reply: { threadId: string; turnId: string; text: string; createdAt?: string | null; requireBoundTurn?: boolean },
): ReviewerClarificationRequest {
  if (req.status !== 'open' || !req.sent) return req;
  if (reply.threadId !== req.targetThreadId) return req;
  const replyTurnId = reply.turnId.trim();
  if (!replyTurnId || replyTurnId === req.sourceTurnId) return req;
  if (req.baselineTurnIds?.includes(replyTurnId)) return req;
  if (req.submittedTurnId) {
    if (replyTurnId !== req.submittedTurnId) return req;
  } else if (reply.requireBoundTurn) {
    return req;
  }
  if (req.submittedAt && reply.createdAt) {
    const subMs = Date.parse(req.submittedAt);
    const repMs = Date.parse(reply.createdAt);
    if (Number.isFinite(subMs) && Number.isFinite(repMs) && repMs < subMs) return req;
  }
  const excerpt = reply.text.replace(/\s+/g, ' ').trim();
  if (!excerpt) return req;
  return {
    ...req,
    status: 'answered',
    answerTurnId: replyTurnId,
    answerExcerpt: excerpt.length > 220 ? `${excerpt.slice(0, 219).trimEnd()}…` : excerpt,
  };
}
