export class InputError extends Error {}

export type AmbiguityReason = 'producer' | 'rule' | 'missing_column' | 'location';
export interface ReportReference {
  file: string;
  rule: string;
  line: number;
  column: number | null;
  occurrences: number;
  priorities: string[];
  suppressions: string[];
}

export interface FieldSources {
  reported: number;
  supplied: number;
  missing: number;
}

export interface ReportSide {
  provenance: { repository: FieldSources; revision: FieldSources };
  runs: number;
  failedRuns: number;
  partialExports: number;
  unverifiedRuns: number;
  missingResultSets: number;
  results: number;
  excludedKinds: number;
  unsupportedRoots: number;
  unplaced: number;
  occurrences: number;
  distinctReferences: number;
  commonOccurrences: number;
  ambiguousOccurrences: number;
  onlyOccurrences: number;
}

export interface ComparisonDetails {
  common: Array<{ left: ReportReference; right: ReportReference }>;
  ambiguous: Array<{ left: ReportReference[]; right: ReportReference[]; reasons: AmbiguityReason[] }>;
  leftOnly: ReportReference[];
  rightOnly: ReportReference[];
}

export interface ReportComparison {
  status: 'ok' | 'incomplete';
  reason?: 'missing_provenance';
  left: ReportSide;
  right: ReportSide;
  counts: {
    preciseCommon: number;
    ambiguousLines: number;
    leftOnly: number;
    rightOnly: number;
    priorityDifferences: number;
    suppressionDifferences: number;
    multiplicityDifferences: number;
  };
  coverage: string;
  details?: ComparisonDetails;
}

export interface ComparisonOptions {
  left?: { repo?: string; revision?: string };
  right?: { repo?: string; revision?: string };
  details?: boolean;
  allowUnverified?: boolean;
}

export function compareReports(left: unknown, right: unknown, options: ComparisonOptions & { details: true }): ReportComparison & { details: ComparisonDetails };
export function compareReports(left: unknown, right: unknown, options?: ComparisonOptions): ReportComparison;

export function compareSavedReports(left: unknown, right: unknown, options: ComparisonOptions & { details: true }): Promise<ReportComparison & { details: ComparisonDetails }>;
export function compareSavedReports(left: unknown, right: unknown, options?: ComparisonOptions): Promise<ReportComparison>;
