// Pass 5 Security Report Quality — Independent reviewer confidence &
// internal remediation guidance matching (OT-18.24, OT-18.25).

import type { SecuritySeverity } from '../../../lib/api/types';
import {
  detectDuplicateLinks,
  traceRefForFinding,
  type ReportScanInput,
  type ReportTraceRef,
} from './reportQualityTypes.ts';

// ---------------------------------------------------------------------------
// OT-18.24: Record reviewer confidence independently from impact severity
// ---------------------------------------------------------------------------

export type ReviewerConfidence = 'high' | 'medium' | 'low' | 'uncertain';

export interface ConfidenceInput {
  finding_fingerprint: string;
  reviewer_confidence: ReviewerConfidence;
  reviewer: string;
  recorded_at: string;
  rationale: string;
}

export interface ConfidenceAssessment {
  trace: ReportTraceRef;
  impact_severity: SecuritySeverity;
  reviewer_confidence: ReviewerConfidence;
  reviewer: string;
  recorded_at: string;
  rationale: string;
}

export function recordReviewerConfidence(
  scan: ReportScanInput,
  inputs: readonly ConfidenceInput[],
): ConfidenceAssessment[] {
  const dupLinks = detectDuplicateLinks(scan);
  const byFp = new Map(inputs.map((i) => [i.finding_fingerprint, i]));
  const out: ConfidenceAssessment[] = [];

  for (const finding of scan.findings) {
    const input = byFp.get(finding.fingerprint);
    if (!input) continue;
    out.push({
      trace: traceRefForFinding(scan, finding, dupLinks),
      impact_severity: finding.severity,
      reviewer_confidence: input.reviewer_confidence,
      reviewer: input.reviewer,
      recorded_at: input.recorded_at,
      rationale: input.rationale,
    });
  }

  return out;
}

// ---------------------------------------------------------------------------
// OT-18.25: Let maintainers attach internal remediation guidance to repeated issues
// ---------------------------------------------------------------------------

export interface InternalRemediationGuidance {
  guidance_id: string;
  title: string;
  match_rule?: string | null;
  match_cwe?: string | null;
  match_package?: string | null;
  owner_team: string;
  author: string;
  updated_at: string;
  steps: string[];
  approved_alternative?: string | null;
}

export interface AttachedGuidanceMatch {
  guidance: InternalRemediationGuidance;
  occurrence_count: number;
  open_count: number;
  duplicate_count: number;
  resolved_count: number;
  traces: ReportTraceRef[];
}

export function attachInternalRemediationGuidance(
  scan: ReportScanInput,
  library: readonly InternalRemediationGuidance[],
): AttachedGuidanceMatch[] {
  const dupLinks = detectDuplicateLinks(scan);
  const matches: AttachedGuidanceMatch[] = [];

  for (const guidance of library) {
    if (!guidance.match_rule && !guidance.match_cwe && !guidance.match_package) continue;
    const traces: ReportTraceRef[] = [];
    let openCount = 0;
    let duplicateCount = 0;
    let resolvedCount = 0;

    for (const finding of scan.findings) {
      const ruleOk =
        !guidance.match_rule ||
        finding.rule.toLowerCase() === guidance.match_rule.toLowerCase() ||
        (finding.cve_ids ?? []).some((c) => c.toLowerCase() === guidance.match_rule!.toLowerCase());
      const cweOk =
        !guidance.match_cwe ||
        (finding.cwe_ids ?? []).some((c) => c.toLowerCase() === guidance.match_cwe!.toLowerCase());
      const pkgOk =
        !guidance.match_package ||
        (finding.package_name?.toLowerCase() === guidance.match_package.toLowerCase());
      if (!ruleOk || !cweOk || !pkgOk) continue;

      const trace = traceRefForFinding(scan, finding, dupLinks);
      if (trace.disposition === 'duplicate') duplicateCount += 1;
      else if (trace.disposition === 'resolved') resolvedCount += 1;
      else if (trace.disposition === 'open' || trace.disposition === 'in_progress') openCount += 1;
      traces.push(trace);
    }

    if (traces.length > 0) {
      matches.push({
        guidance,
        occurrence_count: traces.length,
        open_count: openCount,
        duplicate_count: duplicateCount,
        resolved_count: resolvedCount,
        traces,
      });
    }
  }

  return matches;
}
