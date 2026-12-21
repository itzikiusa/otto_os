import type { ApiResponse } from '../../lib/api/types';
import { safeJsonParseResult } from '../../lib/safeJson';

interface ParsedBodyEntry {
  parsed?: unknown;
  parsedOk?: boolean;
  pretty?: string;
  xmlPretty?: string;
  bytes: number;
}
const PARSED_BODY_CACHE_MAX_BYTES = 4 * 1024 * 1024;
const parsedBodyCache = new Map<ApiResponse, ParsedBodyEntry>();
let parsedBodyCacheBytes = 0;
function estimateEntryBytes(r: ApiResponse, e: ParsedBodyEntry): number {
  return (
    (e.pretty ? e.pretty.length * 2 : 0) +
    (e.xmlPretty ? e.xmlPretty.length * 2 : 0) +
    (e.parsed !== undefined ? r.body.length * 4 : 0)
  );
}
function touchBodyCache(r: ApiResponse, e: ParsedBodyEntry): void {
  const nextBytes = estimateEntryBytes(r, e);
  parsedBodyCacheBytes = Math.max(0, parsedBodyCacheBytes - e.bytes) + nextBytes;
  e.bytes = nextBytes;
  parsedBodyCache.delete(r);
  parsedBodyCache.set(r, e);
  for (const [k, v] of parsedBodyCache) {
    if (parsedBodyCacheBytes <= PARSED_BODY_CACHE_MAX_BYTES) break;
    if (k === r) continue;
    parsedBodyCache.delete(k);
    parsedBodyCacheBytes = Math.max(0, parsedBodyCacheBytes - v.bytes);
  }
}
function pruneParsedBodyCache(live: Set<ApiResponse>): void {
  for (const [k, v] of parsedBodyCache) {
    if (!live.has(k)) {
      parsedBodyCache.delete(k);
      parsedBodyCacheBytes = Math.max(0, parsedBodyCacheBytes - v.bytes);
    }
  }
}
// Byte-budgeted LRU cache per ApiResponse so tab switches / filters / tree
// reuse parsed/formatted text without retaining unbounded RAM across open tabs.
function getBodyCache(r: ApiResponse): ParsedBodyEntry {
  let entry = parsedBodyCache.get(r);
  if (!entry) {
    entry = { bytes: 0 };
    parsedBodyCache.set(r, entry);
  } else {
    // Refresh LRU recency.
    parsedBodyCache.delete(r);
    parsedBodyCache.set(r, entry);
  }
  return entry;
}
function getCachedParsed(r: ApiResponse): unknown {
  const entry = getBodyCache(r);
  if (!entry.parsedOk) {
    entry.parsedOk = true;
    const res = safeJsonParseResult(r.body);
    entry.parsed = res.ok ? res.value : undefined;
    touchBodyCache(r, entry);
  }
  return entry.parsed;
}

export { getBodyCache, getCachedParsed, pruneParsedBodyCache, touchBodyCache };
