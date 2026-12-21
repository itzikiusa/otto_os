import type { PrComment, ReviewComment } from '../../lib/api/types';

// Re-posting an approved-but-"not posted" review comment is NOT always safe:
// the daemon never retries a forge 5xx because the forge may have created the
// comment anyway. Matching against live PR threads MUST respect delivery
// receipts, author ownership (`can_edit`), and diff side (`old` vs `new`) so
// a deletion never falsely matches an addition or an unrelated author's comment
// (OT-15.26).

const norm = (s: string): string => s.replace(/\s+/g, ' ').trim();

export interface AlreadyOnPrOptions {
  /** Diff side of the comment being retried (`'old'` = deletion/LEFT, `'new'` = addition/RIGHT). */
  side?: 'old' | 'new' | null;
  /** Previous path for a renamed file. */
  oldPath?: string | null;
  /** Optional server delivery receipt to match by exact `external_id` / `thread_id`. */
  receipt?: { external_id?: string | null; thread_id?: string | null } | null;
  /** Require confirmed forge ownership (`can_edit === true`) when matching without a receipt. */
  requireOwnership?: boolean;
}

/** Whether `c` already appears on the PR:
 *  1. Exact server receipt match (`external_id` or `thread_id`).
 *  2. Owned (`can_edit !== false`, or `can_edit === true` when `requireOwnership`),
 *     non-outdated, side-compatible match on the same anchor + body (or general fallback). */
export function alreadyOnPr(
  c: ReviewComment,
  comments: PrComment[],
  opts?: AlreadyOnPrOptions,
): boolean {
  const receiptExt = opts?.receipt?.external_id?.trim() || null;
  const receiptThread = opts?.receipt?.thread_id?.trim() || null;
  if (receiptExt || receiptThread) {
    const walkReceipt = (list: PrComment[]): boolean =>
      list.some(
        (p) =>
          (receiptExt !== null && p.id === receiptExt) ||
          (receiptThread !== null && (p.thread_id === receiptThread || p.id === receiptThread)) ||
          walkReceipt(p.replies ?? []),
      );
    if (walkReceipt(comments)) return true;
  }

  const body = norm(c.body);
  if (body === '') return false;
  const wantSide = opts?.side ?? null;
  const oldPath = opts?.oldPath ?? null;

  const hit = (p: PrComment): boolean => {
    // Reject unrelated authors: forge sets `can_edit: false` for other accounts.
    if (p.can_edit === false) return false;
    if (opts?.requireOwnership && p.can_edit !== true) return false;
    if (!norm(p.body).includes(body)) return false;

    // An inline copy must sit on the same anchor & compatible diff side (and not be outdated);
    // a general copy (path null) is the anchor-rejected fallback and matches by body alone.
    if (p.path !== null && c.path !== null) {
      if (p.outdated) return false;
      const pathMatches = p.path === c.path || (oldPath !== null && p.path === oldPath);
      if (!pathMatches) return false;
      if (c.line !== null && p.line !== c.line) return false;
      if (wantSide !== null) {
        if (p.side != null && p.side !== wantSide) return false;
        // On GitHub/GitLab an inline comment without `side: 'old'` is on the RIGHT/new side
        // and must NEVER match a deletion (`side: 'old'`).
        if (wantSide === 'old' && p.side !== 'old') return false;
      }
    }
    return true;
  };
  const walk = (list: PrComment[]): boolean => list.some((p) => hit(p) || walk(p.replies ?? []));
  return walk(comments);
}
