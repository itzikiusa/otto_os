// REST client helpers for Thread Flows Pass 5 insights & governance actions.
import { api } from '../../../lib/api/client';
import type {
  ContestVerdictReq,
  DeferCheckReq,
  DirectionChangePreviewReq,
  FlowLineAttributionQuery,
  FlowReproReq,
  ScopedReplanReq,
  CriterionDeferral,
  DirectionChangePreview,
  FlowInsightsReport,
  LineAttribution,
  MinimalReproBundle,
  SanitizedCompactReport,
  ScopedReplanResult,
  VerdictContestation,
} from '../../../lib/api/types/flow-insights';

const enc = encodeURIComponent;
const base = (runId: string): string => `/thread-flows/${enc(runId)}`;

export function getFlowInsights(runId: string, signal?: AbortSignal): Promise<FlowInsightsReport> {
  return api.get(`${base(runId)}/insights`, signal);
}

export function scopedReplanFlow(
  runId: string,
  req: ScopedReplanReq,
): Promise<ScopedReplanResult> {
  return api.post(`${base(runId)}/replan`, req);
}

export function previewDirectionChange(
  runId: string,
  req: DirectionChangePreviewReq & { summary: string },
): Promise<DirectionChangePreview> {
  return api.post(`${base(runId)}/direction-change/preview`, req);
}

export function contestFlowVerdict(
  runId: string,
  req: ContestVerdictReq,
): Promise<VerdictContestation> {
  return api.post(`${base(runId)}/contest-verdict`, req);
}

export function deferFlowCheck(
  runId: string,
  checkId: string,
  req: DeferCheckReq,
): Promise<CriterionDeferral> {
  return api.post(`${base(runId)}/checks/${enc(checkId)}/defer`, req);
}

export function saveMinimalRepro(runId: string, checkId: string, round?: FlowReproReq['round']): Promise<MinimalReproBundle> {
  return api.post(`${base(runId)}/checks/${enc(checkId)}/repro`, round !== undefined ? { round } : {});
}

export function getLineAttribution(
  runId: string,
  q: Pick<FlowLineAttributionQuery, 'file' | 'line'> = {},
  signal?: AbortSignal,
): Promise<LineAttribution[]> {
  const params = new URLSearchParams();
  if (q.file) params.set('file', q.file);
  if (q.line !== undefined) params.set('line', String(q.line));
  const qs = params.toString();
  return api.get(`${base(runId)}/line-attribution${qs ? `?${qs}` : ''}`, signal);
}

export function getSanitizedCompactReport(runId: string, signal?: AbortSignal): Promise<SanitizedCompactReport> {
  return api.get(`${base(runId)}/compact-report`, signal);
}
