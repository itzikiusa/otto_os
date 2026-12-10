// GitHub Actions API client — thin typed wrappers over the generic `api`
// helper for the `/gha/*` routes (docs/contracts/api.md "GitHub Actions",
// crates/otto-gha). Connections are the caller's own git accounts + repos;
// the log routes are the Jenkins log engine's under another base
// (modules/ci/jenkins/log/logApi.ts `logApiAt`).

import { api } from './client';
import type {
  CreateGhaConnectionReq,
  GhaActionReq,
  GhaActionResult,
  GhaAnnotations,
  GhaArtifacts,
  GhaChanges,
  GhaConnection,
  GhaDispatchForm,
  GhaHistory,
  GhaPin,
  GhaRunPage,
  GhaRunView,
  GhaStatusResp,
  GhaWorkflow,
  GitAccount,
  PatchGhaConnectionReq,
  RemoteRepoSummary,
} from './types';

type Q = Record<string, string | number | undefined>;
const con = (id: string) => `/gha/connections/${encodeURIComponent(id)}`;
const q = (o: Q) =>
  new URLSearchParams(Object.entries(o).filter(([, v]) => v !== undefined && v !== '').map(([k, v]) => [k, String(v)])).toString();
const at = (id: string, path: string, o: Q) => `${con(id)}/${path}?${q(o)}`;

export const ghaApi = {
  listConnections: () => api.get<GhaConnection[]>('/gha/connections'),
  createConnection: (body: CreateGhaConnectionReq) => api.post<GhaConnection>('/gha/connections', body),
  updateConnection: (id: string, body: PatchGhaConnectionReq) => api.patch<GhaConnection>(con(id), body),
  /** The git account and its token stay. */
  deleteConnection: (id: string) => api.del<void>(con(id)),
  /** The person's GitHub accounts (Settings ▸ Git accounts) a connection can use. */
  accounts: () => api.get<GitAccount[]>('/git/accounts').then((all) => all.filter((a) => a.provider === 'github' && !a.api_base_url)),
  /** Repositories the account can see (`q` searches). */
  remoteRepos: (accountId: string, query = '') => api.get<RemoteRepoSummary[]>(`/git/accounts/${encodeURIComponent(accountId)}/remote-repos${query ? `?q=${encodeURIComponent(query)}` : ''}`),

  status: (id: string, signal?: AbortSignal) => api.get<GhaStatusResp>(`${con(id)}/status`, signal),
  workflows: (id: string, repo: string, signal?: AbortSignal) => api.get<GhaWorkflow[]>(at(id, 'workflows', { repo }), signal),
  runs: (id: string, o: { repo: string; workflow_id?: number; branch?: string; status?: string; page?: number; per_page?: number }, signal?: AbortSignal) =>
    api.get<GhaRunPage>(at(id, 'runs', o), signal),
  run: (id: string, repo: string, run_id: number, attempt?: number, signal?: AbortSignal) => api.get<GhaRunView>(at(id, 'run', { repo, run_id, attempt }), signal),
  annotations: (id: string, repo: string, run_id: number, attempt?: number) => api.get<GhaAnnotations>(at(id, 'run/annotations', { repo, run_id, attempt })),
  artifacts: (id: string, repo: string, run_id: number) => api.get<GhaArtifacts>(at(id, 'run/artifacts', { repo, run_id })),
  /** The artefact zip's route (streamArtifactDownload; `/save` on the desktop app). */
  artifactPath: (id: string, repo: string, artifact_id: number) => at(id, 'artifact', { repo, artifact_id }),
  changes: (id: string, repo: string, run_id: number) => api.get<GhaChanges>(at(id, 'run/changes', { repo, run_id })),
  history: (id: string, o: { repo: string; workflow_id: number; branch?: string; actor?: string; event?: string; status?: string; q?: string; limit?: number }, signal?: AbortSignal) =>
    api.get<GhaHistory>(at(id, 'history', o), signal),
  dispatchForm: (id: string, repo: string, workflow_id: number, ref?: string) => api.get<GhaDispatchForm>(at(id, 'dispatch-form', { repo, workflow_id, ref })),
  pins: (id: string) => api.get<GhaPin[]>(`${con(id)}/pins`),
  setPin: (id: string, repo: string, workflow_id: number, pinned: boolean) => api.put<GhaPin[]>(`${con(id)}/pins`, { repo, workflow_id, pinned }),
  action: (id: string, body: GhaActionReq) => api.post<GhaActionResult>(`${con(id)}/action`, body),
  /** The log engine's base path (job = repo, number = job id). */
  logBase: (id: string) => `${con(id)}/log`,
};
