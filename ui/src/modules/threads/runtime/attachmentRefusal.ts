// Helpers connecting attachment refusal errors in RuntimeThread to
// attachmentAudit.ts's replacement plan (OT-03.17).

import type { RuntimeDraftContent } from '../../../lib/api/types.ts';
import {
  buildAttachmentReplacementPlan,
  collectResendAttachments,
  removeRejectedAttachment,
  replaceRejectedAttachment,
  type AttachmentReplacementPlan,
  type DraftAttachmentItem,
} from './attachmentAudit.ts';
import type { ComposerFile } from './runtimeComposer.ts';

function estimateBase64Bytes(b64: string): number {
  const len = b64.length;
  if (len === 0) return 0;
  const pad = b64.endsWith('==') ? 2 : b64.endsWith('=') ? 1 : 0;
  return Math.max(0, Math.floor((len * 3) / 4) - pad);
}

export function composerFilesToDraftItems(files: readonly ComposerFile[]): DraftAttachmentItem[] {
  return files.map((f, idx) => ({
    id: `att-${idx}-${f.name || 'file'}`,
    name: f.name || `attachment-${idx + 1}`,
    mime: f.mime,
    sizeBytes: estimateBase64Bytes(f.data_base64),
    dataBase64: f.data_base64,
  }));
}

export function buildRefusalPlanForSend(params: {
  threadId: string;
  submissionId: string;
  sent: Pick<RuntimeDraftContent, 'images'>;
  errorStatus: number;
  errorMessage: string;
}): AttachmentReplacementPlan | null {
  if (!params.sent.images.length) return null;
  if (![400, 413, 415, 422].includes(params.errorStatus)) return null;
  const plan = buildAttachmentReplacementPlan({
    threadId: params.threadId,
    submissionId: params.submissionId,
    attachments: composerFilesToDraftItems(params.sent.images),
    errorStatus: params.errorStatus,
    errorMessage: params.errorMessage,
  });
  return plan.slots.some((s) => s.rejected) ? plan : null;
}

export function applyAttachmentReplacementToPlan(
  plan: AttachmentReplacementPlan,
  threadId: string,
  originalId: string,
  replacement: { name: string; mime: string; sizeBytes: number; dataBase64: string },
): AttachmentReplacementPlan {
  return replaceRejectedAttachment(plan, threadId, originalId, {
    id: `rep-${originalId}-${replacement.name}`,
    name: replacement.name,
    mime: replacement.mime || 'application/octet-stream',
    sizeBytes: replacement.sizeBytes,
    dataBase64: replacement.dataBase64,
  });
}

export function applyAttachmentRemovalToPlan(
  plan: AttachmentReplacementPlan,
  threadId: string,
  originalId: string,
): AttachmentReplacementPlan {
  return removeRejectedAttachment(plan, threadId, originalId);
}

export function planToComposerFiles(plan: AttachmentReplacementPlan): ComposerFile[] {
  return collectResendAttachments(plan).map((a) => ({
    name: a.name,
    mime: a.mime,
    data_base64: a.dataBase64 ?? '',
  }));
}

export async function readFileAsBase64(file: File): Promise<string> {
  const buf = await file.arrayBuffer();
  const bytes = new Uint8Array(buf);
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

export function createAttachmentRefusalHandlers(opts: {
  ownerId: string;
  getFailed: () => import('./failedSendStore.svelte.ts').FailedSendState | null;
  setFailed: (next: import('./failedSendStore.svelte.ts').FailedSendState | null) => void;
  setDraftImages: (files: ComposerFile[]) => void;
  isSending: () => boolean;
  acknowledgeComposerDraft: (sent: import('../../../lib/api/types.ts').RuntimeDraftContent) => void;
  resend: (f: import('./failedSendStore.svelte.ts').FailedSendState, sent: import('../../../lib/api/types.ts').RuntimeDraftContent) => void;
  readFile?: (file: File) => Promise<string>;
}) {
  const readFile = opts.readFile ?? readFileAsBase64;
  return {
    async replace(originalId: string, file: File): Promise<void> {
      const initial = opts.getFailed();
      if (!initial?.replacementPlan || initial.replacementPlan.resent) return;
      const expectedSubmissionId = initial.submissionId;
      const expectedThreadId = opts.ownerId;
      const dataBase64 = await readFile(file);
      // Re-read the latest failed send after awaiting so concurrent file reads
      // merge into the newest plan instead of overwriting earlier replacements,
      // and stale reads after switching/cancelling/resending are ignored (OT-03.17).
      const latest = opts.getFailed();
      if (
        !latest?.replacementPlan ||
        latest.submissionId !== expectedSubmissionId ||
        latest.replacementPlan.threadId !== expectedThreadId ||
        latest.replacementPlan.resent
      ) {
        return;
      }
      const nextPlan = applyAttachmentReplacementToPlan(latest.replacementPlan, expectedThreadId, originalId, {
        name: file.name,
        mime: file.type,
        sizeBytes: file.size,
        dataBase64,
      });
      const nextFiles = planToComposerFiles(nextPlan);
      opts.setDraftImages(nextFiles);
      opts.setFailed({ ...latest, replacementPlan: nextPlan, sent: { ...latest.sent, images: nextFiles } });
    },
    remove(originalId: string): void {
      const f = opts.getFailed();
      if (!f?.replacementPlan || f.replacementPlan.resent) return;
      const nextPlan = applyAttachmentRemovalToPlan(f.replacementPlan, opts.ownerId, originalId);
      const nextFiles = planToComposerFiles(nextPlan);
      opts.setDraftImages(nextFiles);
      opts.setFailed({ ...f, replacementPlan: nextPlan, sent: { ...f.sent, images: nextFiles } });
    },
    resendPlan(): void {
      const f = opts.getFailed();
      if (!f?.replacementPlan?.readyToResend || f.replacementPlan.resent || opts.isSending()) return;
      const nextFiles = planToComposerFiles(f.replacementPlan);
      const sent = { ...f.sent, images: nextFiles };
      opts.setFailed({ ...f, replacementPlan: { ...f.replacementPlan, resent: true }, sent });
      if (f.source === 'composer') opts.acknowledgeComposerDraft(sent);
      opts.resend(f, sent);
    },
  };
}
