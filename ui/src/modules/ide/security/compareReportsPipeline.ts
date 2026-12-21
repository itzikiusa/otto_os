// Pure comparison pipeline invoked by compareReports.worker.ts so both
// structural SARIF diffing, provenance-aware release attribution (OT-18.01),
// and cross-source severity divergence explanations (OT-18.04) run together
// and can be verified deterministically in Node unit tests.

import {
  compareSavedReports,
  type ReportComparison,
  type ReportReference,
} from './compareReports.mjs';
import {
  compareSarifReleaseProvenance,
  type SarifReleaseComparison,
} from './releaseComparison.ts';
import {
  explainSarifComparisonSeverities,
  type SeverityDivergenceExplanation,
} from './reportQualityWaivers.ts';

// Sort identically across locales, including when two paths differ by case.
const compareText = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
function byLocation(a: ReportReference, b: ReportReference) {
  return (
    compareText(a.file, b.file) ||
    a.line - b.line ||
    (a.column ?? 0) - (b.column ?? 0) ||
    compareText(a.rule, b.rule)
  );
}

export interface FullReportComparisonResult {
  result: ReportComparison;
  releaseComparison: SarifReleaseComparison | null;
  severityDivergences: SeverityDivergenceExplanation[];
}

export async function runReportComparisonPipeline(
  left: unknown,
  right: unknown,
): Promise<FullReportComparisonResult> {
  const result = await compareSavedReports(left, right, {
    details: true,
    allowUnverified: true,
  });
  const { leftOnly, rightOnly, ambiguous, common } = result.details;
  leftOnly.sort(byLocation);
  rightOnly.sort(byLocation);
  common.sort((a, b) => byLocation(a.left, b.left));
  for (const group of ambiguous) {
    group.left.sort(byLocation);
    group.right.sort(byLocation);
  }
  ambiguous.sort((a, b) => byLocation(a.left[0], b.left[0]));

  let releaseComparison: SarifReleaseComparison | null = null;
  try {
    releaseComparison = compareSarifReleaseProvenance(left, right);
  } catch {
    releaseComparison = null;
  }

  let severityDivergences: SeverityDivergenceExplanation[] = [];
  try {
    severityDivergences = explainSarifComparisonSeverities(left, right);
  } catch {
    severityDivergences = [];
  }

  return { result, releaseComparison, severityDivergences };
}
