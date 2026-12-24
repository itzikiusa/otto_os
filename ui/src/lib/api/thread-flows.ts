// Thread Flows REST client (docs/contracts/api.md "Thread Flows"). Live
// changes arrive as `thread_flow_updated` events (modules/factory/flows/
// threadFlowsStore.svelte.ts); these calls are the reads and the actions.
import { api } from './client';
import type {
  AddFlowCheckReq,
  AnswerFlowQuestionReq,
  AnswerFlowWaitReq,
  FlowApplyReq,
  FlowApplyResult,
  CreateFlowPresetReq,
  DeleteFlowPresetResp,
  FlowControlReq,
  FlowPreset,
  FlowPullRequest,
  FlowPullRequestPreview,
  FlowPullRequestReq,
  FlowRunSnapshot,
  HeavyLockStatus,
  ReportFlowFindingReq,
  StartThreadFlowReq,
  ThreadFlowCheck,
  ThreadFlowFinding,
  ThreadFlowQuestion,
  ThreadFlowRun,
  ThreadFlowTask,
  UpdateFlowCheckReq,
  UpdateFlowFindingReq,
  UpdateFlowPresetReq,
  UpdateFlowTaskReq,
} from './types';

const enc = encodeURIComponent;
const run = (id: string): string => `/thread-flows/${enc(id)}`;

export function listFlowPresets(workspaceId: string | null): Promise<{ presets: FlowPreset[] }> {
  return api.get(`/thread-flows/presets${workspaceId ? `?workspace_id=${enc(workspaceId)}` : ''}`);
}
export function createFlowPreset(req: CreateFlowPresetReq): Promise<FlowPreset> {
  return api.post('/thread-flows/presets', req);
}
export function updateFlowPreset(id: string, req: UpdateFlowPresetReq): Promise<FlowPreset> {
  return api.put(`/thread-flows/presets/${enc(id)}`, req);
}
/** Deletes a custom preset, or resets a built-in (its `workspace_id` override, else the global one). */
export function deleteFlowPreset(id: string, workspaceId: string | null = null): Promise<DeleteFlowPresetResp> {
  return api.del(`/thread-flows/presets/${enc(id)}${workspaceId ? `?workspace_id=${enc(workspaceId)}` : ''}`);
}

export function listFlowRuns(
  workspaceId: string,
  q: { session_id?: string; status?: string; limit?: number } = {},
  signal?: AbortSignal,
): Promise<{ runs: ThreadFlowRun[] }> {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(q)) if (v !== undefined && v !== '') p.set(k, String(v));
  const qs = p.toString();
  return api.get(`/workspaces/${enc(workspaceId)}/thread-flows${qs ? `?${qs}` : ''}`, signal);
}
export function startFlowRun(workspaceId: string, req: StartThreadFlowReq): Promise<FlowRunSnapshot> {
  return api.post(`/workspaces/${enc(workspaceId)}/thread-flows/start`, req);
}
/** Where attachment `n` of a run's request is served (fetch it with the session's auth). */
export function flowAttachmentPath(id: string, n: number): string {
  return `${run(id)}/attachments/${n}`;
}
export function getFlowRun(id: string, signal?: AbortSignal): Promise<FlowRunSnapshot> {
  return api.get(run(id), signal);
}
export function controlFlowRun(id: string, req: FlowControlReq): Promise<FlowRunSnapshot> {
  return api.post(`${run(id)}/control`, req);
}
export function directFlowRun(id: string, message: string, rethink: boolean): Promise<FlowRunSnapshot> {
  return api.post(`${run(id)}/directions`, { message, rethink });
}
export function answerFlowQuestion(id: string, qid: string, req: AnswerFlowQuestionReq): Promise<ThreadFlowQuestion> {
  return api.post(`${run(id)}/questions/${enc(qid)}/answer`, req);
}
/** What to do about something the run waits for (`run.waits`). */
export function answerFlowWait(id: string, waitId: string, req: AnswerFlowWaitReq): Promise<FlowRunSnapshot> {
  return api.post(`${run(id)}/waits/${enc(waitId)}/answer`, req);
}
export function updateFlowTask(id: string, tid: string, req: UpdateFlowTaskReq): Promise<ThreadFlowTask> {
  return api.patch(`${run(id)}/tasks/${enc(tid)}`, req);
}
export function addFlowCheck(id: string, req: AddFlowCheckReq): Promise<ThreadFlowCheck> {
  return api.post(`${run(id)}/checks`, req);
}
export function updateFlowCheck(id: string, cid: string, req: UpdateFlowCheckReq): Promise<ThreadFlowCheck> {
  return api.patch(`${run(id)}/checks/${enc(cid)}`, req);
}
export function previewFlowPullRequest(id: string, req: FlowPullRequestReq = {}): Promise<FlowPullRequestPreview> {
  return api.post(`${run(id)}/pull-request`, { ...req, dry_run: true });
}
export function createFlowPullRequest(id: string, req: FlowPullRequestReq): Promise<FlowPullRequest> {
  return api.post(`${run(id)}/pull-request`, { ...req, dry_run: false });
}
/** Bring an own-branch run's branch into the person's checkout (never forced). */
export function applyFlowBranch(id: string, req: FlowApplyReq = {}): Promise<FlowApplyResult> {
  return api.post(`${run(id)}/apply`, req);
}
export function reportFlowFinding(id: string, req: ReportFlowFindingReq): Promise<ThreadFlowFinding> {
  return api.post(`${run(id)}/findings`, req);
}
export function updateFlowFinding(id: string, fid: string, req: UpdateFlowFindingReq): Promise<ThreadFlowFinding> {
  return api.patch(`${run(id)}/findings/${enc(fid)}`, req);
}
export function heavyLockStatus(): Promise<HeavyLockStatus> {
  return api.get('/thread-flows/heavy-lock/status');
}
