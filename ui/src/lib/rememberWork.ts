import { untrack } from 'svelte';
import { auth } from './stores/auth.svelte';
import { ws } from './stores/workspace.svelte';
import type { Visit } from './recentHistory';

// Load the serializer only on first use. Ignore a late write after switching
// accounts or workspaces. A blocked storage partition cannot block navigation.
export function rememberWork(visit: Visit, workspace?: string | null): void {
  untrack(() => {
    const user = auth.me?.id, current = ws.currentId;
    if (!user || !current || (workspace && workspace !== current)) return;
    const at = Date.now();
    void import('./recentHistory').then(({ rememberVisit }) => {
      if (user !== auth.me?.id || current !== ws.currentId) return;
      if (rememberVisit({ user, workspace: current }, visit, at)) window.dispatchEvent(new Event('otto:recent'));
    }).catch(() => {});
  });
}
