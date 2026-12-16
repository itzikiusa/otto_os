// "Apply code changes" (Java HotSwap): save the open edits, then the daemon builds the
// program the way its Debug start did and reloads the changed method bodies into the
// running JVM. A change it cannot take (a new method or field) is refused by name.
import { api } from '../../../lib/api/client';
import type { IdeDebugCommandResp, IdeDebugSessionSnapshot } from '../../../lib/api/types';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { hotSwapRun } from './ideHotSwapState.svelte';

export interface HotSwapHost {
  activeDebug: IdeDebugSessionSnapshot | null;
  saveAll(): Promise<boolean>;
  applyDebugSnapshot(snap: IdeDebugSessionSnapshot): void;
}

/** A live session whose adapter can reload code (the built-in Java bridge). */
export function canHotSwap(s: IdeDebugSessionSnapshot | null | undefined): boolean {
  return !!s?.supports_hot_swap && (s.state === 'paused' || s.state === 'running');
}

export async function applyCodeChanges(host: HotSwapHost): Promise<void> {
  const s = host.activeDebug;
  if (!s || !canHotSwap(s) || hotSwapRun.busy) return;
  const busy = toasts.info('Applying code changes…', 'Building the project');
  hotSwapRun.busy = true;
  try {
    const saved = await host.saveAll();
    if (host.activeDebug?.id !== s.id || !canHotSwap(host.activeDebug)) return;
    if (saved === false) throw new Error('Save the remaining changes before rebuilding.');
    const resp = await api.long.post<IdeDebugCommandResp>(
      `/ide/debug/sessions/${encodeURIComponent(s.id)}/command`,
      { action: 'hot_swap' },
    );
    if (host.activeDebug?.id !== s.id || !canHotSwap(host.activeDebug)) return;
    host.applyDebugSnapshot(resp.session);
    const notice = resp.notice ?? 'code changes applied';
    toasts.success('Apply code changes', `${notice.charAt(0).toUpperCase()}${notice.slice(1)}`);
  } catch (e) {
    // Stop ended the session (and its rebuild): nothing failed that the person must hear of.
    if (host.activeDebug?.state !== 'terminated') toastError('Couldn’t apply code changes', e);
  } finally {
    hotSwapRun.busy = false;
    toasts.dismiss(busy);
  }
}
