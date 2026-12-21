import type { ContainersController } from './containersStore.svelte';
import type { PruneScope } from '../../lib/api/types/containers';
import { containersApi } from '../../lib/api/containers';
import { toastError } from '../../lib/toastError';
import { shouldRefresh } from './containers-perf';

export async function loadPruneReview(ctrl: ContainersController, scope: PruneScope, current: () => boolean) {
  try {
    const { reviewPrune } = await import('./prune-review');
    if (current()) await reviewPrune(ctrl, scope, current);
  } catch (e) {
    if (current()) toastError('Couldn’t load prune review', e);
  }
}

export async function syncLifecycle(ctrl: ContainersController, current: () => boolean, since: number, refreshed: number, signal: AbortSignal) {
  const events = await containersApi.events(ctrl.activeContextKey, since, signal).catch(() => null);
  if (signal.aborted || !current()) return;
  const now = Date.now();
  if (shouldRefresh(events, refreshed, now) && !ctrl.containersLoading) {
    const ok = await ctrl.refreshStatusOnly();
    if (!ok) return;
    if (!current()) {
      if (ctrl.activeTab === 'containers') await ctrl.loadContainers();
      return;
    }
    if (signal.aborted) return;
    ctrl.imagesLoaded = ctrl.volumesLoaded = ctrl.networksLoaded = false;
    await ctrl.loadContainers(true);
    if (!ctrl.containersError) refreshed = now;
  }
  return { since: events?.until ?? since, refreshed };
}
