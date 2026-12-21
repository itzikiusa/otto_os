import type { SecuritySeverity } from '../../../lib/api/types';
import {
  detectDuplicateLinks,
  traceRefForFinding,
  type ReportScanInput,
  type ReportTraceRef,
} from './reportQualityTypes.ts';

// ---------------------------------------------------------------------------
// OT-18.20: Preview data removed from a sanitized report export
// ---------------------------------------------------------------------------

export type RedactionCategory =
  | 'workstation_path'
  | 'secret_or_credential'
  | 'reviewer_identity_or_note'
  | 'internal_repository_uri';

export interface SanitizedRemovalItem {
  field_path: string;
  category: RedactionCategory;
  reason: string;
  masked_original: string;
  replacement: string;
  trace: ReportTraceRef | null;
}

export interface SanitizedExportPayload {
  report_id: string;
  created_at: string;
  sanitized: true;
  findings: Array<{
    fingerprint: string;
    rule: string;
    engine: string;
    severity: SecuritySeverity;
    root: string;
    path: string;
    line: number | null;
    disposition: ReportTraceRef['disposition'];
    duplicate_of: string | null;
    description: string;
  }>;
}

export interface SanitizedExportPreview {
  report_id: string;
  sanitized_payload: SanitizedExportPayload;
  removed_items: SanitizedRemovalItem[];
  total_removed: number;
}

const SECRET_TOKEN_RE =
  /(?:ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|sk-[A-Za-z0-9]{20,}|xox[baprs]-[A-Za-z0-9-]{10,}|Bearer\s+[A-Za-z0-9._-]{16,})/g;

function maskPreview(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.length <= 8) return '***';
  return `${trimmed.slice(0, 4)}…${trimmed.slice(-4)}`;
}

function looksLikeAbsPath(raw: string): boolean {
  return raw.startsWith('/') || /^[A-Za-z]:[\\/]/.test(raw);
}

export function previewSanitizedExport(scan: ReportScanInput): SanitizedExportPreview {
  const dupLinks = detectDuplicateLinks(scan);
  const removed: SanitizedRemovalItem[] = [];
  const roots = scan.scan.scanned_roots ?? [];

  roots.forEach((root, idx) => {
    if (looksLikeAbsPath(root)) {
      removed.push({
        field_path: `scan.scanned_roots[${idx}]`,
        category: 'workstation_path',
        reason: 'Workstation absolute path stripped for external export.',
        masked_original: maskPreview(root),
        replacement: `ROOT_${idx}`,
        trace: null,
      });
    }
  });

  (scan.scan.vcs_provenance ?? []).forEach((vcs, idx) => {
    const uri = vcs.repository_uri;
    if (uri && (uri.includes('@') || uri.includes('internal') || uri.includes('.local'))) {
      removed.push({
        field_path: `scan.vcs_provenance[${idx}].repository_uri`,
        category: 'internal_repository_uri',
        reason: 'Internal or credentialed repository URI redacted.',
        masked_original: maskPreview(uri),
        replacement: '[redacted-repository-uri]',
        trace: null,
      });
    }
  });

  const findings: SanitizedExportPayload['findings'] = [];
  scan.findings.forEach((finding, idx) => {
    const trace = traceRefForFinding(scan, finding, dupLinks);
    let sanitizedRoot = finding.root;
    if (looksLikeAbsPath(finding.root)) {
      const slot = roots.indexOf(finding.root);
      sanitizedRoot = `ROOT_${slot >= 0 ? slot : 0}`;
      removed.push({
        field_path: `findings[${idx}].root`,
        category: 'workstation_path',
        reason: 'Absolute filesystem root replaced with portable ROOT_n base ID.',
        masked_original: maskPreview(finding.root),
        replacement: sanitizedRoot,
        trace,
      });
    }

    const redactedDesc = finding.description.replace(SECRET_TOKEN_RE, '[redacted]');
    if (redactedDesc !== finding.description) {
      removed.push({
        field_path: `findings[${idx}].description`,
        category: 'secret_or_credential',
        reason: 'Secret or credential pattern redacted from finding description.',
        masked_original: maskPreview(finding.description),
        replacement: '[redacted]',
        trace,
      });
    }

    (finding.suppressions ?? []).forEach((sup, sIdx) => {
      if (sup.author) {
        removed.push({
          field_path: `findings[${idx}].suppressions[${sIdx}].author`,
          category: 'reviewer_identity_or_note',
          reason: 'Internal reviewer identifier stripped from sanitized export.',
          masked_original: maskPreview(sup.author),
          replacement: '[redacted-author]',
          trace,
        });
      }
    });

    const note = scan.annotations.suppressions?.[finding.fingerprint];
    if (note) {
      removed.push({
        field_path: `annotations.suppressions[${finding.fingerprint}]`,
        category: 'reviewer_identity_or_note',
        reason: 'Internal free-text review rationale omitted from sanitized export.',
        masked_original: maskPreview(note),
        replacement: '[omitted]',
        trace,
      });
    }

    findings.push({
      fingerprint: finding.fingerprint,
      rule: finding.rule,
      engine: finding.engine,
      severity: finding.severity,
      root: sanitizedRoot,
      path: finding.path,
      line: finding.line ?? null,
      disposition: trace.disposition,
      duplicate_of: trace.duplicate_of,
      description: redactedDesc,
    });
  });

  return {
    report_id: scan.scan.id,
    sanitized_payload: {
      report_id: scan.scan.id,
      created_at: scan.scan.created_at,
      sanitized: true,
      findings,
    },
    removed_items: removed,
    total_removed: removed.length,
  };
}

/**
 * Serialize the EXACT previewed sanitized export payload so the downloaded
 * artifact is byte-identical to `preview.sanitized_payload` (OT-18.20).
 */
export function serializeSanitizedExport(preview: SanitizedExportPreview): string {
  return JSON.stringify(preview.sanitized_payload, null, 2);
}
