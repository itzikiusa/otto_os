// OT-03.16: Identify attachments never opened by a supporting provider.
// OT-03.17: Offer per-attachment replacement after a rejected send, preserving
// the original submission ID and surviving attachments with zero duplicate send.

export interface SentAttachmentMeta {
  id: string;
  name: string;
  mime: string;
  sizeBytes?: number;
  turnId: string;
  /** Optional 1-based turn ordinal for strict same-or-later turn correlation (OT-03.16). */
  turnOrdinal?: number;
  pathHint?: string | null;
}

export interface ProviderToolReadSignal {
  threadId: string;
  turnId: string;
  /** Optional 1-based turn ordinal for strict same-or-later turn correlation (OT-03.16). */
  turnOrdinal?: number;
  toolName: string;
  targetPath?: string | null;
  openedAttachmentId?: string | null;
  /** True only when an explicit file/attachment read occurred (never a command-input mention). */
  isExplicitRead?: boolean;
  outputExcerpt?: string | null;
}

export type AttachmentOpenStatus = 'opened' | 'unopened' | 'provider-unsupported';

export interface AttachmentAuditRow {
  attachmentId: string;
  name: string;
  mime: string;
  turnId: string;
  status: AttachmentOpenStatus;
  openedByTurnId: string | null;
  openedByTool: string | null;
  notice: string | null;
}

export interface AttachmentAuditReport {
  threadId: string;
  provider: string;
  providerSupportsInspection: boolean;
  rows: AttachmentAuditRow[];
  unopenedCount: number;
  summary: string | null;
}

/** Providers that emit structured file/attachment read signals in Otto runtime. */
const AUDIT_CAPABLE_PROVIDERS: ReadonlySet<string> = new Set([
  'claude',
  'codex',
  'gemini',
  'agy',
]);

export function providerSupportsAttachmentAudit(provider: string): boolean {
  return AUDIT_CAPABLE_PROVIDERS.has(provider.trim().toLowerCase());
}

function normBase(name: string): string {
  const clean = name.trim().replace(/\\/g, '/');
  const slash = clean.lastIndexOf('/');
  return (slash >= 0 ? clean.slice(slash + 1) : clean).toLowerCase();
}

/** OT-03.16: Audit sent attachments on `threadId` against provider read signals.
 *  Signals belonging to sibling threads, earlier turns, different attachment IDs,
 *  or plain command-input filename mentions are strictly ignored. */
export function auditTurnAttachments(params: {
  threadId: string;
  provider: string;
  attachments: readonly SentAttachmentMeta[];
  readSignals: readonly ProviderToolReadSignal[];
}): AttachmentAuditReport {
  const { threadId, provider, attachments, readSignals } = params;
  const supports = providerSupportsAttachmentAudit(provider);
  const ownSignals = readSignals.filter((s) => s.threadId === threadId);

  // Compute next same-basename attachment ordinal so a read after a newer
  // attachment with the same name is attributed to the newer attachment only.
  const rows: AttachmentAuditRow[] = attachments.map((att, idx) => {
    if (!supports) {
      return {
        attachmentId: att.id,
        name: att.name,
        mime: att.mime,
        turnId: att.turnId,
        status: 'provider-unsupported',
        openedByTurnId: null,
        openedByTool: null,
        notice: null,
      };
    }

    const attBase = normBase(att.name);
    const attHint = att.pathHint ? att.pathHint.replace(/\\/g, '/').toLowerCase() : null;
    const nextSameNameOrd = (() => {
      if (att.turnOrdinal === undefined) return null;
      let nextOrd: number | null = null;
      for (let j = idx + 1; j < attachments.length; j++) {
        const other = attachments[j];
        if (normBase(other.name) === attBase && other.turnOrdinal !== undefined && other.turnOrdinal > att.turnOrdinal) {
          if (nextOrd === null || other.turnOrdinal < nextOrd) nextOrd = other.turnOrdinal;
        }
      }
      return nextOrd;
    })();

    const hit = ownSignals.find((sig) => {
      // Explicit attachment ID takes precedence and never cross-matches another ID.
      if (sig.openedAttachmentId) {
        return sig.openedAttachmentId === att.id;
      }

      // Never treat raw shell command text as proof of reading an attachment.
      if (sig.toolName.toLowerCase() === 'command' && !sig.isExplicitRead) {
        return false;
      }

      // Enforce owning-turn correlation: a read in an earlier turn (e.g. turn 1)
      // must never satisfy a new attachment sent in a later turn (e.g. turn 2).
      const sameTurn = Boolean(sig.turnId && att.turnId && sig.turnId === att.turnId);
      if (!sameTurn) {
        if (att.turnOrdinal === undefined || sig.turnOrdinal === undefined) return false;
        if (sig.turnOrdinal < att.turnOrdinal) return false;
        if (nextSameNameOrd !== null && sig.turnOrdinal >= nextSameNameOrd) return false;
      }

      const target = sig.targetPath?.replace(/\\/g, '/').toLowerCase() ?? '';
      if (!target) return false;
      return target === attHint || normBase(target) === attBase;
    });

    if (hit) {
      return {
        attachmentId: att.id,
        name: att.name,
        mime: att.mime,
        turnId: att.turnId,
        status: 'opened',
        openedByTurnId: hit.turnId,
        openedByTool: hit.toolName,
        notice: null,
      };
    }

    return {
      attachmentId: att.id,
      name: att.name,
      mime: att.mime,
      turnId: att.turnId,
      status: 'unopened',
      openedByTurnId: null,
      openedByTool: null,
      notice: `${att.name} was sent on turn ${att.turnId} but never opened by ${provider}`,
    };
  });

  const unopenedCount = rows.filter((r) => r.status === 'unopened').length;
  const summary = !supports
    ? null
    : unopenedCount === 0
      ? null
      : unopenedCount === 1
        ? `1 attachment was never opened by ${provider}`
        : `${unopenedCount} attachments were never opened by ${provider}`;

  return {
    threadId,
    provider,
    providerSupportsInspection: supports,
    rows,
    unopenedCount,
    summary,
  };
}

// ── OT-03.17 · Per-attachment replacement after a rejected send ────────────

export interface DraftAttachmentItem {
  id: string;
  name: string;
  mime: string;
  sizeBytes: number;
  dataBase64?: string;
}

export interface RejectedAttachmentSlot {
  originalId: string;
  attachment: DraftAttachmentItem;
  rejected: boolean;
  reason: string | null;
  status: 'ok' | 'needs_replacement' | 'replaced' | 'removed';
  replacedWithName: string | null;
}

export interface AttachmentReplacementPlan {
  threadId: string;
  submissionId: string;
  errorStatus: number;
  errorMessage: string;
  slots: RejectedAttachmentSlot[];
  readyToResend: boolean;
  /** Tracks whether this exact submissionId was already resent. */
  resent: boolean;
}

const MAX_SINGLE_BYTES = 10 * 1024 * 1024; // 10 MiB practical per-file threshold for 413 hints

/** Inspect a rejected send (400 / 413 / 415 / 422) and flag each failing
 *  attachment individually so the author can swap or remove only the bad file(s). */
export function buildAttachmentReplacementPlan(params: {
  threadId: string;
  submissionId: string;
  attachments: readonly DraftAttachmentItem[];
  errorStatus: number;
  errorMessage: string;
  rejectedAttachmentNames?: readonly string[];
  supportedMimes?: readonly string[];
  maxFileBytes?: number;
}): AttachmentReplacementPlan {
  const {
    threadId,
    submissionId,
    attachments,
    errorStatus,
    errorMessage,
    rejectedAttachmentNames,
    supportedMimes,
  } = params;
  const maxBytes = params.maxFileBytes ?? MAX_SINGLE_BYTES;
  const msgLower = errorMessage.toLowerCase();
  const explicitSet = new Set((rejectedAttachmentNames ?? []).map((n) => n.toLowerCase()));
  const mimeSet = supportedMimes ? new Set(supportedMimes.map((m) => m.toLowerCase())) : null;

  const slots: RejectedAttachmentSlot[] = attachments.map((att) => {
    const nameLower = att.name.toLowerCase();
    const explicitlyNamed = explicitSet.has(nameLower) || msgLower.includes(nameLower);
    const tooLarge = (errorStatus === 413 || /too large|size|limit|32\s*mb|oversize/i.test(errorMessage)) && att.sizeBytes > maxBytes;
    const badMime =
      (mimeSet !== null && !mimeSet.has(att.mime.toLowerCase())) ||
      ((errorStatus === 415 || /unsupported|mime|file type|format/i.test(errorMessage)) &&
        !/^image\/(png|jpeg|webp|gif)$|^text\/|^application\/json$/i.test(att.mime));
    const unreadable = /unreadable|corrupt|missing|empty/i.test(errorMessage) && (explicitlyNamed || att.sizeBytes === 0);

    let reason: string | null = null;
    if (tooLarge) reason = `${att.name} exceeds the size limit`;
    else if (badMime) reason = `${att.mime || 'This file type'} is not supported`;
    else if (unreadable) reason = `${att.name} could not be read`;
    else if (explicitlyNamed) reason = errorMessage;

    const rejected = reason !== null;
    return {
      originalId: att.id,
      attachment: att,
      rejected,
      reason,
      status: rejected ? 'needs_replacement' : 'ok',
      replacedWithName: null,
    };
  });

  // If the server returned 413 without naming a file and none exceeded maxBytes, flag the largest file.
  if (slots.every((s) => !s.rejected) && attachments.length > 0 && (errorStatus === 413 || /attachment/i.test(errorMessage))) {
    let largestIdx = 0;
    for (let i = 1; i < slots.length; i++) {
      if (slots[i].attachment.sizeBytes > slots[largestIdx].attachment.sizeBytes) largestIdx = i;
    }
    slots[largestIdx] = {
      ...slots[largestIdx],
      rejected: true,
      reason: errorMessage || 'Attachment rejected by server',
      status: 'needs_replacement',
    };
  }

  return {
    threadId,
    submissionId,
    errorStatus,
    errorMessage,
    slots,
    readyToResend: slots.every((s) => s.status !== 'needs_replacement'),
    resent: false,
  };
}

/** Replace one failing attachment in place without disturbing other attachments or sibling threads. */
export function replaceRejectedAttachment(
  plan: AttachmentReplacementPlan,
  targetThreadId: string,
  originalId: string,
  replacement: DraftAttachmentItem,
): AttachmentReplacementPlan {
  if (plan.threadId !== targetThreadId || plan.resent) return plan;
  const slots = plan.slots.map((slot) =>
    slot.originalId === originalId
      ? {
          ...slot,
          attachment: replacement,
          rejected: false,
          reason: null,
          status: 'replaced' as const,
          replacedWithName: replacement.name,
        }
      : slot,
  );
  return {
    ...plan,
    slots,
    readyToResend: slots.every((s) => s.status !== 'needs_replacement'),
  };
}

/** Remove one failing attachment while preserving all other surviving attachments. */
export function removeRejectedAttachment(
  plan: AttachmentReplacementPlan,
  targetThreadId: string,
  originalId: string,
): AttachmentReplacementPlan {
  if (plan.threadId !== targetThreadId || plan.resent) return plan;
  const slots = plan.slots.map((slot) =>
    slot.originalId === originalId
      ? {
          ...slot,
          rejected: false,
          reason: null,
          status: 'removed' as const,
        }
      : slot,
  );
  return {
    ...plan,
    slots,
    readyToResend: slots.every((s) => s.status !== 'needs_replacement'),
  };
}

/** Collect the final surviving + replaced attachments ready for a single retry send. */
export function collectResendAttachments(plan: AttachmentReplacementPlan): DraftAttachmentItem[] {
  return plan.slots
    .filter((s) => s.status !== 'removed')
    .map((s) => s.attachment);
}
