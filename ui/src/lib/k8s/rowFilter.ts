// The Kubernetes table's free-text filter (split out of stores/k8s.svelte.ts,
// which re-exports both helpers).
import type { K8sRow } from '../api/types';

/** The lowercased text a filter matches against: the columns a user would
 *  scan (name, namespace, status, node, ip, extra values, images, labels). */
export function rowHaystack(r: K8sRow): string {
  return [
    r.name,
    r.namespace,
    r.status,
    r.node ?? '',
    r.ip ?? '',
    ...Object.values(r.extra ?? {}),
    ...(r.images ?? []),
    ...Object.entries(r.labels ?? {}).map(([k, v]) => `${k}=${v}`),
  ]
    .join('\n')
    .toLowerCase();
}

/** Case-insensitive substring match over [`rowHaystack`]. */
export function rowMatches(r: K8sRow, q: string): boolean {
  if (!q) return true;
  return rowHaystack(r).includes(q);
}
