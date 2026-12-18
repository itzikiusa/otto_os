import { safeJsonParse } from '../../../lib/safeJson.ts';
import { sha256Hex } from '../../../lib/sha256';

export type PendingLink = { repo: string; number: number };

// A receipt survives an interrupted link save, including desktop relaunch.
// Never persist a draft, source path, account name or provider response.
export function receiptKey(owner?: string, workspace?: string | null, project?: string, report?: string, fingerprint?: string) {
  const parts = [owner, workspace, project, report, fingerprint];
  return parts.every(v => typeof v === 'string' && v.length > 0)
    ? 'otto.pendingReviewLink.v1.' + sha256Hex(JSON.stringify(parts)) : undefined;
}

function valid(value: unknown): value is PendingLink {
  const p = value as PendingLink | null;
  return typeof p?.repo === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(p.repo)
    && Number.isSafeInteger(p.number) && p.number > 0;
}

export function readReceipt(key?: string): PendingLink | undefined {
  if (!key) return;
  try {
    const raw = localStorage.getItem(key);
    if (!raw || raw.length > 512) return;
    const p: unknown = safeJsonParse<unknown>(raw, null);
    if (valid(p)) return { repo: p.repo, number: p.number };
  } catch { /* Storage is optional in private views. */ }
}

export function recordReceipt(key: string | undefined, link: PendingLink) {
  if (!key || !valid(link)) return false;
  try {
    localStorage.setItem(key, JSON.stringify({ repo: link.repo, number: link.number }));
    return true;
  } catch { return false; }
}

export function forgetReceipt(key: string | undefined, link: PendingLink) {
  if (!key) return;
  const stored = readReceipt(key);
  if (stored?.repo !== link.repo || stored.number !== link.number) return;
  try { localStorage.removeItem(key); } catch { /* Already linked on the server. */ }
}
