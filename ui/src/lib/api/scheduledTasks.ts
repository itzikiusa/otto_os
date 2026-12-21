// Scheduled Tasks API client — thin typed wrappers over the generic `api`
// helper. Mirrors docs/contracts/api.md (#135–#144, incl. #137a preview).

import { api } from './client';
import type { ScheduledTask, ScheduledTaskPreset, ScheduledTaskPreview, ScheduledTaskRun } from './types';

export interface ScheduledTaskInput {
  name: string;
  prompt?: string;
  kind?: string;
  skill?: string | null;
  provider?: string;
  model?: string;
  cwd?: string;
  schedule?: Record<string, unknown>;
  destination?: Record<string, unknown>;
  enabled?: boolean;
  // v2
  timezone?: string;
  workflow_id?: string | null;
  sandbox?: string;
  max_retries?: number;
  notify_on_change?: boolean;
  keep_background_jobs?: boolean;
}

export interface DeliveryReceipt {
  recipient: number;
  kind: string;
  state: string;
  attempts: number;
  updated_at: string;
  target?: string;
  can_retry?: boolean;
}

const enc = encodeURIComponent;

export const scheduledTasksApi = {
  list: (ws: string) => api.get<ScheduledTask[]>(`/workspaces/${enc(ws)}/scheduled-tasks`),
  create: (ws: string, body: ScheduledTaskInput) =>
    api.post<ScheduledTask>(`/workspaces/${enc(ws)}/scheduled-tasks`, body),
  get: (id: string) => api.get<ScheduledTask>(`/scheduled-tasks/${enc(id)}`),
  update: (id: string, body: Partial<ScheduledTaskInput>) =>
    api.patch<ScheduledTask>(`/scheduled-tasks/${enc(id)}`, body),
  remove: (id: string) => api.del<{ ok: boolean }>(`/scheduled-tasks/${enc(id)}`),
  stewardship: (task: ScheduledTask, action: 'offer' | 'accept' | 'cancel', username?: string) =>
    api.post<ScheduledTask>(`/scheduled-tasks/${enc(task.id)}/stewardship`, {action, username, updated_at: task.updated_at}),
  runLocal: (id: string) => api.post<ScheduledTaskRun>(`/scheduled-tasks/${enc(id)}/run`, {store_only:true}),
  run: (id: string) => api.post<ScheduledTaskRun>(`/scheduled-tasks/${enc(id)}/run`, {}),
  runs: (id: string) => api.get<ScheduledTaskRun[]>(`/scheduled-tasks/${enc(id)}/runs`),
  /** Stop a running run (its session / shell / workflow run is stopped; it settles `canceled`). */
  cancelRun: (runId: string) => api.post<{ ok: boolean }>(`/scheduled-tasks/runs/${enc(runId)}/cancel`, {}),
  redactions: (sample: string) => api.post<{text: string}>('/scheduled-tasks/redactions', {sample}),
  receipts: (id: string) => api.get<DeliveryReceipt[]>(`/scheduled-tasks/runs/${enc(id)}/deliveries`),
  retry: (id: string, index: number) => api.post<{ok: boolean}>(`/scheduled-tasks/runs/${enc(id)}/deliveries/${index}/retry`, {}),
  presets: () => api.get<ScheduledTaskPreset[]>(`/scheduled-tasks/presets`),
  /** Next fire times (RFC 3339 UTC) of an UNSAVED schedule — #137a. */
  preview: (schedule: Record<string, unknown>, timezone?: string) =>
    api.post<ScheduledTaskPreview>(`/scheduled-tasks/preview`, { schedule, timezone }),
  /** Materialize a scheduled task as a multi-step workflow (+ schedule trigger). */
  convertToWorkflow: (id: string, disable_task?: boolean) =>
    api.post<{ workflow_id: string; trigger_id: string }>(
      `/scheduled-tasks/${enc(id)}/convert-to-workflow`,
      disable_task ? { disable_task } : {},
    ),
  /** The stored report path for a run (fetched as text/markdown). */
  reportPath: (runId: string) => `/scheduled-tasks/runs/${enc(runId)}/report`,
};
