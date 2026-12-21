// Component form of `syncResource` (lib/resourceSync.ts): call during a
// component's init. Follows the enclosing kept-alive page (a hidden page
// fetches once when shown again) and stops with the component.
import { onDestroy, untrack } from 'svelte';
import { usePageActive } from './pageActive.svelte';
import { syncResource, type ResourceSync, type ResourceSyncOptions } from './resourceSync';

export function useResourceSync(opts: ResourceSyncOptions): ResourceSync {
  const isActive = opts.active ?? usePageActive();
  const sync = syncResource({ ...opts, active: isActive });
  $effect(() => {
    if (isActive()) untrack(() => sync.resume());
  });
  onDestroy(() => sync.stop());
  return sync;
}
