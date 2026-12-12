// Edits and Undo normally rehydrate from the daemon. Keep a small,
// per-session fallback for older daemons and preserve local attachment order.
import type { QueuedPrompt, RuntimePromptReq, UnqueuePromptResp } from '../../../lib/api/types';
import type { ComposerFile } from '../../../lib/stores/runtimeDrafts.svelte';

export type QueuedExecutionSettings = Pick<RuntimePromptReq, 'model' | 'effort' | 'access_mode' | 'plan'>;
export interface QueuedDraft {
  owner: string;
  attachments: ComposerFile[];
  settings: QueuedExecutionSettings;
}

// One draft budget across all queues. An entry count alone could retain
// 64 × 16 MiB of uploads plus base64 overhead.
const QUEUE_CACHE_CHARS = 24 * 1024 * 1024;
function settingsOf(req: QueuedExecutionSettings): QueuedExecutionSettings {
  return {
    ...(req.model !== undefined ? { model: req.model } : {}),
    ...(req.effort !== undefined ? { effort: req.effort } : {}),
    ...(req.access_mode !== undefined ? { access_mode: req.access_mode } : {}),
    plan: req.plan ?? false,
  };
}

function attachmentsOf(req: Pick<RuntimePromptReq, 'images' | 'files'>): ComposerFile[] {
  const images = req.images ?? [];
  return [
    ...images.map((img, i) => ({ ...img, name: img.name?.trim() || (images.length > 1 ? `Screenshot ${i + 1}` : 'Screenshot') })),
    ...(req.files ?? []).map((f) => ({ ...f, name: f.name || 'Attachment' })),
  ];
}

export function rememberQueuedDraft(
  cache: Map<string, QueuedDraft>,
  owner: string,
  queuedId: string,
  req: RuntimePromptReq,
  local?: readonly ComposerFile[],
): void {
  const attachments = local?.length ? local.map((a) => ({ ...a })) : attachmentsOf(req);
  cache.set(queuedId, { owner, attachments, settings: settingsOf(req) });
  if (cache.size > 64) cache.delete(cache.keys().next().value!);
  if (!attachments.length) return;
  let budget = QUEUE_CACHE_CHARS;
  for (const draft of [...cache.values()].reverse()) {
    for (const a of draft.attachments) budget -= a.data_base64.length;
    if (budget < 0) draft.attachments = [];
  }
}

export function releaseQueuedDrafts(cache: Map<string, QueuedDraft>, owner: string, keep: readonly QueuedPrompt[] = []): void {
  if (!cache.size) return;
  const still = new Set(keep.map((q) => q.id));
  for (const [qid, draft] of cache) {
    if (draft.owner === owner && !still.has(qid)) cache.delete(qid);
  }
}

export function restoreQueuedDraft(owner: string, resp: UnqueuePromptResp | void, cached?: QueuedDraft) {
  const own = cached?.owner === owner ? cached : undefined;
  const settings = resp && resp.plan !== undefined ? settingsOf(resp) : own?.settings ?? {};
  const attachments = own?.attachments.length ? own.attachments : resp ? attachmentsOf(resp) : [];
  return { text: resp?.text, attachments, settings };
}
