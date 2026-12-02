// In-flight workflow runs (pending|running) for the current workspace: the
// "Running" sidebar list, the Workflows nav count chip and Today's run rows.
// Moved out of the shell's workspace store (architecture-2-03); `ws` keeps
// delegating members with the old names (`activeWorkflowRuns`,
// `refreshActiveWorkflowRuns`, `applyWorkflowRunEvent`) for existing callers.

import { listActiveWorkflowRuns } from '../api/workflows';
import type { ActiveWorkflowRun, Id, RunOverview } from '../api/types';

/** The `workflow_run_updated` fields the list needs. */
export interface WorkflowRunEvent {
  workspace_id: Id;
  run_id: Id;
  status: string;
  nodes_done?: number;
  nodes_total?: number;
  waiting_approval?: boolean;
  /** The changed node's summary (only its id + status are read here). */
  node?: { node_id: string; status: string } | null;
  /** The run's computed overview (Runs inbox words, Needs you). */
  overview?: RunOverview | null;
}

const TERMINAL = new Set(['success', 'error', 'canceled']);

class WorkflowRunsStore {
  /** Runs of `workspaceId`, newest list from the daemon patched by WS events. */
  list: ActiveWorkflowRun[] = $state([]);
  /** The workspace `list` belongs to; a late response for another is dropped. */
  private workspaceId: Id | null = null;
  /** The newest list read: an older one answering later is dropped. */
  private seq = 0;
  /** Single-flight in-flight refresh per workspace so overlapping callers share one HTTP read. */
  private inFlight: { wsId: Id; promise: Promise<void> } | null = null;
  /** Workspace whose live list has successfully loaded at least once since `clear()`. */
  private loadedWorkspaceId: Id | null = null;
  /** Runs an event settled, with the `seq` it landed at: a list read started
   *  at or before that never brings them back; a later one (a retry in place,
   *  a reconnect's resync) is newer than the event and does. */
  private settled = new Map<Id, number>();

  /** True when live runs for `workspaceId` have been fetched since the last clear/switch. */
  isLoadedFor(workspaceId: Id | null): boolean {
    return workspaceId !== null && this.loadedWorkspaceId === workspaceId;
  }

  /** Forget the list (identity change, workspace switch, zero-workspace mode). */
  clear(workspaceId: Id | null = null): void {
    this.workspaceId = workspaceId;
    this.list = [];
    this.settled.clear();
    this.inFlight = null;
    this.loadedWorkspaceId = null;
    this.seq++;
  }

  /** Reload the runs of `workspaceId`. Single-flight coalesced per workspace so
   *  concurrent callers share one request instead of issuing overlapping reads. */
  async refresh(workspaceId: Id | null): Promise<void> {
    if (!workspaceId) {
      this.workspaceId = null;
      this.inFlight = null;
      this.loadedWorkspaceId = null;
      this.seq++;
      this.list = [];
      return;
    }
    if (this.inFlight && this.inFlight.wsId === workspaceId && this.workspaceId === workspaceId) {
      return this.inFlight.promise;
    }
    this.workspaceId = workspaceId;
    const seq = ++this.seq;
    let promise!: Promise<void>;
    promise = (async () => {
      try {
        const runs = await listActiveWorkflowRuns(workspaceId);
        // Guard against an out-of-order response (an older read, a workspace switch).
        if (seq !== this.seq || this.workspaceId !== workspaceId) return;
        // Events that landed while it was in flight are newer than it.
        const known = new Map(this.list.map((r) => [r.run_id, r]));
        for (const [id, at] of this.settled) if (at < seq) this.settled.delete(id);
        this.list = runs
          .filter((r) => !this.settled.has(r.run_id))
          .map((r) => {
            const cur = known.get(r.run_id);
            return cur && (cur.overview?.rev ?? 0) > (r.overview?.rev ?? 0) ? cur : r;
          });
        this.loadedWorkspaceId = workspaceId;
      } catch {
        /* transient; the next event re-fetches */
      } finally {
        if (this.inFlight?.promise === promise) this.inFlight = null;
      }
    })();
    this.inFlight = { wsId: workspaceId, promise };
    return promise;
  }

  /** Apply a `workflow_run_updated` WS event IN PLACE: update a known run's
   *  status/progress/approval flag/overview, drop it on a terminal status —
   *  unless the overview says it is held (paused, blocked, out of budget: a
   *  held run is settled but stays in the Runs inbox, DR-101) — and fall back
   *  to a full refetch only for runs the list doesn't know yet (or legacy
   *  events without `overview`). */
  apply(ev: WorkflowRunEvent, currentWorkspaceId: Id | null): void {
    if (ev.workspace_id !== currentWorkspaceId) return;
    const idx = this.list.findIndex((r) => r.run_id === ev.run_id);
    if (TERMINAL.has(ev.status) && !ev.overview?.hold) {
      this.settled.set(ev.run_id, this.seq);
      if (idx >= 0) this.list.splice(idx, 1);
      return;
    }
    this.settled.delete(ev.run_id);
    if (idx < 0) {
      // A run the list doesn't know yet (started elsewhere) — one full refetch
      // brings it in with its workflow name.
      void this.refresh(currentWorkspaceId);
      return;
    }
    const r = this.list[idx];
    r.status = ev.status as ActiveWorkflowRun['status'];
    if (ev.nodes_total && ev.nodes_total > 0) {
      r.nodes_done = ev.nodes_done ?? r.nodes_done;
      r.nodes_total = ev.nodes_total;
    }
    if (ev.waiting_approval !== undefined) r.waiting_approval = ev.waiting_approval;
    if (ev.overview && (ev.overview.rev ?? 0) >= (r.overview?.rev ?? 0)) {
      r.overview = ev.overview;
      r.current_node_id = ev.overview.now?.node_ids?.[0] ?? null;
      r.current_step = ev.overview.now?.node_names?.[0] ?? null;
    }
    // Legacy fallback only (events without `overview`): refetch for the
    // changed step's name. Modern events carry `overview.now` and patch in place
    // without triggering a refetch storm on parallel steps.
    const n = ev.node;
    if (
      !ev.overview &&
      n &&
      ((n.status === 'running' && n.node_id !== r.current_node_id) ||
        (n.node_id === r.current_node_id && n.status !== 'running'))
    ) {
      void this.refresh(currentWorkspaceId);
    }
  }
}

export const workflowRuns = new WorkflowRunsStore();
