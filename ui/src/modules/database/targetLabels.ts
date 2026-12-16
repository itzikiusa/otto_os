import type { BrokerCluster, Connection } from '../../lib/api/types';
import { connectionLabels } from '../../lib/connectionLabels';
import { connectionRoute } from '../../lib/database/connectionTarget';

export function targetLabels(
  connections: readonly Connection[],
  clusters: readonly BrokerCluster[],
  terminals: readonly { connId: string; name: string }[],
  profile: (id: string) => Connection | null,
) {
  // The live terminal keeps its original session. Prefer the saved profile's
  // current display name after a rename, including in the compact picker.
  const identities = [
    ...connections.map(c => ({ id: c.id, name: c.name, scope: connectionRoute(c).destination || c.environment })),
    ...clusters.map(c => ({ id: c.id, name: c.name, scope: c.environment || 'Kafka' })),
  ];
  const known = new Set(identities.map(i => i.id));
  for (const t of terminals) {
    if (known.has(t.connId)) continue;
    const c = profile(t.connId);
    identities.push({ id: t.connId, name: c?.name ?? t.name, scope: c ? connectionRoute(c).destination || c.environment : '' });
  }
  // Compute against the whole directory. Adding another tab cannot
  // relabel an existing one. Keep the identifying part out of the ellipsis.
  const labels = connectionLabels(identities, row => row.scope, 'suffix');
  const short = connectionLabels(identities, () => '', 'suffix');
  for (const row of identities) {
    if (labels.get(row.id)!.length - row.name.length > 18) labels.set(row.id, short.get(row.id)!);
  }
  return labels;
}
