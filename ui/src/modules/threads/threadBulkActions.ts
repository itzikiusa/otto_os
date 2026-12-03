// Bulk Archive / Close helper for ThreadSidebar multi-select mode.

import type { Session } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { loadErrorText } from '../../lib/loadError';
import { plural } from '../../lib/plural';
import { toasts } from '../../lib/toast.svelte';
import { bulkFailureText, ws } from '../../lib/stores/workspace.svelte';
import { isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
import { threads } from './threadsStore.svelte';
import { threadMeta } from './threadMeta.svelte';

function isThreadWorking(s: Session): boolean {
  if (isRuntimeThread(s)) {
    const r = runtimeThreads.get(s.id);
    return r?.status === 'working' || r?.status === 'starting' || r?.status === 'awaiting_permission';
  }
  return ws.isAgentMidTurn(s.id);
}

/** Pin (or unpin if all are already pinned) a batch of threads. */
export async function bulkPinThreads(selected: readonly Session[]): Promise<boolean> {
  if (selected.length === 0) return false;
  const allPinned = selected.every((s) => threads.isPinned(s.id));
  await Promise.allSettled(selected.map((s) => threadMeta.write(s.id, { thread_pinned: allPinned ? null : true })));
  toasts.info(allPinned ? `Unpinned ${plural(selected.length, 'thread')}` : `Pinned ${plural(selected.length, 'thread')}`);
  return true;
}

/** Move a batch of live threads to History (agents keep running). */
export async function bulkHistoryThreads(selected: readonly Session[]): Promise<boolean> {
  if (selected.length === 0) return false;
  await Promise.allSettled(selected.map((s) => threadMeta.write(s.id, { thread_history: true })));
  toasts.info(`Moved ${plural(selected.length, 'thread')} to History`);
  return true;
}

/** Permanently delete a batch of threads after one confirmation. */
export async function bulkDeleteThreads(selected: readonly Session[]): Promise<boolean> {
  if (selected.length === 0) return false;
  const ok = await confirmer.ask(
    `Delete ${plural(selected.length, 'thread')} and their transcripts? This cannot be undone.`,
    { title: `Delete ${plural(selected.length, 'thread')}?`, confirmLabel: 'Delete', danger: true },
  );
  if (!ok) return false;
  const rt = selected.filter(isRuntimeThread);
  const legacy = selected.filter((s) => !isRuntimeThread(s));
  const failures: { title: string; cause: string }[] = [];
  for (const s of rt) {
    try {
      await runtimeThreads.remove(s.id);
      if (threads.paneIds.includes(s.id)) threads.closePane(s.id);
    } catch (e) {
      failures.push({ title: s.title || s.id, cause: loadErrorText(e) });
    }
  }
  for (const s of legacy) {
    try {
      await ws.killSession(s.id);
      if (threads.paneIds.includes(s.id)) threads.closePane(s.id);
    } catch (e) {
      failures.push({ title: s.title || s.id, cause: loadErrorText(e) });
    }
  }
  const deleted = selected.length - failures.length;
  if (deleted > 0) toasts.info(`Deleted ${plural(deleted, 'thread')}`);
  if (failures.length > 0) toasts.error('Couldn’t delete threads', bulkFailureText(failures));
  return true;
}

/** Close/archive a batch of live threads with one confirmation when any is working. */
export async function bulkArchiveOrCloseThreads(selected: readonly Session[]): Promise<boolean> {
  if (selected.length === 0) return false;
  const working = selected.filter(isThreadWorking).length;
  if (working > 0) {
    const ok = await confirmer.ask(
      `${plural(working, 'thread')} ${working === 1 ? 'is' : 'are'} working right now and will stop mid-turn. Archive/close ${plural(selected.length, 'thread')}?`,
      { title: `Archive ${plural(selected.length, 'thread')}?`, confirmLabel: 'Archive', danger: true },
    );
    if (!ok) return false;
  }
  const rt = selected.filter(isRuntimeThread);
  const legacy = selected.filter((s) => !isRuntimeThread(s));
  const failures: { title: string; cause: string }[] = [];
  for (const s of rt) {
    try {
      await runtimeThreads.close(s.id);
      if (threads.paneIds.includes(s.id)) threads.closePane(s.id);
    } catch (e) {
      failures.push({ title: s.title || s.id, cause: loadErrorText(e) });
    }
  }
  const closedRt = rt.length - failures.length;
  if (closedRt > 0) toasts.info(`${plural(closedRt, 'thread')} closed`);
  if (failures.length > 0) toasts.error('Couldn’t close threads', bulkFailureText(failures));
  if (legacy.length > 0) {
    await ws.archiveSessions(legacy.map((s) => s.id));
    for (const s of legacy) {
      if (threads.paneIds.includes(s.id)) threads.closePane(s.id);
    }
  }
  return true;
}
