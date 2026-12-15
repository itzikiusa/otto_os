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
