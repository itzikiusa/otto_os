import { api } from '../../lib/api/client';
import type { Connection } from '../../lib/api/types';
import { router } from '../../lib/router.svelte';
import { rememberWork } from '../../lib/rememberWork';
import { identity, readHistory } from '../../lib/recentHistory';
import { linkIdentity, readTasks, type TaskScope } from '../../lib/workspaceTasks';
import { openTaskLink, sameScope } from '../../shell/taskDestinations';
import type { RecentRow } from './recentRows';

export async function openRecent(scope: TaskScope, row: RecentRow, current: () => boolean): Promise<boolean> {
  if (!current()) return false;
  if (row.kind === 'design' && row.ref) return router.goChecked('design/a/' + encodeURIComponent(row.ref));
  if (!sameScope(scope)) return false;
  const entry = !row.task && row.ids.length ? readHistory(scope).entries.find(e => row.ids.includes(e.id)) : undefined;
  if (row.kind === 'connection') {
    if (entry?.visit.kind !== 'connection' || entry.visit.id !== row.ref) return false;
    const rows = await api.get<Connection[]>('/workspaces/' + scope.workspace + '/connections');
    if (!current() || !rows.some(c => c.id === row.ref && (!c.workspace_id || c.workspace_id === scope.workspace))) return false;
    // Use the opaque visit id. The receiving page resolves this account's
    // own history and opens details only, never a workbench or shell.
    return router.goChecked('connections/recent/' + row.ids[0]);
  }
  const link = row.link;
  if (!link) return false;
  if (row.task) {
    const task = readTasks(scope)?.tasks.find(t => t.links.some(l => l.uid === link.uid && linkIdentity(l) === linkIdentity(link)));
    return !!task && openTaskLink(scope, link, task.links, current);
  }
  if (row.ids.length && (!entry || identity(entry.visit) !== linkIdentity(link))) return false;
  const opened = await openTaskLink(scope, link, [], current);
  if (opened && sameScope(scope) && entry?.visit.kind === 'database') rememberWork(entry.visit, scope.workspace);
  return opened;
}
