// Where a flow run's work goes: its branches, applying them to the checkout,
// and its pull requests (docs/contracts/api.md "Thread Flows").
import type { Id } from './core';

/** A repository's branch of an own-branch run. */
export interface FlowBranch {
  /** The repository's folder in the flow folder; '' when the flow folder is inside it. */
  repo: string;
  branch: string;
  base_branch: string | null;
  base_sha: string;
  /** The person's checkout (the repository's root). */
  checkout: string;
  worktree_path: string | null;
  /** Why the plan added it; null for the repository a person picked. */
  reason?: string | null;
}

/** `POST /thread-flows/{run_id}/apply`. */
export interface FlowApplyReq {
  dry_run?: boolean;
  repo?: string;
}

export type FlowApplyMode = 'up_to_date' | 'fast_forward' | 'merge';

export interface FlowApplyResult {
  repo: string;
  branch: string;
  checkout: string;
  checkout_branch: string | null;
  mode: FlowApplyMode;
  files: string[];
  /** Why applying is refused (dry runs; a real apply answers 409). */
  blocked: string | null;
  applied: boolean;
  head: string;
}

export interface FlowPullRequest {
  /** The repository's folder in a run over several repositories; absent when the flow folder is inside the repository. */
  repo?: string;
  repo_id: Id;
  number: number;
  url: string;
  branch: string;
  title: string;
  /** Opened as a draft; Otto does not follow it afterwards. */
  draft?: boolean;
  created_at: string;
}

/** `POST /thread-flows/{run_id}/pull-request`: preview with `dry_run`, else create. */
export interface FlowPullRequestReq {
  dry_run?: boolean;
  title?: string;
  description?: string;
  target_branch?: string;
  draft?: boolean;
  /** The HEAD the preview showed; creation is refused (409) when it moved. */
  head?: string;
  /** The repository's folder in a run over several repositories (required there). */
  repo?: string;
}

/** What a run's pull request would hold; nothing is sent for it. */
export interface FlowPullRequestPreview {
  /** The repository's folder (`""` when the flow folder is inside it) and every repository the run wrote to. */
  repo?: string;
  repos?: string[];
  /** null when the folder's repository is not registered in Otto. */
  repo_id: Id | null;
  repository: string | null;
  target_branch: string;
  /** `flow/<slug>`, cut from the checkout's HEAD. */
  branch: string;
  commit_message: string;
  title: string;
  description: string;
  draft: boolean;
  files: string[];
  /** `"<sha> <subject>"`: HEAD's commits the target lacks; they ride along. */
  commits_ahead: string[];
  /** Changed files that had uncommitted edits before the run: they refuse creation. */
  blocked_files: string[];
  /** The checkout's HEAD the branch is cut from. */
  head: string;
  /** The target is neither on origin nor local: creation is refused. */
  target_missing: boolean;
}
