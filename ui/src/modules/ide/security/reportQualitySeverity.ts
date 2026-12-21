import type { SecuritySeverity } from '../../../lib/api/types';
import {
  detectDuplicateLinks,
  severityRank,
  traceRefForFinding,
  type ReportScanInput,
  type ReportTraceRef,
} from './reportQualityTypes.ts';

// ---------------------------------------------------------------------------
// OT-18.04: Explain why a severity differs between two reporting sources
// ---------------------------------------------------------------------------

export interface SourceSeverityAssessment {
  source_name: string;
  severity: SecuritySeverity;
  cvss_version?: string | null;
  cvss_score?: number | null;
  cvss_vector?: string | null;
  sarif_level?: string | null;
  vendor_note?: string | null;
}

export type SeverityDivergenceCause =
  | 'cvss_version_difference'
  | 'cvss_vector_metric_difference'
  | 'runtime_mitigation_downgrade'
  | 'reachability_downgrade'
  | 'vendor_or_distro_scoring_policy'
  | 'sarif_level_mapping_loss'
  | 'unexplained_source_disagreement';

export interface SeverityDivergenceExplanation {
  trace: ReportTraceRef;
  primary_source: SourceSeverityAssessment;
  secondary_source: SourceSeverityAssessment;
  differs: boolean;
  causes: SeverityDivergenceCause[];
  summary: string;
}

function cvssMetricDiffs(left: string, right: string): string[] {
  const parseVec = (vec: string): Map<string, string> => {
    const out = new Map<string, string>();
    for (const part of vec.split('/')) {
      const idx = part.indexOf(':');
      if (idx <= 0) continue;
      const k = part.slice(0, idx);
      const v = part.slice(idx + 1);
      if (!k.startsWith('CVSS')) out.set(k, v);
    }
    return out;
  };
  const lmap = parseVec(left);
  const rmap = parseVec(right);
  const diffs: string[] = [];
  for (const [k, lv] of lmap) {
    const rv = rmap.get(k);
    if (rv !== undefined && rv !== lv) diffs.push(`${k}: ${lv} vs ${rv}`);
  }
  return diffs;
}

export function explainSeverityDivergences(
  scan: ReportScanInput,
  secondaryByKey: ReadonlyMap<string, SourceSeverityAssessment>,
  primaryMetadata: ReadonlyMap<string, SourceSeverityAssessment> = new Map(),
): SeverityDivergenceExplanation[] {
  const dupLinks = detectDuplicateLinks(scan);
  const out: SeverityDivergenceExplanation[] = [];

  for (const finding of scan.findings) {
    let secondary = secondaryByKey.get(finding.fingerprint);
    if (!secondary && finding.cve_ids) {
      for (const cve of finding.cve_ids) {
        const hit = secondaryByKey.get(cve);
        if (hit) {
          secondary = hit;
          break;
        }
      }
    }
    if (!secondary) secondary = secondaryByKey.get(finding.rule);
    if (!secondary) continue;

    const primary: SourceSeverityAssessment = primaryMetadata.get(finding.fingerprint) ?? {
      source_name: finding.sarif_source?.name ?? finding.engine,
      severity: finding.severity,
      vendor_note: finding.mitigation_reason ?? null,
    };

    const differs =
      primary.severity !== secondary.severity ||
      (finding.original_severity != null && finding.original_severity !== finding.severity);
    const causes: SeverityDivergenceCause[] = [];
    const details: string[] = [];

    if (finding.original_severity && finding.original_severity !== finding.severity) {
      if (finding.relevance === 'runtime_mitigated') {
        causes.push('runtime_mitigation_downgrade');
        const note = finding.mitigation_reason ? ` (${finding.mitigation_reason})` : '';
        details.push(
          `runtime mitigation adjusted severity from ${finding.original_severity} to ${finding.severity}${note}`,
        );
      } else if (finding.reachability?.state === 'no_call_found') {
        causes.push('reachability_downgrade');
        details.push(
          `call-graph reachability downgraded priority from ${finding.original_severity} to ${finding.severity}`,
        );
      }
    }

    if (primary.cvss_version && secondary.cvss_version && primary.cvss_version !== secondary.cvss_version) {
      causes.push('cvss_version_difference');
      details.push(
        `${primary.source_name} uses CVSS ${primary.cvss_version} while ${secondary.source_name} uses CVSS ${secondary.cvss_version}`,
      );
    }

    if (primary.cvss_vector && secondary.cvss_vector) {
      const diffs = cvssMetricDiffs(primary.cvss_vector, secondary.cvss_vector);
      if (diffs.length > 0) {
        causes.push('cvss_vector_metric_difference');
        details.push(`CVSS vector differs on ${diffs.join(', ')}`);
      }
    }

    if (
      Boolean(primary.sarif_level) !== Boolean(secondary.sarif_level) ||
      (primary.sarif_level && primary.sarif_level === secondary.sarif_level && primary.severity !== secondary.severity)
    ) {
      causes.push('sarif_level_mapping_loss');
      details.push('SARIF level mapping collapses critical and high into error');
    }

    if ((primary.vendor_note || secondary.vendor_note) && primary.severity !== secondary.severity) {
      causes.push('vendor_or_distro_scoring_policy');
      const note = secondary.vendor_note ?? primary.vendor_note ?? '';
      if (note) details.push(`source advisory policy: ${note}`);
    }

    if (differs && causes.length === 0) {
      causes.push('unexplained_source_disagreement');
      details.push(
        `${primary.source_name} reported ${primary.severity} whereas ${secondary.source_name} reported ${secondary.severity} without published CVSS delta`,
      );
    }

    const direction =
      severityRank(primary.severity) > severityRank(secondary.severity)
        ? 'higher'
        : severityRank(primary.severity) < severityRank(secondary.severity)
          ? 'lower'
          : 'adjusted';
    const summary = !differs
      ? `${primary.source_name} and ${secondary.source_name} agree on ${primary.severity} severity.`
      : `${primary.source_name} (${primary.severity}) is ${direction} than ${secondary.source_name} (${secondary.severity}): ${details.join('; ')}.`;

    out.push({
      trace: traceRefForFinding(scan, finding, dupLinks),
      primary_source: primary,
      secondary_source: secondary,
      differs,
      causes,
      summary,
    });
  }

  return out;
}

/**
 * Derive source severity assessments directly from a saved scan (such as
 * `original_severity` adjusted by runtime mitigation/reachability or differing
 * engines reporting the same rule/CVE) and run `explainSeverityDivergences`
 * (OT-18.04).
 */
export function deriveSeverityDivergencesForScan(
  scan: ReportScanInput,
  externalSecondary: ReadonlyMap<string, SourceSeverityAssessment> = new Map(),
  externalPrimary: ReadonlyMap<string, SourceSeverityAssessment> = new Map(),
): SeverityDivergenceExplanation[] {
  const secondary = new Map<string, SourceSeverityAssessment>(externalSecondary);
  const primary = new Map<string, SourceSeverityAssessment>(externalPrimary);

  // 1. Original pre-adjustment severity vs effective reported severity (e.g. runtime mitigation).
  for (const finding of scan.findings) {
    if (
      finding.original_severity &&
      finding.original_severity !== finding.severity &&
      !secondary.has(finding.fingerprint)
    ) {
      secondary.set(finding.fingerprint, {
        source_name: `${finding.engine} (unadjusted advisory)`,
        severity: finding.original_severity,
        vendor_note: finding.mitigation_reason ?? null,
      });
    }
  }

  // 2. Cross-engine disagreements within the same scan on the same rule/CVE.
  const byRule = new Map<string, ReportScanInput['findings']>();
  for (const finding of scan.findings) {
    const key = finding.rule.toLowerCase();
    const list = byRule.get(key) ?? [];
    list.push(finding);
    byRule.set(key, list);
  }
  for (const group of byRule.values()) {
    if (group.length < 2) continue;
    for (const f of group) {
      if (secondary.has(f.fingerprint)) continue;
      const other = group.find(
        (cand) => cand.engine !== f.engine && cand.severity !== f.severity,
      );
      if (other) {
        secondary.set(f.fingerprint, {
          source_name: other.sarif_source?.name ?? other.engine,
          severity: other.severity,
          vendor_note: other.mitigation_reason ?? null,
        });
      }
    }
  }

  return explainSeverityDivergences(scan, secondary, primary);
}

function sarifLevelToSeverity(level: unknown, propsSeverity: unknown): SecuritySeverity {
  if (typeof propsSeverity === 'string') {
    const lower = propsSeverity.toLowerCase();
    if (lower === 'critical' || lower === 'high' || lower === 'medium' || lower === 'low') {
      return lower;
    }
  }
  if (level === 'error') return 'high';
  if (level === 'warning') return 'medium';
  if (level === 'note') return 'low';
  return 'unknown';
}

/**
 * Compare matched findings across two SARIF 2.1.0 documents and explain every
 * severity divergence with report and disposition traceability (OT-18.04).
 */
export function explainSarifComparisonSeverities(
  leftSarif: unknown,
  rightSarif: unknown,
): SeverityDivergenceExplanation[] {
  const extract = (doc: unknown) => {
    const root = doc && typeof doc === 'object' ? (doc as Record<string, unknown>) : null;
    const runs = Array.isArray(root?.runs) ? root.runs : [];
    const items: Array<{
      key: string;
      fingerprint: string;
      rule: string;
      engine: string;
      path: string;
      line: number | null;
      severity: SecuritySeverity;
      sarifLevel: string | null;
      cvssVersion: string | null;
      cvssScore: number | null;
      cvssVector: string | null;
      vendorNote: string | null;
      suppressed: boolean;
      scanId: string;
    }> = [];
    for (const rawRun of runs) {
      const run = rawRun && typeof rawRun === 'object' ? (rawRun as Record<string, unknown>) : null;
      if (!run) continue;
      const runProps =
        run.properties && typeof run.properties === 'object'
          ? (run.properties as Record<string, unknown>)
          : null;
      const scanId = typeof runProps?.ottoScanId === 'string' ? runProps.ottoScanId : 'sarif-compare';
      const tool = run.tool && typeof run.tool === 'object' ? (run.tool as Record<string, unknown>) : null;
      const driver =
        tool?.driver && typeof tool.driver === 'object'
          ? (tool.driver as Record<string, unknown>)
          : null;
      const driverName = typeof driver?.name === 'string' && driver.name ? driver.name : 'sarif';
      const results = Array.isArray(run.results) ? run.results : [];
      for (const rawRes of results) {
        const res = rawRes && typeof rawRes === 'object' ? (rawRes as Record<string, unknown>) : null;
        if (!res) continue;
        const props =
          res.properties && typeof res.properties === 'object'
            ? (res.properties as Record<string, unknown>)
            : null;
        const rule = typeof res.ruleId === 'string' ? res.ruleId : 'sarif';
        const engine = typeof props?.engine === 'string' ? props.engine : driverName;
        const locs = Array.isArray(res.locations) ? res.locations : [];
        const phys =
          locs[0] && typeof locs[0] === 'object'
            ? ((locs[0] as Record<string, unknown>).physicalLocation as Record<string, unknown> | undefined)
            : undefined;
        const path =
          phys?.artifactLocation && typeof phys.artifactLocation === 'object'
            ? String((phys.artifactLocation as Record<string, unknown>).uri ?? '')
            : '';
        const region =
          phys?.region && typeof phys.region === 'object'
            ? (phys.region as Record<string, unknown>)
            : null;
        const line = typeof region?.startLine === 'number' ? region.startLine : null;
        const partial =
          res.partialFingerprints && typeof res.partialFingerprints === 'object'
            ? (res.partialFingerprints as Record<string, unknown>)
            : null;
        const fp =
          (typeof partial?.['otto/v1'] === 'string' && partial['otto/v1']) ||
          `${rule}\0${path}\0${line ?? ''}`;
        const level = typeof res.level === 'string' ? res.level : null;
        const severity = sarifLevelToSeverity(level, props?.severity);
        const suppressed = Array.isArray(res.suppressions) && res.suppressions.length > 0;
        items.push({
          key: `${rule.toLowerCase()}\0${path}\0${line ?? ''}`,
          fingerprint: fp,
          rule,
          engine,
          path,
          line,
          severity,
          sarifLevel: level,
          cvssVersion: typeof props?.cvssVersion === 'string' ? props.cvssVersion : null,
          cvssScore: typeof props?.cvssScore === 'number' ? props.cvssScore : null,
          cvssVector: typeof props?.cvssVector === 'string' ? props.cvssVector : null,
          vendorNote: typeof props?.vendorNote === 'string' ? props.vendorNote : null,
          suppressed,
          scanId,
        });
      }
    }
    return items;
  };

  const leftItems = extract(leftSarif);
  const rightItems = extract(rightSarif);
  if (leftItems.length === 0 || rightItems.length === 0) return [];

  const rightByFp = new Map(rightItems.map((r) => [r.fingerprint, r]));
  const rightByLoc = new Map(rightItems.map((r) => [r.key, r]));
  const rightByRule = new Map(rightItems.map((r) => [r.rule.toLowerCase(), r]));

  const primaryMeta = new Map<string, SourceSeverityAssessment>();
  const secondaryMeta = new Map<string, SourceSeverityAssessment>();
  const findings: ReportScanInput['findings'] = [];

  for (const left of leftItems) {
    const right =
      rightByFp.get(left.fingerprint) ??
      rightByLoc.get(left.key) ??
      rightByRule.get(left.rule.toLowerCase());
    if (!right) continue;
    findings.push({
      fingerprint: left.fingerprint,
      engine: left.engine,
      check: 'sast',
      severity: left.severity,
      root: '',
      path: left.path,
      line: left.line,
      end_line: left.line,
      rule: left.rule,
      title: left.rule,
      description: left.rule,
      fix: '',
      cve_ids: left.rule.toUpperCase().startsWith('CVE-') ? [left.rule] : [],
      cwe_ids: [],
      package_name: null,
      installed_version: null,
      fixed_version: null,
      references: [],
      original_severity: null,
      relevance: 'applicable',
      mitigation_reason: left.vendorNote,
      reachability: null,
      suppressions: left.suppressed ? [{ kind: 'external', status: 'accepted' }] : [],
    });
    primaryMeta.set(left.fingerprint, {
      source_name: `${left.engine} (saved)`,
      severity: left.severity,
      cvss_version: left.cvssVersion,
      cvss_score: left.cvssScore,
      cvss_vector: left.cvssVector,
      sarif_level: left.sarifLevel,
      vendor_note: left.vendorNote,
    });
    secondaryMeta.set(left.fingerprint, {
      source_name: `${right.engine} (compared file)`,
      severity: right.severity,
      cvss_version: right.cvssVersion,
      cvss_score: right.cvssScore,
      cvss_vector: right.cvssVector,
      sarif_level: right.sarifLevel,
      vendor_note: right.vendorNote,
    });
  }

  if (findings.length === 0) return [];
  const syntheticScan: ReportScanInput = {
    scan: {
      id: leftItems[0].scanId,
      status: 'completed',
      created_at: new Date().toISOString(),
      started_at: null,
      finished_at: null,
      engine: null,
      metrics: null,
      error: null,
      count: findings.length,
      engines: [],
      trigger: 'manual',
      skipped: [],
      scanned_roots: [],
      truncated: false,
    },
    findings,
    annotations: {
      outcomes: {},
      existing: [],
      baseline: [],
      suppressions: {},
      false_positives: [],
      in_progress: {},
    },
    truncated: false,
    finding_count: findings.length,
  };

  return explainSeverityDivergences(syntheticScan, secondaryMeta, primaryMeta).filter(
    (e) => e.differs,
  );
}
