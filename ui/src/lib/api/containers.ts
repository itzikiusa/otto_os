// Containers console API client — thin typed wrappers over the generic `api`
// helper for every `/containers/*` route served by `otto-containers`
// (nested under `/api/v1` by `otto-server`, matching `k8s.ts` and `aws.ts`).

import { api } from './client';
import type { Session } from './types';
import type {
  ContainerActionResp,
  ContainerInsights,
  DiskUsage,
  EngineEvents,
  LayerSharing,
  PrunePlan,
  PruneScope,
  ContainerDetail,
  ContainerExecReq,
  ContainerLogsResp,
  ContainerStatsResp,
  ContainersContextsResp,
  ContainersListResp,
  ContainersStatusResp,
  ImageInspectResp,
  ImagesListResp,
  InstallRuntimeReq,
  NetworksListResp,
  PruneResp,
  PullImageReq,
  PullImageResp,
  RunContainerReq,
  RunContainerResp,
  RuntimeStatusResp,
  SelectContextReq,
  StackActionResp,
  SystemPruneReq,
  SystemPruneResp,
  VolumesListResp,
} from './types/containers';

const enc = encodeURIComponent;

function qs(params: Record<string, string | number | boolean | undefined | null>): string {
  const u = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v === undefined || v === null) continue;
    u.set(k, String(v));
  }
  const s = u.toString();
  return s ? `?${s}` : '';
}

export interface ContainerLogsOpts {
  tail?: number;
  since?: number;
  timestamps?: boolean;
}

export const containersApi = {
  // --- daemon status, embedded runtime & contexts --------------------------
  status: (signal?: AbortSignal, fresh = false) => api.get<ContainersStatusResp>('/containers/status', signal, { noDedupe: fresh }),
  runtime: (signal?: AbortSignal) => api.get<RuntimeStatusResp>('/containers/runtime', signal),
  installRuntime: (body: InstallRuntimeReq = {}) =>
    api.post<RuntimeStatusResp>('/containers/runtime/install', body),
  startRuntime: () => api.post<RuntimeStatusResp>('/containers/runtime/start', {}),
  stopRuntime: () => api.post<RuntimeStatusResp>('/containers/runtime/stop', {}),
  restartRuntime: () => api.post<RuntimeStatusResp>('/containers/runtime/restart', {}),
  contexts: (signal?: AbortSignal) => api.get<ContainersContextsResp>('/containers/contexts', signal),
  selectContext: (body: SelectContextReq) =>
    api.post<ContainersContextsResp>('/containers/contexts/select', body),

  // --- containers ----------------------------------------------------------
  list: (opts: { all?: boolean } = {}, signal?: AbortSignal, target?: string) =>
    api.get<ContainersListResp>(`/containers${qs({ target, all: opts.all })}`, signal),
  inspect: (id: string, signal?: AbortSignal, target?: string) =>
    api.get<ContainerDetail>(`/containers/${enc(id)}${qs({ target })}`, signal),
  revealSecrets: (id: string, target?: string) =>
    api.post<ContainerDetail>(`/containers/${enc(id)}/secrets/reveal${qs({ target })}`, {}),
  run: (body: RunContainerReq, target?: string) => api.post<RunContainerResp>(`/containers/run${qs({ target })}`, body),
  start: (id: string, target?: string) => api.post<ContainerActionResp>(`/containers/${enc(id)}/start${qs({ target })}`, {}),
  stop: (id: string, opts: { timeoutSecs?: number } = {}, target?: string) =>
    api.post<ContainerActionResp>(`/containers/${enc(id)}/stop${qs({ target, t: opts.timeoutSecs })}`, {}),
  restart: (id: string, opts: { timeoutSecs?: number } = {}, target?: string) =>
    api.post<ContainerActionResp>(`/containers/${enc(id)}/restart${qs({ target, t: opts.timeoutSecs })}`, {}),
  pause: (id: string, target?: string) => api.post<ContainerActionResp>(`/containers/${enc(id)}/pause${qs({ target })}`, {}),
  unpause: (id: string, target?: string) => api.post<ContainerActionResp>(`/containers/${enc(id)}/unpause${qs({ target })}`, {}),
  kill: (id: string, opts: { signal?: string } = {}, target?: string) =>
    api.post<ContainerActionResp>(`/containers/${enc(id)}/kill${qs({ target, signal: opts.signal })}`, {}),
  remove: (id: string, opts: { force?: boolean; volumes?: boolean } = {}, target?: string) =>
    api.del<ContainerActionResp>(
      `/containers/${enc(id)}${qs({ target, force: opts.force || undefined, v: opts.volumes || undefined })}`,
    ),

  // --- compose stacks ------------------------------------------------------
  stackStart: (project: string, target?: string) =>
    api.post<StackActionResp>(`/containers/stacks/${enc(project)}/start${qs({ target })}`, {}),
  stackStop: (project: string, target?: string) =>
    api.post<StackActionResp>(`/containers/stacks/${enc(project)}/stop${qs({ target })}`, {}),
  stackRestart: (project: string, target?: string) =>
    api.post<StackActionResp>(`/containers/stacks/${enc(project)}/restart${qs({ target })}`, {}),

  // --- logs, stats & PTY exec ----------------------------------------------
  logs: (id: string, opts: ContainerLogsOpts = {}, signal?: AbortSignal, target?: string) =>
    api.get<ContainerLogsResp>(
      `/containers/${enc(id)}/logs${qs({
        target,
        tail: opts.tail,
        since: opts.since,
        timestamps: opts.timestamps,
      })}`,
      signal,
    ),
  stats: (id: string, signal?: AbortSignal, target?: string) =>
    api.get<ContainerStatsResp>(`/containers/${enc(id)}/stats${qs({ target })}`, signal),
  exec: (id: string, body: ContainerExecReq, target?: string) =>
    api.post<Session>(`/containers/${enc(id)}/exec${qs({ target })}`, body),

  // --- images --------------------------------------------------------------
  listImages: (signal?: AbortSignal, target?: string) => api.get<ImagesListResp>(`/containers/images${qs({ target })}`, signal),
  inspectImage: (ref: string, signal?: AbortSignal, target?: string) =>
    api.get<ImageInspectResp>(`/containers/images/${enc(ref)}${qs({ target })}`, signal),
  pullImage: (body: PullImageReq, target?: string) => api.post<PullImageResp>(`/containers/images/pull${qs({ target })}`, body),
  removeImage: (id: string, opts: { force?: boolean } = {}, target?: string) =>
    api.del<ContainerActionResp>(
      `/containers/images/${enc(id)}${qs({ target, force: opts.force || undefined })}`,
    ),
  pruneImages: (opts: { danglingOnly?: boolean } = {}) =>
    api.post<PruneResp>(
      `/containers/images/prune${qs({ dangling_only: opts.danglingOnly })}`,
      {},
    ),

  // --- volumes -------------------------------------------------------------
  listVolumes: (signal?: AbortSignal, target?: string) => api.get<VolumesListResp>(`/containers/volumes${qs({ target })}`, signal),
  removeVolume: (name: string, opts: { force?: boolean } = {}, target?: string) =>
    api.del<ContainerActionResp>(
      `/containers/volumes/${enc(name)}${qs({ target, force: opts.force || undefined })}`,
    ),
  pruneVolumes: () => api.post<PruneResp>('/containers/volumes/prune', {}),

  // --- networks ------------------------------------------------------------
  listNetworks: (signal?: AbortSignal, target?: string) => api.get<NetworksListResp>(`/containers/networks${qs({ target })}`, signal),
  removeNetwork: (id: string, target?: string) => api.del<ContainerActionResp>(`/containers/networks/${enc(id)}${qs({ target })}`),
  pruneNetworks: () => api.post<PruneResp>('/containers/networks/prune', {}),

  insights: (id: string, target: string, signal: AbortSignal) =>
    api.get<ContainerInsights>(`/containers/${enc(id)}/insights${qs({ target })}`, signal),
  sharing: (id: string, target: string) =>
    api.get<LayerSharing>(`/containers/images/${enc(id)}/sharing${qs({ target })}`),
  disk: (target: string, signal: AbortSignal) =>
    api.get<DiskUsage>(`/containers/disk${qs({ target })}`, signal, { noDedupe: true }),
  events: (target: string, since: number, signal: AbortSignal) =>
    api.get<EngineEvents>(`/containers/events${qs({ target, since })}`, signal),
  preview: (scope: PruneScope, target: string) =>
    api.get<PrunePlan>(`/containers/system/preview${qs({ scope, target })}`, undefined, { noDedupe: true }),
  apply: (scope: PruneScope, fingerprint: string, target: string) =>
    api.post<SystemPruneResp>(`/containers/system/apply${qs({ target })}`, { scope, fingerprint }),

  // --- system prune --------------------------------------------------------
  systemPrune: (body: SystemPruneReq = {}) =>
    api.post<SystemPruneResp>('/containers/system/prune', body),
};
