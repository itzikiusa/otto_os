import type { SecurityFinding } from '../../../lib/api/types';
import { matchEvidence } from './reportEvidence.ts';
import { findingHasFix, isReviewGuidance } from './securityViewModel.ts';
import { plural } from '../../../lib/plural.ts';

// Explain the saved observation separately from its disposition. Only the
// explicit low-confidence flag conveys confidence. Priority alone never does.
function context(row: SecurityFinding) {
  switch (row.check) {
    case 'license':
      return 'A license was reported for this project. Its relevance depends on how the project is distributed.';
    case 'misconfiguration':
      return 'The report flags a setting. The deployed configuration may differ from the recorded file.';
    case 'secret':
      return 'A possible credential was reported. The report alone cannot establish whether it was active.';
    case 'edge':
    case 'dast':
      return 'The observation applies to the environment and time of this report. Current behavior may differ.';
    default:
      if (row.reachability?.truncated) return 'The report provides part of a path. Missing steps leave the full connection uncertain.';
      switch (row.reachability?.state) {
        case 'flow_reported': return 'The report links source locations. It does not establish runtime behavior.';
        case 'called': return 'The producer reports a call path in this build. The deployed build may differ.';
        case 'no_call_found': return 'The producer found no call in this build. Other configurations remain outside that result.';
        case 'dependency_only': return 'A dependency appears in this project. The report provides no call path from the application.';
        default: return matchEvidence(row).explanation;
      }
  }
}

// Only expanded groups need distinct location and fix counts. Compare the
// reported fields exactly, without guessing that similar advice means the same.
function groupSummary(rows: readonly SecurityFinding[]) {
  const locations = new Set<string>();
  const fixes = new Set<string>();
  for (const row of rows) {
    if (row.path) locations.add(JSON.stringify([row.root, row.path, row.line, row.sarif_source?.start_column]));
    if (findingHasFix(row)) {
      const advice = isReviewGuidance(row) ? '' : row.fix?.trim() ?? '';
      fixes.add(JSON.stringify([row.package_name?.trim() ?? '', row.fixed_version?.trim() ?? '', advice]));
    }
  }
  return `${rows.length} occurrences · ${plural(locations.size, 'recorded location')} · ${plural(fixes.size, 'reported fix', 'reported fixes')}`;
}

export function reportDecision(rows: readonly SecurityFinding[], suppressed: Record<string, string>,
  pending: Record<string, { number: number }>) {
  let open = 0, linked = 0, uncertain = 0;
  for (const row of rows) {
    if (pending[row.fingerprint]) linked++;
    else if (!suppressed[row.fingerprint]) open++;
    if (row.relevance === 'low_confidence') uncertain++;
  }
  const first = rows[0];
  const summary = rows.length === 1 ? context(first) : groupSummary(rows);
  let next: string;
  if (open === 0) {
    next = linked
      ? 'Follow the linked work before opening another ticket.'
      : 'Keep the recorded decision unless the evidence changes.';
  } else if (rows.length > 1) {
    next = `Review the ${open} open ${open === 1 ? 'occurrence' : 'occurrences'} separately.`;
  } else if (uncertain) {
    next = 'Confirm the report applies here before deciding whether to assign work.';
  } else if (first.check === 'license') {
    next = 'Compare the reported terms with the project’s distribution policy.';
  } else {
    next = 'Decide whether this applies to the current project, then record a reason or assign follow-up work.';
  }
  const confidence = uncertain === rows.length ? 'Low confidence'
    : uncertain ? `Low confidence on ${uncertain} of ${rows.length}` : 'Confidence unspecified';
  return { summary, next, confidence, open, linked, dismissed: rows.length - open - linked };
}
