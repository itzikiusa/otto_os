// "API from a repository": mirrors crates/otto-apirepo/src/types.rs
// (docs/contracts/api.md § API from a repository).
import type { Id } from './core';

/** Where one part of an operation was read. */
export type RepoOrigin = 'repo_spec' | 'code' | 'docs' | 'agent' | 'unknown';

export type RepoOpState =
  | 'checked'
  | 'body_unknown'
  | 'response_unknown'
  | 'login_unknown'
  | 'not_in_code'
  | 'removed';

export interface RepoOpRow {
  /** "METHOD /path/{param}": names the operation across updates. */
  key: string;
  method: string;
  path: string;
  name: string;
  folder: string | null;
  file: string | null;
  line: number | null;
  request: RepoOrigin;
  response: RepoOrigin;
  auth: RepoOrigin;
  body: string | null;
  returns: string | null;
  state: RepoOpState;
  request_id: Id | null;
  edited: string[];
  last_change: 'added' | 'changed' | null;
}

export interface RepoLook {
  file: string;
  line: number;
  text: string;
  reason: string;
}

export interface RepoReport {
  spec_file: string | null;
  docs: { vault: string; path: string } | null;
  docs_error: string | null;
  files_scanned: number;
  truncated: boolean;
  needs_look: RepoLook[];
  only_in_spec: string[];
  only_in_code: string[];
  spec_errors: string[];
  example_errors: string[];
  secrets_hidden: number;
  /** Why something is not known, a sentence each (a library that is not on
   *  this computer); absent in what an older version read. */
  notes?: string[];
}

export type RepoOriginCounts = Record<RepoOrigin, number>;

export interface RepoPlannedVar {
  name: string;
  secret: boolean;
  value: string;
}

export interface RepoChange {
  key: string;
  kind: 'added' | 'changed' | 'removed' | 'deleted_by_you';
  name: string;
  file: string | null;
  line: number | null;
  updates: string[];
  keeps: string[];
}

export type RepoStage = 'opening' | 'docs' | 'reading' | 'checking' | 'ready' | 'failed' | 'cancelled';

export interface RepoReview {
  branch: string | null;
  commit: string | null;
  dirty: boolean;
  report: RepoReport;
  counts: RepoOriginCounts;
  operations: RepoOpRow[];
  variables: RepoPlannedVar[];
  /** Null for a new collection. */
  changes: RepoChange[] | null;
}

export interface RepoJob {
  id: Id;
  workspace_id: Id;
  name: string;
  root_path: string;
  repo_id: Id | null;
  /** Set when the reading is for updating this collection. */
  collection_id: Id | null;
  stage: RepoStage;
  /** How much of the source files is read; only while `reading`. */
  percent: number | null;
  files_done: number;
  files_total: number;
  started_at: string;
  elapsed_ms: number;
  error: string | null;
  review: RepoReview | null;
}

/** Exactly one of the three. */
export interface StartRepoJobReq {
  repo_id?: Id;
  path?: string;
  collection_id?: Id;
}

export interface ApplyRepoJobReq {
  name?: string;
  environment?: { id?: Id; name?: string };
  base_url?: string;
  keys?: string[];
}

export interface RepoApplyResp {
  collection_id: Id;
  environment_id: Id | null;
  added: number;
  changed: number;
  removed: number;
}

export interface RepoLink {
  collection_id: Id;
  name: string;
  branch: string | null;
  commit: string | null;
  updated_at: string;
}

export interface RepoProposal {
  id: string;
  key: string;
  part: 'request' | 'response' | 'auth';
  value: unknown;
  type_name: string | null;
  evidence: string[];
  /** Empty: it fits the code and can be accepted. */
  problems: string[];
}

export interface RepoGaps {
  status: 'off' | 'running' | 'draft' | 'failed';
  open: number;
  session_id: Id | null;
  provider: string | null;
  error: string | null;
  proposals: RepoProposal[];
}

export interface RepoCollection {
  collection_id: Id;
  workspace_id: Id;
  collection_name: string;
  name: string;
  repo_id: Id | null;
  root_path: string;
  branch: string | null;
  commit: string | null;
  commit_now: string | null;
  updated_at: string;
  environment_id: Id | null;
  environment_name: string | null;
  missing_vars: string[];
  report: RepoReport;
  counts: RepoOriginCounts;
  operations: RepoOpRow[];
  gaps: RepoGaps;
}

export interface RepoTryItem {
  request_id: Id;
  name: string;
  method: string;
  url: string;
  host: string | null;
  /** Why it will not be sent. */
  skip: string | null;
}

export interface RepoTryPlan {
  environment_id: Id;
  environment: string;
  host: string | null;
  /** `scheme://host[:port]`: what is agreed to, and all that is reached. */
  origin: string | null;
  /** Set for production: nothing can be sent. */
  refused: string | null;
  /** Set when neither name says whether this is production: sending needs
   *  `confirm_unknown`. */
  unsure: string | null;
  requests: RepoTryItem[];
}

export interface RepoTryReq {
  environment_id: Id;
  /** The `origin` the person was shown and agreed to. */
  origin: string;
  request_ids: Id[];
  confirm_new_host?: boolean;
  /** The person ticked that this is not production. */
  confirm_unknown?: boolean;
}

export interface RepoTryResult {
  request_id: Id;
  status: number | null;
  duration_ms: number | null;
  history_id: Id | null;
  /** Null: not compared with the document. */
  fits: boolean | null;
  note: string | null;
  /** The answer was a redirect to this host; it was not followed. */
  redirects_to: string | null;
  needs_confirm: boolean;
  error: string | null;
}
