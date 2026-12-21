// Reactive tracker for reviewer clarification requests on quoted results (OT-03.22).
import type { TurnItem } from '../../../lib/api/types.ts';
import {
  attachClarificationToThreadDraft,
  bindClarificationTurn,
  createClarificationOnQuotedResult,
  markClarificationSubmitted,
  resolveClarificationWithReply,
  type ReviewerClarificationRequest,
} from '../reviewClarification.ts';

function promptContainsClarification(promptText: string, req: ReviewerClarificationRequest): boolean {
  if (!promptText) return false;
  return promptText.includes(req.sourceLink) || promptText.includes(`Question: ${req.question}`);
}

class ReviewClarificationStore {
  requests = $state.raw<ReviewerClarificationRequest[]>([]);
  private attachedByThread = new Map<string, string[]>();

  constructor() {
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('otto:auth-changed', () => this.clear());
    }
  }

  clear(): void {
    this.requests = [];
    this.attachedByThread.clear();
  }

  forSource(sourceThreadId: string, sourceTurnId: string): readonly ReviewerClarificationRequest[] {
    return this.requests.filter((r) => r.sourceThreadId === sourceThreadId && r.sourceTurnId === sourceTurnId);
  }

  openForTarget(targetThreadId: string): readonly ReviewerClarificationRequest[] {
    return this.requests.filter((r) => r.targetThreadId === targetThreadId && r.status === 'open');
  }

  /** Create a targeted clarification request and attach its draft into the target
   *  thread's draft buffer without auto-sending. */
  requestAndAttach(params: {
    targetThreadId: string;
    sourceThreadId: string;
    sourceTurnId: string;
    quotedResult: string;
    reviewerName?: string;
    question: string;
    draft: { text: string; flushSave?: () => void };
  }): { attached: boolean; request: ReviewerClarificationRequest; reason?: string } {
    const req = createClarificationOnQuotedResult({
      targetThreadId: params.targetThreadId,
      sourceThreadId: params.sourceThreadId,
      sourceTurnId: params.sourceTurnId,
      quotedResult: params.quotedResult,
      reviewerName: params.reviewerName,
      question: params.question,
    });
    const prevIds = this.attachedByThread.get(params.targetThreadId) ?? [];
    const attached = attachClarificationToThreadDraft({
      activeDraftThreadId: params.targetThreadId,
      draftText: params.draft.text,
      attachedIds: prevIds,
      request: req,
    });
    if (attached.attached) {
      params.draft.text = attached.nextText;
      params.draft.flushSave?.();
      this.attachedByThread.set(params.targetThreadId, attached.nextIds);
      this.requests = [...this.requests, req];
    }
    return { attached: attached.attached, request: req, reason: attached.reason };
  }

  /** Mark matching open unsent clarification drafts on `targetThreadId` as
   *  submitted once the author actually sends them (OT-03.22). */
  markSubmittedFromPrompt(
    targetThreadId: string,
    params: {
      promptText: string;
      submittedTurnId?: string | null;
      baselineTurnIds?: readonly string[];
      submittedAt?: string;
    },
  ): void {
    let changed = false;
    const next = this.requests.map((r) => {
      if (r.status !== 'open' || r.sent || r.targetThreadId !== targetThreadId) return r;
      if (!promptContainsClarification(params.promptText, r)) return r;
      changed = true;
      return markClarificationSubmitted(r, {
        submittedTurnId: params.submittedTurnId ?? null,
        baselineTurnIds: params.baselineTurnIds,
        submittedAt: params.submittedAt,
      });
    });
    if (changed) this.requests = next;
  }

  /** Reconcile a live thread's items against sent clarification requests:
   *  1. Bind any sent request lacking `submittedTurnId` to the newly created
   *     user_message turn containing its clarification text.
   *  2. Resolve ONLY when a completed assistant reply arrives on that exact
   *     bound `submittedTurnId` — unsent drafts and unrelated turns are ignored. */
  reconcileProjection(targetThreadId: string, items: readonly TurnItem[]): void {
    const hasSentOpen = this.requests.some((r) => r.status === 'open' && r.sent && r.targetThreadId === targetThreadId);
    if (!hasSentOpen) return;

    let changed = false;
    const next = this.requests.map((r) => {
      if (r.status !== 'open' || !r.sent || r.targetThreadId !== targetThreadId) return r;
      let cur = r;
      if (!cur.submittedTurnId) {
        const userMatch = items.find(
          (i): i is Extract<TurnItem, { type: 'user_message' }> =>
            i.type === 'user_message' &&
            Boolean(i.turn_id) &&
            i.turn_id !== cur.sourceTurnId &&
            !cur.baselineTurnIds?.includes(i.turn_id!) &&
            promptContainsClarification(i.text, cur),
        );
        if (userMatch?.turn_id) {
          const bound = bindClarificationTurn(cur, userMatch.turn_id);
          if (bound !== cur) {
            cur = bound;
            changed = true;
          }
        }
      }
      if (!cur.submittedTurnId) return cur;
      const replyMatch = [...items].reverse().find(
        (i): i is Extract<TurnItem, { type: 'assistant_message' }> =>
          i.type === 'assistant_message' &&
          !i.streaming &&
          i.turn_id === cur.submittedTurnId &&
          i.text.trim().length > 0,
      );
      if (!replyMatch) return cur;
      const resolved = resolveClarificationWithReply(cur, {
        threadId: targetThreadId,
        turnId: replyMatch.turn_id!,
        text: replyMatch.text,
        createdAt: replyMatch.completed_at ?? replyMatch.updated_at ?? null,
        requireBoundTurn: true,
      });
      if (resolved !== cur) changed = true;
      return resolved;
    });
    if (changed) this.requests = next;
  }

  /** Reconcile an explicit completed assistant reply on `threadId` against
   *  open submitted clarification requests targeting that thread. */
  reconcileReply(reply: { threadId: string; turnId: string; text: string; createdAt?: string | null }): void {
    let changed = false;
    const next = this.requests.map((r) => {
      if (r.status !== 'open' || !r.sent || r.targetThreadId !== reply.threadId) return r;
      const updated = resolveClarificationWithReply(r, { ...reply, requireBoundTurn: true });
      if (updated !== r) changed = true;
      return updated;
    });
    if (changed) this.requests = next;
  }
}

export const reviewClarifications = new ReviewClarificationStore();
