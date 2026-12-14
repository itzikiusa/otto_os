// Jenkins console API client — thin typed wrappers over the generic `api`
// helper for the `/jenkins/*` routes (docs/contracts/api.md "Jenkins console",
// crates/otto-jenkins). The console and editor add their calls here.

import { api } from './client';
import { getKept } from './keptRead';
import type {
  CreateJenkinsControllerReq,
  JenkinsBuildView,
  JenkinsBuildViewExt,
  JenkinsController,
  JenkinsJob,
  JenkinsJobView,
  JenkinsLog,
  JenkinsQueueState,
  JenkinsStageLog,
  JenkinsStatus,
  JenkinsTestResp,
  PatchJenkinsControllerReq,
} from './types';

const ctl = (id: string) => `/jenkins/controllers/${encodeURIComponent(id)}`;
const q = (o: Record<string, string | number | undefined>) =>
  new URLSearchParams(Object.entries(o).filter(([, v]) => v !== undefined).map(([k, v]) => [k, String(v)])).toString();

export const jenkinsApi = {
  listControllers: () => api.get<JenkinsController[]>('/jenkins/controllers'),
  getController: (id: string) => api.get<JenkinsController>(ctl(id)),
  createController: (body: CreateJenkinsControllerReq) =>
    api.post<JenkinsController>('/jenkins/controllers', body),
  updateController: (id: string, body: PatchJenkinsControllerReq) =>
    api.patch<JenkinsController>(ctl(id), body),
  /** Also deletes the token from the Keychain. */
  deleteController: (id: string) => api.del<void>(ctl(id)),
  /** Always resolves (a failed connection is `ok: false`). */
  testController: (id: string) => api.post<JenkinsTestResp>(`${ctl(id)}/test`, {}),

  jobs: (id: string, folder?: string, depth?: number) => api.get<JenkinsJob[]>(`${ctl(id)}/jobs?${q({ folder, depth })}`),
  status: (id: string) => api.bg.get<JenkinsStatus>(`${ctl(id)}/status`),
  queueItem: (id: string, item: number) => api.bg.get<JenkinsQueueState>(`${ctl(id)}/queue/${item}`),
  job: (id: string, job: string) => api.get<JenkinsJobView>(`${ctl(id)}/job?${q({ job })}`),
  verifyBuild: (id: string, job: string, number: number, signal: AbortSignal) =>
    api.get<JenkinsBuildViewExt>(`${ctl(id)}/build?${q({ job, number, mode: 'header', fresh: 1, tests: 'none' })}`, signal, { noDedupe: true }),
  build: (id: string, job: string, number: number) => api.get<JenkinsBuildView>(`${ctl(id)}/build?${q({ job, number })}`),
  log: (id: string, job: string, number: number, start: number, signal?: AbortSignal) =>
    api.get<JenkinsLog>(`${ctl(id)}/log?${q({ job, number, start })}`, signal),
  stageLog: (id: string, job: string, number: number, node: string, signal?: AbortSignal) =>
    api.get<JenkinsStageLog>(`${ctl(id)}/stage-log?${q({ job, number, node })}`, signal),
  /** Handler-relative path of an artefact download (`authedBlobUrl`). */
  artifactPath: (id: string, job: string, number: number, path: string) => `${ctl(id)}/artifact?${q({ job, number, path })}`,
  /** `confirm_name` = the job's full name, after the person confirmed (typed on prod). */
  startBuild: (id: string, job: string, parameters: Record<string, string>, confirm_name: string) =>
    api.post<{ queue_id?: number }>(`${ctl(id)}/build`, { job, parameters, confirm_name }),
  abort: (id: string, job: string, number: number, confirm_name: string) =>
    api.post<void>(`${ctl(id)}/abort`, { job, number, confirm_name }),
  rebuild: (id: string, job: string, number: number, confirm_name: string) =>
    api.post<void>(`${ctl(id)}/rebuild`, { job, number, confirm_name }),
  /** Cache the controller's step catalogue for the Jenkinsfile server (at most every 6 h; `refresh` asks now). */
  catalog: (id: string, refresh = false) =>
    api.bg.get<import('./types').JenkinsCatalogMeta>(`${ctl(id)}/catalog${refresh ? '?refresh=true' : ''}`),
  /** Pipeline jobs an edited Jenkinsfile can replay against, and the default for this remote / branch. */
  replayTargets: (id: string, remote?: string, branch?: string) =>
    api.get<import('./types').JenkinsReplayTargets>(`${ctl(id)}/replay-targets?${q({ remote, branch })}`),
  /** The base build's script, Replay permission, deploy markers and lint of `script` (absent: the base's own). */
  replayPreview: (id: string, job: string, number: number, script?: string) =>
    api.post<import('./types').JenkinsReplayPreview>(`${ctl(id)}/replay/preview`, { job, number, script }),
  /** `confirm_name` = the job's full name, after the person confirmed (typed on prod). */
  replay: (id: string, job: string, number: number, script: string, confirm_name: string) =>
    api.post<import('./types').JenkinsReplayStarted>(`${ctl(id)}/replay`, { job, number, script, confirm_name }),
  /** What "Diagnose with an agent" gives the agent (bounded, redacted). */
  diagnose: (id: string, job: string, number: number) =>
    api.get<import('./types').JenkinsDiagnoseContext>(`${ctl(id)}/diagnose?${q({ job, number })}`),
  /** The image pinned to its registry's current digest (the JX005 quick fix); `registry`: the
   *  host a docker.withRegistry / registryUrl pulls it from. */
  imageDigest: (image: string, registry?: string) => api.get<import('./types').JenkinsPinnedImage>(`/jenkins/image-digest?${q({ image, registry })}`),
  /** The person's pins (all controllers, or one); `refresh` on the 15 s status tick. */
  pins: (controller?: string, refresh = false) =>
    api.bg.get<import('./types').JenkinsPin[]>(`/jenkins/pins?${q({ controller, refresh: refresh ? 'true' : undefined })}`),
  pin: (controller: string, job: string) => api.post<import('./types').JenkinsPin>('/jenkins/pins', { controller, job }),
  unpin: (controller: string, job: string) => api.del<void>(`/jenkins/pins?${q({ controller, job })}`),
  /** One job's cached builds, at once; `refresh` when the job is opened.
   *  When work runs behind the answer (new builds, stage ticks), `onRefresh`
   *  gets the answer after it (`getKept`). */
  history: (
    id: string,
    job: string,
    o: { offset?: number; limit?: number; result?: import('./types').JenkinsResultFilter; q?: string; refresh?: boolean; stages?: boolean } = {},
    onRefresh: (fresh: Promise<import('./types').JenkinsHistory>) => void = () => {},
  ) =>
    getKept<import('./types').JenkinsHistory>(
      `${ctl(id)}/history?${q({ job, offset: o.offset, limit: o.limit, result: o.result, q: o.q, refresh: o.refresh ? 'true' : undefined, stages: o.stages ? 'true' : undefined })}`,
      onRefresh,
    ),
  /** Builds across jobs from the cache (one controller, or all). */
  searchBuilds: (query: string, o: { controller?: string; result?: import('./types').JenkinsResultFilter; offset?: number; limit?: number } = {}) =>
    api.get<import('./types').JenkinsBuildSearch>(`/jenkins/search?${q({ q: query, ...o })}`),
  startFill: (id: string) => api.post<import('./types').JenkinsFillState>(`${ctl(id)}/facts/fill`, {}),
  fillState: (id: string) => api.bg.get<import('./types').JenkinsFillState>(`${ctl(id)}/facts/fill`),
  cancelFill: (id: string) => api.del<import('./types').JenkinsFillState>(`${ctl(id)}/facts/fill`),
};
