// A design page that shows the jobs making its artifact: it picks up the ones
// already running when it opens, and the ones started elsewhere (another
// window, a phone, an agent). Call during component init.
import { untrack } from 'svelte';
import { useResourceSync } from '../../../lib/resourceSync.svelte';
import { createStore } from './createStore.svelte';

export function useMediaJobs(workspaceId: () => string): void {
  $effect(() => {
    const id = workspaceId();
    untrack(() => void createStore.resume(id));
  });
  useResourceSync({ kinds: ['media_job'], refetch: () => createStore.resume(workspaceId()) });
}
