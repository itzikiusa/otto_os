// Running commands on another Mac, and controlling it — mirrors
// docs/contracts/api.md "Remote work"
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
  /** 0: this Mac may not run commands there. */
  max_jobs: number;
  /** Processors one command should use (0 = half of them). */
  cpu_limit: number;
}

/** `identity_changed`: another certificate answered and nothing was sent.
 *  `refused`: it answered and does not accept this Mac. */
export type RemoteComputerState = 'online' | 'offline' | 'identity_changed' | 'refused';

/** Whether another Mac can be controlled now. `locked`: yes, and it wants its
 *  password first. `stopped`: the person there pressed Stop. `no_app`: Otto does
 *  not run there; it is opened when someone asks. `no_capture`: macOS there does
 *  not let Otto show the screen. */
export type RemoteControlState =
  | 'ready' | 'locked' | 'in_use' | 'stopped' | 'no_app' | 'no_capture' | 'off';

/** What this Mac may do with the screen of another one. When it is not
 *  `allowed`, `state` says only whether this is turned on there. */
export interface RemoteComputerControl {
  allowed: boolean;
  state: RemoteControlState;
  used_by: string | null;
  /** macOS there allows the screen, not the mouse and keyboard. */
  view_only: boolean;
  screens: number;
}

/** `relayed`: over a relay of Tailscale, with more delay. */
export type RemotePath = 'local' | 'direct' | 'relayed';

/** `POST /remote-work/computers/{id}/screen`. The key goes to the app, never here. */
export interface ScreenSession {
  session: string;
  computer_id: string;
  name: string;
  view_only: boolean;
}

/** A computer this Mac may send work to, or control. */
export interface RemoteComputer {
  id: string;
  name: string;
  /** The one the person gave. */
  address: string;
  /** All it is known by, that one first: `https://host:port`. */
  addresses: string[];
  fingerprint: string;
  created_at: string;
  last_seen_at: string | null;
  state: RemoteComputerState;
  detail: string | null;
  status: RemoteWorkerStatus | null;
  /** The one "least busy" would pick now. */
  least_busy: boolean;
  /** Null while it does not answer, and when its Otto is older. */
  control: RemoteComputerControl | null;
  /** Null when nobody can tell. */
  path: RemotePath | null;
}

/** A Mac on this network that runs work or may be controlled (Bonjour), or one in
 *  Tailscale whose Otto answers. One entry for each Mac. */
export interface RemoteNearby {
  name: string;
  /** The best one now. */
  address: string;
  /** All it was found at, that one first. */
  addresses: string[];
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

/** A computer with a right here: to run commands, to control this Mac, or both. */
export interface RemoteAllowedClient {
  id: string;
  name: string;
  created_at: string;
  last_seen_at: string;
  last_ip: string | null;
  can_work: boolean;
  can_control: boolean;
}

/** `GET /remote-work/host/apps`: an app on this Mac. */
export interface RemoteHostApp {
  /** Its bundle id. */
  id: string;
  name: string;
}

/** What macOS lets Otto do on this Mac. */
export interface RemoteControlPermissions {
  /** Screen Recording. */
  capture: boolean;
  /** Mouse and keyboard. */
  control: boolean;
  /** Where macOS keeps the second one: `accessibility` or `override`. */
  control_place: string;
  stays_awake: boolean;
  /** Local Network. Null: macOS did not say yet. Tailscale works without it. */
  network: boolean | null;
  locked: boolean;
  screens: number;
  /** False on a Mac that cannot be controlled: before macOS 14, or without a
   *  built-in video encoder. */
  supported: boolean;
}

/** This Mac as one that others control. */
export interface RemoteControlView {
  enabled: boolean;
  /** Bundle ids of the only apps on view; null = every screen and app. */
  apps: string[] | null;
  /** Lock this Mac again after a session that unlocked it. */
  relock: boolean;
  /** Something else than Otto wrote these settings: `enabled` is false until a
   *  person here turns control on again, and allows the other Macs again. */
  changed_outside: boolean;
  /** The Keychain does not answer: nobody gets in, and `enabled` stays. */
  no_keychain: boolean;
  app_running: boolean;
  /** Null while the app does not run. */
  permissions: RemoteControlPermissions | null;
  /** Other Macs can reach this one now. */
  reachable: boolean;
  /** They can from the next start of Otto on. */
  restart_needed: boolean;
  /** The person here pressed Stop. */
  stopped: boolean;
  session: { client_id: string; client_name: string; since: string } | null;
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
  control: RemoteControlView;
}

/** `PUT /remote-work/host`; a missing field stays as it is. */
export interface RemoteHostPatch {
  enabled?: boolean;
  max_jobs?: number;
  cpu_limit?: number;
  /** On, and more apps than before: macOS asks the person at this Mac. */
  control_enabled?: boolean;
  /** Null = every screen and app. */
  control_apps?: string[] | null;
  control_relock?: boolean;
}

/** `POST /remote-work/host/pairings/{id}/approve`: at least one of the two. */
export interface RemoteRights {
  control: boolean;
  commands: boolean;
}

/** `PATCH /remote-work/host/clients/{id}`; a missing right stays as it is. */
export interface RemoteClientPatch {
  can_work?: boolean;
  can_control?: boolean;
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
