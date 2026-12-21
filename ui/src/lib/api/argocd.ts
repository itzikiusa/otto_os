// Argo CD API client — thin typed wrappers over the generic `api` helper for
// the `/argocd/*` routes (docs/contracts/api.md "Argo CD", crates/otto-argocd).
// Every per-application route takes `?app_namespace=` for an application
// outside Argo CD's own namespace.

import { api } from './client';
import type {
  ArgoCdActionResult,
  ArgoCdApp,
  ArgoCdAppDetail,
  ArgoCdConnection,
  ArgoCdDiffItem,
  ArgoCdEvent,
  ArgoCdLogs,
  ArgoCdManifests,
  ArgoCdResourceActionReq,
  ArgoCdRollbackReq,
  ArgoCdRollout,
  ArgoCdSyncReq,
  ArgoCdTestResp,
  ArgoCdTree,
  CreateArgoCdConnectionReq,
  PatchArgoCdConnectionReq,
} from './types';

const con = (id: string) => `/argocd/connections/${encodeURIComponent(id)}`;
const q = (o: Record<string, string | number | boolean | undefined>) =>
  new URLSearchParams(Object.entries(o).filter(([, v]) => v !== undefined && v !== '').map(([k, v]) => [k, String(v)])).toString();

/** One application of one connection (`ns`: its `app_namespace`, when set). */
export interface ArgoAppRef {
  connection: string;
  app: string;
  ns?: string;
}
const app = (r: ArgoAppRef, part = '', extra: Record<string, string | number | boolean | undefined> = {}) =>
  `${con(r.connection)}/apps/${encodeURIComponent(r.app)}${part}?${q({ app_namespace: r.ns, ...extra })}`;

export const argocdApi = {
  listConnections: () => api.get<ArgoCdConnection[]>('/argocd/connections'),
  createConnection: (body: CreateArgoCdConnectionReq) => api.post<ArgoCdConnection>('/argocd/connections', body),
  updateConnection: (id: string, body: PatchArgoCdConnectionReq) => api.patch<ArgoCdConnection>(con(id), body),
  /** Also deletes the token from the Keychain. */
  deleteConnection: (id: string) => api.del<void>(con(id)),
  /** Always resolves (a failed connection is `ok: false`). */
  testConnection: (id: string) => api.post<ArgoCdTestResp>(`${con(id)}/test`, {}),

  apps: (id: string, signal?: AbortSignal) => api.get<ArgoCdApp[]>(`${con(id)}/apps`, signal),
  app: (r: ArgoAppRef, signal?: AbortSignal) => api.get<ArgoCdAppDetail>(app(r), signal),
  tree: (r: ArgoAppRef, signal?: AbortSignal) => api.get<ArgoCdTree>(app(r, '/tree'), signal),
  windows: (r: ArgoAppRef) => api.get<ArgoCdAppDetail>(app(r, '', {windows:true})),
  inspect: (r: ArgoAppRef, signal?: AbortSignal) => api.long.get<ArgoCdTree>(app(r, '/tree', { inspect: true }), signal),
  rollouts: (r: ArgoAppRef, signal?: AbortSignal) => api.get<ArgoCdRollout[]>(app(r, '/rollouts'), signal),
  events: (r: ArgoAppRef) => api.get<ArgoCdEvent[]>(app(r, '/events')),
  diff: (r: ArgoAppRef) => api.get<ArgoCdDiffItem[]>(app(r, '/diff')),
  manifests: (r: ArgoAppRef, revision?: string) => api.get<ArgoCdManifests>(app(r, '/manifests', { revision })),
  logs: (r: ArgoAppRef, pod: string, namespace?: string, container?: string) =>
    api.get<ArgoCdLogs>(app(r, '/logs', { pod, namespace, container })),

  sync: (r: ArgoAppRef, body: ArgoCdSyncReq) => api.post<ArgoCdActionResult>(app(r, '/sync'), body),
  refresh: (r: ArgoAppRef, hard: boolean) => api.post<ArgoCdActionResult>(app(r, '/refresh'), { hard }),
  rollback: (r: ArgoAppRef, body: ArgoCdRollbackReq) => api.post<ArgoCdActionResult>(app(r, '/rollback'), body),
  stop: (r: ArgoAppRef, confirm_name: string) => api.post<ArgoCdActionResult>(app(r, '/stop'), { confirm_name }),
  resourceAction: (r: ArgoAppRef, body: ArgoCdResourceActionReq) =>
    api.post<ArgoCdActionResult>(app(r, '/resource-action'), body),
};
