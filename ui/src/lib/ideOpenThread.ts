// Open the IDE on `root` with an agent thread docked beside the editor, for a
// feature outside the IDE and Threads (the Jenkins "Diagnose with an agent":
// its proposed Jenkinsfile becomes an Apply-able diff there). The same handoff
// Threads' "Open in IDE" writes (modules/threads/ideProjects.svelte.ts) and the
// IDE agent dock reads (modules/ide/agent/ideAgentState.svelte.ts).

import { ideWorkspacePort } from './ideWorkspacePort.svelte';
import { router } from './router.svelte';
import { lsSet } from './storage';
import { IDE_OPEN_HANDOFF_KEY, IDE_OPEN_THREAD_EVENT } from './ideProjectsModel';

export function openIdeThread(root: string, sessionId: string): void {
  const detail = { root, projectId: null, sessionId };
  ideWorkspacePort.setLastRoot(root);
  ideWorkspacePort.setAgentDockOpen(true);
  lsSet(IDE_OPEN_HANDOFF_KEY, JSON.stringify({ ...detail, ts: Date.now() }));
  window.dispatchEvent(new CustomEvent(IDE_OPEN_THREAD_EVENT, { detail }));
  router.go(`ide?${new URLSearchParams({ root, session: sessionId, t: String(Date.now()) })}`);
}
