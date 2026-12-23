// The last searches of this vault page, newest first; shared by the find field
// and the results kept as a list.
import { safeJsonParse } from '../../lib/safeJson';
import { lsGet, lsSet } from '../../lib/storage';

const KEY = 'otto.vault.recentSearches';
const MAX = 8;

export function loadRecentSearches(): string[] {
  const parsed = safeJsonParse<unknown>(lsGet(KEY), []);
  return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === 'string').slice(0, MAX) : [];
}

/** `query` moved to the front, saved; an empty one changes nothing. */
export function recordRecentSearch(recent: readonly string[], query: string): string[] {
  const q = query.trim();
  if (!q) return [...recent];
  const next = [q, ...recent.filter((x) => x !== q)].slice(0, MAX);
  lsSet(KEY, JSON.stringify(next));
  return next;
}

export function clearRecentSearches(): string[] {
  lsSet(KEY, '[]');
  return [];
}
