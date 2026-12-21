// Core types and report-traceability helpers for Pass 5 Security Report Quality
// (OT-18.04 .. OT-18.25). Structurally compatible with SecurityScanDetail while
// supporting Pass 4/5 optional provenance and inline suppression metadata.

import type {
  ReviewOutcome,
  SecurityCheck,
  SecurityFinding,
  SecurityScanDetail,
  SecuritySeverity,
} from '../../../lib/api/types';

export type TraceDisposition =
  | 'open'
  | 'in_progress'
  | 'duplicate'
  | 'resolved'
  | 'accepted_risk'
  | 'deferred'
  | 'false_positive'
  | 'suppressed';

export interface ReportSuppression {
  kind: string;
  status?: string | null;
  justification?: string | null;
  expires_at?: string | null;
  source_file?: string | null;
  author?: string | null;
}

export type WorkingTreeStatus = 'clean' | 'dirty' | 'unavailable';

export interface ReportVcsProvenance {
  repository_uri?: string | null;
  revision_id?: string | null;
  branch?: string | null;
  dirty?: boolean;
  dirty_status?: WorkingTreeStatus | null;
}

export interface ReportEngineProvenance {
  rule_pack_revision?: string | null;
  db_updated_at?: string | null;
  db_digest?: string | null;
  active_rules?: string[];
  vcs_provenance?: ReportVcsProvenance[];
}

export interface ReportFindingInput extends SecurityFinding {
  suppressions?: ReportSuppression[];
}

export interface ReportEngineRunInput {
  name: string;
  version: { version: string; updated_at: string; checked_at: string };
  metrics: { wall_ms: number; peak_cpu_percent: number; peak_rss_bytes: number };
  mode: 'cached' | 'incremental' | 'full';
  provenance?: ReportEngineProvenance | null;
}

export interface ReportManifestHealth {
  workspace: string;
  manifest_path: string;
  lockfile_path?: string | null;
  lockfile_present: boolean;
  parsed_ok: boolean;
  unpinned_specs?: string[];
  parse_error?: string | null;
}

export interface ReportWorkspaceDefinition {
  workspace_id: string;
  name: string;
  path_prefix: string;
  owner_team: string;
  build_targets?: string[];
  test_command?: string | null;
  dependencies?: string[];
}

export interface ReportScanInput extends Omit<SecurityScanDetail, 'scan' | 'findings'> {
  scan: Omit<SecurityScanDetail['scan'], 'engines'> & {
    engines: ReportEngineRunInput[];
    vcs_provenance?: ReportVcsProvenance[];
    workspace_graph_digest?: string | null;
    manifest_health?: ReportManifestHealth[];
    workspaces?: ReportWorkspaceDefinition[];
    installed_packages?: string[] | null;
  };
  findings: ReportFindingInput[];
}

export interface ReportTraceRef {
  report_id: string;
  finding_fingerprint: string;
  rule: string;
  engine: string;
  check: SecurityCheck;
  severity: SecuritySeverity;
  disposition: TraceDisposition;
  duplicate_of: string | null;
  evidence_root: string;
  evidence_path: string;
  evidence_line: number | null;
  package_name: string | null;
  installed_version: string | null;
}

export type SemverRisk = 'patch' | 'minor' | 'major_breaking' | 'unknown';

export function isClosedDisposition(disposition: TraceDisposition): boolean {
  return (
    disposition === 'resolved' ||
    disposition === 'accepted_risk' ||
    disposition === 'false_positive' ||
    disposition === 'suppressed'
  );
}

export function isPolicySuppressed(finding: ReportFindingInput): boolean {
  return (finding.suppressions ?? []).some((s) => s.status !== 'underReview');
}

export function resolveDisposition(
  scan: ReportScanInput,
  finding: ReportFindingInput,
): TraceDisposition {
  const fp = finding.fingerprint;
  const outcome: ReviewOutcome | undefined = scan.annotations.outcomes?.[fp];
  const inProgress = Boolean(scan.annotations.in_progress?.[fp]);
  const suppressedNote = scan.annotations.suppressions?.[fp];
  const isFp = (scan.annotations.false_positives ?? []).includes(fp);

  if (outcome === 'duplicate') return 'duplicate';
  if (outcome === 'accepted_risk') return 'accepted_risk';
  if (outcome === 'deferred') return 'deferred';
  if (outcome === 'confirmed') {
    if (inProgress) return 'in_progress';
    if (isFp) return 'false_positive';
    if (suppressedNote !== undefined) return 'resolved';
    return 'open';
  }

  if (inProgress) return 'in_progress';
  if (suppressedNote !== undefined) {
    if (isFp) return 'false_positive';
    const lower = suppressedNote.toLowerCase();
    if (lower.includes('duplicate')) return 'duplicate';
    if (lower.includes('resolved') || lower.includes('fixed') || lower.includes('remediat')) {
      return 'resolved';
    }
    return 'suppressed';
  }

  return isPolicySuppressed(finding) ? 'suppressed' : 'open';
}

export function detectDuplicateLinks(scan: ReportScanInput): Map<string, string> {
  const primaryByKey = new Map<string, string>();
  const links = new Map<string, string>();

  const keyOf = (f: ReportFindingInput) =>
    `${f.rule.toLowerCase()}\0${f.path}\0${(f.package_name ?? '').toLowerCase()}`;

  for (const finding of scan.findings) {
    const disp = resolveDisposition(scan, finding);
    if (disp !== 'duplicate') {
      const k = keyOf(finding);
      if (!primaryByKey.has(k)) primaryByKey.set(k, finding.fingerprint);
    }
  }

  for (const finding of scan.findings) {
    const disp = resolveDisposition(scan, finding);
    if (disp !== 'duplicate') continue;
    const primary = primaryByKey.get(keyOf(finding));
    if (primary && primary !== finding.fingerprint) {
      links.set(finding.fingerprint, primary);
    } else {
      const fallback = scan.findings.find(
        (other) => other.fingerprint !== finding.fingerprint && other.rule === finding.rule,
      );
      if (fallback) links.set(finding.fingerprint, fallback.fingerprint);
    }
  }

  return links;
}

export function traceRefForFinding(
  scan: ReportScanInput,
  finding: ReportFindingInput,
  duplicateLinks: ReadonlyMap<string, string>,
): ReportTraceRef {
  return {
    report_id: scan.scan.id,
    finding_fingerprint: finding.fingerprint,
    rule: finding.rule,
    engine: finding.engine,
    check: finding.check,
    severity: finding.severity,
    disposition: resolveDisposition(scan, finding),
    duplicate_of: duplicateLinks.get(finding.fingerprint) ?? null,
    evidence_root: finding.root,
    evidence_path: finding.path,
    evidence_line: finding.line ?? null,
    package_name: finding.package_name ?? null,
    installed_version: finding.installed_version ?? null,
  };
}

export function parseSemverTriple(raw: string): [number, number, number] | null {
  const trimmed = raw.trim().replace(/^[vV^~=><\s]+/, '');
  const core = trimmed.split(/[-+\s,]/)[0] ?? '';
  if (!core) return null;
  const parts = core.split('.');
  const major = Number(parts[0]);
  if (!Number.isInteger(major) || major < 0) return null;
  const minor = parts[1] !== undefined && /^\d+$/.test(parts[1]) ? Number(parts[1]) : 0;
  const patch = parts[2] !== undefined && /^\d+$/.test(parts[2]) ? Number(parts[2]) : 0;
  return [major, minor, patch];
}

export function compareSemver(a: [number, number, number], b: [number, number, number]): number {
  if (a[0] !== b[0]) return a[0] - b[0];
  if (a[1] !== b[1]) return a[1] - b[1];
  return a[2] - b[2];
}

export function classifySemverRisk(from: string, to: string): SemverRisk {
  const a = parseSemverTriple(from);
  const b = parseSemverTriple(to);
  if (!a || !b) return 'unknown';
  if (a[0] !== b[0]) return 'major_breaking';
  if (a[1] !== b[1]) return 'minor';
  return 'patch';
}

export function severityRank(severity: SecuritySeverity): number {
  switch (severity) {
    case 'critical':
      return 4;
    case 'high':
      return 3;
    case 'medium':
      return 2;
    case 'low':
      return 1;
    default:
      return 0;
  }
}
