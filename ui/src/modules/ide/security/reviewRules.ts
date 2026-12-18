import { safeJsonParse, safeJsonParseResult } from '../../../lib/safeJson.ts';
// A review rule is a named combination of report filters. Persist only the
// label and explicit conditions, never findings or a free-text search.
import type { SecurityCheck, SecurityFinding, SecuritySeverity } from '../../../lib/api/types';
import type { SecurityRelevanceFilter } from './projectSecurity.svelte';
import { matchesReview, type reviewState, type ReviewFilter } from './securityReportActions.ts';
import { conditionLabel, metadataError, metadataKeys, metadataMatch, type MetadataFilters } from './savedViewFilters.ts';
import { lsGet, lsRemove, lsSet } from '../../../lib/storage';
import {
  CHECK_LABELS, filterFindings, reachLabels, SEVERITY_ORDER, severityLabel,
  type ReachFilter, type SecurityFilterState,
} from './securityViewModel';

export interface ReviewRule {
  name: string;
  metadata?: MetadataFilters;
  reviewFilter?: Exclude<ReviewFilter, 'all'>;
  severity: SecuritySeverity | 'all';
  checkFilter: SecurityCheck | 'all';
  relevanceFilter: SecurityRelevanceFilter;
  reachFilter: ReachFilter;
}

export const relevanceLabels: Record<SecurityRelevanceFilter, string> = {
  all: 'Any relevance', actionable: 'Actionable', low_confidence: 'Low confidence',
  runtime_mitigated: 'Runtime mitigated', unreachable: 'Unreachable',
};

export function newReviewRule(): ReviewRule {
  return { name: '', severity: 'all', checkFilter: 'all', relevanceFilter: 'all', reachFilter: 'all' };
}

export const reviewLabels = {
  in_progress: 'In progress', not_relevant: 'Not relevant', false_positive: 'False positives',
};
const fields = new Set([...Object.keys(newReviewRule()), 'metadata', 'reviewFilter']);

export function describeRule(rule: ReviewRule): string {
  return [
    rule.severity !== 'all' && severityLabel(rule.severity),
    rule.checkFilter !== 'all' && CHECK_LABELS[rule.checkFilter],
    rule.relevanceFilter !== 'all' && relevanceLabels[rule.relevanceFilter],
    rule.reachFilter !== 'all' && reachLabels[rule.reachFilter],
    rule.reviewFilter && reviewLabels[rule.reviewFilter],
    ...metadataKeys.map(key => rule.metadata?.[key] && conditionLabel(key, rule.metadata[key])),
  ].filter(Boolean).join(' · ');
}

export function ruleError(rule: ReviewRule): string {
  if (!rule || typeof rule.name !== 'string' || Object.keys(rule).some(field => !fields.has(field))
    || typeof rule.checkFilter !== 'string'
    || typeof rule.relevanceFilter !== 'string' || typeof rule.reachFilter !== 'string'
    || (rule.severity !== 'all' && !SEVERITY_ORDER.includes(rule.severity))
    || (rule.checkFilter !== 'all' && !Object.hasOwn(CHECK_LABELS, rule.checkFilter))
    || !Object.hasOwn(relevanceLabels, rule.relevanceFilter) || !Object.hasOwn(reachLabels, rule.reachFilter)) {
    return 'Choose valid report filters.';
  }
  if ('metadata' in rule) {
    const error = metadataError(rule.metadata!);
    if (error) return error;
  }
  if ('reviewFilter' in rule && (typeof rule.reviewFilter !== 'string' ||
    !Object.hasOwn(reviewLabels, rule.reviewFilter))) return 'Choose a valid review status.';
  if (rule.reachFilter !== 'all' && rule.checkFilter !== 'all'
    && rule.checkFilter !== 'sast' && rule.checkFilter !== 'vulnerability') {
    return 'Evidence applies to dependencies and source analysis. Choose either category or clear evidence.';
  }
  if (rule.checkFilter === 'sast' && rule.reachFilter === 'dependency_only') {
    return 'Dependency only applies to dependencies. Change the category or evidence.';
  }
  if (!describeRule(rule)) return 'Choose at least one condition.';
  return '';
}

export function ruleFilters(rule: ReviewRule): SecurityFilterState {
  return {
    severity: rule.severity, checkFilter: rule.checkFilter, relevanceFilter: rule.relevanceFilter,
    reachFilter: rule.reachFilter, engineFilter: 'all', repoFilter: 'all',
    showSuppressed: !!rule.reviewFilter, reviewFilter: rule.reviewFilter ?? 'all', metadata: rule.metadata,
    fixAvailableOnly: false, hasCveOnly: false, comparisonFilter: 'all', search: '',
  };
}

export function isRuleActive(rule: ReviewRule, current: SecurityFilterState): boolean {
  const expected = ruleFilters(rule);
  return (Object.keys(expected) as (keyof SecurityFilterState)[]).every(key => {
    if (key === 'metadata') return metadataKeys.every(field => current.metadata?.[field] === expected.metadata?.[field]);
    if (key === 'reviewFilter') return (current.reviewFilter ?? 'all') === expected.reviewFilter;
    return current[key] === expected[key];
  });
}

// Count occurrences across all pages. Mutually exclusive exclusions make the
// preview reconcile even when a reviewed row also has a hidden severity.
export function previewMatches(rule: ReviewRule, rows: readonly SecurityFinding[], reviews: ReturnType<typeof reviewState>,
  hidden: readonly SecuritySeverity[]) {
  const candidates = filterFindings(rows, reviews.suppressions,
    { ...ruleFilters(rule), metadata: undefined, showSuppressed: true });
  const hiddenSet = new Set(hidden);
  const totals = { shown: 0, hidden: 0, reviewed: 0, otherStatus: 0, missing: 0, different: rows.length - candidates.length };
  for (const row of candidates) {
    const result = rule.metadata ? metadataMatch(row, rule.metadata) : 'match';
    if (result !== 'match') totals[result]++;
    else if (hiddenSet.has(row.severity)) totals.hidden++;
    else if (rule.reviewFilter) {
      if (matchesReview(row.fingerprint, rule.reviewFilter, reviews)) totals.shown++;
      else totals.otherStatus++;
    } else if (reviews.suppressions[row.fingerprint]) totals.reviewed++;
    else totals.shown++;
  }
  return totals;
}

export function previewText(rule: ReviewRule, counts: ReturnType<typeof previewMatches>) {
  const total = Object.values(counts).reduce((sum, value) => sum + value, 0);
  return [
    counts.shown + ' ' + (rule.reviewFilter ? reviewLabels[rule.reviewFilter].toLowerCase() : 'open') + ' of ' + total,
    counts.hidden && counts.hidden + ' hidden by severity',
    counts.reviewed && counts.reviewed + ' already reviewed',
    counts.otherStatus && counts.otherStatus + ' other review status',
    counts.missing && counts.missing + ' missing fields',
    counts.different && counts.different + ' outside filters',
  ].filter(Boolean).join(' · ');
}

function key(project: string) { return 'otto.security.reviewRules.v1.' + project; }

export function readRules(project: string): ReviewRule[] {
  const rules: ReviewRule[] = [];
  try {
    const raw: unknown = safeJsonParse<unknown>(lsGet(key(project)), []);
    if (!Array.isArray(raw)) return [];
    const names = new Set<string>();
    for (const entry of raw) {
      if (ruleError(entry) || !entry.name.trim() || names.has(entry.name.trim().toLowerCase())) continue;
      const { name } = entry;
      names.add(name.trim().toLowerCase());
      rules.push(portableRule(entry));
    }
  } catch { return []; }
  return rules;
}

export function writeRules(project: string, rules: readonly ReviewRule[]): boolean {
  if (rules.some(rule => ruleError(rule) || !rule.name.trim())) return false;
  const value = rules.length ? JSON.stringify(rules) : null;
  if (value) lsSet(key(project), value);
  else lsRemove(key(project));
  return lsGet(key(project)) === value;
}

// This transport contains names and filter choices only. In particular it
// carries neither project identity nor any of the rows used for live counts.
const format = 'otto-review-rules';

function portableRule({ name, severity, checkFilter, relevanceFilter, reachFilter, metadata, reviewFilter }: ReviewRule): ReviewRule {
  return { name: name.trim(), severity, checkFilter, relevanceFilter, reachFilter,
    ...(reviewFilter && { reviewFilter }),
    ...(metadata && { metadata: Object.fromEntries(metadataKeys.filter(key => metadata[key]).map(key => [key, metadata[key]])) }),
  };
}

export function reviewRuleFile(rules: readonly ReviewRule[]) {
  return {
    format, version: rules.some(rule => rule.metadata || rule.reviewFilter) ? 2 : 1,
    rules: rules.map(portableRule),
  };
}

function sameConditions(a: ReviewRule, b: ReviewRule) {
  return a.severity === b.severity && a.checkFilter === b.checkFilter &&
    a.relevanceFilter === b.relevanceFilter && a.reachFilter === b.reachFilter &&
    a.reviewFilter === b.reviewFilter && metadataKeys.every(key => a.metadata?.[key] === b.metadata?.[key]);
}

export function previewRuleImport(text: string, local: readonly ReviewRule[]) {
  const parsedFile = safeJsonParseResult<unknown>(text);
  if (!parsedFile.ok) throw new Error('Invalid JSON. Choose a saved views export.');
  const file: unknown = parsedFile.value;
  if (!file || typeof file !== 'object' || !('format' in file) || file.format !== format ||
    !('rules' in file) || !Array.isArray(file.rules) || !('version' in file) || Object.keys(file).length !== 3) {
    throw new Error('Choose a JSON file exported from Saved views.');
  }
  if (file.version !== 1 && file.version !== 2) throw new Error('Unsupported saved views version. Export again from a compatible version of Otto.');
  if (!file.rules.length) throw new Error('This file contains no views.');

  // A single malformed entry rejects the whole import. A name with conflicting
  // definitions in the same file has no winner, regardless of file order.
  const saved = new Map(local.map(rule => [rule.name.toLowerCase(), rule]));
  const first = new Map<string, ReviewRule>();
  const conflicts = new Set<string>();
  const incoming = file.rules.map((item, i): ReviewRule => {
    const error = ruleError(item);
    if (error || !item.name.trim()) throw new Error(`View ${i + 1} is invalid. ${error || 'Enter a name.'}`);
    if (file.version === 1 && (item.metadata || item.reviewFilter)) {
      throw new Error(`View ${i + 1} is invalid. Additional conditions require version 2.`);
    }
    const rule = portableRule(item);
    const key = rule.name.toLowerCase();
    const previous = saved.get(key) ?? first.get(key);
    if (!previous) first.set(key, rule);
    else if (!sameConditions(previous, rule)) conflicts.add(key);
    return rule;
  });

  const additions: ReviewRule[] = [];
  const rows = incoming.map(rule => {
    const key = rule.name.toLowerCase();
    if (conflicts.has(key)) return { rule, label: 'Name conflict' };
    if (saved.has(key)) return { rule, label: 'Already saved' };
    if (first.get(key) !== rule) return { rule, label: 'Duplicate in file' };
    additions.push(rule);
    return { rule, label: 'New' };
  });
  return { rows, additions, hasConflicts: conflicts.size > 0 };
}
