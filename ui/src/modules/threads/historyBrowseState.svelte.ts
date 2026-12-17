import { daemonOrigin } from '../../lib/api/client';
import { auth } from '../../lib/stores/auth.svelte';
import { windowId } from '../../lib/win';

/** Both the inbox and the separate History search belong to this window's
 *  view of the workspace. Session ids alone are local to one connection. */
export function threadInboxScope(workspaceId: string | null): string {
  return JSON.stringify([daemonOrigin(), auth.me?.id ?? null, windowId, workspaceId]);
}

class HistoryBrowseState {
  search = $state('');
  cursors = $state.raw<{ before_at: string; before_id: string }[]>([]);
  scroll = $state(0);
  archivePages = $state(0);
  viewingArchive = $state(false);
  selected = $state<string | null>(null);
}

// A search may contain private text. Keep this transient browser in memory
// across visits, with recent workspaces bounded even on a long-lived Mac.
const browsers = new Map<string, HistoryBrowseState>();

export function historyBrowseState(workspaceId: string | null): HistoryBrowseState {
  const key = threadInboxScope(workspaceId);
  const state = browsers.get(key) ?? new HistoryBrowseState();
  browsers.delete(key);
  browsers.set(key, state);
  if (browsers.size > 24) browsers.delete(browsers.keys().next().value!);
  return state;
}
