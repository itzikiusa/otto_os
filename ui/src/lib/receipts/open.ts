// Resolve typed targets afresh on explicit navigation. A receipt never opens
// an arbitrary provider URL and never repeats the original write.
import { api } from '../api/client';
import type { Repo, Workflow, WorkflowRun } from '../api/types';
import type { ProductStory } from '../api/types/product';
import { router } from '../router.svelte';
import { ws } from '../stores/workspace.svelte';
import type { Receipt } from './model';

export async function openReceipt(row: Receipt, current: () => boolean) {
  const workspace = ws.currentId;
  const encWs = encodeURIComponent(workspace ?? '');
  const t = row.target;
  let route = '';
  if (t.kind === 'jira') {
    const stories = await api.get<ProductStory[]>(`/workspaces/${encWs}/product/stories`);
    if (!stories.some(s => s.workspace_id === workspace && s.id === t.story && s.account_id === t.account && s.source_key === t.issue)) return false;
    route = 'product/' + t.story;
  } else if (t.kind === 'workflow') {
    const runPromise = row.run
      ? api.get<WorkflowRun>('/workflow-runs/' + encodeURIComponent(row.run)).then(
          (value) => ({ ok: true as const, value }),
          (error: unknown) => ({ ok: false as const, error }),
        )
      : null;
    const wf = await api.get<Workflow>('/workflows/' + encodeURIComponent(t.workflow));
    if (wf.id !== t.workflow || wf.workspace_id !== workspace || !current()) {
      return false;
    }
    route = 'workflows/' + wf.id;
    if (runPromise) {
      const runRes = await runPromise;
      if (!runRes.ok) throw runRes.error;
      const run = runRes.value;
      if (run.id !== row.run || run.workflow_id !== wf.id || run.workspace_id !== workspace) return false;
      route += '/runs/' + row.run;
    }
  } else if (t.kind === 'build') {
    const [{ jenkinsApi }, { jenkinsOpen }] = await Promise.all([
      import('../api/jenkins'),
      import('../jenkins/jenkinsOpen.svelte'),
    ]);
    const ctrl = await jenkinsApi.getController(t.controller);
    if (ctrl.id !== t.controller || ctrl.workspace_id && ctrl.workspace_id !== workspace || !current()) return false;
    await jenkinsApi.job(ctrl.id, t.job);
    if (!current() || !await router.goChecked('ci') || !current()) return false;
    jenkinsOpen.select({ controller: t.controller, job: t.job, queue_id: row.queue, inspectOnly: !row.queue });
    return true;
  } else {
    const repos = await api.get<Repo[]>(`/workspaces/${encWs}/repos`);
    if (!repos.some(r => r.workspace_id === workspace && r.id === t.repo)) return false;
    route = 'git/' + t.repo + '/pr/' + t.number;
  }
  return current() && router.goChecked(route);
}
