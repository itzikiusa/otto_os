// Bulk Archive / Close helper for ThreadSidebar multi-select mode.

import type { Session } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { loadErrorText } from '../../lib/loadError';
import { plural } from '../../lib/plural';
import { toasts } from '../../lib/toast.svelte';
import { bulkFailureText, ws } from '../../lib/stores/workspace.svelte';
import { isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
import { threads } from './threadsStore.svelte';

function isThreadWorking(s: Session): boolean {
  if (isRuntimeThread(s)) {
    const r = runtimeThreads.get(s.id);
    return r?.status === 'working' || r?.status === 'starting' || r?.status === 'awaiting_permission';
  }
  return ws.isAgentMidTurn(s.id);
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
