// Only imported for in:query or exact identifiers on the active Database page.
// Use its existing list. Never open a connection or run SQL from search.
import type { Command } from './commands.svelte';
import { lightMode, lightRouteAllowed } from './lightMode.svelte';
import { router } from './router.svelte';
import { auth } from './stores/auth.svelte';
import { database } from './stores/database.svelte';
import { ws } from './stores/workspace.svelte';
import { linkIdentity } from './workspaceTasks';

export function savedQueryCommands(): Command[] {
  const connection = database.selectedConn;
  const workspace = ws.currentId;
  const owner = auth.me?.id;
  if (!owner || !workspace || !connection || connection.kind === 'ssh' || connection.kind === 'custom') return [];
  const { id: connectionId, environment, name } = connection;
  const ready = () => auth.me?.id === owner && auth.can('database', 'view') &&
    (!lightMode.active || lightRouteAllowed('database')) && ws.currentId === workspace &&
    router.module === 'database' && !database.activePane && !database.savedQueriesError &&
    database.openConnIds.includes(connectionId) && database.selectedConn?.id === connectionId &&
    database.selectedConn.environment === environment &&
    (!database.selectedConn.workspace_id || database.selectedConn.workspace_id === workspace);
  if (!ready()) return [];
  const belongs = (q: { workspace_id: string; connection_id?: string | null }) =>
    q.workspace_id === workspace && (!q.connection_id || q.connection_id === connectionId);
  return database.savedQueries.filter(belongs).map(({ id, name: label }, index) => ({
    id: 'cached-query.' + index, title: 'Open ' + label, group: 'Saved query', detail: name + ' · ' + environment,
    artifact: { source: 'query', temporary: true,
      key: linkIdentity({ kind: 'database', id, label, connection: connectionId, environment }) },
    run: () => {
      if (!ready()) return;
      const current = database.savedQueries.find(q => q.id === id && belongs(q));
      if (current) database.openSavedQuery(current);
    },
  }));
}
