import { api } from '../../../lib/api/client';
import type { ProjectScans, SecurityScanDetail, SecurityScanSummary, ProjectPassiveAudit } from '../../../lib/api/types';
import type { IdeDiagnostic } from '../store/ideTypes';
import { findingPath } from './projectSecurity.svelte';
import { rememberSelectedReport, restoreSelectedReport, type SelectedReportScope } from './selectedReportMemory';

export const projectSecurityPath = (id: string) => `/ide/projects/${encodeURIComponent(id)}/security`;

export function diagnostics(detail: SecurityScanDetail): IdeDiagnostic[] {
  return detail.findings.flatMap((finding) => {
    if (!finding.line || detail.annotations.suppressions[finding.fingerprint] || detail.annotations.in_progress?.[finding.fingerprint]) return [];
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

/** The report a load opens. A report the person just asked for (picker, new
 *  scan, import) is remembered for this user, workspace and project. The one in
 *  view stays. After a reload nothing is in view, so the remembered report opens
 *  if it is still in the history; otherwise that pick is cleared and the newest
 *  report opens. An automatic fallback is never remembered. */
export function chooseReport(
  scans: SecurityScanSummary[], preferred: string | undefined, current: string, scope: SelectedReportScope,
): SecurityScanSummary | undefined {
  const asked = preferred ? scans.find((scan) => scan.id === preferred) : undefined;
  if (asked) {
    rememberSelectedReport(scope, asked.id);
    return asked;
  }
  const restored = restoreSelectedReport(scope, scans);
  const id = preferred || current || restored;
  return scans.find((scan) => scan.id === id) ?? scans[0];
}

export function scanDetailChanged(previous: SecurityScanSummary | undefined, next: SecurityScanSummary | undefined): boolean {
  if (previous?.id !== next?.id || previous?.status !== next?.status || previous?.finished_at !== next?.finished_at) {
    return true;
  }
  if ((previous?.count ?? 0) !== (next?.count ?? 0)) return true;
  const prevFindings = previous?.progress?.findings_so_far ?? null;
  const nextFindings = next?.progress?.findings_so_far ?? null;
  return prevFindings !== nextFindings;
}

/** The selected report's detail. A person's read (no poll signal) never joins a pending read: that reply may predate a PR link or review. */
export function readScanDetail(base: string, scanId: string, signal?: AbortSignal): Promise<SecurityScanDetail> {
  return api.get<SecurityScanDetail>(`${base}/scans/${encodeURIComponent(scanId)}`, signal, signal ? undefined : { noDedupe: true });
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

/** The confirmation of `configId`'s saved URL; a confirmation of another configuration or URL is not shown as this one's. */
export function confirmationFor(audit: ProjectPassiveAudit | null, configId: string) {
  const confirmed = audit?.confirmed;
  return confirmed && confirmed.run_config_id === configId
    && audit.candidates.some((candidate) => candidate.run_config_id === configId && candidate.url === confirmed.url) ? confirmed : null;
}
