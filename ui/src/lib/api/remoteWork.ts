// Remote work API (docs/contracts/api.md "Remote work"): this Mac as a worker
// and as one that others control, the computers it may use, and the runs. The other Mac is asked by
// the daemon, never by this page.
import { api, authedBlob } from './client';
import type {
  RemoteAsking, RemoteClientPatch, RemoteComputer, RemoteHost, RemoteHostApp, RemoteHostFolder, RemoteHostPatch, RemoteNearby,
  RemoteOutputPiece, RemoteRights, RemoteRun, RemoteRunState, RemoteSendPreview, RemoteStartRun, ScreenSession,
} from './types';

const seg = encodeURIComponent;

/** Seconds one output request waits for news (the daemon allows up to 25). */
export const OUTPUT_WAIT = 15;

// setHost, approve, setClient and allowControl can wait up to 120 s for the
// person at this Mac to say yes to macOS. Writes have no deadline in the client
// (unit/remoteScreen.test.ts holds them to that).
export const remoteWorkApi = {
  host: () => api.get<RemoteHost>('/remote-work/host'),
  setHost: (patch: RemoteHostPatch) => api.put<RemoteHost>('/remote-work/host', patch),
  /** What the computer may do here: at least one of the two. */
  approve: (id: string, rights: RemoteRights) =>
    api.post<unknown>(`/remote-work/host/pairings/${seg(id)}/approve`, rights),
  deny: (id: string) => api.post<unknown>(`/remote-work/host/pairings/${seg(id)}/deny`),
  removeClient: (id: string) => api.del<unknown>(`/remote-work/host/clients/${seg(id)}`),
  setClient: (id: string, patch: RemoteClientPatch) =>
    api.patch<unknown>(`/remote-work/host/clients/${seg(id)}`, patch),
  /** Ends the control of this Mac. Nobody controls it until `allowControl`. */
  stopControl: () => api.post<unknown>('/remote-work/host/control/stop'),
  allowControl: () => api.post<unknown>('/remote-work/host/control/allow'),
  /** The apps installed here, by name. */
  hostApps: () => api.long.get<RemoteHostApp[]>('/remote-work/host/apps'),
  /** Opens the place in System Settings, or keeps this Mac awake. */
  askControl: (what: 'capture' | 'control' | 'stay_awake' | 'network') =>
    api.post<unknown>('/remote-work/host/control/ask', { what }),
  stopJob: (id: string) => api.post<unknown>(`/remote-work/host/jobs/${seg(id)}/stop`),
  /** Measures the folders: slow with many files. */
  disk: () => api.long.get<RemoteHostFolder[]>('/remote-work/host/disk'),
  /** One folder, or all that nothing uses. */
  clean: (one?: Pick<RemoteHostFolder, 'kind' | 'client_id' | 'repo_key'>) => {
    const body = !one ? {}
      : one.kind === 'runs' ? { kind: one.kind, client_id: one.client_id }
      : one.kind === 'snapshot' ? { kind: one.kind, repo_key: one.repo_key }
      : { kind: one.kind, client_id: one.client_id, repo_key: one.repo_key };
    return api.long.post<RemoteHostFolder[]>('/remote-work/host/clean', body);
  },

  /** Asks each computer how busy it is. */
  computers: (signal?: AbortSignal) => api.long.get<RemoteComputer[]>('/remote-work/computers', signal),
  nearby: () => api.long.get<RemoteNearby[]>('/remote-work/nearby'),
  ask: (address: string, fingerprint?: string | null, name?: string | null) =>
    api.long.post<RemoteAsking>('/remote-work/computers', { address, fingerprint: fingerprint || null, name: name || null }),
  asking: (id: string) => api.bg.get<RemoteAsking>(`/remote-work/computers/pairings/${seg(id)}`),
  /** The person here compared the codes. Without a yes the daemon keeps nothing. */
  confirm: (id: string, matches: boolean) =>
    api.post<RemoteAsking>(`/remote-work/computers/pairings/${seg(id)}/confirm`, { matches }),
  changeComputer: (id: string, patch: { name?: string; address?: string }) =>
    api.patch<unknown>(`/remote-work/computers/${seg(id)}`, patch),
  removeComputer: (id: string) => api.del<unknown>(`/remote-work/computers/${seg(id)}`),
  /** Ask a computer for its screen. Its Otto may have to open first, so there
   *  is no deadline. `takeOver`: end whoever controls it now. */
  openScreen: (id: string, takeOver = false) =>
    api.long.post<ScreenSession>(`/remote-work/computers/${seg(id)}/screen`, { take_over: takeOver }),
  closeScreen: (id: string, session: string) =>
    api.del<unknown>(`/remote-work/computers/${seg(id)}/screen/${seg(session)}`),

  preview: (folder: string, signal?: AbortSignal) =>
    api.long.post<RemoteSendPreview>('/remote-work/preview', { folder }, signal),
  start: (run: RemoteStartRun) => api.long.post<RemoteRun>('/remote-work/runs', run),
  runs: (limit = 50) => api.get<RemoteRun[]>(`/remote-work/runs?limit=${limit}`),
  run: (id: string) => api.get<RemoteRun>(`/remote-work/runs/${seg(id)}`),
  removeRun: (id: string) => api.del<unknown>(`/remote-work/runs/${seg(id)}`),
  /** Waits for output after `offset`, or for a state other than `known`. */
  output: (id: string, offset: number, known?: RemoteRunState | null, wait = OUTPUT_WAIT, signal?: AbortSignal) =>
    api.long.get<RemoteOutputPiece>(
      `/remote-work/runs/${seg(id)}/output?offset=${offset}&wait=${wait}${known ? `&known=${known}` : ''}`, signal),
  /** `giveUp`: stop waiting for a computer that does not answer. */
  cancel: (id: string, giveUp = false) =>
    api.post<RemoteRun>(`/remote-work/runs/${seg(id)}/cancel`, { give_up: giveUp }),
  result: (id: string, n: number) => authedBlob(`/remote-work/runs/${seg(id)}/results/${n}`),
};
