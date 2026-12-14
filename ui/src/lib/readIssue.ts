/** Selected read failures have a stable, shareable classification. These
 * identifiers describe the list, never a selected item or a connection. */
export type ReadSource = 'connections' | 'saved_queries' | 'api_lists' | 'requests' | 'environments' | 'history';
export interface ReadIssue {
  source: ReadSource;
  status: number | null;
  kind: 'offline' | 'timeout' | 'expired' | 'denied' | 'unsupported' | 'invalid' | 'missing' | 'stale' | 'busy' | 'unavailable';
  detail: string;
}

export function readIssue(source: ReadSource, error: unknown): ReadIssue {
  const n = error && typeof error === 'object' && 'status' in error && typeof error.status === 'number' ? error.status : null;
  const status = n && Number.isInteger(n) && n >= 400 && n <= 599 ? n : null;
  const code = error && typeof error === 'object' && 'code' in error ? error.code : null;
  const issue = (kind: ReadIssue['kind'], detail: string) => ({ source, status, kind, detail });
  if (status === 401) return issue('expired', 'Sign in again, then retry.');
  if (status === 403) return issue('denied', 'Access denied. Ask an administrator for access, then retry.');
  if (status === 405 || status === 501 || code === 'unsupported') return issue('unsupported', 'This feature is unavailable on this daemon. Check its version.');
  if (status === 404 || status === 410) return issue('missing', 'This source is unavailable. Check the selected workspace.');
  if (status === 400 || status === 422) return issue('invalid', 'The request was rejected. Check the selection and filters.');
  if (status === 409 || status === 412) return issue('stale', 'The data changed. Retry to get the latest version.');
  if (status === 429) return issue('busy', 'Too many requests. Wait a moment before retrying.');
  if (status === 408 || status === 504 || code === 'timeout') return issue('timeout', 'The request timed out. Check the connection and retry.');
  if (n === 0 || error instanceof TypeError) return issue('offline', 'Otto can’t reach the daemon. Check the connection and retry.');
  // Keep useful service names in ordinary outage notices. Other responses
  // may include queries, internal identifiers, stack traces or addresses.
  const message = error && typeof error === 'object' && 'message' in error ? error.message : error;
  const text = typeof message === 'string' ? message.replace(/^upstream:\s*/i, '') : '';
  const notice = /^(?:(?:connections|requests|collections|environments|history|saved queries) )?(?:(?:service|store) )?(?:temporarily )?(?:unavailable|offline|unreachable)\.?$/i;
  return issue('unavailable', notice.test(text) ? text.replace(/\.?$/, '. Retry shortly.') : 'The service did not respond as expected. Retry shortly.');
}
