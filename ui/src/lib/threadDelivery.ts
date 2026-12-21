import { safeJsonParse } from './safeJson.ts';

export const THREAD_PREFS_KEY = 'otto_threads_prefs_v1';
export type MidTurn = 'queue' | 'steer';

type ThreadPrefs = { midTurn?: unknown; tools?: unknown; subagentIn?: unknown; delegationInstructions?: unknown };
export function readThreadPrefs(): ThreadPrefs {
  try {
    const parsed = safeJsonParse<ThreadPrefs | null>(
      localStorage.getItem(THREAD_PREFS_KEY),
      null,
    );
    return parsed && typeof parsed === 'object' ? parsed : {};
  } catch {
    return {};
  }
}

/** A send while the turn runs. The alternate shortcut selects the opposite
 * delivery, unless the connected agent cannot accept mid-turn messages. */
export function midTurnDelivery(pref: MidTurn, alt: boolean, canSteer: boolean): { delivery: MidTurn; refused: boolean } {
  const want = alt ? (pref === 'queue' ? 'steer' : 'queue') : pref;
  return want === 'steer' && !canSteer ? { delivery: 'queue', refused: true } : { delivery: want, refused: false };
}

/** Explicit server refusals (4xx / policy / validation / queue cap) prove the
 *  request was not accepted and can be retried once fixed. Transport failures,
 *  timeouts, disconnects, and 5xx gateway/server errors leave delivery unknown:
 *  the daemon may have accepted the prompt before the response dropped. */
export type SendFailureKind = 'refused' | 'unknown';
export type SendReconcileState = 'pending' | 'checking' | 'not_found';

export interface SendFailureClassification {
  kind: SendFailureKind;
  status: number | null;
  code: string | null;
  reason: string;
}

const REFUSAL_CODES = new Set([
  'bad_request',
  'conflict',
  'forbidden',
  'invalid',
  'payload_too_large',
  'policy',
  'policy_denied',
  'rejected',
  'unauthorized',
  'unprocessable',
  'validation_error',
]);

const UNKNOWN_CODES = new Set([
  'aborted',
  'disconnected',
  'gateway_timeout',
  'network',
  'offline',
  'timeout',
  'unavailable',
]);

export function classifySendFailure(error: unknown, fallbackReason?: string): SendFailureClassification {
  const obj = typeof error === 'object' && error !== null ? (error as { status?: unknown; code?: unknown; message?: unknown; name?: unknown }) : null;
  const status = typeof obj?.status === 'number' && Number.isFinite(obj.status) ? obj.status : null;
  const code = typeof obj?.code === 'string' && obj.code.trim() ? obj.code.trim().toLowerCase() : null;
  const rawMessage = typeof obj?.message === 'string' && obj.message.trim()
    ? obj.message.trim()
    : error instanceof Error && error.message.trim()
      ? error.message.trim()
      : '';
  const reason = (fallbackReason && fallbackReason.trim()) || rawMessage || 'The request failed.';

  if (status !== null) {
    // 408 Request Timeout means the connection timed out; outcome is unknown.
    if (status >= 400 && status < 500 && status !== 408) {
      return { kind: 'refused', status, code, reason };
    }
    return { kind: 'unknown', status, code, reason };
  }

  if (code) {
    if (UNKNOWN_CODES.has(code)) return { kind: 'unknown', status: null, code, reason };
    if (REFUSAL_CODES.has(code)) return { kind: 'refused', status: null, code, reason };
  }

  // No HTTP status (TypeError from fetch, AbortError/TimeoutError, offline, socket reset):
  // transport outcome is unknown — reconcile with the server before resending.
  return { kind: 'unknown', status: null, code, reason };
}

export interface UnknownSendSnapshot {
  /** Stable client-generated submission ID carried across request, receipt,
   *  queue, timeline, and idempotent retries (OT-03.01). */
  submissionId: string;
  finalPrompt: string;
  restored?: string;
  sentText?: string;
  sentAttachmentIds?: readonly string[];
  baselineUserIds?: readonly string[];
  baselineQueueIds?: readonly string[];
  baselineSeq?: number;
}

export interface SubmissionReceiptCheck {
  submission_id: string;
  status: 'delivered' | 'queued' | 'not_found';
  turn_id?: string;
  queued_id?: string;
  sequence?: number;
}

export type SendReconcileOutcome =
  | { status: 'delivered'; via: 'timeline' | 'queued'; detail: string; submissionId: string }
  | { status: 'not_found'; authoritative: true }
  | { status: 'pending'; detail: string };

/** Reconcile an unknown send outcome strictly by its stable `submissionId`.
 *  Never matches another client's identical prompt text/different attachment,
 *  and never declares `not_found` from a stale or empty projection without an
 *  authoritative daemon receipt. */
export function reconcileUnknownSend(
  sent: UnknownSendSnapshot,
  state: {
    lastSequence?: number;
    items?: readonly { id: string; type: string; text?: string; submission_id?: string; submissionId?: string }[];
    queued?: readonly { id: string; text: string; submission_id?: string; submissionId?: string }[];
  } | null | undefined,
  receipt?: SubmissionReceiptCheck | null,
): SendReconcileOutcome {
  const sid = sent.submissionId?.trim();
  if (!sid) {
    return {
      status: 'pending',
      detail: 'Missing submission ID — waiting for authoritative confirmation.',
    };
  }

  if (receipt && receipt.submission_id === sid) {
    if (receipt.status === 'delivered') {
      return {
        status: 'delivered',
        via: 'timeline',
        detail: 'Your message was received by the thread — no duplicate was sent.',
        submissionId: sid,
      };
    }
    if (receipt.status === 'queued') {
      return {
        status: 'delivered',
        via: 'queued',
        detail: 'Your message is already waiting in the queue — no duplicate was sent.',
        submissionId: sid,
      };
    }
    if (receipt.status === 'not_found') {
      return { status: 'not_found', authoritative: true };
    }
  }

  if (state) {
    const prevUsers = new Set(sent.baselineUserIds ?? []);
    for (const item of state.items ?? []) {
      if (item.type !== 'user_message') continue;
      if (item.id.startsWith('optimistic-user-') || prevUsers.has(item.id)) continue;
      const itemSid = item.submission_id ?? item.submissionId;
      if (itemSid && itemSid === sid) {
        return {
          status: 'delivered',
          via: 'timeline',
          detail: 'Your message was received by the thread — no duplicate was sent.',
          submissionId: sid,
        };
      }
    }

    const prevQueued = new Set(sent.baselineQueueIds ?? []);
    for (const q of state.queued ?? []) {
      if (prevQueued.has(q.id)) continue;
      const qSid = q.submission_id ?? q.submissionId;
      if (qSid && qSid === sid) {
        return {
          status: 'delivered',
          via: 'queued',
          detail: 'Your message is already waiting in the queue — no duplicate was sent.',
          submissionId: sid,
        };
      }
    }
  }

  return {
    status: 'pending',
    detail: 'Still awaiting authoritative delivery status from the daemon — duplicate send blocked.',
  };
}

export type PendingUnknownSubmitDecision = 'block_and_reconcile' | 'allow_separate';

/** Decide whether a composer `submit()` (Enter / Send button / Alt-Send) would
 *  re-submit an unresolved unknown original vs a completely separate new edit. */
export function evaluatePendingUnknownSubmit(
  failedSend: {
    outcome: SendFailureKind;
    reconciled: SendReconcileState;
    restored: string;
    sent: { text: string; images: readonly { id?: string; name?: string }[] };
  } | null | undefined,
  currentDraft: { text: string; images: readonly { id?: string; name?: string }[] },
): PendingUnknownSubmitDecision {
  if (!failedSend || failedSend.outcome !== 'unknown' || failedSend.reconciled === 'not_found') {
    return 'allow_separate';
  }
  const curText = currentDraft.text.trim();
  const restoredText = failedSend.restored.trim();
  const origText = failedSend.sent.text.trim();
  if (curText === restoredText || (origText && (curText === origText || currentDraft.text.startsWith(`${failedSend.sent.text}\n`)))) {
    return 'block_and_reconcile';
  }
  const origAttIds = new Set(failedSend.sent.images.map((img) => img.id));
  if (origAttIds.size > 0 && currentDraft.images.some((img) => origAttIds.has(img.id))) {
    return 'block_and_reconcile';
  }
  return 'allow_separate';
}

export function sendFailureMessage(kind: SendFailureKind, reason: string, reconciled: SendReconcileState = 'pending'): string {
  const clean = reason.trim() || 'The request failed.';
  if (kind === 'refused') return clean;
  if (reconciled === 'checking') return 'Checking whether your message reached the thread…';
  if (reconciled === 'not_found') {
    return `Checked the thread — your message wasn’t delivered (${clean}). Safe to send again.`;
  }
  return `Couldn’t confirm whether your message was delivered (${clean}). Check status before sending again to avoid duplicates.`;
}
