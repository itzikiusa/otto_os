import type { SecurityFinding } from '../../../lib/api/types';

type ReportEvidence = Pick<SecurityFinding, 'check' | 'path' | 'line' | 'package_name' | 'installed_version'>;

export function moduleOnly(row: Pick<SecurityFinding, 'check' | 'path' | 'reachability'>) {
  return row.check === 'vulnerability' && row.reachability?.state === 'dependency_only'
    && /(?:^|[\\/])go\.mod$/.test(row.path);
}

/** Classify the evidence already present in a report without claiming that
 * a package, a file location or an identifier establishes reachability. */
export function matchEvidence(row: ReportEvidence) {
  if (row.check === 'sast') {
    if (row.path && row.line && row.line > 0) return {
      label: 'Source location', gap: 'No flow trace',
      explanation: 'The report identifies a file and line. It gives no flow trace, so whether execution reaches this location is unknown.',
    };
    return {
      label: row.path ? 'File match' : 'Rule match', gap: 'No flow trace',
      explanation: 'The report has no exact source line or flow trace. Reachability remains unknown.',
    };
  }
  if (row.package_name && row.installed_version) return {
    label: 'Package and version', gap: 'No call evidence',
    explanation: 'The report identifies the package and installed version. It gives no evidence about calls from this application.',
  };
  return {
    label: row.package_name ? 'Package match' : 'Advisory match', gap: 'No call evidence',
    explanation: 'The report lacks a complete package and version pair. It cannot establish which code the application calls.',
  };
}

/** Attribute a diagnostic to the affected Go run only. Other repositories
 * and source checks can have independent reasons for missing evidence. */
export function goCoverageGap(note: { engine: string; reason: string; failed: boolean }) {
  if (!note.failed || note.engine !== 'govulncheck') return null;
  const entry = /missing go\.sum entry/i.test(note.reason);
  const file = /\b(?:open|stat)\s+(?:[^\n]*[/\\])?go\.sum:\s+no such file or directory/i.test(note.reason);
  if (!entry && !file) return null;
  const repo = /^govulncheck failed on ([^:\n]{1,120}):/i.exec(note.reason)?.[1];
  const packages = new Set(Array.from(note.reason.matchAll(
    /missing go\.sum entry for module providing package\s+([a-zA-Z0-9._~/-]{1,160})(?=\s|$)/gi,
  ), m => m[1]));
  const pkg = packages.values().next().value;
  const reason = file
    ? 'Go could not find the go.sum file at the reported path during this run.'
    : packages.size > 1
      ? 'Go reported missing checksum entries for ' + packages.size + ' packages, including ' + pkg + '.'
      : 'A required checksum' + (pkg ? ' for ' + pkg : '') + ' is missing from go.sum.';
  return {
    title: 'Go coverage incomplete' + (repo ? ' · ' + repo : ''),
    detail: reason + (file ? '' : ' The file can exist without an entry for the required version.') +
      ' Package loading stopped. This run cannot tell whether the application calls affected Go symbols.',
  };
}
