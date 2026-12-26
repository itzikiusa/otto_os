// Jenkins console — mirrors crates/otto-jenkins (docs/contracts/api.md "Jenkins console").

import type { Environment } from './connections';

/** `GET /jenkins/controllers` row. The API token never leaves the daemon. */
export interface JenkinsController {
  id: string;
  workspace_id?: string;
  name: string;
  url: string;
  username: string;
  /** A token is stored in the Keychain. */
  has_token: boolean;
  environment: Environment;
  color?: string;
  /** Loopback / LAN address allowed (metadata and Otto's port never). */
  allow_private: boolean;
  /** Regex the build version is read with; absent = JENKINS_DEFAULT_VERSION_PATTERN. */
  version_pattern?: string;
  /** Production pattern: comma-separated words; an input step whose message,
   *  id or stage contains one asks for the job's name (default `prod`). */
  prod_pattern?: string;
  created_by?: string;
  created_at: string;
  updated_at: string;
}

/** `POST /jenkins/controllers`. */
export interface CreateJenkinsControllerReq {
  name: string;
  url: string;
  username: string;
  token: string;
  workspace_id?: string;
  environment?: Environment;
  color?: string;
  allow_private?: boolean;
  /** `""` = back to the default. */
  version_pattern?: string;
  /** `""` = only the controller's `prod` tag counts. */
  prod_pattern?: string;
}

/** `PATCH /jenkins/controllers/{id}`: `token` absent/empty keeps the stored
 *  one; `""` clears `color`. */
export type PatchJenkinsControllerReq = Partial<CreateJenkinsControllerReq>;

/** What the connection test could prove. */
export type JenkinsProof = 'yes' | 'no' | 'unknown';

export type JenkinsProblem =
  | 'refused'
  | 'unreachable'
  | 'auth'
  | 'permission'
  | 'not_found'
  | 'redirected'
  /** Behind Cloudflare Access: its sign-in no longer passes (Sign in helps). */
  | 'signed_out'
  /** Behind Cloudflare Access, and the connection has no sign-in. */
  | 'gated'
  | 'too_large'
  | 'upstream';

/** `POST /jenkins/controllers/{id}/test` — always 200; `ok:false` carries the
 *  next step in `message`. */
export interface JenkinsTestResp {
  ok: boolean;
  latency_ms: number;
  message: string;
  problem?: JenkinsProblem;
  version?: string;
  user?: { id: string; full_name: string };
  permissions: { read: JenkinsProof; build: JenkinsProof; replay: JenkinsProof; administer: JenkinsProof };
  plugins: { graph_view: JenkinsProof; stage_view: JenkinsProof };
  /** The job the build / replay probes used. */
  probe_job?: string;
}

export type JenkinsJobKind = 'folder' | 'multibranch' | 'org_folder' | 'pipeline' | 'freestyle' | 'other';

/** A build list row / a job's newest build. `result` is absent while it runs. */
export interface JenkinsBuildSummary {
  number: number;
  /** SUCCESS, FAILURE, UNSTABLE, ABORTED, NOT_BUILT. */
  result?: string | null;
  building: boolean;
  /** Start, epoch ms. */
  timestamp: number;
  duration_ms: number;
}

/** `GET …/jobs` node. `children` absent = not loaded yet; `[]` = empty. */
export interface JenkinsJob {
  name: string;
  /** Slash path from the root (`team/svc/main`): what every call takes as `job`. */
  full_name: string;
  kind: JenkinsJobKind;
  class: string;
  color?: string;
  children?: JenkinsJob[];
  last_build?: JenkinsBuildSummary;
}

export interface JenkinsQueueItem {
  id: number;
  task: string;
  why?: string;
  blocked: boolean;
  stuck: boolean;
  in_queue_since: number;
}

export interface JenkinsAgent {
  name: string;
  offline: boolean;
  temporarily_offline: boolean;
  offline_reason?: string;
  executors: number;
  idle: boolean;
  labels: string[];
}

/** `GET …/status`: the queue / agents strip. */
export interface JenkinsStatus {
  queue: JenkinsQueueItem[];
  agents: { busy_executors: number; total_executors: number; agents: JenkinsAgent[] };
  /** Builds paused on an input step ("Waiting for input"), same request. */
  waiting_input?: JenkinsWaitingBuild[];
}

/** `GET …/queue/{item}`. */
export interface JenkinsQueueState extends JenkinsQueueItem {
  cancelled: boolean;
  build_number?: number;
}

export interface JenkinsParamDef {
  name: string;
  /** string, text, boolean, choice, password, or Jenkins' own type name. */
  kind: string;
  description: string;
  default?: unknown;
  choices?: string[];
}

/** `GET …/job?job=`. */
export interface JenkinsJobView {
  builds: JenkinsBuildSummary[];
  parameters: JenkinsParamDef[];
  /** The controller's user has Job/Build (Jenkins draws its Build / Scan link). */
  can_build: boolean;
}

export interface JenkinsStage {
  id: string;
  name: string;
  /** success, failed, running, skipped, aborted, unstable, not_built, paused, queued, … */
  status: string;
  start_ms: number;
  duration_ms: number;
  /** Parallel branches (Graph View only). */
  children: JenkinsStage[];
}

export interface JenkinsBuildDetail extends JenkinsBuildSummary {
  display_name: string;
  estimated_duration_ms: number;
  causes: string[];
  /** A password parameter has no `value` (`secret: true`). */
  parameters: { name: string; value?: unknown; secret: boolean }[];
  revision?: string;
  branch?: string;
  changes: { commit: string; message: string; author: string; checkout?: number; repository_group?: number }[];
  artifacts: { file_name: string; relative_path: string }[];
}

export interface JenkinsTestSummary {
  passed: number;
  failed: number;
  skipped: number;
  failures: { class_name: string; name: string; status: string; error?: string; enclosing_blocks?: string[] }[];
}

/** `GET …/build?job=&number=`. */
export interface JenkinsBuildView {
  detail: JenkinsBuildDetail;
  stages: { source: 'graph_view' | 'stage_view' | 'none'; stages: JenkinsStage[] };
  tests?: JenkinsTestSummary | null;
  /** Why the stages could not be read (the rest of the page still is). */
  stages_error?: string;
  /** Why the test report could not be read. */
  tests_error?: string;
}

/** `GET …/log`: the console after `start`, at most its last 2,000 lines. */
export interface JenkinsLog {
  text: string;
  next_offset: number;
  more: boolean;
  dropped_lines: number;
  /** The first read of a long log began at its tail: earlier lines were not read. */
  truncated: boolean;
}

/** `GET …/stage-log`. */
export interface JenkinsStageLog {
  text: string;
  dropped_lines: number;
}

/** `GET …/job-list`: the tree flattened and filtered, one page (agents' list). */
export interface JenkinsJobList {
  jobs: { full_name: string; kind: JenkinsJob['kind']; color?: string; last_build?: JenkinsBuildSummary }[];
  total: number;
  next_offset?: number;
}

/** `GET …/log-slice`: a bounded, redacted piece of a console (agents' log). */
export interface JenkinsLogSlice {
  text: string;
  /** Raw log offset of the first line (0 for a stage). */
  start: number;
  /** The `offset` to read on from; none for a stage. */
  next_offset?: number;
  /** Lines before `text` were left out. */
  truncated: boolean;
  more: boolean;
}

/** `POST …/lint` with `{ text }` or `{ path, workspace_id? }`. */
export interface JenkinsLintResp {
  ok: boolean;
  errors: { message: string; line?: number; column?: number }[];
  /** The resolved file, when the call named a `path`. */
  file?: string;
}

/** `GET …/steps`: the controller's own step catalogue (its GDSL). */
export interface JenkinsSteps {
  steps: { name: string; kind: 'step' | 'variable'; doc?: string; requires_node: boolean; signatures?: string[] }[];
  total: number;
}

/** `GET …/catalog?refresh=`: the step catalogue the IDE's Jenkinsfile server completes from. */
export interface JenkinsCatalogMeta {
  /** `controller`: its cached catalogue; `baseline`: none cached, the bundled one. */
  source: 'controller' | 'baseline';
  jenkins_version: string;
  steps: number;
  /** Unix ms; absent for the baseline. */
  fetched_at?: number;
  checked_at?: number;
  /** This call fetched content that differs from the cached one. */
  changed: boolean;
  /** Why the controller could not be asked (the cache or the baseline is used). */
  error?: string;
}

/** GET /jenkins/image-digest — an image pinned to the digest its registry reports now (JX005's fix). */
export interface JenkinsPinnedImage {
  image: string;
  /** `sha256:…` */
  digest: string;
  /** `<image without tag>@<digest>` */
  pinned: string;
}

/** One Pipeline job an edited Jenkinsfile can replay against (`GET …/replay-targets`). */
export interface JenkinsReplayJob {
  job: string;
  /** A multibranch project's branch (decoded: `feature/x`). */
  branch?: string;
  last_build: number;
  /** Its last build checked out the project's remote. */
  matches: boolean;
}

/** `GET /jenkins/controllers/{id}/replay-targets?remote=&branch=`. */
export interface JenkinsReplayTargets {
  /** Matching jobs first, then every other Pipeline job with a build. */
  jobs: JenkinsReplayJob[];
  /** The job to preselect; absent = ask. */
  default?: string;
  /** How the default was found, or why the person picks. */
  why: string;
}

/** A step that reaches outside the build (deploy / publish / credentials / input). */
export interface JenkinsDeployMarker {
  line: number;
  stage?: string;
  kind: 'deploy' | 'publish' | 'credentials' | 'input';
  text: string;
}

/** `POST /jenkins/controllers/{id}/replay/preview`. */
export interface JenkinsReplayPreview {
  can_replay: boolean;
  /** Why not, with the next step. */
  reason?: string;
  /** The Jenkins user the replay runs as. */
  user: string;
  /** The base build's script (empty without Run/Replay). */
  base_script: string;
  /** Library scripts Jenkins also loaded (replayed unchanged). */
  loaded_scripts: string[];
  markers: JenkinsDeployMarker[];
  /** The controller's Declarative linter on the edited script. */
  lint_errors: { message: string; line?: number; column?: number }[];
}

/** `POST /jenkins/controllers/{id}/replay`: the replayed build's queue item or number. */
export interface JenkinsReplayStarted {
  queue_id?: number;
  number?: number;
}

/** `GET /jenkins/controllers/{id}/diagnose?job=&number=` — what the agent
 *  session is given, bounded and redacted by the daemon. */
export interface JenkinsDiagnoseContext {
  job: string;
  number: number;
  result: string | null;
  causes: string[];
  revision?: string;
  branch?: string;
  /** The remote(s) of the job's own checkout. */
  remotes: string[];
  /** Redacted; a password parameter reads "(set, not shown)". */
  parameters: { name: string; value: string }[];
  /** One line per stage, parallel branches indented. */
  stages: string[];
  failing_stage?: string;
  /** The failing stage's log tail (last 400 lines), redacted. */
  log: string;
  log_source: 'stage' | 'console';
  log_lines_dropped: number;
  tests: string[];
  /** Secrets the redaction replaced. */
  redacted: number;
}

// Console read shapes behind the additive query params (`paged`, `summary`,
// `mode=header|live|stages|tests|extras`, `include_causes`, `probe_only`, …)
// on the `/jenkins/controllers/{id}/*` routes (modules/ci/jenkins/jenkinsExtApi.ts).

export interface JenkinsJobExt extends JenkinsJob {
  children?: JenkinsJobExt[];
  children_has_more?: boolean;
  children_next_offset?: number;
}

export interface JenkinsJobPage {
  jobs: JenkinsJobExt[];
  has_more: boolean;
  next_offset?: number;
}

export interface JenkinsStatusExt extends JenkinsStatus {
  summary_only?: boolean;
  queue_count?: number;
  agents_online?: number;
  agents_total?: number;
  queue_has_more?: boolean;
  agents_has_more?: boolean;
}

export interface JenkinsBuildCauseInfo {
  short_description: string;
  class?: string;
  original_number?: number;
}

export interface JenkinsBuildCauses {
  number: number;
  building: boolean;
  causes: JenkinsBuildCauseInfo[];
}

export interface JenkinsJobViewExt extends JenkinsJobView {
  can_build_error?: string;
  build_causes?: JenkinsBuildCauses[];
}

export interface JenkinsTestSummaryExt extends JenkinsTestSummary {
  failures_loaded?: boolean;
  next_suite_offset?: number;
  truncated?: boolean;
}

export interface JenkinsBuildDetailExt extends JenkinsBuildDetail {
  extras_loaded?: boolean;
}

export interface JenkinsBuildViewExt extends Omit<JenkinsBuildView, 'detail' | 'tests'> {
  detail: JenkinsBuildDetailExt;
  tests?: JenkinsTestSummaryExt | null;
}

export interface JenkinsBuildExtrasResp {
  changes: JenkinsBuildDetail['changes'];
  artifacts: JenkinsBuildDetail['artifacts'];
}

/** POST /jenkins/controllers/{id}/rebuild → 200; `queue_id` when Jenkins named the queue item. */
export interface JenkinsRebuildResp {
  queue_id?: number;
}

/* ---- Pins, build facts, history and search (docs/contracts/api.md "Jenkins: pins, build facts, history and search") ---- */

/** The version pattern a controller uses when `JenkinsController.version_pattern` is absent. */
export const JENKINS_DEFAULT_VERSION_PATTERN = String.raw`(?:^|[^0-9A-Za-z.])v?(?<version>\d+(?:\.\d+){1,3})(?:[^0-9.]|$)`;

/** One stage of a build's stage list, flat (the status vocabulary of `JenkinsStage.status`). */
export interface JenkinsStageTick {
  name: string;
  status: string;
  duration_ms: number;
}

/** One cached build (`facts.rs`). A finished build is fetched once and never again. */
export interface JenkinsBuildFacts {
  controller_id: string;
  job: string;
  number: number;
  /** SUCCESS, FAILURE, UNSTABLE, ABORTED, NOT_BUILT; absent while it runs. */
  result?: string;
  building: boolean;
  /** Start, epoch ms. */
  timestamp: number;
  duration_ms: number;
  display_name: string;
  description?: string;
  /** Read with the controller's version pattern. */
  version?: string;
  branch?: string;
  commit?: string;
  /** Values redacted; a password parameter has no `value`. */
  parameters: { name: string; value?: unknown; secret: boolean }[];
  /** The user who started it, else the first cause ("Started by timer"). */
  started_by?: string;
  /** Present once asked for (`stages=true`). */
  stages?: JenkinsStageTick[];
}

/** `GET /jenkins/pins` row; `POST /jenkins/pins` answer. */
export interface JenkinsPin {
  controller_id: string;
  controller_name: string;
  job: string;
  created_at: string;
  /** The newest cached build. */
  last_build?: JenkinsBuildFacts;
  /** `refresh=true` and Jenkins failed to answer: the cached facts stand. */
  refresh_error?: string;
}

export type JenkinsResultFilter = 'success' | 'failure' | 'unstable' | 'aborted' | 'not_built' | 'running';

/** The History tab's summary strip, over the job's newest 30 cached builds. */
export interface JenkinsHistorySummary {
  builds: number;
  finished: number;
  succeeded: number;
  /** 0–1 over the finished builds. */
  success_rate?: number;
  median_duration_ms?: number;
  failing_stage?: { name: string; failures: number; of_failures: number };
  /** Oldest first (the newest on the right). */
  durations: { number: number; result?: string; duration_ms: number }[];
}

/** `GET /jenkins/controllers/{id}/history`. */
export interface JenkinsHistory {
  rows: JenkinsBuildFacts[];
  total: number;
  next_offset?: number;
  /** Jenkins may have older builds than the cache holds. */
  more_in_jenkins: boolean;
  refreshed_at?: string;
  refresh_error?: string;
  summary: JenkinsHistorySummary;
}

export type JenkinsSearchField = 'version' | 'branch' | 'commit' | 'parameter' | 'person' | 'name';

export interface JenkinsBuildHit extends JenkinsBuildFacts {
  controller_name: string;
  matched: JenkinsSearchField[];
}

/** `GET /jenkins/search` — from the cache only. */
export interface JenkinsBuildSearch {
  rows: JenkinsBuildHit[];
  total: number;
  next_offset?: number;
  jobs_searched: number;
}

/** `…/facts/fill` — the "search all jobs" fill. */
export interface JenkinsFillState {
  state: 'idle' | 'running' | 'done' | 'cancelled' | 'failed';
  jobs_total: number;
  jobs_done: number;
  builds_added: number;
  started_at?: string;
  finished_at?: string;
  error?: string;
}

// ---- Input steps (approvals), design ci-redesign §5 ----

/** A build paused on an input step (`JenkinsStatus.waiting_input`). */
export interface JenkinsWaitingBuild {
  job: string;
  number: number;
}

/** One field of an input step. */
export interface JenkinsInputParam {
  name: string;
  /** string | text | boolean | choice | password | multi_select | radio, or
   *  Jenkins' own type name for a kind Otto cannot fill. Extended Choice
   *  checkboxes / multi-select come as multi_select, radio buttons as radio,
   *  a single select as choice. */
  kind: string;
  description?: string;
  /** Never set for a password. */
  default?: unknown;
  choices?: string[];
}

/** One pending `input` step of a build. */
export interface JenkinsInputStep {
  id: string;
  message: string;
  /** The OK caption (`ok:`; Jenkins' default "Proceed"). */
  proceed_text: string;
  /** Who may answer (users / groups, comma-separated); absent = Job/Build. */
  submitter?: string;
  parameters: JenkinsInputParam[];
  /** The stage the build waits in. */
  stage?: string;
  /** Ask for the job's name before proceeding or aborting. */
  production: boolean;
  /** Every field is one Otto can fill; else answer it in Jenkins. */
  fillable: boolean;
  /** Jenkins' own page for this build's inputs. */
  jenkins_url: string;
}

/** `GET /jenkins/controllers/{id}/input?job=&number=`. */
export interface JenkinsPendingInputs {
  job: string;
  number: number;
  /** The Jenkins user every answer is sent as. */
  as_user: string;
  /** That user's display name, when Jenkins has one other than the id. */
  as_user_name?: string;
  environment: Environment;
  prod_pattern: string;
  inputs: JenkinsInputStep[];
}

/** `GET /jenkins/controllers/{id}/input/answered?job=&number=`: one input step
 *  the build has answered (a finished build's list never changes). */
export interface JenkinsAnsweredInput {
  stage: string;
  /** Only for a step without fields (Jenkins logs its message then). */
  message?: string;
  outcome: 'approved' | 'rejected';
  /** Display name. */
  by: string;
  by_id?: string;
  /** When it was answered (epoch ms). */
  at_ms: number;
}

/** `POST …/input/proceed` and `…/input/abort` (`values` proceed only). */
export interface JenkinsInputAnswerReq {
  job: string;
  number: number;
  input_id?: string;
  values?: Record<string, string | boolean | string[]>;
  confirm_name: string;
}
