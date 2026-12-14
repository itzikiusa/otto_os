import { api } from '../lib/api/client';
import type { Connection, DbSavedQuery } from '../lib/api/types';
import { router } from '../lib/router.svelte';
import { database } from '../lib/stores/database.svelte';
import { taskRoute, type QueryLink } from '../lib/workspaceTasks';

// DB tabs survive workspace switches. A global connection may host saved
// queries from several workspaces, so verify BOTH ends even for the live tab.
function matches(c: Connection, workspace: string, link: QueryLink) {
  return c.id === link.connection && (!c.workspace_id || c.workspace_id === workspace) &&
    c.environment === link.environment && c.kind !== 'ssh' && c.kind !== 'custom';
}

function belongs(q: DbSavedQuery, workspace: string, connection: string) {
  return q.workspace_id === workspace && (!q.connection_id || q.connection_id === connection);
}

export function currentQuery(workspace: string): QueryLink | null {
  const c = database.selectedConn;
  if (!c || database.activePane || database.mainTab !== 'query') return null;
  const id = database.tabs[database.activeTab]?.savedQueryId;
  const q = database.savedQueries.find(q => q.id === id && belongs(q, workspace, c.id));
  if (!q) return null;
  const link: QueryLink = {
    kind: 'database', id: q.id, connection: c.id, environment: c.environment,
    label: [q.name, c.name, c.environment].join(' · '),
  };
  return matches(c, workspace, link) ? link : null;
}

export async function openQuery(workspace: string, link: QueryLink, valid: () => boolean): Promise<boolean> {
  // A database/<id> route can dial a host or start a terminal. Only return
  // to a database the person has already selected in this window.
  const ready = () => valid() && !database.activePane && !!database.selectedConn &&
    matches(database.selectedConn, workspace, link) && database.openConnIds.includes(link.connection);
  if (!ready()) return false;
  const base = '/workspaces/' + workspace;
  const [connections, queries] = await Promise.all([
    api.get<Connection[]>(base + '/connections'),
    api.get<DbSavedQuery[]>(base + '/db/saved-queries'),
  ]);
  const query = queries.find(q => q.id === link.id && belongs(q, workspace, link.connection));
  if (!query || !connections.some(c => matches(c, workspace, link)) || !ready()) return false;
  if (router.module !== 'database' && !await router.goChecked(taskRoute(link))) return false;
  if (!ready()) return false;
  // Focus the existing buffer (including any unsaved edits) or load a tab
  // from the saved text. Execution stays with the Run button.
  database.openSavedQuery(query);
  return true;
}
