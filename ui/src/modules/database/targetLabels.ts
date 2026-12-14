import type { BrokerCluster, Connection } from '../../lib/api/types';
import { connectionLabels } from '../../lib/connectionLabels';
import { hostOf } from '../../lib/database/connectionTarget';

export function targetLabels(
  connections: readonly Connection[],
  clusters: readonly BrokerCluster[],
  terminals: readonly { connId: string; name: string }[],
  profile: (id: string) => Connection | null,
) {
  // The live terminal keeps its original session. Prefer the saved profile's
  // current display name after a rename, including in the compact picker.
  return connectionLabels([
    ...connections.map(c => ({ id: c.id, name: c.name, scope: hostOf(c) || c.environment })),
    ...clusters.map(c => ({ id: c.id, name: c.name, scope: c.environment || 'Kafka' })),
    ...terminals.map(t => {
      const c = profile(t.connId);
      return { id: t.connId, name: c?.name ?? t.name, scope: c && (hostOf(c) || c.environment) };
    }),
  ], row => row.scope);
}
