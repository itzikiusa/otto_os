// Scheduled Tasks store: list + per-task run history, REST loaders, and live-event
// application. Like the loops/swarm stores it does NOT import events.svelte.ts —
// the event dispatcher calls `scheduledTasks.applyEvent(...)` on this singleton.

import { scheduledTasksApi, type ScheduledTaskInput } from '../api/scheduledTasks';
import type { OttoEvent, ScheduledTask, ScheduledTaskPreset, ScheduledTaskRun } from '../api/types';
import { loadErrorText } from '../loadError';
import { announceModule } from '../lazyModule';
import { latestByKey } from '../latest';
import { syncResource } from '../resourceSync';

class ScheduledTasksStore {
  list: ScheduledTask[] = $state.raw([]);
  loadingList = $state(false);
  /** Last list-load failure (human text) — rendered inline with Retry, never as "no tasks". */
  listError = $state<string | null>(null);
  presets: ScheduledTaskPreset[] = $state.raw([]);
  /** Why the presets didn't load (the form says so, with Retry); null = fine. */
  presetsError = $state<string | null>(null);
  /** task_id → its recent runs (loaded on demand when a task is expanded). */
  runsByTask: Record<string, ScheduledTaskRun[]> = $state.raw({});
  /** task_id → why its run history failed to load (absent = ok). */
  runsError: Record<string, string> = $state.raw({});
  private wsId = '';
  /** The workspace the list was loaded for ('' = never loaded). */
  get workspaceId(): string { return this.wsId; }
  /** Per-task run-history ordering: a run's start and finish events each fire
   *  `loadRuns`; the START snapshot landing last stuck the row on "Running". */
  private runsSeq = latestByKey<string>();
  private pendingRuns = new Set<string>();
  private listGeneration = 0;
  private workspaceGeneration = 0;

  async loadList(workspaceId: string): Promise<void> {
    // Another workspace's tasks are not "stale data" for this one.
    // Run histories are per workspace too: drop them (expanding reloads).
    if (this.wsId !== workspaceId) {
      this.list = [];
      this.listError = null;
      this.runsByTask = {};
      this.runsError = {};
      this.pendingRuns.clear();
      this.missedRuns.clear();
      this.workspaceGeneration++;
    }
    const generation = ++this.listGeneration;
    this.wsId = workspaceId;
    this.loadingList = true;
    try {
      const list = await scheduledTasksApi.list(workspaceId);
      // A slower load for a workspace we've since left must not land here.
      if (this.wsId !== workspaceId || generation !== this.listGeneration) return;
      this.list = list;
      this.listError = null;
    } catch (e) {
      if (this.wsId === workspaceId && generation === this.listGeneration) this.listError = loadErrorText(e);
    } finally {
      if (this.wsId === workspaceId && generation === this.listGeneration) this.loadingList = false;
    }
  }

  async loadPresets(): Promise<void> {
    if (this.presets.length) return;
    try {
      this.presets = await scheduledTasksApi.presets();
      this.presetsError = null;
    } catch (e) {
      this.presetsError = loadErrorText(e);
    }
  }

  /** A reconnect can race the very first history request or follow its failure. */
  get historyTaskIds(): Set<string> {
    return new Set([...Object.keys(this.runsByTask), ...Object.keys(this.runsError), ...this.pendingRuns]);
  }

  async loadRuns(taskId: string): Promise<void> {
    this.pendingRuns.add(taskId);
    const generation = this.workspaceGeneration;
    const t = this.runsSeq.begin(taskId);
    try {
      const runs = await scheduledTasksApi.runs(taskId);
      if (!t.current || generation !== this.workspaceGeneration) return;
      this.runsByTask = { ...this.runsByTask, [taskId]: runs };
      const { [taskId]: _drop, ...rest } = this.runsError;
      this.runsError = rest;
    } catch (e) {
      if (!t.current || generation !== this.workspaceGeneration) return;
      this.runsError = { ...this.runsError, [taskId]: loadErrorText(e) };
    } finally {
      if (t.current && generation === this.workspaceGeneration) this.pendingRuns.delete(taskId);
    }
  }

  async create(workspaceId: string, body: ScheduledTaskInput): Promise<ScheduledTask> {
    const generation = this.workspaceGeneration;
    const t = await scheduledTasksApi.create(workspaceId, body);
    if (this.wsId === workspaceId && generation === this.workspaceGeneration) await this.loadList(workspaceId);
    return t;
  }

  async update(id: string, body: Partial<ScheduledTaskInput>): Promise<ScheduledTask> {
    const workspaceId = this.wsId, generation = this.workspaceGeneration;
    const updated = await scheduledTasksApi.update(id, body);
    if (workspaceId && this.wsId === workspaceId && generation === this.workspaceGeneration) await this.loadList(workspaceId);
    return updated;
  }

  async setEnabled(id: string, enabled: boolean): Promise<void> {
    await this.update(id, { enabled });
  }

  async remove(id: string): Promise<void> {
    const generation = this.workspaceGeneration;
    await scheduledTasksApi.remove(id);
    if (generation !== this.workspaceGeneration) return;
    this.runsSeq.cancel(id);
    this.pendingRuns.delete(id);
    this.missedRuns.delete(id);
    const { [id]: _drop, ...rest } = this.runsError;
    this.runsError = rest;
    const next = { ...this.runsByTask };
    delete next[id];
    this.runsByTask = next;
    if (this.wsId) await this.loadList(this.wsId);
  }

  async runNow(id: string): Promise<void> {
    const generation = this.workspaceGeneration;
    await scheduledTasksApi.run(id);
    if (generation !== this.workspaceGeneration) return;
    // One round trip: the run's events refresh both again as it moves.
    await Promise.all([this.loadRuns(id), this.wsId ? this.loadList(this.wsId) : null]);
  }

  /** Mounted Scheduled Tasks views. Run events refetch only while one is
   *  (the page's mount load refreshes the list; expanding reloads runs). */
  private viewers = 0;
  /** Events skipped while no view watched: replayed as one reload on mount. */
  private missedList = false;
  private missedRuns = new Set<string>();

  /** Register a mounted view; call the returned fn on unmount. */
  watch(): () => void {
    this.viewers += 1;
    if (this.missedList && this.wsId) void this.loadList(this.wsId);
    for (const id of this.missedRuns) void this.loadRuns(id);
    this.missedList = false;
    this.missedRuns.clear();
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.viewers = Math.max(0, this.viewers - 1);
    };
  }

  private listReload: ReturnType<typeof setTimeout> | null = null;

  /** A task was created, edited or deleted on another client
   *  (`resource_changed`, already debounced): re-read the list while a view
   *  watches, else once on the next mount. Never loaded → nothing stale. */
  noteListChanged(): void {
    if (!this.wsId) return;
    if (this.viewers === 0) this.missedList = true;
    else void this.loadList(this.wsId);
  }

  /** Live WS tick: refresh the affected task's runs — only when they were
   *  loaded (the task was expanded; expanding reloads them anyway) — and the
   *  list status, coalesced (each run fires start + finish events; backlog
   *  B6 / SE-23). */
  applyEvent(ev: Extract<OttoEvent, { type: 'scheduled_task_run_updated' }>): void {
    if (this.wsId && ev.workspace_id !== this.wsId) return;
    const watching = ev.task_id in this.runsByTask || ev.task_id in this.runsError || this.pendingRuns.has(ev.task_id);
    if (this.viewers === 0) {
      this.missedList = true;
      if (watching) this.missedRuns.add(ev.task_id);
      return;
    }
    if (watching) void this.loadRuns(ev.task_id);
    if (!this.wsId || this.listReload) return;
    this.listReload = setTimeout(() => {
      this.listReload = null;
      if (this.wsId) void this.loadList(this.wsId);
    }, 300);
  }
}

export const scheduledTasks = new ScheduledTasksStore();
// Routed by `peek()` in lib/events.svelte.ts (perf H1): let it see this store
// however it was first imported.
announceModule('scheduledTasks', scheduledTasks);
if (typeof window !== 'undefined') {
  syncResource({ kinds: ['scheduled_task'], workspaceId: () => scheduledTasks.workspaceId, refetch: () => scheduledTasks.noteListChanged() });
}
