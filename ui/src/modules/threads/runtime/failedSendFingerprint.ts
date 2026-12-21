// Pure payload fingerprinting & submission-ID reuse checks for OT-03.01.
import type { RuntimeDraftContent } from '../../../lib/api/types.ts';
import type { SendFailureKind, SendReconcileState } from '../../../lib/threadDelivery.ts';

/** Deterministic fingerprint of the complete submission payload so a submission ID
 *  is strictly bound to its exact text, attachments, context chips, and mode
 *  options. Adding or removing an attachment always produces a distinct fingerprint. */
export function submissionPayloadFingerprint(
  sent: Pick<
    RuntimeDraftContent,
    'text' | 'images' | 'context' | 'model' | 'effort' | 'access_mode' | 'plan' | 'fresh_context' | 'provider' | 'account_id'
  >,
  finalPrompt?: string,
): string {
  const imagesKey = (sent.images ?? [])
    .map((f) => `${f.name ?? ''}:${f.mime}:${f.data_base64.length}:${f.data_base64.slice(0, 32)}:${f.data_base64.slice(-32)}`)
    .join('|');
  const ctxKey = (sent.context ?? [])
    .map((c) => `${c.id}:${c.kind}:${c.label}:${c.text.length}`)
    .join('|');
  return JSON.stringify({
    text: (finalPrompt ?? sent.text).trim(),
    images: imagesKey,
    context: ctxKey,
    model: sent.model ?? null,
    effort: sent.effort ?? null,
    access: sent.access_mode ?? null,
    plan: Boolean(sent.plan),
    fresh: Boolean(sent.fresh_context),
    provider: sent.provider ?? null,
    account: sent.account_id ?? null,
  });
}

/** Whether a retry after authoritative `not_found` may safely reuse the original
 *  `submissionId`. Returns false if ANY text, attachment, context chip, or mode
 *  option changed — forcing a fresh submission ID so edited content and newly
 *  added attachments are never masked by a cached receipt for the earlier payload. */
export function canReuseFailedSubmissionId(
  failed: {
    outcome: SendFailureKind;
    reconciled: SendReconcileState;
    payloadFingerprint?: string;
    finalPrompt: string;
    sent: Pick<
      RuntimeDraftContent,
      'text' | 'images' | 'context' | 'model' | 'effort' | 'access_mode' | 'plan' | 'fresh_context' | 'provider' | 'account_id'
    >;
  } | null | undefined,
  current: Pick<
    RuntimeDraftContent,
    'text' | 'images' | 'context' | 'model' | 'effort' | 'access_mode' | 'plan' | 'fresh_context' | 'provider' | 'account_id'
  >,
  currentFinalPrompt?: string,
): boolean {
  if (!failed || failed.outcome !== 'unknown' || failed.reconciled !== 'not_found') return false;
  const expected = failed.payloadFingerprint || submissionPayloadFingerprint(failed.sent, failed.finalPrompt);
  const actual = submissionPayloadFingerprint(current, currentFinalPrompt);
  return expected === actual;
}
