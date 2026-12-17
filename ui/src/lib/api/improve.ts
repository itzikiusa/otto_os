// Self-improvement API helpers: per-workspace config, runs, and the edit
// version log (approve / reject / rollback).

import { api } from './client';
import type {
  BulkImprovementResp,
  ImprovementEdit,
  ImprovementRun,
  RunNowResp,
  SelfImprovementConfig,
  SelfImprovementSummary,
  UpdateSelfImprovementReq,
} from './types';

const enc = encodeURIComponent;

export const improveApi = {
  getConfig: (wsId: string) =>
    api.get<SelfImprovementConfig>(`/workspaces/${enc(wsId)}/self-improvement`),
  putConfig: (wsId: string, body: UpdateSelfImprovementReq) =>
    api.put<SelfImprovementConfig>(`/workspaces/${enc(wsId)}/self-improvement`, body),
  runNow: (wsId: string) =>
    api.post<RunNowResp>(`/workspaces/${enc(wsId)}/self-improvement/run`),
  listRuns: (wsId: string) =>
    api.get<ImprovementRun[]>(`/workspaces/${enc(wsId)}/improvement/runs`),
  getRun: (runId: string) =>
    api.get<{ run: ImprovementRun; edits: ImprovementEdit[] }>(
      `/improvement/runs/${enc(runId)}`,
    ),
  listEdits: (wsId: string, status = 'pending') =>
    api.get<ImprovementEdit[]>(
      `/workspaces/${enc(wsId)}/improvement/edits?status=${enc(status)}`,
    ),
  approve: (eid: string) =>
    api.post<ImprovementEdit>(`/improvement/edits/${enc(eid)}/approve`),
  reject: (eid: string) =>
    api.post<ImprovementEdit>(`/improvement/edits/${enc(eid)}/reject`),
  rollback: (eid: string) =>
    api.post<ImprovementEdit>(`/improvement/edits/${enc(eid)}/rollback`),
  // Across every workspace the caller can see / change.
  summary: () => api.get<SelfImprovementSummary>('/self-improvement'),
  setEnabledAll: (enabled: boolean) =>
    api.put<BulkImprovementResp>('/self-improvement', { enabled }),
  rejectAll: () => api.post<BulkImprovementResp>('/improvement/edits/reject'),
};
