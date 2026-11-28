// The Jenkinsfile server's one setting (crates/otto-jenkins/src/assist): which controller's
// cached step catalogue it completes and hovers from — null = Otto's bundled baseline. The IDE's
// Jenkins store sets it once the daemon has the project's controller catalogue cached
// (GET /jenkins/controllers/{id}/catalog); every pooled Jenkinsfile client sends it after
// initialize and again on each change (cm-ide-lsp.ts), so the server reloads the file.

export interface JenkinsLspSettings { jenkins: { controller: string | null } }

let controller: string | null = null;
const listeners = new Set<() => void>();

export const jenkinsLspSettings = (): JenkinsLspSettings => ({ jenkins: { controller } });

/** Point the Jenkinsfile server at `id`'s catalogue (also after a refresh of the same id). */
export function setJenkinsLspController(id: string | null): void {
  controller = id;
  for (const l of [...listeners]) l();
}

/** Called on every `setJenkinsLspController`; returns the unsubscribe. */
export function onJenkinsLspSettings(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}
