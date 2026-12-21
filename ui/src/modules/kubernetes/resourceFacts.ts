import type { K8sRow } from '../../lib/api/types';
import { formatAge, formatBytes, formatMillicores, rowAge } from './k8s-util';

/** Overview facts: normalized row fields first, then kind-specific extras. */
export function resourceFacts(row: K8sRow | null): [string, string][] {
  const out: [string, string][] = [];
  if (!row) return out;
  out.push(['Status', row.status]);
  if (row.ready) out.push(['Ready', row.ready]);
  if (row.restarts != null) out.push(['Restarts', String(row.restarts)]);
  out.push(['Age', formatAge(rowAge(row))]);
  if (row.node) out.push(['Node', row.node]);
  if (row.ip) out.push(['IP', row.ip]);
  if (row.cpu != null) out.push(['CPU', formatMillicores(row.cpu)]);
  if (row.mem != null) out.push(['Memory', formatBytes(row.mem)]);
  // Extras a fixed fact / section already covers.
  const skip = new Set(['ready', 'selector', 'phase', 'key_count', 'uid', 'pod_ready']);
  for (const [k, v] of Object.entries(row.extra ?? {})) if (v && !skip.has(k)) out.push([k.replace(/_/g, ' '), v]);
  return out;
}
