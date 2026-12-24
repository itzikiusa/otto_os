// TS mirror of the IDE's git reads (docs/contracts/api.md § IDE): a file's committed text and
// the changed files under a folder. Part of lib/api/types (see ../types.ts, the barrel).

import type { FileChange } from './git';

export interface IdeGitBaseResp {
  in_repo: boolean;
  repo_root?: string | null;
  rel_path?: string | null;
  head_exists: boolean;
  content?: string | null;
  binary: boolean;
  truncated: boolean;
}

/** `GET /ide/fs/git-changes`: the changed files under a Remote SSH folder. */
export interface IdeGitChangesResp {
  in_repo: boolean;
  repo_root?: string | null;
  changes: FileChange[];
  truncated: boolean;
}
