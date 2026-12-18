import type { MetadataFilters } from './savedViewFilters';
import type { ReviewFilter } from './securityReportActions';
import type { ReachFilter } from './securityViewModel';
import type { RouteDiscoveryReport, SecurityFinding } from '../../../lib/api/types';
import type { IdeDiagnostic } from '../store/ideTypes';

export type SecurityGroupBy = 'issue' | 'cve' | 'cwe' | 'package' | 'repo' | 'flat';
export type SecurityRelevanceFilter = 'actionable' | 'all' | 'runtime_mitigated' | 'low_confidence' | 'unreachable';

export interface SecurityUiState {
  metadata?: MetadataFilters;
  reviewFilter?: ReviewFilter;
  selected: string;
  showSettings: boolean;
  showFilters: boolean;
  severity: string;
  checkFilter: string;
  engineFilter: string;
  repoFilter: string;
  relevanceFilter: SecurityRelevanceFilter;
  reachFilter: ReachFilter;
  groupBy: SecurityGroupBy;
  search: string;
  showSuppressed: boolean;
  selectedScanRoots: string[] | null;
}

export function defaultSecurityUiState(): SecurityUiState {
  return {
    selected: '',
    showSettings: false,
    showFilters: false,
    severity: 'all',
    checkFilter: 'all',
    engineFilter: 'all',
    repoFilter: 'all',
    relevanceFilter: 'actionable',
    reachFilter: 'all',
    groupBy: 'issue',
    search: '',
    showSuppressed: false,
    selectedScanRoots: null,
  };
}

/** Per-project Security page UI state preserved across sidebar navigation and remounts. */
export const securityUiState = new Map<string, SecurityUiState>();

export function isReachCategory(check: string) {
  return check === 'sast' || check === 'vulnerability';
}

export function getSecurityUiState(projectId: string): SecurityUiState {
  const saved = securityUiState.get(projectId);
  if (!saved) return defaultSecurityUiState();
  return {
    ...saved,
    // Review gaps is a temporary drill-down. A reopened report should not
    // silently exclude every category without call or flow information.
    reachFilter: saved.reachFilter === 'needs_review' ||
      (saved.checkFilter !== 'all' && !isReachCategory(saved.checkFilter)) ? 'all' : saved.reachFilter,
    selectedScanRoots: saved.selectedScanRoots ? [...saved.selectedScanRoots] : null,
  };
}

export function setSecurityUiState(projectId: string, patch: Partial<SecurityUiState>): SecurityUiState {
  const prev = securityUiState.get(projectId) ?? defaultSecurityUiState();
  const next: SecurityUiState = {
    ...prev,
    ...patch,
    selectedScanRoots: patch.selectedScanRoots !== undefined
      ? (patch.selectedScanRoots ? [...patch.selectedScanRoots] : null)
      : (prev.selectedScanRoots ? [...prev.selectedScanRoots] : null),
  };
  securityUiState.set(projectId, next);
  return next;
}

/** Last RouteDiscoveryReport per project base/id so reopening the API routes panel is instant. */
export const securityRoutesCache = new Map<string, RouteDiscoveryReport>();

export function getCachedSecurityRoutes(key: string): RouteDiscoveryReport | null {
  return securityRoutesCache.get(key) ?? null;
}

export function setCachedSecurityRoutes(key: string, report: RouteDiscoveryReport): void {
  if (!securityRoutesCache.has(key) && securityRoutesCache.size >= 16) {
    const oldest = securityRoutesCache.keys().next().value;
    if (oldest !== undefined) securityRoutesCache.delete(oldest);
  }
  securityRoutesCache.set(key, report);
}

/** Memoized latest security diagnostics per projectId across IdePage effects/remounts. */
export const securityDiagnosticsCache = new Map<string, IdeDiagnostic[]>();

export function resetSecurityUiStateForTests(): void {
  securityUiState.clear();
  securityRoutesCache.clear();
  securityDiagnosticsCache.clear();
}

/** Problems from project-wide sources beside the language servers', shown in Problems, the
 *  status strip and the editor gutter: the latest security scan's findings (IdePage) and the
 *  Jenkins controller linter's errors per file (ide/jenkins, source "Jenkins"). */
class ProjectProblems {
  security = $state.raw<IdeDiagnostic[]>([]);
  jenkins = $state<Record<string, IdeDiagnostic[]>>({});

  get problems(): IdeDiagnostic[] {
    const lint = Object.values(this.jenkins);
    return lint.length ? [...this.security, ...lint.flat()] : this.security;
  }
  /** The security findings. */
  set problems(items: IdeDiagnostic[]) { this.security = items; }

  setJenkins(path: string, items: IdeDiagnostic[]): void {
    const { [path]: _, ...rest } = this.jenkins;
    this.jenkins = items.length ? { ...rest, [path]: items } : rest;
  }

  /** Another project opened: neither source applies to it. */
  clear(): void {
    this.security = [];
    this.jenkins = {};
  }
}

export const projectSecurity = new ProjectProblems();

export function findingPath(finding: SecurityFinding): string {
  return `${finding.root}/${finding.path}`;
}
