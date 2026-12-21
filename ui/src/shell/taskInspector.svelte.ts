import { untrack } from 'svelte';
import { nativePaneAvailable } from '../lib/nativePane';
import { sidePane } from '../lib/stores/sidePane.svelte';
import { auth } from '../lib/stores/auth.svelte';
import { ws } from '../lib/stores/workspace.svelte';
import type { TaskScope } from '../lib/workspaceTasks';

// The child becomes ready after the picker closes. Drop the request on a
// route, identity or pane change and never move an unrelated native window.
export function detachWhenReady(scope: TaskScope, route: string) {
  if (!nativePaneAvailable || sidePane.detached) return;
  const stop = $effect.root(() => {
    const timer = setTimeout(() => stop(), 12000);
    $effect(() => {
      const canceled = auth.me?.id !== scope.user || ws.current?.id !== scope.workspace ||
        sidePane.route !== route || sidePane.status === 'error' || sidePane.detached;
      if (canceled) { stop(); return; }
      if (sidePane.status === 'ready' && sidePane.active && !sidePane.nativeBusy) {
        untrack(() => sidePane.detachPane('side'));
        stop();
      }
    });
    return () => clearTimeout(timer);
  });
}
