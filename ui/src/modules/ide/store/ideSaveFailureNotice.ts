// The "Couldn’t save <file>" notice for failed autosaves (split out of ideBufferPerf.ts):
// the tab shows "Not saved" and ONE persistent notice with Retry is shown per buffer
// until a save of it succeeds. The buffer content is never touched.
import { loadErrorText } from '../../../lib/loadError';
import { toasts } from '../../../lib/toast.svelte';
import { IdeSaveFailures, saveFailureTitle } from './ideSaveFailures';
import type { IdeOpenTab } from './ideTypes';

export const ideSaveFailures = new IdeSaveFailures();
const noticeIds = new Map<string, number>();
/** Long enough to stay until handled; dismissed as soon as a save succeeds. */
const NOTICE_TTL_MS = 24 * 60 * 60 * 1000;

export function markSaveSucceeded(tab: IdeOpenTab, path: string): void {
  tab.saveError = undefined;
  if (!ideSaveFailures.succeed(path)) return;
  const id = noticeIds.get(path);
  noticeIds.delete(path);
  if (id !== undefined) toasts.dismiss(id);
}

export function markSaveFailed(tab: IdeOpenTab, path: string, e: unknown, retry: () => void): void {
  const reason = loadErrorText(e);
  tab.saveError = reason;
  if (!ideSaveFailures.fail(path, tab.name, reason)) return;
  const id = toasts.push('error', saveFailureTitle(tab.name), `${reason}. Your changes are kept in the editor.`, NOTICE_TTL_MS, {
    action: { label: 'Retry', run: () => { noticeIds.delete(path); ideSaveFailures.succeed(path); retry(); } },
  });
  noticeIds.set(path, id);
}
