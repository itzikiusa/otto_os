// What a person does to a whole workflow — create a blank one, duplicate,
// rename, delete — shared by the Workflows tab's row menu, the editor's ⋯
// and ⌘K. Each asks and reports for itself (confirm, toast) and resolves what
// changed, so the caller only updates its list and route.
import { api, ApiError } from '../../../lib/api/client';
import { scheduledTasksApi } from '../../../lib/api/scheduledTasks';
import { patchWorkflow } from '../../../lib/api/workflows';
import type { RunListItem, ScheduledTask, Workflow } from '../../../lib/api/types';
import { confirmer } from '../../../lib/confirm.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { credentialBindings } from './credentialBindings';
import { canSeeScheduledBy } from '../scheduledBy';

let creatingBlankWorkflow = false;
const duplicatingWorkflowIds = new Set<string>();

export async function createBlankWorkflow(wsId: string): Promise<Workflow | null> {
  if (creatingBlankWorkflow) return null;
  creatingBlankWorkflow = true;
  try {
    return await api.post<Workflow>(`/workspaces/${encodeURIComponent(wsId)}/workflows`, {
      name: 'Untitled workflow',
      graph: { nodes: [{ id: 'trigger', kind: 'manual_trigger', name: 'Start', x: 60, y: 80, params: null }], edges: [] },
    });
  } catch (e) {
    toastError('Couldn’t create the workflow', e);
    return null;
  } finally {
    creatingBlankWorkflow = false;
  }
}

/** A full copy of the current graph and instructions (fetched fresh, not the list row's). */
export async function duplicateWorkflow(wsId: string, wf: Pick<Workflow, 'id'>): Promise<Workflow | null> {
  if (duplicatingWorkflowIds.has(wf.id)) return null;
  duplicatingWorkflowIds.add(wf.id);
  try {
    const src = await api.get<Workflow>(`/workflows/${encodeURIComponent(wf.id)}`);
    const bindings = credentialBindings(src.graph);
    if (bindings.length && !(await confirmer.ask(
      'The copy keeps these references. Replace or verify them in the editor before running it.\n\n' +
      bindings.map(line => '• ' + line).join('\n'),
      { title: 'Review credentials for the copy', confirmLabel: 'Duplicate workflow', danger: false },
    ))) return null;
    const copy = await api.post<Workflow>(`/workspaces/${encodeURIComponent(wsId)}/workflows`, {
      name: `${src.name} (copy)`,
      description: src.description,
      instructions: src.instructions,
      graph: src.graph,
    });
    toasts.success(
      `Duplicated → “${copy.name}”`,
      'Instructions and graph copied. Triggers, webhooks, and scheduled tasks are not copied — rename it to bind a chat trigger.',
    );
    return copy;
  } catch (e) {
    toastError('Couldn’t duplicate the workflow', e);
    return null;
  } finally {
    duplicatingWorkflowIds.delete(wf.id);
  }
}

/** Chat triggers match workflows by name, so each copy needs its own. The
 *  editor passes the version its graph was loaded at, so a rename never
 *  quietly moves that baseline past someone else's save (409 instead). */
export async function renameWorkflow(wf: Pick<Workflow, 'id' | 'name'>, expectedVersion?: number): Promise<Workflow | null> {
  const name = (await confirmer.promptText('Name', { title: 'Rename workflow', initial: wf.name, confirmLabel: 'Rename' }))?.trim();
  if (!name || name === wf.name) return null;
  try {
    return await patchWorkflow(wf.id, { name, expected_version: expectedVersion });
  } catch (e) {
    if (e instanceof ApiError && e.status === 409) toasts.error('Not renamed — this workflow was saved elsewhere', 'Save or reload your changes first, then rename it.');
    else toastError('Couldn’t rename the workflow', e);
    return null;
  }
}

const isLive = (r: { status: string }) => r.status === 'pending' || r.status === 'running';
const liveRuns = async (id: string) => (await api.get<Pick<RunListItem, 'id' | 'status'>[]>(`/workflows/${encodeURIComponent(id)}/runs?summary=true`)).filter(isLive).map((r) => r.id);

/** The server refuses (409) to delete a workflow with live runs, so with runs
 *  going the confirm offers "Cancel N runs and delete": it cancels each, waits
 *  (bounded) for them to settle, then deletes. True once it is gone. */
export async function deleteWorkflow(wf: Pick<Workflow, 'id' | 'name'> & { workspace_id?: string }): Promise<boolean> {
  const canReadTasks = !!wf.workspace_id && canSeeScheduledBy((f, c) => auth.can(f, c));
  const [liveResult, tasksResult] = await Promise.all([
    liveRuns(wf.id).catch(() => null),
    canReadTasks ? scheduledTasksApi.list(wf.workspace_id!).catch(() => null) : Promise.resolve(null),
  ]);
  const live = liveResult;
  const pausedTasks: ScheduledTask[] | null = tasksResult
    ? tasksResult.filter((t) => t.kind === 'workflow' && t.workflow_id === wf.id && t.enabled)
    : null;
  const n = live?.length ?? 0;
  const note = live === null
    ? ' Otto couldn’t check for running runs — if one is still going, the delete is refused until it’s canceled.'
    : n > 0 ? ` ${n === 1 ? '1 run is' : `${n} runs are`} still going — ${n === 1 ? 'it is' : 'they are'} canceled first.` : '';
  const taskNote = pausedTasks && pausedTasks.length > 0
    ? ` ${pausedTasks.length === 1 ? 'Enabled scheduled task' : 'Enabled scheduled tasks'} (${pausedTasks.map((t) => `“${t.name}”`).join(', ')}) will be paused.`
    : pausedTasks === null
      ? ' Any enabled scheduled tasks referencing it will be paused.'
      : '';
  const ok = await confirmer.ask(`Delete “${wf.name}”?${note} Its run history and triggers are deleted with it.${taskNote} This can’t be undone.`, {
    title: 'Delete workflow',
    confirmLabel: n > 0 ? `Cancel ${n === 1 ? 'run' : `${n} runs`} and delete` : 'Delete workflow',
    danger: true,
  });
  if (!ok) return false;
  if (live?.length) {
    try {
      await Promise.all(live.map((id) => api.post(`/workflow-runs/${encodeURIComponent(id)}/cancel`, {})));
    } catch (e) {
      toastError('Couldn’t cancel the running runs — the workflow was not deleted', e);
      return false;
    }
    let settled = false;
    for (let i = 0; i < 20 && !settled; i++) {
      await new Promise((r) => setTimeout(r, 750));
      settled = await liveRuns(wf.id).then((ids) => ids.length === 0, () => false);
    }
    if (!settled) {
      toasts.error('Runs are still stopping', 'The workflow was not deleted — try again in a moment.');
      return false;
    }
  }
  try {
    await api.del(`/workflows/${encodeURIComponent(wf.id)}`);
    toasts.success('Workflow deleted', wf.name);
    return true;
  } catch (e) {
    toastError('Couldn’t delete the workflow', e);
    return false;
  }
}
