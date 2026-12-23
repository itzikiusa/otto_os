import { api, ApiError } from '../../lib/api/client';
import type { Workflow, WorkflowGraph, WorkflowRun } from '../../lib/api/types';
import { patchWorkflow } from '../../lib/api/workflows';
import { confirmer } from '../../lib/confirm.svelte';
import { rememberSelection } from '../../lib/lastSelection';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';

class WorkflowsUiState {
  prompt = $state('');
  generating = $state(false);
  /** The Runs tab's workflow filter ("Runs of this workflow"); kept across visits. */
  runsFilter = $state<string | null>(null);
  runsWorkspace = $state<string | null>(null);
  setRunsFilter(workspace: string | null, value: string | null): void {
    this.runsWorkspace = workspace;
    this.runsFilter = value;
  }
  /** The run the run page shows (the agent port's `currentRun`). */
  shownRun = $state.raw<WorkflowRun | null>(null);
  /** The run the editor was opened from ("Open workflow" on a run page): its
   *  canvas shows that run's step states first. */
  editorFromRun = $state.raw<{ workflowId: string; runId: string } | null>(null);

  async generate(wsId: string | null | undefined): Promise<Workflow | null> {
    const desc = this.prompt.trim();
    if (!wsId || this.generating || !desc) return null;
    this.generating = true;
    try {
      const wf = await api.post<Workflow>(`/workspaces/${encodeURIComponent(wsId)}/workflows/generate`, {
        description: desc,
      });
      this.prompt = '';
      rememberSelection('workflows', wf.id);
      toasts.success('Workflow generated', 'Tweak it on the canvas, then run.');
      return wf;
    } catch (e) {
      toastError('Couldn’t generate the workflow', e);
      return null;
    } finally {
      this.generating = false;
    }
  }

  /** Save `graph` and/or `instructions` over `version` (the saved workflow
   *  goes to `onsaved`, and resolves true), never over a newer save made
   *  elsewhere (A1): the daemon's 409 asks to compare/copy the local draft,
   *  discard unsaved changes & reload theirs, or overwrite with local edits. */
  async patchWithConflictRecovery(
    id: string,
    payload: { graph?: WorkflowGraph; instructions?: string },
    version: number | undefined,
    onsaved: (wf: Workflow) => void,
    onreload: (wf: Workflow) => void,
    opts?: {
      oncompare?: (theirs: Workflow) => void;
      oncopy?: () => Promise<void> | void;
    },
  ): Promise<boolean> {
    const save = async (body: { graph?: WorkflowGraph; instructions?: string; expected_version?: number }): Promise<true> => {
      onsaved(await patchWorkflow(id, body));
      return true;
    };
    try {
      return await save({ ...payload, expected_version: version });
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 409)) throw e;
      const options: { label: string; value: string; kind: 'primary' | 'danger' | 'normal' }[] = [
        ...(opts?.oncompare ? [{ label: 'Compare with theirs', value: 'compare', kind: 'primary' as const }] : []),
        ...(opts?.oncopy ? [{ label: 'Copy my draft', value: 'copy', kind: 'normal' as const }] : []),
        { label: 'Discard unsaved changes & reload theirs', value: 'reload', kind: opts?.oncompare ? ('danger' as const) : ('primary' as const) },
        { label: 'Overwrite with mine', value: 'overwrite', kind: 'danger' as const },
      ];
      const { value } = await confirmer.choose(
        'This workflow was saved elsewhere after you opened it. Reloading discards your unsaved local edits; overwriting replaces the newer version.',
        {
          title: 'Changed elsewhere',
          options,
        },
      );
      if (value === 'compare' && opts?.oncompare) {
        opts.oncompare(await api.get<Workflow>(`/workflows/${encodeURIComponent(id)}`));
        return false;
      }
      if (value === 'copy' && opts?.oncopy) {
        await opts.oncopy();
        return false;
      }
      if (value === 'reload') onreload(await api.get<Workflow>(`/workflows/${encodeURIComponent(id)}`));
      return value === 'overwrite' ? save(payload) : false;
    }
  }

  async saveGraph(
    id: string,
    graph: WorkflowGraph,
    version: number | undefined,
    onsaved: (wf: Workflow) => void,
    onreload: (wf: Workflow) => void,
    instructions?: string,
    opts?: { oncompare?: (theirs: Workflow) => void; oncopy?: () => Promise<void> | void },
  ): Promise<boolean> {
    const payload = instructions === undefined ? { graph } : { graph, instructions };
    return this.patchWithConflictRecovery(id, payload, version, onsaved, onreload, opts);
  }

  async saveInstructions(
    id: string,
    instructions: string,
    version: number | undefined,
    onsaved: (wf: Workflow) => void,
    onreload: (wf: Workflow) => void,
    opts?: { oncompare?: (theirs: Workflow) => void; oncopy?: () => Promise<void> | void },
  ): Promise<boolean> {
    return this.patchWithConflictRecovery(id, { instructions }, version, onsaved, onreload, opts);
  }

  resetForTests(): void {
    this.prompt = '';
    this.generating = false;
    this.runsFilter = null;
    this.runsWorkspace = null;
    this.shownRun = null;
  }
}

export const workflowsUi = new WorkflowsUiState();
