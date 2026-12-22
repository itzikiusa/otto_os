// "Start over…": the New work item form, filled with what an item that ended
// was made from. Nothing starts until the person creates it.
import * as factoryApi from '../../../lib/api/factory';
import { getFlowRun } from '../../../lib/api/thread-flows';
import type { FactoryItemDetail } from '../../../lib/api/types';
import { confirmer } from '../../../lib/confirm.svelte';
import { isOttoWorktree } from '../../../lib/flowWorktree';
import { router } from '../../../lib/router.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { toastError } from '../../../lib/toastError';
import { factory } from '../factoryStore.svelte';
import { choiceFor, fillForm, formFor } from './newItem.svelte';
import { formDirty, formOf } from './newItemModel';
import type { RepoChoice } from './pickerModel';

/** Where the item worked: its folder, its registered repository, or its run's. */
async function repoOf(d: FactoryItemDetail): Promise<RepoChoice | null> {
  if (d.folder) return choiceFor(d.workspace_id, d.folder);
  if (d.repo_id) {
    const { repos } = await factoryApi.listFactoryRepos(d.workspace_id, { limit: 1000 });
    const r = repos.find((x) => x.id === d.repo_id);
    if (r) return { id: r.id, name: r.name, path: r.path, here: true };
  }
  const cwd = d.flow_run_id ? await getFlowRun(d.flow_run_id).then((s) => s.run.cwd, () => null) : null;
  return cwd && !isOttoWorktree(cwd) ? choiceFor(d.workspace_id, cwd) : null;
}

export async function startOver(it: Pick<FactoryItemDetail, 'id' | 'key' | 'workspace_id'>): Promise<boolean> {
  try {
    const d = factory.details[it.id] ?? (await factoryApi.getFactoryItem(it.id));
    // The form is the workspace's own: an item of another one takes the person there.
    const known = ws.workspaces.some((w) => w.id === d.workspace_id);
    const wid = known ? d.workspace_id : (ws.currentId ?? d.workspace_id);
    if (formDirty(formFor(wid))) {
      const ok = await confirmer.ask(`You have a work item you did not create yet. Starting ${d.key} over replaces it.`, { title: 'Replace the draft?', confirmLabel: 'Replace it', danger: true });
      if (!ok) return false;
    }
    const repo = await repoOf(d).catch(() => null);
    const { form, lost } = formOf(d);
    if (ws.currentId !== wid && !(await ws.select(wid))) return false;
    fillForm(wid, { ...form, repo }, lost);
    router.go('factory/new');
    return true;
  } catch (e) {
    toastError(`Couldn’t start ${it.key} over`, e);
    return false;
  }
}
