import { api } from '../../../lib/api/client';
import type { ProjectScans, SecurityScanDetail, SecurityScanSummary } from '../../../lib/api/types';
import type { IdeDiagnostic } from '../store/ideTypes';
import { findingPath } from './projectSecurity.svelte';

export const projectSecurityPath = (id: string) => `/ide/projects/${encodeURIComponent(id)}/security`;

export function diagnostics(detail: SecurityScanDetail): IdeDiagnostic[] {
  return detail.findings.flatMap((finding) => {
    if (!finding.line || detail.annotations.suppressions[finding.fingerprint]) return [];
    const severity = finding.severity === 'critical' || finding.severity === 'high'
      ? 'error' : finding.severity === 'medium' ? 'warning' : 'info';
    return [{ path: findingPath(finding), line: finding.line, severity,
      message: finding.description, source: finding.engine, code: finding.rule } satisfies IdeDiagnostic];
  });
}

export function latestFileScan(scans: SecurityScanSummary[]): SecurityScanSummary | undefined {
  return scans.find((scan) => scan.status === 'completed'
    && (scan.engines.length === 0
      || scan.engines.some((engine) => engine.name !== 'otto-passive-http' && engine.name !== 'nuclei' && engine.name !== 'owasp-zap')));
}

export function scanDetailChanged(previous: SecurityScanSummary | undefined, next: SecurityScanSummary | undefined): boolean {
  if (previous?.id !== next?.id || previous?.status !== next?.status || previous?.finished_at !== next?.finished_at) {
    return true;
  }
  if ((previous?.count ?? 0) !== (next?.count ?? 0)) return true;
  const prevP = previous?.progress;
  const nextP = next?.progress;
  if (!prevP && !nextP) return false;
  if (!prevP || !nextP) return true;
  return prevP.stage !== nextP.stage
    || prevP.completed_steps !== nextP.completed_steps
    || prevP.total_steps !== nextP.total_steps
    || prevP.roots_completed !== nextP.roots_completed
    || prevP.findings_so_far !== nextP.findings_so_far
    || prevP.message !== nextP.message;
}

export async function latestSecurityDiagnostics(id: string, signal: AbortSignal): Promise<IdeDiagnostic[]> {
  const base = projectSecurityPath(id);
  const overview = await api.bg.get<ProjectScans>(`${base}?include_engines=false&include_dast=false`, signal);
  const scan = latestFileScan(overview.scans);
  if (!scan) return [];
  if (overview.latest_detail && overview.latest_detail.scan.id === scan.id) {
    return diagnostics(overview.latest_detail);
  }
  return diagnostics(await api.bg.get<SecurityScanDetail>(`${base}/scans/${encodeURIComponent(scan.id)}`, signal));
}
