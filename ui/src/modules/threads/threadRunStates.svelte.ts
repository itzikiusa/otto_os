// What the Factory runs behind Threads' rows wait for: a run that needs an
// answer or failed says so on its lead thread's row, in the folded "Factory
// runs" group and in "Only what needs you" (threadNav.svelte.ts reads it).
// The lead's own session is idle by then, so its row alone would look calm.
// Two short reads per workspace (the waiting and the failed runs), patched by
// `thread_flow_updated`. Unit-tested in unit/threadsRunStates.test.ts.
import { listFlowRuns } from '../../lib/api/thread-flows';
import { EVENT_COMPLETE_SAFETY_MS, liveQuery, onLive, type LiveEvent } from '../../lib/live';

export type FlaggedRunStatus = 'waiting_input' | 'failed';
interface RunRow {
  thread: string;
  status: FlaggedRunStatus;
}

const flagged = (status: unknown): status is FlaggedRunStatus => status === 'waiting_input' || status === 'failed';

class ThreadRunStates {
  /** run id → its lead thread and status; runs that are neither are not held. */
  private rows: Record<string, RunRow> = {};
  /** lead thread → its run's status; what the rows read. A waiting run wins. */
  private byThread = $state.raw<ReadonlyMap<string, FlaggedRunStatus>>(new Map());
  private workspaceId: string | null = null;
  /** Runs an event spoke for since the read in flight began: newer than its answer. */
  private spoken = new Map<string, RunRow | null>();

  private hold(rows: Record<string, RunRow>): void {
    this.rows = rows;
    const out = new Map<string, FlaggedRunStatus>();
    for (const r of Object.values(rows)) if (r.status === 'waiting_input' || !out.has(r.thread)) out.set(r.thread, r.status);
    this.byThread = out;
  }

  /** The state of the run `threadId` leads, when it needs a look. */
  of(threadId: string): FlaggedRunStatus | null {
    return this.byThread.get(threadId) ?? null;
  }
  waits(threadId: string): boolean {
    return this.of(threadId) === 'waiting_input';
  }

  /** Follow a workspace's runs; returns the stop. */
  watch(workspaceId: string | null): () => void {
    if (this.workspaceId !== workspaceId) {
      this.workspaceId = workspaceId;
      this.hold({});
    }
    if (!workspaceId) return () => {};
    const off = onLive(['thread_flow_updated'], (ev) => this.onEvent(ev));
    const query = liveQuery({ run: (signal) => this.load(workspaceId, signal), on: [], fallbackMs: 60_000, safetyMs: EVENT_COMPLETE_SAFETY_MS, lane: 'bg' });
    return () => { off(); query.stop(); };
  }

  private async load(workspaceId: string, signal?: AbortSignal): Promise<void> {
    const spoken = (this.spoken = new Map());
    const lists = await Promise.all([
      listFlowRuns(workspaceId, { status: 'waiting_input', limit: 200 }, signal),
      listFlowRuns(workspaceId, { status: 'failed', limit: 50 }, signal),
    ]);
    if (this.workspaceId !== workspaceId || this.spoken !== spoken) return;
    const rows: Record<string, RunRow> = {};
    for (const run of lists.flatMap((l) => l.runs)) {
      if (run.root_session_id && flagged(run.status)) rows[run.id] = { thread: run.root_session_id, status: run.status };
    }
    for (const [id, row] of spoken) {
      if (row) rows[id] = row;
      else delete rows[id];
    }
    this.hold(rows);
  }

  private onEvent(ev: LiveEvent): void {
    if (ev.workspace_id !== this.workspaceId || ev.kind !== 'run' || typeof ev.run_id !== 'string') return;
    const status = (ev.payload as { status?: unknown } | null)?.status;
    if (typeof status !== 'string') return;
    const held = this.rows[ev.run_id];
    const thread = typeof ev.root_session_id === 'string' ? ev.root_session_id : held?.thread;
    const row = thread && flagged(status) ? { thread, status } : null;
    this.spoken.set(ev.run_id, row);
    if (held?.status === row?.status) return;
    const { [ev.run_id]: _, ...rest } = this.rows;
    this.hold(row ? { ...rest, [ev.run_id]: row } : rest);
  }
}

export const threadRunStates = new ThreadRunStates();
