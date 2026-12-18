import { plural } from '../../../lib/plural.ts';
import { safeJsonParseResult } from '../../../lib/safeJson.ts';
import { matchEvidence } from './reportEvidence.ts';
import type { SarifImportResult, SecurityFinding, SecurityScanSummary } from '../../../lib/api/types';

export function readSarif(input: HTMLInputElement): Promise<unknown> | null {
  const file = input.files?.[0];
  input.value = '';
  if (!file) return null;
  if (file.size > 16 * 1024 * 1024) return Promise.reject(new Error('Choose a SARIF file up to 16 MiB.'));
  return file.text().then(raw => {
    const parsed = safeJsonParseResult<unknown>(raw);
    if (!parsed.ok) throw new Error('Choose a SARIF 2.1.0 file containing valid JSON.');
    return parsed.value;
  });
}

export function importSummary({ counts }: SarifImportResult) {
  if (!counts) return null;
  const { saved, received, duplicates, unsupported_locations, incomplete_runs } = counts;
  // Every received row is saved, merged, excluded or unsupported. A gap
  // (an older or different daemon) is named rather than hidden.
  const unaccounted = received - saved - duplicates - counts.non_findings - unsupported_locations;
  const partial = !!(unsupported_locations || incomplete_runs || unaccounted);
  const parts = [
    counts.non_findings && `${plural(counts.non_findings, 'non-finding')} excluded`,
    duplicates && `${plural(duplicates, 'duplicate location')} merged`,
    unsupported_locations && plural(unsupported_locations, 'unsupported location'),
    incomplete_runs && plural(incomplete_runs, 'incomplete run'),
    unaccounted && `${plural(Math.abs(unaccounted), 'result')} not accounted for`,
    partial && 'Saved as incomplete — CI status checks report it as incomplete, even with no open findings.',
  ].filter(Boolean);
  return {
    partial,
    title: `Imported ${saved} of ${plural(received, 'result')}`,
    body: parts.join(' · '),
  };
}

/** A displayed group includes its collapsed occurrences. Never include later pages. */
export function selectableIds(groups: readonly { findings: readonly SecurityFinding[] }[], suppressed: Record<string, string>): Set<string> {
  const ids = new Set<string>();
  for (const group of groups) {
    for (const f of group.findings) if (!suppressed[f.fingerprint]) ids.add(f.fingerprint);
  }
  return ids;
}

// The history contract has no snapshot of check settings. Match only on what
// is recorded and label this as a count comparison, never as proof of fixes.
export function reportSeriesKey(scan: SecurityScanSummary): string | null {
  if (scan.status !== 'completed' || scan.truncated || scan.skipped?.length
    || !scan.scanned_roots?.length || !scan.engines.length) return null;
  return JSON.stringify([
    [...new Set(scan.scanned_roots)].sort(),
    [...new Set(scan.engines.map(e => e.name))].sort(),
  ]);
}

export function reportSeries(scans: readonly SecurityScanSummary[], selected: SecurityScanSummary | undefined) {
  const key = selected && reportSeriesKey(selected);
  if (!key) return [];
  return scans.filter(scan => reportSeriesKey(scan) === key);
}

const category = {
  vulnerability: 'SCA', sast: 'SAST', dast: 'DAST', secret: 'Secret handling',
  edge: 'Edge', license: 'License', misconfiguration: 'Configuration',
};
const evidence = {
  called: 'Symbol called', no_call_found: 'No call in the reported build',
  flow_reported: 'Flow reported', dependency_only: 'Dependency only',
};

/** No source text, URLs, paths, scanner prose or trace payloads in external drafts.
 * Only constrained identifiers and version numbers are taken from the report. */
export function remediationDraft(f: SecurityFinding, scan: SecurityScanSummary) {
  const check = Object.hasOwn(category, f.check) ? category[f.check] : 'Security';
  const severity = ['critical', 'high', 'medium', 'low'].includes(f.severity) ? f.severity : 'unknown';
  const id = f.check === 'secret' || !Array.isArray(f.cve_ids) ? undefined : f.cve_ids.find(value => typeof value === 'string' && /^(?:CVE|GO)-\d{4}-\d{4,12}$/.test(value));
  const version = f.check === 'vulnerability' && typeof f.fixed_version === 'string' && /^v?\d+(?:\.\d+){1,3}$/.test(f.fixed_version ?? '') ? f.fixed_version : null;
  const reach = f.reachability;
  const date = new Date(scan.created_at);
  const reference = /^[a-zA-Z0-9_-]{1,64}$/.test(scan.id) ? scan.id : '';
  const fingerprint = /^[a-f0-9]{32,128}$/i.test(f.fingerprint) ? f.fingerprint : '';
  return {
    title: `Review ${id || check + ' finding'}`,
    description: [
      `Otto Security · ${check} · ${severity}`,
      ['Report', reference, Number.isFinite(date.getTime()) ? date.toISOString() : ''].filter(Boolean).join(' · '),
      fingerprint && `Finding ID · ${fingerprint}`,
      (f.check === 'sast' || f.check === 'vulnerability') &&
        `Reachability · ${reach && Object.hasOwn(evidence, reach.state) ? evidence[reach.state] : matchEvidence(f).gap}${reach?.truncated ? ' (partial trace)' : ''}`,
      (scan.truncated || scan.skipped?.length) && 'Report coverage was incomplete.',
      version && `Reported fixed version · ${version}`,
      'Document the change and attach verification results before closing.',
    ].filter(Boolean).join('\n\n'),
  };
}

export function reviewState(detail: import('../../../lib/api/types').SecurityScanDetail | null) {
  const inProgress = detail?.annotations.in_progress ?? {};
  const suppressions = { ...detail?.annotations.suppressions };
  const flagged = new Set(detail?.annotations.false_positives ?? []);
  for (const [fp, pr] of Object.entries(inProgress)) suppressions[fp] = `PR #${pr.number}`;
  const counted = reviewCounts(detail?.findings ?? [], { inProgress, suppressions, falsePositives: flagged });
  return { inProgress, suppressions, ...counted };
}

// Count occurrences, including repeated locations. Linked work takes precedence
// over a dismissal, and a false positive is a subset of dismissed occurrences.
export function reviewCounts(rows: readonly SecurityFinding[], { inProgress, suppressions, falsePositives: flagged }: {
  inProgress: Record<string, { number: number }>;
  suppressions: Record<string, string>;
  falsePositives: ReadonlySet<string>;
}) {
  const falsePositives = new Set<string>();
  let pending = 0, dismissed = 0, flaggedCount = 0;
  for (const f of rows) {
    if (inProgress[f.fingerprint]) pending++;
    else if (suppressions[f.fingerprint]) {
      dismissed++;
      if (flagged.has(f.fingerprint)) { falsePositives.add(f.fingerprint); flaggedCount++; }
    }
  }
  return { falsePositives, flaggedCount, counts: { pending, dismissed } };
}

export type ReviewFilter = 'all' | 'in_progress' | 'not_relevant' | 'false_positive';

/** Review state is independent of severity, relevance and search. A legacy
 * reason mentioning a false positive never implies the explicit flag. */
export function reviewRows(rows: readonly SecurityFinding[], filter: ReviewFilter, state: ReturnType<typeof reviewState>) {
  if (filter === 'all') return rows;
  return rows.filter(row => matchesReview(row.fingerprint, filter, state));
}

export function matchesReview(fp: string, filter: ReviewFilter, state: ReturnType<typeof reviewState>) {
  if (filter === 'all') return true;
  if (filter === 'in_progress') return !!state.inProgress[fp];
  if (filter === 'false_positive') return state.falsePositives.has(fp);
  return !!state.suppressions[fp] && !state.inProgress[fp];
}
