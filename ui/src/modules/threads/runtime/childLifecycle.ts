// OT-03.20: Show a timeline of stopped and restarted child agents for a parent
// thread, linking stopped runs to their restarted/replacement runs with strict
// per-parent isolation.

export type ChildLifecycleAction =
  | 'started'
  | 'stopped'
  | 'restarted'
  | 'resumed'
  | 'completed'
  | 'failed';

export interface ChildLifecycleEvent {
  id: string;
  parentThreadId: string;
  childThreadId: string;
  childTitle: string;
  action: ChildLifecycleAction;
  at: string;
  reason?: string | null;
  /** When `action === 'restarted'`, the previous stopped child/run ID this replaces. */
  replacesChildThreadId?: string | null;
}

export interface ChildLifecycleTimelineEntry extends ChildLifecycleEvent {
  attemptNumber: number;
  lineageRootId: string;
  durationSincePrevMs: number | null;
  badgeText: string;
}

export interface ChildLifecycleSummary {
  parentThreadId: string;
  entries: ChildLifecycleTimelineEntry[];
  stoppedCount: number;
  restartedCount: number;
  activeChildIds: string[];
  summaryText: string;
}

/** Append a child lifecycle event deterministically (idempotent by `event.id`). */
export function recordChildLifecycleEvent(
  events: readonly ChildLifecycleEvent[],
  next: ChildLifecycleEvent,
): ChildLifecycleEvent[] {
  if (events.some((e) => e.id === next.id)) return [...events];
  return [...events, next];
}

function resolveLineageRoot(
  childId: string,
  replacesByChild: ReadonlyMap<string, string>,
): string {
  let cur = childId;
  const seen = new Set<string>([cur]);
  while (replacesByChild.has(cur)) {
    const prev = replacesByChild.get(cur)!;
    if (seen.has(prev)) break;
    seen.add(prev);
    cur = prev;
  }
  return cur;
}

function actionLabel(action: ChildLifecycleAction, attempt: number): string {
  switch (action) {
    case 'started': return attempt > 1 ? `Started (run #${attempt})` : 'Started';
    case 'stopped': return 'Stopped';
    case 'restarted': return `Restarted (run #${attempt})`;
    case 'resumed': return 'Resumed';
    case 'completed': return 'Completed';
    case 'failed': return 'Failed';
  }
}

/** Build the ordered timeline of stopped, restarted, and active child agents
 *  for `parentThreadId`. Sibling parents' child events are excluded. */
export function buildChildLifecycleTimeline(
  parentThreadId: string,
  allEvents: readonly ChildLifecycleEvent[],
): ChildLifecycleSummary {
  const own = allEvents
    .filter((e) => e.parentThreadId === parentThreadId)
    .slice()
    .sort((a, b) => (Date.parse(a.at) - Date.parse(b.at)) || a.id.localeCompare(b.id));

  const replacesByChild = new Map<string, string>();
  for (const e of own) {
    if (e.replacesChildThreadId && e.replacesChildThreadId !== e.childThreadId) {
      replacesByChild.set(e.childThreadId, e.replacesChildThreadId);
    }
  }

  const attemptByLineage = new Map<string, number>();
  const lastTimeByLineage = new Map<string, number>();
  const latestStateByChild = new Map<string, ChildLifecycleAction>();

  let stoppedCount = 0;
  let restartedCount = 0;

  const entries: ChildLifecycleTimelineEntry[] = own.map((e) => {
    const rootId = resolveLineageRoot(e.childThreadId, replacesByChild);
    let attempt = attemptByLineage.get(rootId) ?? 0;
    if (e.action === 'started') {
      attempt = Math.max(1, attempt === 0 ? 1 : attempt);
    } else if (e.action === 'restarted') {
      attempt = Math.max(2, attempt + 1);
      restartedCount++;
    } else {
      attempt = Math.max(1, attempt);
    }
    if (e.action === 'stopped') stoppedCount++;

    attemptByLineage.set(rootId, attempt);
    latestStateByChild.set(e.childThreadId, e.action);

    const ts = Date.parse(e.at);
    const prevTs = lastTimeByLineage.get(rootId);
    const durationSincePrevMs =
      Number.isFinite(ts) && prevTs !== undefined && Number.isFinite(prevTs) && ts >= prevTs
        ? ts - prevTs
        : null;
    if (Number.isFinite(ts)) lastTimeByLineage.set(rootId, ts);

    const base = actionLabel(e.action, attempt);
    const badgeText = e.reason ? `${base} · ${e.reason}` : base;

    return {
      ...e,
      attemptNumber: attempt,
      lineageRootId: rootId,
      durationSincePrevMs,
      badgeText,
    };
  });

  const activeChildIds = [...latestStateByChild.entries()]
    .filter(([, state]) => state === 'started' || state === 'restarted' || state === 'resumed')
    .map(([id]) => id);

  const summaryText =
    entries.length === 0
      ? 'No child lifecycle events yet'
      : `${stoppedCount} stopped · ${restartedCount} restarted · ${activeChildIds.length} active`;

  return {
    parentThreadId,
    entries,
    stoppedCount,
    restartedCount,
    activeChildIds,
    summaryText,
  };
}
