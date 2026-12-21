// Durable per-thread failed-submission state for structured runtime threads (OT-03.01).
// Lives outside RuntimeThread.svelte so pane switches, tab changes, or component
// remounts NEVER lose the unresolved submission ID, payload fingerprint, or
// duplicate-send guard while a transport error is awaiting reconciliation.

import type { PromptDelivery, RuntimeDraftContent } from '../../../lib/api/types.ts';
import { reconcileUnknownSend, sendFailureMessage, type SendFailureKind, type SendReconcileState, type SubmissionReceiptCheck } from '../../../lib/threadDelivery.ts';
import type { AttachmentReplacementPlan } from './attachmentAudit.ts';
export { canReuseFailedSubmissionId, submissionPayloadFingerprint } from './failedSendFingerprint.ts';

export type SendSource = 'composer' | 'history' | 'direct';

export interface FailedSendState {
  submissionId: string;
  /** Canonical fingerprint of the complete payload (text + attachments + context + options). */
  payloadFingerprint: string;
  text: string;
  delivery?: PromptDelivery;
  sent: RuntimeDraftContent;
  usedExternal: boolean;
  finalPrompt: string;
  source: SendSource;
  restored: string;
  outcome: SendFailureKind;
  reason: string;
  reconciled: SendReconcileState;
  baselineUserIds: string[];
  baselineQueueIds: string[];
  baselineSeq: number;
  /** OT-03.17: Per-attachment replacement plan when an inline refusal rejected one or more files. */
  replacementPlan?: AttachmentReplacementPlan | null;
}

class FailedSendStore {
  private bySession = $state.raw<Record<string, FailedSendState>>({});

  constructor() {
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('otto:auth-changed', () => this.clear());
    }
  }

  get(sessionId: string): FailedSendState | null {
    return this.bySession[sessionId] ?? null;
  }

  set(sessionId: string, value: FailedSendState | null): void {
    if (!value) {
      if (!(sessionId in this.bySession)) return;
      const { [sessionId]: _removed, ...rest } = this.bySession;
      this.bySession = rest;
      return;
    }
    this.bySession = { ...this.bySession, [sessionId]: value };
  }

  clear(): void {
    if (Object.keys(this.bySession).length > 0) this.bySession = {};
  }
}

export const failedSendStore = new FailedSendStore();

/** Reconcile an unknown failed send against the daemon and live projection. */
export async function reconcileStoredFailedSend(opts: {
  ownerId: string;
  stillOwned: () => boolean;
  setStartError: (msg: string | null) => void;
  refreshProjection: () => Promise<{ lastSequence?: number; items?: readonly { id: string; type: string; text?: string; submission_id?: string; submissionId?: string }[]; queued?: readonly { id: string; text: string; submission_id?: string; submissionId?: string }[] } | null>;
  checkReceipt: (submissionId: string) => Promise<SubmissionReceiptCheck | null>;
  onDelivered: (f: FailedSendState, detail: string) => void;
}): Promise<void> {
  const f = failedSendStore.get(opts.ownerId);
  if (!f || f.outcome !== 'unknown' || f.reconciled === 'checking' || !opts.stillOwned()) return;
  failedSendStore.set(opts.ownerId, { ...f, reconciled: 'checking' });
  opts.setStartError(sendFailureMessage('unknown', f.reason, 'checking'));
  try {
    const [fresh, receipt] = await Promise.all([
      opts.refreshProjection().catch(() => null),
      f.submissionId ? opts.checkReceipt(f.submissionId).catch(() => null) : Promise.resolve(null),
    ]);
    if (!opts.stillOwned() || failedSendStore.get(opts.ownerId)?.submissionId !== f.submissionId) return;
    if (!fresh && !receipt) {
      failedSendStore.set(opts.ownerId, { ...f, reconciled: 'pending' });
      opts.setStartError('Still couldn’t reach the daemon to confirm delivery. Try checking again once connected.');
      return;
    }
    const res = reconcileUnknownSend(f, fresh, receipt);
    if (res.status === 'delivered') opts.onDelivered(f, res.detail);
    else if (res.status === 'not_found') {
      failedSendStore.set(opts.ownerId, { ...f, reconciled: 'not_found' });
      opts.setStartError(sendFailureMessage('unknown', f.reason, 'not_found'));
    } else {
      failedSendStore.set(opts.ownerId, { ...f, reconciled: 'pending' });
      opts.setStartError(res.detail);
    }
  } catch {
    if (!opts.stillOwned()) return;
    failedSendStore.set(opts.ownerId, { ...f, reconciled: 'pending' });
    opts.setStartError('Still couldn’t reach the daemon to confirm delivery. Try checking again once connected.');
  }
}
