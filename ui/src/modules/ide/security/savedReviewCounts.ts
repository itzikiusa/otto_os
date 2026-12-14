import type { SecurityReviewStatus } from '../../../lib/api/types';

// Review counts are safe to display and export only as a flat, typed
// aggregate. A future field (or a nested value) can contain report text.
export function savedReviewCounts(value: unknown): SecurityReviewStatus | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const data = value as Record<string, unknown>;
  const { total, open, in_progress, not_relevant, false_positives, skipped_engines, truncated, scope_changed } = data;
  const count = (n: unknown): n is number => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0;
  if (!count(total) || !count(open) || !count(in_progress) || !count(not_relevant) ||
    !count(skipped_engines) || typeof truncated !== 'boolean' ||
    open + in_progress + not_relevant !== total) return null;
  const result: SecurityReviewStatus = { total, open, in_progress, not_relevant, skipped_engines, truncated };
  if (Object.hasOwn(data, 'false_positives')) {
    if (!count(false_positives) || false_positives > not_relevant) return null;
    result.false_positives = false_positives;
  }
  if (Object.hasOwn(data, 'scope_changed')) {
    if (typeof scope_changed !== 'boolean') return null;
    result.scope_changed = scope_changed;
  }
  return result;
}
