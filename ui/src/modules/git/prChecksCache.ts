// Short-lived per-(repo, PR, head_sha) CI checks cache + empty-state helper
// for PrDetail.svelte (avoids redundant GET /prs/{n}/checks when get_pr
// already reported ci_status === 'none' or the same head_sha was just read).
import type { PrChecksResp } from '../../lib/api/types';

const CHECKS_CACHE_MS = 60_000;
const memo = new Map<string, { at: number; data: PrChecksResp }>();

export const EMPTY_CHECKS: PrChecksResp = {
  ci: { state: 'none', total: 0, passed: 0, failed: 0, url: null },
  checks: [],
};

/** How long a finished, green result is trusted before it is asked again (a
 *  re-run of the same commit can still turn it red). */
export const CHECKS_SETTLED_MS = 10 * 60_000;

/** Should an open pull request's checks be read again on this poll? Running,
 *  failed, missing and unreadable ones: every time. Passed ones: when the
 *  forge reports something else, or after {@link CHECKS_SETTLED_MS}. */
export function checksDue(shown: string | null | undefined, readAt: number, pr: { state: string; ci_status?: string | null }, now = Date.now()): boolean {
  if (pr.state !== 'open') return false;
  if (shown !== 'success') return true;
  if (pr.ci_status && pr.ci_status !== shown) return true;
  return now - readAt >= CHECKS_SETTLED_MS;
}

/** What one commit of a pull request is remembered under. */
export const prChecksKey = (repoId: string, number: number, headSha: string | null | undefined): string => `${repoId}#${number}@${headSha ?? ''}`;

/** When each commit's checks were last asked for, answered or not. */
const asked = new Map<string, number>();
const ASKED_MAX = 1000;

export function noteChecksAsked(key: string): void {
  asked.delete(key);
  asked.set(key, Date.now());
  if (asked.size > ASKED_MAX) asked.delete(asked.keys().next().value!);
}
export const checksAskedAt = (key: string): number => asked.get(key) ?? 0;

/** The next rows of a PR list whose known check result may have changed: the
 *  running ones first, then failed, unreadable and missing ones, and passed
 *  ones after {@link CHECKS_SETTLED_MS}. A few at a time, the longest unasked
 *  first; running ones leave a third of the places to the others. */
export function ciRecheck<T extends { state: string; ci_status?: string | null }>(rows: readonly T[], askedAt: (row: T) => number, now = Date.now(), cap = 6): T[] {
  const due = rows
    .filter((r) => r.state === 'open' && r.ci_status && (r.ci_status !== 'success' || now - askedAt(r) >= CHECKS_SETTLED_MS))
    .sort((a, b) => askedAt(a) - askedAt(b));
  const running = due.filter((r) => r.ci_status === 'pending');
  const rest = due.filter((r) => r.ci_status !== 'pending');
  const places = Math.min(rest.length, Math.max(cap - running.length, Math.ceil(cap / 3)));
  return [...running.slice(0, cap - places), ...rest.slice(0, places)];
}

/** How many checks failed when a commit's were last read: the list row says "2 failed". */
const failedCount = new Map<string, number>();
/** Remember it; true when the count changed. */
export function noteChecksFailed(key: string, n: number | null | undefined): boolean {
  const was = failedCount.get(key) ?? 0;
  const now = n ?? 0;
  if (was === now) return false;
  failedCount.delete(key);
  if (now > 0) failedCount.set(key, now);
  if (failedCount.size > ASKED_MAX) failedCount.delete(failedCount.keys().next().value!);
  return true;
}
export const checksFailed = (key: string): number => failedCount.get(key) ?? 0;

export function getCachedPrChecks(key: string): PrChecksResp | null {
  const hit = memo.get(key);
  if (!hit) return null;
  if (Date.now() - hit.at >= CHECKS_CACHE_MS) {
    memo.delete(key);
    return null;
  }
  return hit.data;
}

export function setCachedPrChecks(key: string, data: PrChecksResp): void {
  if (memo.size >= 64) {
    const oldest = memo.keys().next().value;
    if (oldest !== undefined) memo.delete(oldest);
  }
  memo.set(key, { at: Date.now(), data });
  noteChecksFailed(key, data.ci?.failed);
  noteChecksAsked(key);
}
