// Module-level view state for the Jenkins console, keyed by controller id, so
// switching away from CI and returning restores the exact job, build number,
// stage selection, and build detail tab.

export type JenkinsBuildTab = 'log' | 'tests' | 'artefacts' | 'changes';

export interface JenkinsControllerViewState {
  job: string | null;
  number: number | null;
  /** Selected stage id (`null` = Whole log explicitly picked, `undefined` = default landing). */
  stageId: string | null | undefined;
  tab: JenkinsBuildTab;
}

const stateByController = new Map<string, JenkinsControllerViewState>();

export function getJenkinsViewState(controllerId: string): JenkinsControllerViewState | null {
  return stateByController.get(controllerId) ?? null;
}

export function setJenkinsViewState(
  controllerId: string,
  patch: Partial<JenkinsControllerViewState>,
): JenkinsControllerViewState {
  const prev = stateByController.get(controllerId) ?? {
    job: null,
    number: null,
    stageId: undefined,
    tab: 'log',
  };
  const next: JenkinsControllerViewState = { ...prev, ...patch };
  stateByController.set(controllerId, next);
  return next;
}

export function resetJenkinsViewStateForTests(): void {
  stateByController.clear();
}

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', () => {
    stateByController.clear();
  });
}
