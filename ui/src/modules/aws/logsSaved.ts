// Saved CloudWatch Logs Insights queries (per-account localStorage helper).
import { safeJsonParseArray } from '../../lib/safeJson.ts';

export interface SavedInsightsQuery {
  name: string;
  query: string;
}

export function readSavedQueries(key: string): SavedInsightsQuery[] {
  try {
    const v = safeJsonParseArray<unknown>(localStorage.getItem(key), []);
    return v.filter(
      (x): x is SavedInsightsQuery =>
        Boolean(x) && typeof x === 'object' && typeof (x as SavedInsightsQuery).name === 'string' && typeof (x as SavedInsightsQuery).query === 'string',
    );
  } catch {
    return [];
  }
}

export function writeSavedQueries(key: string, list: SavedInsightsQuery[]): void {
  try {
    localStorage.setItem(key, JSON.stringify(list));
  } catch {
    // storage unavailable — the list still lives for this session
  }
}
