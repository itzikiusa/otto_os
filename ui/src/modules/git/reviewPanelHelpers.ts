import type { Review, ReviewComment } from '../../lib/api/types';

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

/** Who drafted the comments: the summarizer (last agent row) plus the lenses
 *  it merged. Null for reviews without agent rows. */
export function reviewDrafter(review: Review | null): { provider: string; model: string; lenses: string[] } | null {
  const ag = review?.agents ?? [];
  if (ag.length === 0) return null;
  const summ = ag[ag.length - 1];
  const reviewers = ag.length > 1 ? ag.slice(0, -1) : ag;
  const lenses = [...new Set(reviewers.map((a) => a.lens ?? a.name).filter((n) => n.trim() !== ''))];
  return { provider: summ.provider, model: summ.model, lenses };
}

type Picks = Record<string, boolean>;

/** Every comment picked, or none. */
export function pickAll(comments: readonly ReviewComment[], on: boolean): Picks {
  return Object.fromEntries(comments.map((c) => [c.id, on]));
}

/** The default picks (all but declined comments); a re-read keeps `prev`. */
export function pickDefault(comments: readonly ReviewComment[], prev: Picks = {}): Picks {
  return Object.fromEntries(comments.map((c) => [c.id, prev[c.id] ?? c.state !== 'declined']));
}

/** True when someone changed the picks of a finished review: another run then
 *  waits for them instead of replacing what they are working on. */
export function picksTouched(review: Review | null, picks: Picks): boolean {
  if (review?.status !== 'done') return false;
  const base = pickDefault(review.comments);
  return review.comments.some((c) => (picks[c.id] ?? false) !== base[c.id]);
}

/** What the local panel shows after its runs were read again. Only a RUNNING
 *  review opens by itself, never over touched picks: then it is `offered`. */
export function followLocalRuns(
  runs: readonly Review[],
  shownId: string | null,
  offeredId: string | null,
  touched: boolean,
): { shown: Review | null; offered: Review | null; open: Review | null } {
  const shown = runs.find((r) => r.id === shownId) ?? null;
  const offered = runs.find((r) => r.id === offeredId) ?? null;
  const running = runs.find((r) => r.status === 'running');
  if (!running || running.id === shownId) return { shown, offered, open: null };
  return touched ? { shown, offered: running, open: null } : { shown, offered, open: running };
}
