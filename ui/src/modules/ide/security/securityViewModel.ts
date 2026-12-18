import { getCollator } from '../../../lib/intlCache.ts';
import { canonicalRoot, disambiguateRepoNames, uniqueCanonicalRoots } from './scopeReconcile.ts';
import type {
  SecurityCheck,
  SecurityFinding,
  SecurityFindingRelevance,
  SecurityReachState,
  SecurityScanDetail,
  SecurityScanStage,
  SecuritySeverity,
  SecuritySeverityCounts,
} from '../../../lib/api/types';
import { historyCommit, testContext } from './reportLocation.ts';
import { metadataMatch, type MetadataFilters } from './savedViewFilters.ts';
import type { ReviewFilter } from './securityReportActions';
import type { BadgeTone } from '../../../lib/status';
import type { SecurityGroupBy, SecurityRelevanceFilter } from './projectSecurity.svelte';

export const SEVERITY_ORDER: readonly SecuritySeverity[] = ['critical', 'high', 'medium', 'low', 'unknown'];

const SEVERITY_RANK: Record<SecuritySeverity, number> = {
  critical: 0,
  high: 1,
  medium: 2,
  low: 3,
  unknown: 4,
};

const RELEVANCE_RANK: Record<SecurityFindingRelevance, number> = {
  applicable: 0,
  low_confidence: 1,
  runtime_mitigated: 2,
  unreachable: 3,
};

export const CHECK_LABELS: Record<SecurityCheck, string> = {
  vulnerability: 'Dependencies',
  sast: 'Source analysis',
  secret: 'Secrets',
  misconfiguration: 'Misconfiguration',
  license: 'Licenses',
  dast: 'DAST',
  edge: 'Edge / WAF',
};

const ENGINE_LABELS: Record<string, string> = {
  trivy: 'Trivy',
  opengrep: 'Opengrep',
  'otto-verifier': 'Otto Verifier',
  nuclei: 'Nuclei',
  'owasp-zap': 'OWASP ZAP',
  'otto-passive-http': 'HTTP & API Audit',
  cloudflare: 'Cloudflare',
  gosec: 'gosec',
  gitleaks: 'Gitleaks',
  govulncheck: 'govulncheck',
};

const STAGE_LABELS: Record<SecurityScanStage, string> = {
  queued: 'Queued',
  waiting_idle: 'Waiting for machine load',
  preparing: 'Preparing tools',
  hashing: 'Checking files',
  scanning: 'Scanning',
  saving: 'Saving',
};

export type SecurityComparisonFilter = 'all' | 'new' | 'persisted';

export type ReachFilter = 'unassessed' | 'partial' | 'all' | 'needs_review' | 'cross_repo' | 'unknown' | SecurityReachState;

export const reachLabels: Record<ReachFilter, string> = {
  all: 'All evidence',
  needs_review: 'Needs review',
  partial: 'Partial trace',
  unassessed: 'Missing call or flow evidence',
  cross_repo: 'Cross-repository trace',
  called: 'Symbol called',
  flow_reported: 'Flow reported',
  no_call_found: 'No call in build',
  dependency_only: 'Dependency only',
  unknown: 'No reachability data',
};

export function reachState(f: SecurityFinding): 'unknown' | SecurityReachState {
  return f.reachability?.state ?? 'unknown';
}

function supportsReachability(f: SecurityFinding): boolean {
  return f.check === 'sast' || f.check === 'vulnerability';
}

function hasCrossRepoTrace(f: SecurityFinding): boolean {
  return f.reachability?.steps.some(step => step.root_index != null) ?? false;
}

function needsReachReview(f: SecurityFinding): boolean {
  const evidence = f.reachability;
  return supportsReachability(f) && (!evidence || evidence.state === 'dependency_only' || evidence.truncated);
}

// Resolve against the scan's original order. A removed repository must never
// redirect a click to the same relative path in another checkout.
export function traceLocation(
  finding: SecurityFinding,
  step: NonNullable<SecurityFinding['reachability']>['steps'][number],
  traceRoots: readonly (string | null)[],
) {
  const root = step.root_index == null ? finding.root : traceRoots[step.root_index] ?? null;
  // A repeated symbol alone cannot distinguish occurrences. Keep the supplied
  // location beside it in both the ordered list and Copy summary.
  const prefix = root && (step.root_index != null || hasCrossRepoTrace(finding)) ? repoDisplayName(root) + '/' : '';
  const location = step.path
    ? prefix + step.path + (step.line ? `:${step.line}` : '')
    : step.line ? `Line ${step.line}` : '';
  const label = [step.symbol, !root && 'Repository unavailable', location].filter(Boolean).join(' · ');
  return { root, label: label || 'Location not supplied' };
}

export interface SecurityFilterState {
  metadata?: MetadataFilters;
  reviewFilter?: ReviewFilter;
  reachFilter?: ReachFilter;
  severity: string;
  checkFilter: string;
  engineFilter: string;
  repoFilter: string;
  relevanceFilter: SecurityRelevanceFilter;
  search: string;
  showSuppressed: boolean;
  fixAvailableOnly?: boolean;
  hasCveOnly?: boolean;
  comparisonFilter?: SecurityComparisonFilter;
}

export interface RepoCount {
  path: string;
  name: string;
  count: number;
}

export interface ScannedScopeSummary {
  unavailable: ReadonlySet<string>;
  labels: ReadonlyMap<string, string>;
  explicit: boolean;
  scannedCount: number;
  totalProjectRoots: number;
  headline: string;
  inlinePreview: string;
  repos: RepoCount[];
}

export interface EngineCount {
  engine: string;
  label: string;
  count: number;
}

export interface CheckCount {
  check: SecurityCheck;
  label: string;
  count: number;
}

export interface FindingsSummary {
  total: number;
  actionableCount: number;
  mitigatedCount: number;
  lowConfidenceCount: number;
  unreachableCount: number;
  reachTotal: number;
  evidenceCounts: Record<SecurityReachState | 'partial' | 'unassessed', number>;
  reachReviewCount: number;
  crossRootCount: number;
  hiddenByRelevanceCount: number;
  bySeverity: SecuritySeverityCounts;
  byCheck: CheckCount[];
  byEngine: EngineCount[];
  uniqueEngines: string[];
  uniqueRepos: RepoCount[];
}

export interface SecurityFindingGroupModel {
  key: string;
  groupBy: SecurityGroupBy;
  title: string;
  subtitle: string;
  severity: SecuritySeverity;
  originalSeverity: SecuritySeverity | null;
  relevance: SecurityFindingRelevance;
  mitigationReason: string | null;
  cveIds: string[];
  cweIds: string[];
  packageName: string | null;
  installedVersion: string | null;
  fixedVersion: string | null;
  engines: string[];
  checks: SecurityCheck[];
  description: string;
  fix: string;
  references: string[];
  findings: SecurityFinding[];
  repos: RepoCount[];
  repoSummary: string;
}

export function severityTone(severity: SecuritySeverity): BadgeTone {
  switch (severity) {
    case 'critical':
    case 'high':
      return 'bad';
    case 'medium':
      return 'warn';
    case 'low':
      return 'info';
    default:
      return 'neutral';
  }
}

export function severityLabel(severity: SecuritySeverity): string {
  if (severity === 'unknown') return 'Unrated';
  return severity.charAt(0).toUpperCase() + severity.slice(1);
}

export function checkLabel(check: SecurityCheck): string {
  return CHECK_LABELS[check] ?? check;
}

export function engineLabel(engine: string): string {
  if (ENGINE_LABELS[engine]) return ENGINE_LABELS[engine];
  return engine ? engine.charAt(0).toUpperCase() + engine.slice(1) : 'Scanner';
}

export function stageLabel(stage: SecurityScanStage | undefined | null): string {
  if (!stage) return 'Scanning';
  return STAGE_LABELS[stage] ?? stage;
}

export function formatElapsedMs(ms: number): string {
  const safe = Math.max(0, Number.isFinite(ms) ? ms : 0);
  const secs = safe / 1000;
  if (secs < 60) return `${secs.toFixed(1)}s`;
  const mins = Math.floor(secs / 60);
  const rem = Math.round(secs % 60);
  return `${mins}m ${rem}s`;
}

export function repoDisplayName(rootPath: string, labels?: ReadonlyMap<string, string>): string {
  const scoped = labels?.get(canonicalRoot(rootPath));
  if (scoped) return scoped;
  const clean = rootPath.replace(/\/+$/, '');
  if (!clean) return 'Project';
  const idx = clean.lastIndexOf('/');
  return idx >= 0 ? clean.slice(idx + 1) : clean;
}

export function formatRepoListSummary(names: string[], maxInline = 2): string {
  if (names.length === 0) return '';
  if (names.length <= maxInline) return names.join(', ');
  const head = names.slice(0, maxInline).join(', ');
  const remaining = names.length - maxInline;
  return `${head}, and ${remaining} more…`;
}

export function findingRelevance(finding: SecurityFinding): SecurityFindingRelevance {
  return finding.relevance ?? 'applicable';
}

export function safeExternalUrls(urls?: string[] | null): string[] {
  if (!urls?.length) return [];
  const out: string[] = [];
  const seen = new Set<string>();
  for (let i = 0; i < urls.length; i += 1) {
    const raw = urls[i]?.trim();
    if (!raw || seen.has(raw)) continue;
    if (raw.startsWith('https://') || raw.startsWith('http://')) {
      seen.add(raw);
      out.push(raw);
    }
  }
  return out;
}

export function formatPackageLabel(
  packageName?: string | null,
  installedVersion?: string | null,
  fixedVersion?: string | null,
): string {
  if (!packageName) return '';
  const parts = [packageName];
  if (installedVersion && fixedVersion && installedVersion !== fixedVersion) {
    parts.push(`${installedVersion} → ${fixedVersion}`);
  } else if (installedVersion) {
    parts.push(installedVersion);
  } else if (fixedVersion) {
    parts.push(`fix ${fixedVersion}`);
  }
  return parts.join(' ');
}

export function matchesRelevance(finding: SecurityFinding, filter: SecurityRelevanceFilter): boolean {
  const rel = findingRelevance(finding);
  if (filter === 'all') return true;
  if (filter === 'actionable') return rel === 'applicable';
  return rel === filter;
}

const findingHaystackCache = new WeakMap<SecurityFinding, string>();

function findingHaystack(finding: SecurityFinding): string {
  const cached = findingHaystackCache.get(finding);
  if (cached !== undefined) return cached;
  const built = [
    finding.rule,
    finding.title,
    finding.description,
    finding.fix,
    finding.engine,
    engineLabel(finding.engine),
    finding.sarif_source?.name ?? '',
    finding.sarif_source?.version ?? '',
    finding.sarif_source?.start_column && finding.line
      ? `${finding.path}:${finding.line}:${finding.sarif_source.start_column}` : '',
    finding.check,
    checkLabel(finding.check),
    finding.severity,
    finding.root,
    repoDisplayName(finding.root),
    finding.path,
    finding.check === 'secret' ? testContext(finding.path) ?? '' : '',
    historyCommit(finding) ?? '',
    finding.package_name ?? '',
    finding.installed_version ?? '',
    finding.fixed_version ?? '',
    finding.mitigation_reason ?? '',
    reachLabels[reachState(finding)],
    ...(finding.reachability?.steps.map((step) => step.symbol ?? step.path ?? '') ?? []),
    ...(finding.cve_ids ?? []),
    ...(finding.cwe_ids ?? []),
  ].join(' ').toLowerCase();
  findingHaystackCache.set(finding, built);
  return built;
}

function parseSearchTerms(rawQuery: string): string[] {
  const query = rawQuery.trim().toLowerCase();
  if (!query) return [];
  return query.split(/\s+/).filter(Boolean);
}

function matchesSearchTerms(finding: SecurityFinding, terms: readonly string[]): boolean {
  if (terms.length === 0) return true;
  const haystack = findingHaystack(finding);
  for (let i = 0; i < terms.length; i += 1) {
    if (!haystack.includes(terms[i])) return false;
  }
  return true;
}

export function matchesSearch(finding: SecurityFinding, rawQuery: string): boolean {
  return matchesSearchTerms(finding, parseSearchTerms(rawQuery));
}

// Imported reports can retain the original producer name. Recognize the
// importer's exact fallback regardless of that name and keep specific advice.
export function isReviewGuidance(finding: SecurityFinding): boolean {
  const advice = finding.fix?.trim();
  if (advice === 'Review the rule guidance.') return true;
  return finding.engine === 'gosec' && finding.check === 'sast' &&
    advice === 'Review the Go AST security finding and replace the unsafe construct with a hardened alternative.';
}

export function findingHasFix(finding: SecurityFinding): boolean {
  return Boolean(finding.fixed_version?.trim() || (finding.fix?.trim() && !isReviewGuidance(finding)));
}

export function findingHasCve(finding: SecurityFinding): boolean {
  return (finding.cve_ids?.length ?? 0) > 0;
}

export function filterFindings(
  findings: readonly SecurityFinding[],
  suppressions: Record<string, string>,
  filters: SecurityFilterState,
  existing?: ReadonlySet<string>,
): SecurityFinding[] {
  const terms = parseSearchTerms(filters.search);
  const fixOnly = Boolean(filters.fixAvailableOnly);
  const cveOnly = Boolean(filters.hasCveOnly);
  const cmp = filters.comparisonFilter ?? 'all';
  const out: SecurityFinding[] = [];
  for (let i = 0; i < findings.length; i += 1) {
    const finding = findings[i];
    if (!filters.showSuppressed && suppressions[finding.fingerprint]) continue;
    if (!matchesRelevance(finding, filters.relevanceFilter)) continue;
    if (filters.reachFilter === 'unassessed') {
      if (!supportsReachability(finding) || finding.reachability) continue;
    } else if (filters.reachFilter === 'partial') {
      if (!supportsReachability(finding) || !finding.reachability?.truncated) continue;
    } else if (filters.reachFilter === 'needs_review') {
      if (!needsReachReview(finding)) continue;
    } else if (filters.reachFilter === 'cross_repo') {
      if (!hasCrossRepoTrace(finding)) continue;
    } else if (filters.reachFilter && filters.reachFilter !== 'all' && reachState(finding) !== filters.reachFilter) continue;
    if (filters.severity !== 'all' && finding.severity !== filters.severity) continue;
    if (filters.checkFilter !== 'all' && finding.check !== filters.checkFilter) continue;
    if (filters.engineFilter !== 'all' && finding.engine !== filters.engineFilter) continue;
    if (filters.repoFilter !== 'all' && finding.root !== filters.repoFilter) continue;
    if (filters.metadata && metadataMatch(finding, filters.metadata) !== 'match') continue;
    if (fixOnly && !findingHasFix(finding)) continue;
    if (cveOnly && !findingHasCve(finding)) continue;
    if (cmp !== 'all' && existing) {
      const isExisting = existing.has(finding.fingerprint);
      if (cmp === 'new' && isExisting) continue;
      if (cmp === 'persisted' && !isExisting) continue;
    }
    if (terms.length > 0 && !matchesSearchTerms(finding, terms)) continue;
    out.push(finding);
  }
  return out;
}

export function countActiveSecondaryFilters(filters: SecurityFilterState): number {
  let count = 0;
  if (filters.metadata) count += Object.keys(filters.metadata).length;
  if (filters.severity !== 'all') count += 1;
  if (filters.checkFilter !== 'all') count += 1;
  if (filters.engineFilter !== 'all') count += 1;
  if (filters.repoFilter !== 'all') count += 1;
  if (filters.relevanceFilter !== 'actionable') count += 1;
  if (filters.reachFilter && filters.reachFilter !== 'all') count += 1;
  if (filters.showSuppressed) count += 1;
  if (filters.fixAvailableOnly) count += 1;
  if (filters.hasCveOnly) count += 1;
  if (filters.comparisonFilter && filters.comparisonFilter !== 'all') count += 1;
  return count;
}

const secCollator = getCollator();

export function buildScannedScopeSummary(
  detail: SecurityScanDetail | null,
  projectRoots: readonly string[],
): ScannedScopeSummary | null {
  if (!detail) return null;
  const counts = new Map<string, number>();
  for (let i = 0; i < detail.findings.length; i += 1) {
    const root = canonicalRoot(detail.findings[i].root ?? '');
    if (!root) continue;
    counts.set(root, (counts.get(root) ?? 0) + 1);
  }

  const canonicalProjectRoots = uniqueCanonicalRoots(projectRoots);
  const scannedRoots = uniqueCanonicalRoots(detail.scan.scanned_roots ?? []);
  const totalProjectRoots = Math.max(canonicalProjectRoots.length, scannedRoots.length);
  const current = new Set(canonicalProjectRoots);
  const unavailable = new Set(scannedRoots.filter(root => !current.has(root)));
  const labels = disambiguateRepoNames([...canonicalProjectRoots, ...scannedRoots, ...counts.keys()]);

  if (scannedRoots.length > 0) {
    const repos: RepoCount[] = scannedRoots
      .map((path) => ({ path, name: labels.get(path) ?? repoDisplayName(path), count: counts.get(path) ?? 0 }))
      .sort((a, b) => b.count - a.count || secCollator.compare(a.name, b.name));
    const names = repos.map((r) => r.name);
    const headline = unavailable.size
      ? `Report covers ${scannedRoots.length} ${scannedRoots.length === 1 ? 'repo' : 'repos'} · ${unavailable.size} unavailable`
      : scannedRoots.length === 1 && totalProjectRoots <= 1
      ? `Scanned ${names[0]}`
      : scannedRoots.length === totalProjectRoots && totalProjectRoots > 1
        ? `Scanned all ${scannedRoots.length} repos`
        : `Scanned ${scannedRoots.length} of ${totalProjectRoots} repos`;
    const inlinePreview = names.length <= 3
      ? names.join(', ')
      : `${names.slice(0, 2).join(', ')}, +${names.length - 2} more`;
    return {
      explicit: true, unavailable, labels,
      scannedCount: scannedRoots.length,
      totalProjectRoots,
      headline,
      inlinePreview,
      repos,
    };
  }

  const inferred = [...counts.entries()]
    .map(([path, count]) => ({ path, name: labels.get(path) ?? repoDisplayName(path), count }))
    .sort((a, b) => b.count - a.count || secCollator.compare(a.name, b.name));
  if (inferred.length === 0) {
    return {
      explicit: false, unavailable, labels,
      scannedCount: projectRoots.length,
      totalProjectRoots: projectRoots.length,
      headline: projectRoots.length > 1 ? `Project (${projectRoots.length} repos)` : 'Project scan',
      inlinePreview: projectRoots.length === 1 ? repoDisplayName(projectRoots[0]) : '',
      repos: projectRoots.map((path) => ({ path, name: repoDisplayName(path, labels), count: 0 })),
    };
  }
  const inlinePreview = inferred.length <= 3
    ? inferred.map((r) => `${r.name} (${r.count})`).join(', ')
    : `${inferred.slice(0, 2).map((r) => `${r.name} (${r.count})`).join(', ')}, +${inferred.length - 2} more`;
  return {
    explicit: false, unavailable, labels,
    scannedCount: inferred.length,
    totalProjectRoots,
    headline: `Findings across ${inferred.length} ${inferred.length === 1 ? 'repo' : 'repos'}`,
    inlinePreview,
    repos: inferred,
  };
}

export function summarizeFindings(
  detail: SecurityScanDetail | null,
  showSuppressed: boolean,
  relevanceFilter: SecurityRelevanceFilter,
  suppressions = detail?.annotations.suppressions ?? {},
  findings: readonly SecurityFinding[] = detail?.findings ?? [],
): FindingsSummary {
  const bySeverity: SecuritySeverityCounts = { critical: 0, high: 0, medium: 0, low: 0, unknown: 0 };
  const checkCounts = new Map<SecurityCheck, number>();
  const engineCounts = new Map<string, number>();
  const repoCounts = new Map<string, number>();
  let actionableCount = 0;
  let mitigatedCount = 0;
  let lowConfidenceCount = 0;
  let unreachableCount = 0;
  const evidenceCounts = { called: 0, flow_reported: 0, no_call_found: 0, dependency_only: 0, unassessed: 0, partial: 0 };
  let reachTotal = 0;
  let reachReviewCount = 0;
  let crossRootCount = 0;
  let total = 0;

  if (detail) {
    for (let i = 0; i < detail.scan.engines.length; i += 1) {
      const name = detail.scan.engines[i].name;
      if (name && !engineCounts.has(name)) engineCounts.set(name, 0);
    }
    for (let i = 0; i < findings.length; i += 1) {
      const finding = findings[i];
      if (!showSuppressed && suppressions[finding.fingerprint]) continue;
      if (supportsReachability(finding)) {
        reachTotal += 1;
        evidenceCounts[finding.reachability?.state ?? 'unassessed']++;
        if (finding.reachability?.truncated) evidenceCounts.partial++;
        if (needsReachReview(finding)) reachReviewCount += 1;
        if (hasCrossRepoTrace(finding)) crossRootCount += 1;
      }
      const rel = findingRelevance(finding);
      if (rel === 'runtime_mitigated') mitigatedCount += 1;
      else if (rel === 'low_confidence') lowConfidenceCount += 1;
      else if (rel === 'unreachable') unreachableCount += 1;
      else actionableCount += 1;

      if (finding.root) {
        repoCounts.set(finding.root, (repoCounts.get(finding.root) ?? 0) + 1);
      }
      if (!engineCounts.has(finding.engine)) engineCounts.set(finding.engine, 0);

      if (matchesRelevance(finding, relevanceFilter)) {
        total += 1;
        bySeverity[finding.severity] = (bySeverity[finding.severity] ?? 0) + 1;
        checkCounts.set(finding.check, (checkCounts.get(finding.check) ?? 0) + 1);
        engineCounts.set(finding.engine, (engineCounts.get(finding.engine) ?? 0) + 1);
      }
    }
  }

  const checkOrder: readonly SecurityCheck[] = [
    'sast',
    'vulnerability',
    'secret',
    'misconfiguration',
    'dast',
    'edge',
    'license',
  ];
  const byCheck: CheckCount[] = checkOrder
    .filter((check) => (checkCounts.get(check) ?? 0) > 0)
    .map((check) => ({ check, label: checkLabel(check), count: checkCounts.get(check) ?? 0 }));

  const byEngine: EngineCount[] = [...engineCounts.entries()]
    .map(([engine, count]) => ({ engine, label: engineLabel(engine), count }))
    .sort((a, b) => b.count - a.count || secCollator.compare(a.label, b.label));

  const uniqueRepos: RepoCount[] = [...repoCounts.entries()]
    .map(([path, count]) => ({ path, name: repoDisplayName(path), count }))
    .sort((a, b) => b.count - a.count || secCollator.compare(a.name, b.name));

  return {
    total,
    actionableCount,
    mitigatedCount,
    lowConfidenceCount,
    unreachableCount,
    reachTotal,
    evidenceCounts,
    reachReviewCount,
    crossRootCount,
    hiddenByRelevanceCount: relevanceFilter === 'actionable' ? mitigatedCount + lowConfidenceCount + unreachableCount : 0,
    bySeverity,
    byCheck,
    byEngine,
    uniqueEngines: byEngine.map((e) => e.engine),
    uniqueRepos,
  };
}

function groupKeyFor(finding: SecurityFinding, groupBy: SecurityGroupBy): { key: string; label: string } {
  switch (groupBy) {
    case 'flat':
      return {
        key: finding.fingerprint,
        label: finding.cve_ids?.[0] || finding.rule,
      };
    case 'cve': {
      const cve = finding.cve_ids?.[0];
      if (cve) return { key: `cve::${cve}`, label: cve };
      return { key: `nocve::${finding.check}::${finding.rule}`, label: finding.rule };
    }
    case 'cwe': {
      const cwe = finding.cwe_ids?.[0];
      return cwe
        ? { key: `cwe::${cwe}`, label: cwe }
        : { key: 'cwe::none', label: 'Uncategorized (No CWE)' };
    }
    case 'package': {
      if (finding.package_name) {
        return { key: `pkg::${finding.package_name}`, label: finding.package_name };
      }
      return {
        key: `nonpkg::${finding.check}::${finding.engine}`,
        label: `${checkLabel(finding.check)} (${engineLabel(finding.engine)})`,
      };
    }
    case 'repo': {
      if (finding.root) {
        return { key: `repo::${finding.root}`, label: repoDisplayName(finding.root) };
      }
      return { key: 'repo::external', label: 'External / DAST' };
    }
    case 'issue':
    default: {
      const key = `${finding.check}::${finding.rule}::${finding.package_name ?? ''}`;
      const label = finding.cve_ids?.[0] || finding.rule;
      return { key, label };
    }
  }
}

function compareFinding(a: SecurityFinding, b: SecurityFinding): number {
  const sevDiff = SEVERITY_RANK[a.severity] - SEVERITY_RANK[b.severity];
  if (sevDiff !== 0) return sevDiff;
  const relDiff = RELEVANCE_RANK[findingRelevance(a)] - RELEVANCE_RANK[findingRelevance(b)];
  if (relDiff !== 0) return relDiff;
  const repoDiff = secCollator.compare(repoDisplayName(a.root), repoDisplayName(b.root));
  if (repoDiff !== 0) return repoDiff;
  const pathDiff = secCollator.compare(a.path, b.path);
  if (pathDiff !== 0) return pathDiff;
  return (a.line ?? 0) - (b.line ?? 0);
}

// The expanded report counts distinct recorded positions. A missing or repeated
// position means the row count describes occurrences instead.
function groupCountLabel(rows: readonly SecurityFinding[]): string {
  const seen = new Set<string>();
  for (const row of rows) {
    if (!row.path) return `${rows.length} occurrences`;
    const location = `${row.root ?? ''}\0${row.path}\0${row.line ?? ''}\0${row.sarif_source?.start_column ?? ''}`;
    if (seen.has(location)) return `${rows.length} occurrences`;
    seen.add(location);
  }
  return `${rows.length} locations`;
}

export function groupFindings(
  findings: readonly SecurityFinding[],
  groupBy: SecurityGroupBy,
  repoLabels?: ReadonlyMap<string, string>,
): SecurityFindingGroupModel[] {
  const buckets = new Map<string, { label: string; items: SecurityFinding[] }>();
  for (let i = 0; i < findings.length; i += 1) {
    const finding = findings[i];
    const { key, label } = groupKeyFor(finding, groupBy);
    const existing = buckets.get(key);
    if (existing) existing.items.push(finding);
    else buckets.set(key, { label, items: [finding] });
  }

  const groups: SecurityFindingGroupModel[] = [];
  for (const [key, bucket] of buckets) {
    // Buckets own their arrays. Sorting these in place leaves the report untouched.
    const sorted = bucket.items.length > 1 ? bucket.items.sort(compareFinding) : bucket.items;
    const lead = sorted[0];

    let bestSeverity: SecuritySeverity = lead.severity;
    let bestOriginal: SecuritySeverity | null = lead.original_severity ?? null;
    let bestRelevance: SecurityFindingRelevance = findingRelevance(lead);
    let mitigationReason: string | null = lead.mitigation_reason ?? null;
    const cveSet = new Set<string>();
    const cweSet = new Set<string>();
    const engineSet = new Set<string>();
    const checkSet = new Set<SecurityCheck>();
    const refSet = new Set<string>();
    const repoMap = new Map<string, number>();

    for (let i = 0; i < sorted.length; i += 1) {
      const f = sorted[i];
      if (SEVERITY_RANK[f.severity] < SEVERITY_RANK[bestSeverity]) bestSeverity = f.severity;
      if (f.original_severity && (!bestOriginal || SEVERITY_RANK[f.original_severity] < SEVERITY_RANK[bestOriginal])) {
        bestOriginal = f.original_severity;
      }
      const rel = findingRelevance(f);
      if (RELEVANCE_RANK[rel] < RELEVANCE_RANK[bestRelevance]) bestRelevance = rel;
      if (!mitigationReason && f.mitigation_reason) mitigationReason = f.mitigation_reason;
      for (const cve of f.cve_ids ?? []) cveSet.add(cve);
      for (const cwe of f.cwe_ids ?? []) cweSet.add(cwe);
      if (f.engine) engineSet.add(f.engine);
      checkSet.add(f.check);
      for (const url of safeExternalUrls(f.references)) refSet.add(url);
      if (f.root) repoMap.set(f.root, (repoMap.get(f.root) ?? 0) + 1);
    }

    const repos: RepoCount[] = [...repoMap.entries()]
      .map(([path, count]) => ({ path, name: repoDisplayName(path, repoLabels), count }))
      .sort((a, b) => b.count - a.count || secCollator.compare(a.name, b.name));

    let repoSummary = '';
    if (sorted.length === 1) {
      const loc = lead.check === 'dast'
        ? lead.path
        : `${lead.path}${lead.line ? `:${lead.line}` : ''}`;
      repoSummary = lead.root ? `${repos[0].name} · ${loc}` : loc;
    } else if (repos.length > 1) {
      repoSummary = `Found in ${formatRepoListSummary(repos.map((r) => r.name), 2)} (${repos.length} repos, ${groupCountLabel(sorted)})`;
    } else if (repos.length === 1) {
      repoSummary = `Found in ${repos[0].name} (${groupCountLabel(sorted)})`;
    } else {
      repoSummary = groupCountLabel(sorted);
    }

    const packageName = groupBy === 'package'
      ? (lead.package_name ?? null)
      : (sorted.every((f) => f.package_name === lead.package_name) ? (lead.package_name ?? null) : null);

    const installedVersion = packageName
      ? (sorted.find((f) => f.installed_version)?.installed_version ?? null)
      : null;
    const fixedVersion = packageName
      ? (sorted.find((f) => f.fixed_version)?.fixed_version ?? null)
      : null;

    const title = groupBy === 'repo' ? repos[0]?.name ?? bucket.label : bucket.label;
    const rawSubtitle = groupBy === 'repo'
      ? `${sorted.length} ${sorted.length === 1 ? 'finding' : 'findings'}`
      : groupBy === 'cwe' || groupBy === 'package'
        ? `${sorted.length} ${sorted.length === 1 ? 'finding' : 'findings'} · ${lead.title || lead.rule}`
        : (lead.title && lead.title !== title ? lead.title : '');

    groups.push({
      key,
      groupBy,
      title,
      subtitle: rawSubtitle,
      severity: bestSeverity,
      originalSeverity: bestOriginal,
      relevance: bestRelevance,
      mitigationReason,
      cveIds: [...cveSet],
      cweIds: [...cweSet],
      packageName,
      installedVersion,
      fixedVersion,
      engines: [...engineSet],
      checks: [...checkSet],
      description: lead.description || lead.title || '',
      fix: sorted.find((f) => f.fix)?.fix ?? '',
      references: [...refSet],
      findings: sorted,
      repos,
      repoSummary,
    });
  }

  groups.sort((a, b) => {
    const sevDiff = SEVERITY_RANK[a.severity] - SEVERITY_RANK[b.severity];
    if (sevDiff !== 0) return sevDiff;
    const relDiff = RELEVANCE_RANK[a.relevance] - RELEVANCE_RANK[b.relevance];
    if (relDiff !== 0) return relDiff;
    if (b.findings.length !== a.findings.length) return b.findings.length - a.findings.length;
    return secCollator.compare(a.title, b.title);
  });

  return groups;
}
