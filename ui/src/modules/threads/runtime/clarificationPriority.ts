// OT-03.09: Allow a parent thread to prioritize competing clarification
// requests from children/agents by dependency graph (who unblocks the most
// downstream tasks), with optional manual override and strict parent isolation.

import { plural } from '../../../lib/plural.ts';

export interface ClarificationRequestNode {
  id: string;
  parentThreadId: string;
  childThreadId: string;
  childTitle: string;
  question: string;
  createdAt: string;
  /** IDs of other clarification requests that MUST be answered before this one. */
  dependsOn: readonly string[];
  /** Optional explicit downstream task IDs waiting on this clarification. */
  blockedTaskIds?: readonly string[];
  status: 'pending' | 'answered' | 'cancelled';
}

export interface PrioritizedClarification {
  request: ClarificationRequestNode;
  /** 1-based display rank. */
  rank: number;
  /** Number of pending clarifications or tasks transitively unblocked by answering this. */
  unblocksCount: number;
  /** Direct + transitive IDs of pending requests waiting on this one. */
  unblocksRequestIds: string[];
  /** Pending dependency IDs that still block this clarification. */
  waitingOnIds: string[];
  isRootBlocker: boolean;
  hasCycleWarning: boolean;
  priorityBadge: string;
  pinnedManually: boolean;
}

export interface ClarificationPriorityPlan {
  parentThreadId: string;
  ordered: PrioritizedClarification[];
  nextRecommendedId: string | null;
  cycleIds: string[];
}

/** Compute transitive dependents (downstream pending requests blocked by `startId`). */
function computeTransitiveDependents(
  startId: string,
  reverseAdj: ReadonlyMap<string, readonly string[]>,
): { dependents: string[]; hasCycle: boolean } {
  const visited = new Set<string>();
  let hasCycle = false;
  const stack = [...(reverseAdj.get(startId) ?? [])];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    if (cur === startId) {
      hasCycle = true;
      continue;
    }
    if (visited.has(cur)) continue;
    visited.add(cur);
    for (const next of reverseAdj.get(cur) ?? []) {
      if (next === startId) hasCycle = true;
      else if (!visited.has(next)) stack.push(next);
    }
  }
  return { dependents: [...visited].sort(), hasCycle };
}

/** Prioritize pending clarification requests for `parentThreadId` by dependency
 *  order: root blockers that unblock the most downstream work come first, with
 *  optional manual priority pins honored safely. Sibling parents are ignored. */
export function prioritizeClarifications(
  parentThreadId: string,
  allRequests: readonly ClarificationRequestNode[],
  opts?: { manualOrder?: readonly string[] },
): ClarificationPriorityPlan {
  const pending = allRequests.filter(
    (r) => r.parentThreadId === parentThreadId && r.status === 'pending',
  );
  if (pending.length === 0) {
    return { parentThreadId, ordered: [], nextRecommendedId: null, cycleIds: [] };
  }

  const byId = new Map(pending.map((r) => [r.id, r] as const));
  const reverseAdj = new Map<string, string[]>();
  for (const r of pending) {
    for (const dep of r.dependsOn) {
      if (!byId.has(dep) || dep === r.id) continue;
      let list = reverseAdj.get(dep);
      if (!list) {
        list = [];
        reverseAdj.set(dep, list);
      }
      if (!list.includes(r.id)) list.push(r.id);
    }
  }

  const manualIndex = new Map<string, number>();
  (opts?.manualOrder ?? []).forEach((id, idx) => {
    if (byId.has(id) && !manualIndex.has(id)) manualIndex.set(id, idx);
  });

  const cycleIds: string[] = [];
  const enriched = pending.map((request) => {
    const waitingOnIds = request.dependsOn.filter((dep) => byId.has(dep) && dep !== request.id);
    const { dependents, hasCycle } = computeTransitiveDependents(request.id, reverseAdj);
    if (hasCycle) cycleIds.push(request.id);
    const taskCount = request.blockedTaskIds?.length ?? 0;
    const unblocksCount = dependents.length + taskCount;
    const isRootBlocker = waitingOnIds.length === 0 && unblocksCount > 0;
    const pinnedManually = manualIndex.has(request.id);

    const priorityBadge = hasCycle
      ? 'Dependency cycle — resolve manually'
      : isRootBlocker
        ? `Blocker · unblocks ${unblocksCount}`
        : waitingOnIds.length > 0
          ? `Waiting on ${plural(waitingOnIds.length, 'prerequisite')}`
          : unblocksCount > 0
            ? `Unblocks ${unblocksCount}`
            : 'Independent';

    return {
      request,
      unblocksCount,
      unblocksRequestIds: dependents,
      waitingOnIds,
      isRootBlocker,
      hasCycleWarning: hasCycle,
      priorityBadge,
      pinnedManually,
      createdMs: Date.parse(request.createdAt) || 0,
    };
  });

  enriched.sort((a, b) => {
    // 1. Respect manual pins first when explicitly prioritized by parent.
    const aPin = manualIndex.get(a.request.id);
    const bPin = manualIndex.get(b.request.id);
    if (aPin !== undefined || bPin !== undefined) {
      if (aPin === undefined) return 1;
      if (bPin === undefined) return -1;
      if (aPin !== bPin) return aPin - bPin;
    }
    // 2. Unblocked items (waitingOnIds === 0) before blocked items.
    const aBlocked = a.waitingOnIds.length > 0 ? 1 : 0;
    const bBlocked = b.waitingOnIds.length > 0 ? 1 : 0;
    if (aBlocked !== bBlocked) return aBlocked - bBlocked;
    // 3. Highest transitive unblock impact first.
    if (a.unblocksCount !== b.unblocksCount) return b.unblocksCount - a.unblocksCount;
    // 4. Oldest waiting request first, deterministic ID tiebreak.
    if (a.createdMs !== b.createdMs) return a.createdMs - b.createdMs;
    return a.request.id.localeCompare(b.request.id);
  });

  const ordered: PrioritizedClarification[] = enriched.map((entry, idx) => ({
    request: entry.request,
    rank: idx + 1,
    unblocksCount: entry.unblocksCount,
    unblocksRequestIds: entry.unblocksRequestIds,
    waitingOnIds: entry.waitingOnIds,
    isRootBlocker: entry.isRootBlocker,
    hasCycleWarning: entry.hasCycleWarning,
    priorityBadge: entry.priorityBadge,
    pinnedManually: entry.pinnedManually,
  }));

  return {
    parentThreadId,
    ordered,
    nextRecommendedId: ordered[0]?.request.id ?? null,
    cycleIds,
  };
}

/** Promote a clarification request to the top of the parent's manual priority list. */
export function promoteClarificationPriority(
  currentManualOrder: readonly string[],
  requestId: string,
): string[] {
  return [requestId, ...currentManualOrder.filter((id) => id !== requestId)];
}
