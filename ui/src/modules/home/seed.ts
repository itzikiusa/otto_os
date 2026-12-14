// First-visit seed for Home (home.svelte.ts `ensureDefault`). A new user's
// first Home must not be a wall of empty widgets: the inbox above the widgets
// already lists the agents and threads, so no Agents widget; Kubernetes only
// when a cluster is registered and a DB dashboard only when one exists — and
// then pointed at that dashboard.

import { api } from '../../lib/api/client';
import type { DbDashboard, Feature, K8sCluster } from '../../lib/api/types';
import type { HomeBoxKind } from '../../lib/home/kinds';

export interface SeedData {
  /** At least one Kubernetes cluster is registered. */
  clusters: boolean;
  /** The first DB dashboard of the workspace, or null. */
  dashboardId: string | null;
}

export interface SeedBox {
  kind: HomeBoxKind;
  config: Record<string, unknown>;
}

/** The boxes to seed, given what the user can view and what has data. */
export function seedBoxes(can: (f: Feature) => boolean, data: SeedData): SeedBox[] {
  const out: SeedBox[] = [];
  if (can('kubernetes') && data.clusters) out.push({ kind: 'k8s', config: {} });
  if (can('database') && data.dashboardId) out.push({ kind: 'db-dashboard', config: { dashboardId: data.dashboardId } });
  return out;
}

/** Keep these two optional reads independent. If there is nothing to
 *  suggest, distinguish an interrupted request from an empty result. */
export async function probeSeedData(wsId: string | null, can: (f: Feature) => boolean): Promise<SeedData | null> {
  let failed = false;
  const first = <T>(path: string) => api.get<T[]>(path).then(rows => rows[0], () => { failed = true; });
  const [cluster, dashboard] = await Promise.all([
    can('kubernetes') && first<K8sCluster>('/k8s/clusters'),
    can('database') && wsId && first<DbDashboard>(`/workspaces/${encodeURIComponent(wsId)}/db/dashboards`),
  ]);
  if (failed && !cluster && !dashboard) return null;
  return { clusters: !!cluster, dashboardId: dashboard ? dashboard.id : null };
}
