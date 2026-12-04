import type { Review } from '../../lib/api/types';

/** Structural equality check on two Review payloads — avoids JSON.stringify on every WS/poll tick. */
export function sameReviewPayload(a: Review | null, b: Review): boolean {
  if (!a) return false;
  if (a === b) return true;
  if (
    a.id !== b.id ||
    a.status !== b.status ||
    a.error !== b.error ||
    a.summary_md !== b.summary_md ||
    a.summary_fallback !== b.summary_fallback ||
    a.blocker_count !== b.blocker_count ||
    a.verdict !== b.verdict ||
    a.agents.length !== b.agents.length ||
    a.comments.length !== b.comments.length
  ) {
    return false;
  }
  for (let i = 0; i < a.agents.length; i++) {
    const x = a.agents[i],
      y = b.agents[i];
    if (
      x.name !== y.name ||
      x.status !== y.status ||
      x.note !== y.note ||
      x.comment_count !== y.comment_count ||
      x.session_id !== y.session_id ||
      x.fallback !== y.fallback ||
      x.score !== y.score ||
      (x.findings?.length ?? 0) !== (y.findings?.length ?? 0)
    ) {
      return false;
    }
  }
  for (let i = 0; i < a.comments.length; i++) {
    const x = a.comments[i],
      y = b.comments[i];
    if (
      x.id !== y.id ||
      x.state !== y.state ||
      x.posted !== y.posted ||
      x.body !== y.body ||
      x.line !== y.line ||
      x.path !== y.path
    ) {
      return false;
    }
  }
  return true;
}

/** Collect snippet file paths prioritizing expanded/draft comments, capped by `cap`. */
export function collectSnippetPaths(
  review: Review,
  loadedPaths: ReadonlySet<string> | ReadonlyMap<string, unknown>,
  failedPaths: ReadonlySet<string>,
  isCommentExpanded: (id: string, defaultExpanded: boolean) => boolean,
  cap: number,
  onlyPaths?: string[],
): string[] {
  const expanded = new Set<string>();
  const other = new Set<string>();
  if (onlyPaths) {
    for (const p of onlyPaths) {
      if (!loadedPaths.has(p) && !failedPaths.has(p)) expanded.add(p);
    }
    return [...expanded];
  }
  for (const c of review.comments) {
    if (c.path === null || c.line === null || loadedPaths.has(c.path) || failedPaths.has(c.path)) continue;
    if (isCommentExpanded(c.id, c.state === 'draft')) expanded.add(c.path);
    else other.add(c.path);
  }
  const ordered = [...expanded];
  for (const p of other) {
    if (!expanded.has(p)) ordered.push(p);
  }
  return ordered.slice(0, cap);
}
