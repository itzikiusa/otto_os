// Reactive per-parent store tracking real child start/stop/restart lifecycle
// events with lineage (OT-03.20), backed by childLifecycle.ts.
import type { RuntimeSession } from '../../../lib/api/types.ts';
import {
  buildChildLifecycleTimeline,
  recordChildLifecycleEvent,
  type ChildLifecycleAction,
  type ChildLifecycleEvent,
  type ChildLifecycleSummary,
} from './childLifecycle.ts';

function parentIdOfSession(s: Pick<RuntimeSession, 'id' | 'meta' | 'parent_id'>): string | null {
  if (s.parent_id && s.parent_id !== s.id) return s.parent_id;
  const root = s.meta?.root_session_id;
  if (s.meta?.source === 'thread_flow' && typeof root === 'string' && root && root !== s.id) return root;
  const c = s.meta?.child_of as { id?: unknown } | undefined;
  return c && typeof c.id === 'string' && c.id !== s.id ? c.id : null;
}

type ObservedChildState = RuntimeSession['status'] | 'failed' | 'interrupted';

function isRunningState(state: ObservedChildState | undefined): boolean {
  return state === 'working' || state === 'starting' || state === 'awaiting_permission';
}

function isStoppedState(state: ObservedChildState | undefined): boolean {
  return state === 'closed' || state === 'dormant' || state === 'interrupted' || state === 'failed';
}

class ChildLifecycleStore {
  private events = $state.raw<ChildLifecycleEvent[]>([]);
  private prevStatus = new Map<string, ObservedChildState>();
  private seq = 0;

  constructor() {
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('otto:auth-changed', () => this.clear());
    }
  }

  clear(): void {
    this.events = [];
    this.prevStatus.clear();
  }

  record(event: ChildLifecycleEvent): void {
    this.events = recordChildLifecycleEvent(this.events, event);
  }

  /** Observe a live session update and record real started/stopped/restarted/failed
   *  transitions for child threads with parent identity and replacement lineage
   *  — including working → interrupted (idle + last_turn_status='interrupted') → working
   *  even while the parent strip is unmounted (OT-03.20). */
  observeSession(
    session: Pick<RuntimeSession, 'id' | 'title' | 'status' | 'meta' | 'parent_id' | 'last_turn_status' | 'created_at' | 'last_active_at'>,
    parentIdOverride?: string | null,
  ): void {
    const parentId = parentIdOverride && parentIdOverride !== session.id ? parentIdOverride : parentIdOfSession(session);
    if (!parentId) return;
    const prev = this.prevStatus.get(session.id);
    const curr: ObservedChildState =
      session.status === 'idle' && session.last_turn_status === 'failed'
        ? 'failed'
        : session.status === 'idle' && session.last_turn_status === 'interrupted'
          ? 'interrupted'
          : session.status;
    this.prevStatus.set(session.id, curr);
    if (prev === curr) return;

    const replacesRaw = (session.meta as Record<string, unknown> | null | undefined)?.replaces_child_id;
    const replacesChildThreadId = typeof replacesRaw === 'string' && replacesRaw.trim() ? replacesRaw.trim() : null;
    const at = session.last_active_at || session.created_at || new Date().toISOString();

    let action: ChildLifecycleAction | null = null;
    let reason: string | null = null;
    if (curr === 'failed') {
      action = 'failed';
    } else if (curr === 'interrupted') {
      action = 'stopped';
      reason = 'Interrupted';
    } else if (prev === undefined) {
      if (replacesChildThreadId) action = 'restarted';
      else if (curr === 'closed' || curr === 'dormant') action = 'stopped';
      else if (isRunningState(curr)) action = 'started';
    } else if (curr === 'closed' || curr === 'dormant') {
      action = 'stopped';
    } else if (isStoppedState(prev) && (isRunningState(curr) || (curr === 'idle' && (prev === 'closed' || prev === 'dormant')))) {
      action = 'restarted';
    }

    if (!action) return;
    const id = `lc:${parentId}:${session.id}:${action}:${++this.seq}`;
    this.record({
      id,
      parentThreadId: parentId,
      childThreadId: session.id,
      childTitle: session.title || session.id,
      action,
      at,
      reason,
      replacesChildThreadId: action === 'restarted' ? (replacesChildThreadId ?? session.id) : null,
    });
  }

  recordAction(params: {
    parentThreadId: string;
    childThreadId: string;
    childTitle: string;
    action: ChildLifecycleAction;
    reason?: string | null;
    replacesChildThreadId?: string | null;
    at?: string;
  }): void {
    const id = `lc:${params.parentThreadId}:${params.childThreadId}:${params.action}:${++this.seq}`;
    this.record({
      id,
      parentThreadId: params.parentThreadId,
      childThreadId: params.childThreadId,
      childTitle: params.childTitle,
      action: params.action,
      at: params.at ?? new Date().toISOString(),
      reason: params.reason ?? null,
      replacesChildThreadId: params.replacesChildThreadId ?? null,
    });
  }

  /** Subscribe to a `runtimeThreads`-compatible store so child lifecycle events
   *  are captured even while the parent strip is unmounted or user switches away (OT-03.20). */
  attachRuntimeThreads(rt: {
    onRowChange: (fn: (row: RuntimeSession, parentId: string | null) => void) => () => void;
    live?: (closed?: boolean) => readonly RuntimeSession[];
  }): () => void {
    if (typeof rt.live === 'function') {
      for (const row of rt.live()) this.observeSession(row);
    }
    return rt.onRowChange((row, pid) => this.observeSession(row, pid));
  }

  timelineFor(parentThreadId: string): ChildLifecycleSummary {
    return buildChildLifecycleTimeline(parentThreadId, this.events);
  }
}

export const childLifecycle = new ChildLifecycleStore();
