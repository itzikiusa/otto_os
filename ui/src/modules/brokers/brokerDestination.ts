// Where an old Message Brokers link goes now that a cluster opens in the
// workbench. Pure, unit-tested in ui/unit/brokerDestination.test.ts.

import type { Id } from '../../lib/api/types';

export interface BrokerDestination {
  route: string;
  /** The link named a cluster this workspace does not have. */
  missing: boolean;
}

/** `#/brokers/<id>` opens that cluster. `#/brokers` opens the one last looked
 *  at, else the first. A cluster that is gone, or no cluster at all, lands on
 *  the connection list: never on a different cluster than the one asked for. */
export function brokerDestination(asked: Id | undefined, last: Id | null, clusters: readonly { id: Id }[]): BrokerDestination {
  const wanted = asked || last;
  if (wanted) {
    return clusters.some((c) => c.id === wanted)
      ? { route: `database/${encodeURIComponent(wanted)}`, missing: false }
      : { route: 'connections', missing: clusters.length > 0 || !!asked };
  }
  return clusters[0] ? { route: `database/${encodeURIComponent(clusters[0].id)}`, missing: false } : { route: 'connections', missing: false };
}
