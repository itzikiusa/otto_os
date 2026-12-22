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

/** The next rows of a PR list whose known check result may have changed:
 *  running ones first, then failed or unreadable ones, a few at a time. The
 *  walk continues after `last`, so a long list gets its turn. */
export function ciRecheck<T extends { number: number; state: string; ci_status?: string | null }>(rows: readonly T[], last: number, cap = 6): T[] {
  const open = rows.filter((r) => r.state === 'open');
  const walk = (list: T[]): T[] => {
    const next = list.findIndex((r) => r.number === last) + 1;
    return [...list.slice(next), ...list.slice(0, next)];
  };
  return [
    ...walk(open.filter((r) => r.ci_status === 'pending')),
    ...walk(open.filter((r) => r.ci_status === 'failure' || r.ci_status === 'unknown')),
  ].slice(0, cap);
}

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
}
