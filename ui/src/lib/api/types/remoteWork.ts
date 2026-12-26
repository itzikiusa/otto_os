// Running commands on another Mac — mirrors docs/contracts/api.md "Remote work"
// (crates/otto-remote-work/src/types.rs).

/** A file left at home, and why. */
export interface RemoteSkippedFile {
  path: string;
  reason: string;
}

/** `POST /remote-work/preview`: what a run would send, before anything is. */
export interface RemoteSendPreview {
  /** The repository's top folder: this is what is sent. */
  root: string;
  repo_name: string;
  /** Where in it the command runs ('' = the top). */
  subdir: string;
  file_count: number;
  total_bytes: number;
  /** The first files, by name (`file_count` says how many there are). */
  files: string[];
  skipped: RemoteSkippedFile[];
  skipped_count: number;
}

export interface RemoteLoad {
  cores: number;
  load1: number | null;
  memory_pressure: string | null;
  ram_bytes: number | null;
  disk_free_bytes: number | null;
}

/** What a computer says about itself. */
export interface RemoteWorkerStatus {
  name: string;
  os: string;
  arch: string;
  load: RemoteLoad;
  running: number;
  queued: number;
  max_jobs: number;
  /** Processors one command should use (0 = half of them). */
  cpu_limit: number;
}

/** `identity_changed`: another certificate answered and nothing was sent.
 *  `refused`: it answered and does not accept this Mac. */
export type RemoteComputerState = 'online' | 'offline' | 'identity_changed' | 'refused';

/** A computer this Mac may send work to. */
export interface RemoteComputer {
  id: string;
  name: string;
  address: string;
  fingerprint: string;
  created_at: string;
  last_seen_at: string | null;
  state: RemoteComputerState;
  detail: string | null;
  status: RemoteWorkerStatus | null;
  /** The one "least busy" would pick now. */
  least_busy: boolean;
}

/** A Mac on this network that offers to run work (Bonjour). */
export interface RemoteNearby {
  name: string;
  address: string;
  fingerprint: string | null;
  paired: boolean;
}

/** `waiting`: for the person there. `allowed`: they said yes, the person here has
 *  not confirmed the code. `approved`: both did, and the computer is in the list. */
export type RemoteAskingStatus = 'waiting' | 'allowed' | 'approved' | 'denied' | 'expired' | 'failed';

/** Asking a computer to accept this Mac, seen from this Mac. */
export interface RemoteAsking {
  id: string;
  name: string;
  address: string;
  fingerprint: string;
  /** Six digits; the other Mac shows the same ones. */
  code: string;
  expires_at: string;
  status: RemoteAskingStatus;
  /** The person here said that both Macs show the same code. */
  confirmed: boolean;
  error: string | null;
  computer_id: string | null;
}

/** A computer asking this Mac, waiting for the person here. */
export interface RemotePendingClient {
  id: string;
  name: string;
  peer_ip: string;
  code: string;
  expires_at: string;
}

/** A computer allowed to run work here. */
export interface RemoteAllowedClient {
  id: string;
  name: string;
  created_at: string;
  last_seen_at: string;
  last_ip: string | null;
}

/** A job another computer runs here. */
export interface RemoteHostJob {
  id: string;
  client_name: string;
  repo_name: string;
  command: string;
  state: string;
  created_at: string;
  started_at: string | null;
}

/** `repository`: another computer's project with its build caches. `runs`: output
 *  and result files of the commands one computer ran here. `snapshot`: a copy of
 *  this Mac's own project, kept to send changes only. */
export type RemoteFolderKind = 'repository' | 'runs' | 'snapshot';

/** Disk space remote work takes on this Mac. `client_id` is empty for a snapshot
 *  and for runs of a computer no longer in the list, `repo_key` for runs. */
export interface RemoteHostFolder {
  kind: RemoteFolderKind;
  client_id: string;
  client_name: string;
  repo_key: string;
  repo_name: string;
  bytes: number;
  in_use: boolean;
}

/** `GET /remote-work/host`: this Mac as a worker. */
export interface RemoteHost {
  supported: boolean;
  enabled: boolean;
  /** The Otto owner, at this Mac: may turn it on and approve computers. */
  can_manage: boolean;
  max_jobs: number;
  cpu_limit: number;
  cores: number;
  name: string;
  /** Empty while the network listener is off: nobody can reach this Mac. */
  addresses: string[];
  fingerprint: string | null;
  pending: RemotePendingClient[];
  clients: RemoteAllowedClient[];
  jobs: RemoteHostJob[];
}

/** `PUT /remote-work/host`; a missing field stays as it is. */
export interface RemoteHostPatch {
  enabled?: boolean;
  max_jobs?: number;
  cpu_limit?: number;
}

/** A file a run brought back. */
export interface RemoteResultFile {
  path: string;
  bytes: number;
  sha256: string;
}

/** `done` has an exit code, whatever it is. `lost` means Otto can't tell how
 *  it ended; it never runs it again by itself. */
export type RemoteRunState =
  | 'preparing' | 'sending' | 'queued' | 'running' | 'collecting'
  | 'done' | 'failed' | 'cancelled' | 'lost';

/** A run on another computer, seen from the Mac that sent it. */
export interface RemoteRun {
  id: string;
  /** An agent asked for it, and a person (or their rule) approved. */
  by_agent: boolean;
  computer_id: string | null;
  computer_name: string;
  folder: string;
  repo_name: string;
  command: string;
  /** The result files asked for. */
  results: string[];
  state: RemoteRunState;
  exit_code: number | null;
  error: string | null;
  sent_files: number;
  sent_bytes: number;
  /** What went over the network (only the changes since the last run). */
  transfer_bytes: number;
  output_bytes: number;
  /** The result files that came back. */
  files: RemoteResultFile[];
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  /** Since when the other computer does not answer; the run goes on there. */
  reconnecting_since: string | null;
  cancelling: boolean;
}

/** `POST /remote-work/runs`. */
export interface RemoteStartRun {
  folder: string;
  command: string;
  /** A computer's id or name; none = the least busy one. */
  computer?: string;
  results?: string[];
  /** The preview's `root`: nothing is sent when the folder belongs to another
   *  repository by then. */
  repository?: string;
}

/** `GET /remote-work/runs/{id}/output`. */
export interface RemoteOutputPiece {
  offset: number;
  /** Ask again from here. */
  next: number;
  total: number;
  data: string;
  run: RemoteRun;
}
