// Keyed, memoized derivation of a thread's visible relatives (linked child
// summaries, parent reference, and delegated/council peer rows) for
// ThreadDetailsCard (OT-03.32). Scoped strictly to `runtimeThreads.allChildrenOf(threadId)`
// + delegated terminal sessions — zero full-map `Object.values(byId)` scans
// and zero `JSON.stringify` diffing on unrelated thread updates.

import type { RuntimeSession, Session } from '../../lib/api/types.ts';
import { sessionProviderSlug } from '../../lib/providerRegistry.ts';
import type { LinkedChildThreadSummary } from './runtime/agentTasks.ts';
import { councilOf, linkedChildren } from './runtime/council.ts';

export interface DelegatedRelative {
  id: string;
  title: string;
  provider: string;
  status: string;
  startedAt: string | null;
}

export interface ThreadRelatives {
  children: LinkedChildThreadSummary[];
  parent: { id: string; title: string } | null;
  delegated: DelegatedRelative[];
}

export interface ThreadRelativesInput {
  threadId: string | null;
  isRuntime: boolean;
  /** O(1) indexed slice from `runtimeThreads.allChildrenOf(threadId)`. */
  indexedChildren: readonly RuntimeSession[];
  parent: { id: string; title: string } | null;
  terminalSessions: readonly Session[];
  statusMap: Readonly<Record<string, string>>;
  delegatedParentOf: (s: Session) => string | null;
}

export interface ThreadRelativesStats {
  /** Number of times visible child summaries were recalculated. */
  childSummaryRuns: number;
  /** Number of individual child summary objects freshly built. */
  childItemsMapped: number;
  /** Number of times a new `ThreadRelatives` object was emitted. */
  relativesRebuilds: number;
}

function summarizeChild(s: RuntimeSession): LinkedChildThreadSummary {
  return {
    id: s.id,
    title: s.title,
    provider: sessionProviderSlug(s),
    model: s.model ?? null,
    status: s.status === 'idle' && s.background_tasks?.length ? 'working' : s.status,
    lastTurnStatus: s.last_turn_status ?? null,
    createdAt: s.created_at,
    updatedAt: s.last_active_at,
  };
}

function sameChildSummary(a: LinkedChildThreadSummary, b: LinkedChildThreadSummary): boolean {
  return (
    a.id === b.id &&
    a.title === b.title &&
    a.provider === b.provider &&
    a.model === b.model &&
    a.status === b.status &&
    a.lastTurnStatus === b.lastTurnStatus &&
    a.createdAt === b.createdAt &&
    a.updatedAt === b.updatedAt
  );
}

function sameChildList(a: readonly LinkedChildThreadSummary[], b: readonly LinkedChildThreadSummary[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (!sameChildSummary(a[i], b[i])) return false;
  }
  return true;
}

function sameParent(a: { id: string; title: string } | null, b: { id: string; title: string } | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.id === b.id && a.title === b.title;
}

function sameDelegated(a: readonly DelegatedRelative[], b: readonly DelegatedRelative[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const x = a[i];
    const y = b[i];
    if (
      x.id !== y.id ||
      x.title !== y.title ||
      x.provider !== y.provider ||
      x.status !== y.status ||
      x.startedAt !== y.startedAt
    ) {
      return false;
    }
  }
  return true;
}

function startedAtOf(meta: Record<string, unknown> | null | undefined): string | null {
  const v = meta?.last_turn_started_at;
  return typeof v === 'string' ? v : null;
}

const EMPTY_CHILDREN: LinkedChildThreadSummary[] = [];
const EMPTY_COUNCIL: RuntimeSession[] = [];

export function createThreadRelativesMemo(): {
  compute: (input: ThreadRelativesInput) => ThreadRelatives | null;
  stats: () => ThreadRelativesStats;
} {
  let lastThreadId: string | null = null;
  let lastIsRuntime = false;
  let lastIndexedRef: readonly RuntimeSession[] | null = null;
  let cachedChildren: LinkedChildThreadSummary[] = EMPTY_CHILDREN;
  let cachedCouncilSeats: RuntimeSession[] = EMPTY_COUNCIL;
  let childCache = new Map<string, { row: RuntimeSession; summary: LinkedChildThreadSummary }>();
  let lastResult: ThreadRelatives | null = null;

  let childSummaryRuns = 0;
  let childItemsMapped = 0;
  let relativesRebuilds = 0;

  return {
    compute(input: ThreadRelativesInput): ThreadRelatives | null {
      const { threadId, isRuntime, indexedChildren, parent, terminalSessions, statusMap, delegatedParentOf } = input;
      if (!threadId) {
        lastThreadId = null;
        lastIndexedRef = null;
        cachedChildren = EMPTY_CHILDREN;
        cachedCouncilSeats = EMPTY_COUNCIL;
        childCache.clear();
        lastResult = null;
        return null;
      }

      // Fast path: when `threadId`, `isRuntime`, and this parent's indexed
      // children slice reference are unchanged (the common case on every
      // unrelated thread update), skip child summary derivation completely.
      if (threadId !== lastThreadId || isRuntime !== lastIsRuntime || indexedChildren !== lastIndexedRef) {
        if (threadId !== lastThreadId) childCache.clear();
        lastThreadId = threadId;
        lastIsRuntime = isRuntime;
        lastIndexedRef = indexedChildren;

        // Council seats live under the same `parent_id` index.
        const nextCouncil: RuntimeSession[] = [];
        for (let i = 0; i < indexedChildren.length; i++) {
          const x = indexedChildren[i];
          if (x.parent_id === threadId && councilOf(x)) nextCouncil.push(x);
        }
        cachedCouncilSeats = nextCouncil.length > 0 ? nextCouncil : EMPTY_COUNCIL;

        if (!isRuntime || indexedChildren.length === 0) {
          cachedChildren = EMPTY_CHILDREN;
          childCache.clear();
        } else {
          childSummaryRuns++;
          const kids = linkedChildren(indexedChildren, threadId);
          const nextCache = new Map<string, { row: RuntimeSession; summary: LinkedChildThreadSummary }>();
          const nextSummaries: LinkedChildThreadSummary[] = new Array(kids.length);
          for (let i = 0; i < kids.length; i++) {
            const kid = kids[i];
            const prev = childCache.get(kid.id);
            if (prev && prev.row === kid) {
              nextCache.set(kid.id, prev);
              nextSummaries[i] = prev.summary;
            } else {
              const summary = summarizeChild(kid);
              childItemsMapped++;
              const kept = prev && sameChildSummary(prev.summary, summary) ? prev.summary : summary;
              nextCache.set(kid.id, { row: kid, summary: kept });
              nextSummaries[i] = kept;
            }
          }
          childCache = nextCache;
          cachedChildren = sameChildList(cachedChildren, nextSummaries) ? cachedChildren : nextSummaries;
        }
      }

      const nextDelegated: DelegatedRelative[] = [];
      for (let i = 0; i < terminalSessions.length; i++) {
        const x = terminalSessions[i];
        if (!x.archived && delegatedParentOf(x) === threadId) {
          nextDelegated.push({
            id: x.id,
            title: x.title,
            provider: x.provider,
            status: statusMap[x.id] ?? x.status,
            startedAt: startedAtOf(x.meta as Record<string, unknown> | null | undefined),
          });
        }
      }
      for (let i = 0; i < cachedCouncilSeats.length; i++) {
        const x = cachedCouncilSeats[i];
        nextDelegated.push({
          id: x.id,
          title: x.title,
          provider: x.provider,
          status: statusMap[x.id] ?? x.status,
          startedAt: startedAtOf(x.meta as Record<string, unknown> | null | undefined),
        });
      }

      const nextParent = parent ? { id: parent.id, title: parent.title } : null;
      if (
        lastResult &&
        lastResult.children === cachedChildren &&
        sameParent(lastResult.parent, nextParent) &&
        sameDelegated(lastResult.delegated, nextDelegated)
      ) {
        return lastResult;
      }

      const next: ThreadRelatives = {
        children: cachedChildren,
        parent: sameParent(lastResult?.parent ?? null, nextParent) ? (lastResult?.parent ?? null) : nextParent,
        delegated: lastResult && sameDelegated(lastResult.delegated, nextDelegated) ? lastResult.delegated : nextDelegated,
      };
      relativesRebuilds++;
      lastResult = next;
      return next;
    },
    stats(): ThreadRelativesStats {
      return { childSummaryRuns, childItemsMapped, relativesRebuilds };
    },
  };
}
