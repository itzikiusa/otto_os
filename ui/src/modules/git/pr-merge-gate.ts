// Did the PR move since the diff you read? (pure — unit/prMergeGate.test.ts).
// The merge modal pins the merge to the head it reads when it opens, which
// stops a push DURING the dialog — but not one that landed after you finished
// reading and before you clicked Merge. We distinguish three explicit states:
//   - 'unread':  no diff was loaded before opening Merge (or live head unknown)
//   - 'matched': the loaded diff's head still matches the live pinned head
//   - 'stale':   the live head moved away from the reviewed head; Merge waits
//                for an explicit "including changes I have not reviewed" ack.
//
// When stale, unseen commits are counted ONLY from verified commit-graph
// ancestry (parent chains) or a trusted A..C comparison — never by timestamp
// sorting. If ancestry is unavailable, history is truncated, or the branch was
// rewritten/force-pushed, count stays null ("count unknown") while the warning
// remains active.

import { plural } from '../../lib/plural.ts';

/** Same commit? Bitbucket abbreviates shas, so a prefix of the other counts. */
export function sameHead(a: string, b: string): boolean {
  const x = a.trim().toLowerCase();
  const y = b.trim().toLowerCase();
  if (x === '' || y === '') return false;
  return x.length <= y.length ? y.startsWith(x) : x.startsWith(y);
}

/** Three distinct review-evidence states for Merge & Approve. */
export type ReviewHeadStatus = 'unread' | 'matched' | 'stale';

/** Why a stale head's unseen commit count could not be verified. */
export type UnknownCountReason = 'ancestry-unavailable' | 'truncated' | 'rewritten';

/** A commit node carrying optional verified parent SHAs. */
export interface AncestryCommit {
  sha: string;
  short_sha?: string;
  parents?: readonly string[] | null;
}

/** A trusted commit-graph comparison between `base` (reviewed) and `head` (live). */
export interface TrustedHeadComparison {
  base: string;
  head: string;
  /** Commits reachable from `head` and not from `base`, when verified. */
  aheadBy: number | null;
  /** True only when `base` is verified to be an ancestor of `head`. */
  isAncestor: boolean;
  /** True when the comparison or backing commit list was truncated. */
  truncated?: boolean;
}

export interface UnseenHead {
  /** 'unread' (diff never loaded), 'matched' (reviewed === live), or 'stale' (head moved). */
  status: ReviewHeadStatus;
  /** True iff `status === 'stale'`: the head you would merge is not the head your diff shows. */
  moved: boolean;
  /** Verified commits after the reviewed head (null = count unknown). */
  count: number | null;
  /** Set when `status === 'stale'` and `count === null`. */
  countReason: UnknownCountReason | null;
  /** Trimmed reviewed head SHA, when a diff was loaded. */
  reviewedHead: string | null;
  /** Trimmed live/pinned head SHA, when available. */
  liveHead: string | null;
}

interface GraphNode {
  key: string;
  sha: string;
  parents: readonly string[] | null;
}

function normSha(s: string | null | undefined): string {
  return (s ?? '').trim().toLowerCase();
}

/**
 * Merge commit lists from multiple sources (e.g. PR commits + local git log)
 * into a deduplicated list, retaining verified `parents` arrays whenever any
 * source supplies them.
 */
export function mergeAncestryCommits(
  ...sources: readonly (readonly AncestryCommit[] | null | undefined)[]
): AncestryCommit[] {
  const bySha = new Map<string, AncestryCommit>();
  for (const src of sources) {
    if (!src) continue;
    for (const c of src) {
      const key = normSha(c.sha);
      if (!key) continue;
      const prev = bySha.get(key);
      if (!prev) {
        bySha.set(key, {
          sha: c.sha.trim(),
          ...(c.short_sha ? { short_sha: c.short_sha } : {}),
          ...(Array.isArray(c.parents) ? { parents: c.parents } : {}),
        });
      } else if (!Array.isArray(prev.parents) && Array.isArray(c.parents)) {
        bySha.set(key, { ...prev, parents: c.parents });
      }
    }
  }
  return [...bySha.values()];
}

type NodeLookup =
  | { status: 'found'; node: GraphNode }
  | { status: 'missing' }
  | { status: 'ambiguous' };

function resolveUniqueNode(
  nodes: readonly GraphNode[],
  byKey: ReadonlyMap<string, GraphNode>,
  target: string,
  allShas?: ReadonlySet<string>,
): NodeLookup {
  const t = normSha(target);
  if (!t) return { status: 'missing' };
  if (allShas && isAmbiguousPrefix(allShas, t)) {
    return { status: 'ambiguous' };
  }
  const exact = byKey.get(t);
  if (exact) return { status: 'found', node: exact };
  let match: GraphNode | null = null;
  for (const n of nodes) {
    if (!sameHead(n.sha, t)) continue;
    if (allShas && isAmbiguousPrefix(allShas, n.sha)) {
      return { status: 'ambiguous' };
    }
    if (match) return { status: 'ambiguous' };
    match = n;
  }
  return match ? { status: 'found', node: match } : { status: 'missing' };
}

/**
 * True when `target` matches two or more mutually incompatible SHAs in `allShas`
 * (e.g. a short node `aabbccdd` alongside two distinct full SHAs `aabbccdd000...`
 * and `aabbccdd111...`). Checking pairwise prefix compatibility catches ambiguous
 * expansions even when an exact abbreviated node exists in `allShas`.
 */
function isAmbiguousPrefix(allShas: ReadonlySet<string>, target: string): boolean {
  const t = normSha(target);
  if (!t) return false;
  let longest: string | null = null;
  for (const sha of allShas) {
    if (!sameHead(sha, t)) continue;
    if (longest === null) {
      longest = sha;
      continue;
    }
    if (!sameHead(longest, sha)) return true;
    if (sha.length > longest.length) longest = sha;
  }
  return false;
}

/**
 * Verify that `reviewed` is an ancestor of `live` and count commits in
 * `reviewed..live` using ONLY a trusted comparison or verified parent-chain
 * ancestry. Never sorts or infers order from commit timestamps.
 */
export function countCommitsByAncestry(
  live: string,
  reviewed: string,
  commits: readonly AncestryCommit[] | null,
  comparison?: TrustedHeadComparison | null,
): { count: number | null; reason: UnknownCountReason | null } {
  if (comparison && sameHead(comparison.base, reviewed) && sameHead(comparison.head, live)) {
    if (comparison.truncated) return { count: null, reason: 'truncated' };
    if (!comparison.isAncestor) return { count: null, reason: 'rewritten' };
    if (typeof comparison.aheadBy === 'number' && Number.isInteger(comparison.aheadBy) && comparison.aheadBy > 0) {
      return { count: comparison.aheadBy, reason: null };
    }
    return { count: null, reason: 'ancestry-unavailable' };
  }

  if (!commits || commits.length === 0) {
    return { count: null, reason: 'ancestry-unavailable' };
  }

  const nodes: GraphNode[] = [];
  const byKey = new Map<string, GraphNode>();
  const allShas = new Set<string>();
  let anyParents = false;
  for (const c of commits) {
    const key = normSha(c.sha);
    if (!key) continue;
    allShas.add(key);
    const parents = Array.isArray(c.parents) ? c.parents.map((p) => normSha(p)).filter(Boolean) : null;
    if (parents !== null) {
      anyParents = true;
      for (const p of parents) allShas.add(p);
    }
    const prev = byKey.get(key);
    if (!prev) {
      const node: GraphNode = { key, sha: key, parents };
      nodes.push(node);
      byKey.set(key, node);
    } else if (prev.parents === null && parents !== null) {
      prev.parents = parents;
    }
  }

  if (!anyParents) {
    return { count: null, reason: 'ancestry-unavailable' };
  }

  if (isAmbiguousPrefix(allShas, live) || isAmbiguousPrefix(allShas, reviewed)) {
    return { count: null, reason: 'ancestry-unavailable' };
  }

  const liveLookup = resolveUniqueNode(nodes, byKey, live, allShas);
  if (liveLookup.status === 'ambiguous') {
    return { count: null, reason: 'ancestry-unavailable' };
  }
  if (liveLookup.status === 'missing') {
    return { count: null, reason: 'truncated' };
  }
  const liveNode = liveLookup.node;
  if (liveNode.parents === null) {
    return { count: null, reason: 'ancestry-unavailable' };
  }

  const reviewedLookup = resolveUniqueNode(nodes, byKey, reviewed, allShas);
  if (reviewedLookup.status === 'ambiguous') {
    return { count: null, reason: 'ancestry-unavailable' };
  }
  const reviewedNode = reviewedLookup.status === 'found' ? reviewedLookup.node : null;

  // Collect known ancestors of `reviewed` (including `reviewed` itself) so merge
  // commits inside `reviewed..live` do not overcount commits already reachable
  // from `reviewed`.
  const ancestorsOfReviewed = new Set<string>();
  let reviewedAncestryTruncated = false;
  if (reviewedNode) {
    const rq: GraphNode[] = [reviewedNode];
    ancestorsOfReviewed.add(reviewedNode.key);
    while (rq.length > 0) {
      const cur = rq.pop()!;
      if (cur.parents === null) {
        reviewedAncestryTruncated = true;
        continue;
      }
      for (const p of cur.parents) {
        const pnLookup = resolveUniqueNode(nodes, byKey, p, allShas);
        if (pnLookup.status === 'ambiguous') {
          return { count: null, reason: 'ancestry-unavailable' };
        }
        if (pnLookup.status === 'missing') {
          reviewedAncestryTruncated = true;
          continue;
        }
        const pn = pnLookup.node;
        if (!ancestorsOfReviewed.has(pn.key)) {
          ancestorsOfReviewed.add(pn.key);
          rq.push(pn);
        }
      }
    }
  } else {
    reviewedAncestryTruncated = true;
  }

  // Walk backwards from `live` via parent edges, stopping at `reviewed` or any
  // ancestor of `reviewed`. Every commit visited before stopping is in
  // `reviewed..live` iff `reviewed` is reached with no dangling parent edges
  // and (when ancestry below `reviewed` is truncated) every visited commit is
  // proved to be a descendant of `reviewed` (so it cannot hide inside the
  // missing history below `reviewed`).
  const seenFromLive = new Set<string>();
  const childrenByParent = new Map<string, string[]>();
  const directChildrenOfReviewed = new Set<string>();
  const queued = new Set<string>([liveNode.key]);
  const q: GraphNode[] = [liveNode];
  let reachedReviewed = false;
  let dangling = false;
  let reachedRoot = false;
  let missingParentsMeta = false;

  while (q.length > 0) {
    const cur = q.pop()!;
    if (reviewedNode && cur.key === reviewedNode.key) {
      reachedReviewed = true;
      continue;
    }
    if (ancestorsOfReviewed.has(cur.key)) {
      continue;
    }
    seenFromLive.add(cur.key);
    if (cur.parents === null) {
      missingParentsMeta = true;
      continue;
    }
    if (cur.parents.length === 0) {
      reachedRoot = true;
      continue;
    }
    for (const p of cur.parents) {
      if (isAmbiguousPrefix(allShas, p)) {
        return { count: null, reason: 'ancestry-unavailable' };
      }
      // Handle the exact boundary where `reviewed` itself is genuinely missing
      // (NOT ambiguous — ambiguity was already rejected above) and sits just
      // outside the slice (e.g. commits = [B, C], B.parents = [A]).
      if (reviewedLookup.status === 'missing' && sameHead(p, reviewed)) {
        reachedReviewed = true;
        directChildrenOfReviewed.add(cur.key);
        continue;
      }
      const pnLookup = resolveUniqueNode(nodes, byKey, p, allShas);
      if (pnLookup.status === 'ambiguous') {
        return { count: null, reason: 'ancestry-unavailable' };
      }
      if (pnLookup.status === 'missing') {
        dangling = true;
        continue;
      }
      const pn = pnLookup.node;
      if (reviewedNode && pn.key === reviewedNode.key) {
        reachedReviewed = true;
        directChildrenOfReviewed.add(cur.key);
        continue;
      }
      if (ancestorsOfReviewed.has(pn.key)) {
        continue;
      }
      const kids = childrenByParent.get(pn.key);
      if (kids) kids.push(cur.key);
      else childrenByParent.set(pn.key, [cur.key]);
      if (!queued.has(pn.key)) {
        queued.add(pn.key);
        q.push(pn);
      }
    }
  }

  if (missingParentsMeta) return { count: null, reason: 'ancestry-unavailable' };
  if (!reachedReviewed) {
    // If every path from `live` reached root without seeing `reviewed`, the
    // reviewed commit is not an ancestor of `live` (branch was rewritten).
    return { count: null, reason: dangling ? 'truncated' : 'rewritten' };
  }
  if (dangling || (reachedRoot && reviewedAncestryTruncated)) {
    return { count: null, reason: 'truncated' };
  }
  if (reviewedAncestryTruncated) {
    // Only commits that have `reviewed` as an ancestor are proved to lie
    // outside `reviewed`'s truncated history (DAG acyclicity). Any other
    // visited side-branch commit (e.g. merged into `live` and terminating at
    // a shared ancestor `F`) might already belong to the omitted part of
    // `reviewed`'s ancestry, so the exact count is unknown.
    const provedOutsideReviewed = new Set<string>();
    const dq: string[] = [];
    for (const k of directChildrenOfReviewed) {
      if (!provedOutsideReviewed.has(k)) {
        provedOutsideReviewed.add(k);
        dq.push(k);
      }
    }
    while (dq.length > 0) {
      const parentKey = dq.pop()!;
      const kids = childrenByParent.get(parentKey);
      if (!kids) continue;
      for (const kid of kids) {
        if (!provedOutsideReviewed.has(kid)) {
          provedOutsideReviewed.add(kid);
          dq.push(kid);
        }
      }
    }
    if (provedOutsideReviewed.size < seenFromLive.size) {
      return { count: null, reason: 'truncated' };
    }
  }
  return seenFromLive.size > 0
    ? { count: seenFromLive.size, reason: null }
    : { count: null, reason: 'ancestry-unavailable' };
}

/**
 * `live` is the head the merge would pin, `reviewed` the head the diff view was
 * loaded at ('' / null = unread — never loaded in this view), `commits` the
 * commit graph nodes with optional verified `parents`, and `comparison` an
 * optional trusted A..C ahead-count result.
 */
export function unseenHead(
  live: string | null,
  reviewed: string | null,
  commits: readonly AncestryCommit[] | null,
  comparison?: TrustedHeadComparison | null,
): UnseenHead {
  const liveTrim = (live ?? '').trim() || null;
  const revTrim = (reviewed ?? '').trim() || null;
  if (!revTrim || !liveTrim) {
    return {
      status: 'unread',
      moved: false,
      count: null,
      countReason: null,
      reviewedHead: revTrim,
      liveHead: liveTrim,
    };
  }
  // Guard against ambiguous short-prefix collisions even when `sameHead(live, reviewed)`
  // would otherwise match one of two distinct commits sharing the reviewed prefix.
  if (commits && commits.length > 1 && normSha(liveTrim) !== normSha(revTrim)) {
    const shas = new Set<string>();
    for (const c of commits) {
      const k = normSha(c.sha);
      if (k) shas.add(k);
      if (Array.isArray(c.parents)) for (const p of c.parents) { const pk = normSha(p); if (pk) shas.add(pk); }
    }
    if (isAmbiguousPrefix(shas, revTrim) || isAmbiguousPrefix(shas, liveTrim)) {
      return {
        status: 'stale',
        moved: true,
        count: null,
        countReason: 'ancestry-unavailable',
        reviewedHead: revTrim,
        liveHead: liveTrim,
      };
    }
  }
  if (sameHead(liveTrim, revTrim)) {
    return {
      status: 'matched',
      moved: false,
      count: null,
      countReason: null,
      reviewedHead: revTrim,
      liveHead: liveTrim,
    };
  }
  const { count, reason } = countCommitsByAncestry(liveTrim, revTrim, commits, comparison);
  return {
    status: 'stale',
    moved: true,
    count,
    countReason: count === null ? (reason ?? 'ancestry-unavailable') : null,
    reviewedHead: revTrim,
    liveHead: liveTrim,
  };
}

/** Headline for the merge gate's review-head state. */
export function unseenText(u: UnseenHead): string {
  if (u.status === 'unread') return 'Diff not loaded before opening Merge';
  if (u.status === 'matched') return 'Reviewed diff matches current head';
  if (u.count === null) return 'New commits since you opened this diff (count unknown)';
  return `${plural(u.count, 'new commit')} since you opened this diff`;
}

/** Secondary explanation for the merge gate's review-head state. */
export function unseenDetailText(u: UnseenHead): string {
  if (u.status === 'unread') {
    return 'You haven’t loaded this pull request’s diff in this view yet. Open the diff to inspect the changes before merging.';
  }
  if (u.status === 'matched') {
    return 'The diff you reviewed matches the pinned head commit.';
  }
  if (u.count !== null) {
    return 'Someone pushed after the diff you read was loaded. Merging now includes those changes.';
  }
  if (u.countReason === 'rewritten') {
    return 'The branch was rewritten or force-pushed after you loaded the diff, so the commit count is unknown. Merging now includes unreviewed changes.';
  }
  if (u.countReason === 'truncated') {
    return 'Commit history is incomplete for this comparison, so the commit count is unknown. Merging now includes unreviewed changes.';
  }
  return 'Commit ancestry is unavailable for this comparison, so the commit count is unknown. Merging now includes unreviewed changes.';
}

/** Approval confirmation wording aligned with the same 3-state review evidence. */
export function approveConfirmText(live: string | null, reviewed: string | null): string {
  const state = unseenHead(live, reviewed, null);
  const liveShort = state.liveHead ? state.liveHead.slice(0, 7) : null;
  const revShort = state.reviewedHead ? state.reviewedHead.slice(0, 7) : null;
  if (state.status === 'matched' && revShort) {
    return `Your approval of reviewed commit ${revShort}, posted under your git account.`;
  }
  if (state.status === 'stale' && revShort && liveShort) {
    return `Your approval is pinned to reviewed commit ${revShort}, while the PR head is now ${liveShort}. The provider will reject it if the head moved.`;
  }
  if (liveShort) {
    return `Your approval (diff not loaded here; pinned to head ${liveShort}), posted under your git account.`;
  }
  return 'Your approval, posted under your git account.';
}

export {
  assessMergeRevisionChange,
  extractPrRevisionMeta,
  findTargetBranchSha,
  type BaseIdentityStatus,
  type BranchFreshness,
  type CiCombinationEvidence,
  type CombinedCiCoverage,
  type IntegrationDelta,
  type MergeRevisionChangeKind,
  type PrRevisionMeta,
  type RevisionChangeAssessment,
  type RevisionChangeInput,
} from './pr-merge-revision.ts';
