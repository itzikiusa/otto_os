import type { SecurityReviewStatus } from '../../../lib/api/types';
import { savedReviewCounts } from './savedReviewCounts.ts';

export const limits = [
  { key: 'max_open', label: 'Open items' },
  { key: 'max_in_progress', label: 'In progress' },
  { key: 'max_unreviewed_growth', label: 'Increase in open items' },
] as const;
export type LimitKey = typeof limits[number]['key'];
export const blankLimits = () => ({ max_open: '', max_in_progress: '', max_unreviewed_growth: '' });

export function completeness(data: SecurityReviewStatus) {
  if (!savedReviewCounts(data)) return 'The saved counts are inconsistent.';
  if (data.scope_changed) return 'Project folders have changed.';
  if (data.truncated) return 'Some rows were omitted.';
  if (data.skipped_engines) return 'One or more checks did not finish.';
  return '';
}

// Mirrors security-review-status.mjs v1. Only saved totals enter this comparison.
// Severity preferences, display filters and the active page are deliberately absent.
export function decidePolicy(input: ReturnType<typeof blankLimits>, current: SecurityReviewStatus, previous?: SecurityReviewStatus) {
  const checks: { label: string; actual: number; limit: number; passed: boolean }[] = [];
  const policy: { version: 1 } & Partial<Record<LimitKey, number>> = { version: 1 };
  const unavailable = (reason: string) => ({ status: 'Unavailable', reason, checks: [], policy: null });
  const issue = completeness(current) || (previous && completeness(previous));
  if (issue) return unavailable(issue);
  for (const { key, label } of limits) {
    const text = input[key].trim();
    if (!text) continue;
    const limit = Number(text);
    if (!/^(0|[1-9][0-9]*)$/.test(text) || !Number.isSafeInteger(limit)) return unavailable('Enter a whole number of zero or more.');
    if (key === 'max_unreviewed_growth' && !previous) return unavailable('Choose an earlier report for the change in open items.');
    const actual = key === 'max_open' ? current.open : key === 'max_in_progress' ? current.in_progress : current.open - previous!.open;
    checks.push({ label, limit, actual, passed: actual <= limit });
    policy[key] = limit;
  }
  return { status: checks.length ? checks.every(check => check.passed) ? 'Would pass' : 'Would fail' : 'No limits',
    reason: '', checks, policy: checks.length ? policy : null };
}
