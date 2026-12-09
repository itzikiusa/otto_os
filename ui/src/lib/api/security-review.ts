// Security Review targets and accounts (docs/contracts/api.md "Security review
// targets") and a run's request evidence and report. Every write is
// person-only on the daemon; secrets go up, never come back.
import { api, rawRequest } from './client';
import type {
  ConfirmSecurityTarget,
  LoginTestResult,
  SecurityAuthProfile,
  SecurityReportFormat,
  SecurityRequestRecord,
  SecurityResolveResult,
  SecurityTarget,
  UpsertAuthProfile,
  UpsertSecurityTarget,
} from './types';

const enc = encodeURIComponent;

export function listSecurityTargets(workspaceId: string, signal?: AbortSignal): Promise<SecurityTarget[]> {
  return api.get(`/workspaces/${enc(workspaceId)}/security-targets`, signal);
}
export function createSecurityTarget(workspaceId: string, req: UpsertSecurityTarget): Promise<SecurityTarget> {
  return api.post(`/workspaces/${enc(workspaceId)}/security-targets`, req);
}
/** An edit of the URL or methods clears the confirmation. */
export function updateSecurityTarget(id: string, req: UpsertSecurityTarget): Promise<SecurityTarget> {
  return api.put(`/security-targets/${enc(id)}`, req);
}
export function deleteSecurityTarget(id: string): Promise<unknown> {
  return api.del(`/security-targets/${enc(id)}`);
}
export function resolveSecurityTarget(id: string): Promise<SecurityResolveResult> {
  return api.long.post(`/security-targets/${enc(id)}/resolve`, {});
}
/** 409 when the host no longer resolves to `addresses`. */
export function confirmSecurityTarget(id: string, req: ConfirmSecurityTarget): Promise<SecurityTarget> {
  return api.post(`/security-targets/${enc(id)}/confirm`, req);
}
export function createSecurityProfile(targetId: string, req: UpsertAuthProfile): Promise<SecurityAuthProfile> {
  return api.post(`/security-targets/${enc(targetId)}/profiles`, req);
}
/** Omit `secret` to keep the stored one. */
export function updateSecurityProfile(id: string, req: UpsertAuthProfile): Promise<SecurityAuthProfile> {
  return api.put(`/security-profiles/${enc(id)}`, req);
}
export function deleteSecurityProfile(id: string): Promise<unknown> {
  return api.del(`/security-profiles/${enc(id)}`);
}
export function testSecurityProfile(id: string): Promise<LoginTestResult> {
  return api.long.post(`/security-profiles/${enc(id)}/test`, {});
}
export function getSecurityRequest(runId: string, requestId: string): Promise<SecurityRequestRecord> {
  return api.get(`/thread-flows/runs/${enc(runId)}/security/requests/${enc(requestId)}`);
}

const REPORT = {
  sarif: { mime: 'application/sarif+json', ext: 'sarif' },
  markdown: { mime: 'text/markdown; charset=utf-8', ext: 'md' },
  json: { mime: 'application/json', ext: 'json' },
} as const;

/** Downloads the run's security report (SARIF 2.1.0, Markdown or JSON). */
export async function downloadSecurityReport(runId: string, format: SecurityReportFormat): Promise<void> {
  const { mime, ext } = REPORT[format];
  const resp = await rawRequest('int', `/thread-flows/runs/${enc(runId)}/security/report?format=${format}`, { accept: mime });
  const url = URL.createObjectURL(new Blob([await resp.text()], { type: mime }));
  const link = document.createElement('a');
  link.href = url;
  link.download = `otto-security-review-${runId}.${ext}`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
