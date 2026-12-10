// "Try on controller (Replay)…" from the editor ⋯ of a Jenkinsfile (design §4
// layer 3, decisions 6c and 8): the open buffer — saved or not — replays on the
// project's controller (ideJenkins: its saved choice, else the only one, else
// asked here and saved) against the last build of the job this file belongs
// to: the job whose last build checked out the project's git remote (the current branch's job of a
// multibranch project), asked when none or several do. The Jenkins module's
// ReplayModal shows the diff and the deploy markers and confirms; the
// replayed build then opens on the Jenkins page with its live log. Mounted
// on its own (no host in the IDE layout) and unmounted on close.

import { mount, unmount } from 'svelte';
import { gitApi } from '../../../lib/api/git';
import { toasts } from '../../../lib/toast.svelte';
import { confirmer } from '../../../lib/confirm.svelte';
import { ideGit } from '../git/ideGitController.svelte';
import { ide } from '../ideStore.svelte';
import { ideJenkins } from './ideJenkins.svelte';
import { jenkinsOpen } from '../../../lib/jenkins/jenkinsOpen.svelte';

export async function tryOnController(path: string): Promise<void> {
  await ideJenkins.load();
  let controller = ideJenkins.controller;
  if (!controller) {
    // Several controllers and no saved choice: ask here (a phone has no
    // status bar to pick one in) and keep the answer as the project's choice.
    const list = ideJenkins.controllers ?? [];
    if (list.length === 0) {
      toasts.info('No Jenkins controller is connected', 'An admin connects one on the CI page.');
      return;
    }
    const { value } = await confirmer.choose('Which Jenkins controller runs this project’s builds? Otto keeps the answer for this project.', {
      title: 'Try on controller (Replay)',
      options: list.map((c) => ({ label: c.name, value: c.id, kind: 'normal' as const })),
    });
    controller = list.find((c) => c.id === value) ?? null;
    if (!controller) return;
    void ideJenkins.choose(controller.id, path);
  }
  const chosen = controller;
  const repo = ideGit.findKnownRepoForPath(path);
  const branch = repo ? await gitApi.status(repo.id).then((s) => s.branch, () => null) : null;
  const tab = ide.tabs.find((t) => t.path === path);
  const script = ide.getBuffer(path); // the live buffer: tab.content lags the editor
  const unsaved = !!tab && script !== tab.savedContent;
  const { default: ReplayModal } = await import('../../../lib/jenkins/ReplayModal.svelte');
  const app = mount(ReplayModal, {
    target: document.body,
    props: {
      controller: chosen,
      script,
      remote: repo?.remote_url ?? null,
      branch,
      source: `${ide.relativePath(path)}${unsaved ? ' (with unsaved edits)' : ''}`,
      onclose: () => void unmount(app),
      onstarted: (job: string, r: { queue_id?: number; number?: number }) => jenkinsOpen.open({ controller: chosen.id, job, ...r }),
    },
  });
}
