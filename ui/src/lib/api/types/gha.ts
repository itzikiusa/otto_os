// GitHub Actions — mirrors crates/otto-gha (docs/contracts/api.md "GitHub Actions").
// The log engine routes reuse the Jenkins log types (jenkinsLog.ts) under
// `/gha/connections/{id}/log` with job = "owner/name" and number = the job id.

import type { JenkinsLogOutline } from './jenkinsLog';

/** `GET /gha/connections` row: one of the caller's GitHub accounts + repos. */
export interface GhaConnection {
  id: string;
  name: string;
  /** The git account (Settings ▸ Git accounts) whose token is used. */
  account_id: string;
  account_label: string;
  account_login: string;
  /** `owner/name`. */
  repos: string[];
  /** Comma-separated words; an environment whose name contains one is production. */
  prod_pattern: string;
  created_at: string;
  updated_at: string;
  /** The git account was removed. */
  account_missing?: boolean;
}

export interface CreateGhaConnectionReq {
  account_id: string;
  name?: string;
  repos: string[];
  prod_pattern?: string;
}

export type PatchGhaConnectionReq = Partial<CreateGhaConnectionReq>;

/** GitHub's rate limit for the connection's account; `low` = show it. */
export interface GhaRate {
  remaining: number;
  limit: number;
  reset_at: string;
  low: boolean;
}

export type GhaStatus =
  | 'queued' | 'in_progress' | 'completed' | 'waiting' | 'requested' | 'pending';
export type GhaConclusion =
  | 'success' | 'failure' | 'cancelled' | 'skipped' | 'neutral' | 'timed_out'
  | 'action_required' | 'stale' | 'startup_failure';

export interface GhaActor {
  login: string;
  avatar_url?: string;
}

export interface GhaRunSummary {
  id: number;
  /** `owner/name`. */
  repo: string;
  workflow_id: number;
  /** The workflow's name. */
  name: string;
  display_title: string;
  run_number: number;
  run_attempt: number;
  event: string;
  status: GhaStatus;
  conclusion?: GhaConclusion;
  head_branch?: string;
  head_sha: string;
  actor?: GhaActor;
  created_at: string;
  run_started_at?: string;
  updated_at: string;
  /** Once completed: updated_at − run_started_at. */
  duration_ms?: number;
  html_url: string;
}

/** `GET /gha/connections/{id}/status`: the left pane's groups. */
export interface GhaStatusResp {
  repos: {
    repo: string;
    waiting: GhaRunSummary[];
    running: GhaRunSummary[];
    recent: GhaRunSummary[];
    error?: string;
  }[];
  rate?: GhaRate;
}

export interface GhaWorkflow {
  id: number;
  name: string;
  path: string;
  /** active, disabled_manually, disabled_inactivity, disabled_fork, deleted. */
  state: string;
  html_url: string;
  dispatchable?: boolean;
}

export interface GhaRunPage {
  runs: GhaRunSummary[];
  total: number;
  page: number;
  next_page?: number;
  rate?: GhaRate;
}

export interface GhaRun extends GhaRunSummary {
  path: string;
  /** The latest attempt number (attempts are 1..attempts). */
  attempts: number;
  triggering_actor?: GhaActor;
  head_commit?: { id: string; message: string; author?: string; timestamp?: string };
  pull_requests: number[];
  workflow_html_url?: string;
}

export interface GhaStep {
  number: number;
  name: string;
  status: 'queued' | 'in_progress' | 'completed' | string;
  conclusion?: GhaConclusion;
  started_at?: string;
  completed_at?: string;
  duration_ms?: number;
}

export interface GhaJob {
  created_at?: string;
  id: number;
  name: string;
  status: GhaStatus;
  conclusion?: GhaConclusion;
  started_at?: string;
  completed_at?: string;
  duration_ms?: number;
  runner_name?: string;
  labels: string[];
  html_url: string;
  run_attempt: number;
  steps: GhaStep[];
  /** 'pending': GitHub serves the log once the job has finished. */
  log: 'available' | 'pending';
  /** The graph node key it belongs to. */
  node?: string;
}

export interface GhaPendingDeployment {
  environment: { id: number; name: string; html_url?: string };
  wait_timer: number;
  wait_timer_started_at?: string;
  current_user_can_approve: boolean;
  reviewers: { type: 'User' | 'Team'; name: string }[];
  production: boolean;
}

export interface GhaGraphNode {
  /** The workflow file's job key. */
  key: string;
  name: string;
  needs: string[];
  /** Job ids (several for a matrix). */
  jobs: number[];
  status: GhaStatus;
  conclusion?: GhaConclusion;
  matrix: boolean;
  /** A reusable workflow it calls. */
  uses?: string;
}

export interface GhaGraph {
  source: 'workflow_file' | 'jobs';
  nodes: GhaGraphNode[];
  error?: string;
}

/** `GET …/run`: the run page in one call. */
export interface GhaRunView {
  run: GhaRun;
  jobs: GhaJob[];
  pending: GhaPendingDeployment[];
  graph: GhaGraph;
  rate?: GhaRate;
}

export interface GhaAnnotation {
  job_id: number;
  job_name: string;
  level: 'notice' | 'warning' | 'failure';
  title?: string;
  message: string;
  path: string;
  start_line: number;
  end_line: number;
  raw_details?: string;
}

export interface GhaAnnotations {
  annotations: GhaAnnotation[];
  truncated: boolean;
}

export interface GhaArtifact {
  id: number;
  name: string;
  size_in_bytes: number;
  expired: boolean;
  created_at?: string;
  expires_at?: string;
  digest?: string;
}

export interface GhaArtifacts {
  artifacts: GhaArtifact[];
}

export interface GhaCommit {
  sha: string;
  message: string;
  author?: string;
  date?: string;
  html_url: string;
}

export interface GhaChanges {
  head_sha: string;
  base_sha?: string;
  commits: GhaCommit[];
  truncated: boolean;
  compare_url?: string;
}

export interface GhaHistory {
  runs: GhaRunSummary[];
  total: number;
  scanned: number;
  success_rate?: number;
  median_duration_ms?: number;
  most_failing_job?: { name: string; failures: number; of: number };
  branches: string[];
  actors: string[];
  events: string[];
}

export interface GhaDispatchInput {
  name: string;
  type: 'string' | 'choice' | 'boolean' | 'number' | 'environment';
  description?: string;
  required: boolean;
  default?: string | boolean | number;
  options?: string[];
}

export interface GhaDispatchForm {
  workflow_id: number;
  name: string;
  path: string;
  ref: string;
  default_branch: string;
  dispatchable: boolean;
  inputs: GhaDispatchInput[];
  environments: string[];
  error?: string;
}

export interface GhaPin {
  repo: string;
  workflow_id: number;
}

export type GhaActionKind = 'dispatch' | 'rerun' | 'rerun_failed' | 'rerun_job' | 'cancel' | 'review';

/** `POST /gha/connections/{id}/action`. */
export interface GhaActionReq {
  action: GhaActionKind;
  repo: string;
  run_id?: number;
  job_id?: number;
  workflow_id?: number;
  ref?: string;
  inputs?: Record<string, string | boolean | number>;
  /** Re-runs: GitHub's enable_debug_logging (default false). */
  debug?: boolean;
  /** Review: approve or reject. */
  state?: 'approved' | 'rejected';
  /** Review: default every pending environment the token can approve. */
  environment_ids?: number[];
  comment?: string;
  /** The workflow's name. */
  confirm_name: string;
  dry_run?: boolean;
}

export interface GhaActionResult {
  action: GhaActionKind;
  repo: string;
  sent: boolean;
  production: boolean;
  message: string;
  run_id?: number;
  workflow_id?: number;
  environments?: string[];
  plan: { method: string; path: string; body?: unknown };
}

/** `GET /gha/connections/{id}/log/outline`: the Jenkins outline, plus
 *  `log_pending` while the job has not finished (GitHub has no log yet). */
export interface GhaLogOutline extends JenkinsLogOutline {
  log_pending?: boolean;
}
