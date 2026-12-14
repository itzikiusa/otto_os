import type { ReadIssue } from './readIssue';

// Rebuild the payload from allowlisted fields only. Never copy detail text,
// URLs, headers, request bodies, connection identifiers or exception data.
const sources = new Set(['connections', 'saved_queries', 'api_lists', 'requests', 'environments', 'history']);
const causes = new Set(['offline', 'timeout', 'expired', 'denied', 'unsupported', 'invalid', 'missing', 'stale', 'busy', 'unavailable']);

export function readDiagnostics(issue: ReadIssue, stale: boolean): string {
  const { source, kind, status } = issue;
  return JSON.stringify({
    source: sources.has(source) ? source : 'unknown',
    operation: stale ? 'refresh' : 'load',
    cause: causes.has(kind) ? kind : 'unknown',
    http_status: status && Number.isInteger(status) && status >= 400 && status <= 599 ? status : null,
  }, null, 2);
}
