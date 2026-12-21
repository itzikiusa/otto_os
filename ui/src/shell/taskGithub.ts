import { ghaApi } from '../lib/api/gha';
import { rememberSelection } from '../lib/lastSelection';
import { winKey } from '../lib/win';
import { selectGha, setGhaViewState } from '../modules/ci/github/ghaViewState';
import type { BuildLink } from '../lib/workspaceTasks';

export async function githubAvailable(link: BuildLink) {
  const connections = await ghaApi.listConnections();
  return connections.some(c => !c.account_missing && c.id === link.controller && c.repos.includes(link.job));
}

export function openGithub(link: BuildLink) {
  if (!link.github) return;
  rememberSelection(winKey('ci.connection'), link.controller);
  selectGha(link.controller, { repo: link.job, workflow: link.github.workflow, run: link.number,
    attempt: link.github.attempt ?? null, job: null });
  setGhaViewState(link.controller, { phoneRun: true });
  window.dispatchEvent(new CustomEvent('otto:ci-select', { detail: link.controller }));
}
