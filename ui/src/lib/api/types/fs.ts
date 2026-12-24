// Contract mirror: fs + daemon logs. Part of lib/api/types (see ../types.ts, the barrel).
// Mirrors docs/contracts/api.md + ws.md — change them together.

/** Daemon-side directory listing for the folder picker (GET /fs/browse). */
export interface FsEntry {
  name: string;
  path: string;
  is_dir: boolean;
  is_git_repo: boolean;
}

/** Canonical daemon-host listing; access follows the daemon OS account permissions. */
export interface FsBrowse {
  path: string;
  parent: string | null;
  /** True when the browsed directory is itself a git repo. */
  is_git_repo: boolean;
  entries: FsEntry[];
  /** More matching entries exist. Absent on older daemons. */
  truncated?: boolean;
}

/** `GET /fs/stat` — one path's existence, kind and (a file) version, without a listing. */
export interface FsStat {
  /** Whether the path exists on disk (always `true` unless `allow_missing=1`). */
  exists?: boolean;
  /** Canonical path (symlinks, `..` and `~` resolved). */
  path: string;
  is_dir: boolean;
  /** True when the directory is itself a git repo. */
  is_git_repo: boolean;
  /** Opaque: another value once the file was written. Files only; absent on
   *  older daemons. */
  version?: string | null;
}

/** `POST /fs/resolve` — batched path verification for terminal/chat links. */
export interface FsResolveRequest {
  candidates: string[];
  cwd?: string;
  roots?: string[];
  /** Also look up what no folder has under the printed path: sibling
   *  repositories, the end of a path in the repositories' file lists, other
   *  worktrees. */
  search?: boolean;
  /** Who printed it: with `search`, the folders its agent works in count. */
  session_id?: string;
}

export interface FsResolveResult {
  candidate: string;
  exists: boolean;
  path?: string;
  is_dir: boolean;
  /** Every file the name fits (best first, at most 20) when more than one. */
  matches?: string[];
}

export interface FsResolveResponse {
  results: FsResolveResult[];
}

export interface LogFileEntry {
  name: string;
  size: number;
  modified_ms: number;
}

export interface DaemonLogs {
  log_dir: string;
  files: LogFileEntry[];
  selected: string;
  mode: 'all' | 'tail' | 'since';
  content: string;
  /** Byte offset in the live file where `content` starts. */
  offset: number;
  /** Pass back as `offset` with `mode=since`. Refers to the live file: the
   *  selected one, or for `__all__` the newest (`files[last]`). */
  next_offset: number;
  /** Older content was dropped to honour the daemon's per-response byte cap. */
  truncated: boolean;
}
