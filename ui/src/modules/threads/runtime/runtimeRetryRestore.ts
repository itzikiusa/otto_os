// Attachment hydration and draft restoration helpers for failed/interrupted turns
// and popped queued messages in RuntimeThread.svelte.
import { authedResponse } from '../../../lib/api/client';
import type { MessageAttachment, RuntimeDraftContent } from '../../../lib/api/types';
import { snapshotDraft } from '../../../lib/stores/runtimeDraftPersistence';
import { runtimeDrafts, type ComposerFile } from '../../../lib/stores/runtimeDrafts.svelte';
import { toastError } from '../../../lib/toastError';
import { hydrateRetryAttachments, mergeQueuedAttachments, mergeQueuedEdit } from './runtimeComposer';
import type { QueuedExecutionSettings } from './runtimeThreads.svelte';

async function fetchRuntimeSessionAttachmentBytes(sessionId: string, attachmentId: string): Promise<Uint8Array> {
  const r = await authedResponse(
    `/runtime-sessions/${encodeURIComponent(sessionId)}/attachments/${encodeURIComponent(attachmentId)}`,
  );
  return new Uint8Array(await r.arrayBuffer());
}

export async function restoreFailedTurnToDraft(opts: {
  sessionId: string;
  draft: ReturnType<typeof runtimeDrafts.for>;
  text: string;
  attachments?: readonly MessageAttachment[];
  plan?: boolean;
  canRestore?: () => boolean;
  transformText?: (text: string) => string;
  focusComposer: () => void;
}): Promise<void> {
  if (opts.draft.restoringTurn) return;
  opts.draft.restoringTurn = true;
  try {
    const hydrated = await hydrateRetryAttachments(opts.attachments, (aid) =>
      fetchRuntimeSessionAttachmentBytes(opts.sessionId, aid),
    );
    if (!runtimeDrafts.owns(opts.sessionId, opts.draft) || (opts.canRestore && !opts.canRestore())) return;
    const cleanText = opts.transformText ? opts.transformText(opts.text) : opts.text;
    if (opts.plan) opts.draft.plan = true;
    if (cleanText) opts.draft.text = mergeQueuedEdit(opts.draft.text, cleanText);
    if (hydrated.length > 0) opts.draft.images = mergeQueuedAttachments(opts.draft.images, hydrated);
    opts.draft.flushSave();
    opts.focusComposer();
  } catch (e) {
    toastError('Couldn’t restore message attachments', e);
  } finally {
    opts.draft.restoringTurn = false;
  }
}

export async function buildFailedTurnResendDraft(opts: {
  sessionId: string;
  draft: ReturnType<typeof runtimeDrafts.for>;
  text: string;
  attachments?: readonly MessageAttachment[];
  plan?: boolean;
}): Promise<RuntimeDraftContent> {
  // History already contains the complete submitted prompt, including any IDE context.
  const sent = snapshotDraft(opts.draft);
  const images = await hydrateRetryAttachments(opts.attachments, (aid) =>
    fetchRuntimeSessionAttachmentBytes(opts.sessionId, aid),
  );
  // The historical turn can require Plan even with the independent draft
  // in Code. A Plan draft also remains a constraint on reusing an old task.
  return { ...sent, text: opts.text, images, context: [], fresh_context: false, plan: !!(opts.plan || sent.plan) };
}

export function restorePoppedQueuedMessageToDraft(opts: {
  activeSessionId: string;
  editedSessionId: string;
  text: string;
  restoredAtts: ComposerFile[];
  settings?: QueuedExecutionSettings;
  transformText?: (text: string) => string;
  focusComposer: () => void;
}): void {
  const targetDraft = runtimeDrafts.for(opts.editedSessionId);
  const cleanText =
    opts.editedSessionId === opts.activeSessionId && opts.transformText
      ? opts.transformText(opts.text)
      : opts.text;
  targetDraft.text = mergeQueuedEdit(targetDraft.text, cleanText);
  if (opts.restoredAtts.length > 0) targetDraft.images = mergeQueuedAttachments(targetDraft.images, opts.restoredAtts);
  const s = opts.settings;
  // The daemon always returns plan (even false) with a complete payload.
  // Missing overrides then mean inherit, not "reuse the current draft's".
  if (s?.plan !== undefined) {
    // Merging a queued task must never remove Plan from existing text.
    targetDraft.plan ||= s.plan;
    targetDraft.model = s.model === '' ? null : s.model;
    targetDraft.effort = (s.effort ?? null) as typeof targetDraft.effort;
    targetDraft.pickedMode = s.access_mode ?? null;
    targetDraft.freshContext = false;
    targetDraft.provider = null;
    targetDraft.accountId = null;
  }
  targetDraft.flushSave();
  if (opts.editedSessionId === opts.activeSessionId) opts.focusComposer();
}
