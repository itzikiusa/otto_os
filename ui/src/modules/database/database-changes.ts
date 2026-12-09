// Pure labels for the Database changes view (DatabaseChanges.svelte).
import type { ChangeDetail, ChangeTarget } from '../../lib/api/types';
import { plural } from '../../lib/plural';

type Conn = { id: string; name: string; environment?: string | null };

/** A person's display name from the detail, else the id. */
export function personName(detail: ChangeDetail | null, id: string | null | undefined): string {
  return id ? (detail?.people?.[id] ?? id) : '';
}

/** A target's connection name, else its id. */
export function connectionName(conns: Conn[], id: string): string {
  return conns.find((c) => c.id === id)?.name ?? id;
}

/** The Execute confirmation: the revision and every target with its connection and environment. */
export function executeMessage(revision: number, targets: ChangeTarget[], conns: Conn[]): string {
  const lines = targets.map((t) => {
    const env = conns.find((c) => c.id === t.connection_id)?.environment;
    return `• ${t.node.replace(/^db:/, '')} on ${connectionName(conns, t.connection_id)}${env ? ` (${env})` : ''}`;
  });
  return `Run revision ${revision} on ${plural(targets.length, 'database')}? It can change data or schema, one target after another.\n\n${lines.join('\n')}`;
}
