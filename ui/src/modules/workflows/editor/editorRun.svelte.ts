// Which run the editor's canvas shows, kept live through the run page's own
// RunSync (WS fast path, rev-guarded refetch, safety poll): the run the
// editor was opened from, else this workflow's newest live run. Hide puts
// the canvas back in editing; the run picker replays any recent run.
// Construct it while the editor component initialises (RunSync.track()
// needs the component's effect context).
import { untrack } from 'svelte';
import { api } from '../../../lib/api/client';
import type { WorkflowGraph, WorkflowRun } from '../../../lib/api/types';
import { loadErrorText } from '../../../lib/loadError';
import type { PageActiveGetter } from '../../../lib/pageActive.svelte';
import { now, nowMinute } from '../../../lib/stores/now.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { RunSync } from '../runSync.svelte';
import { workflowsUi } from '../workflowsUiState.svelte';
import { initialOverlayRun, isLiveRun, runOverlay, type NodeOverlay } from './runOverlay';

export class EditorRunView {
  readonly sync: RunSync;
  /** The run picked for the canvas (null: the canvas edits). */
  runId = $state<string | null>(null);
  loading = $state(false);
  error = $state<string | null>(null);
  /** A run the person hid: it is not shown again by itself. */
  private dismissed: string | null = null;
  private seq = 0;
  private readonly workflowId: () => string;
  private readonly overlayOf: () => WorkflowGraph;

  constructor(workflowId: () => string, graph: () => WorkflowGraph, isPageActive: PageActiveGetter) {
    this.workflowId = workflowId;
    this.sync = new RunSync(isPageActive);
    this.sync.track();
    this.overlayOf = graph;
    $effect(() => {
      const id = workflowId();
      const pick = initialOverlayRun(id, ws.activeWorkflowRuns, workflowsUi.editorFromRun);
      untrack(() => {
        if (workflowsUi.editorFromRun?.workflowId === id) workflowsUi.editorFromRun = null;
        if (!this.runId && pick && pick !== this.dismissed) void this.show(pick);
      });
    });
  }

  /** The shown run (once loaded). */
  readonly run = $derived.by((): WorkflowRun | null => (this.runId && this.sync.run?.id === this.runId ? this.sync.run : null));
  readonly live = $derived(!!this.run && isLiveRun(this.run.status));
  /** This workflow's live runs (the banner offers them while the canvas edits). */
  readonly liveRuns = $derived(ws.activeWorkflowRuns.filter((r) => r.workflow_id === this.workflowId() && isLiveRun(r.status)));
  readonly overlay = $derived.by((): Record<string, NodeOverlay> | null => {
    const run = this.run;
    if (!run) return null;
    return runOverlay(run, this.overlayOf(), this.live ? now() : nowMinute());
  });

  async show(runId: string): Promise<void> {
    const seq = ++this.seq;
    this.runId = runId;
    this.error = null;
    if (this.sync.run?.id === runId) return;
    this.loading = true;
    try {
      const run = await api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(runId)}`);
      if (seq !== this.seq || this.sync.destroyed) return;
      if (run.workflow_id !== this.workflowId()) { this.runId = null; return; }
      this.sync.run = run;
    } catch (e) {
      if (seq === this.seq) this.error = loadErrorText(e);
    } finally {
      if (seq === this.seq) this.loading = false;
    }
  }

  /** Back to editing: the run's states leave the canvas. */
  hide(): void {
    this.seq++;
    this.dismissed = this.runId;
    this.runId = null;
    this.error = null;
    this.loading = false;
    this.sync.run = null;
  }

  /** Recent runs of this workflow for the picker, newest first. */
  async recent(limit = 10): Promise<WorkflowRun[]> {
    const rows = await api.get<WorkflowRun[]>(`/workflows/${encodeURIComponent(this.workflowId())}/runs?summary=true`);
    return rows.slice(0, limit);
  }
}
