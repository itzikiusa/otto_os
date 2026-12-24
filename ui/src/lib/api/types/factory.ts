// Factory (slice 1) — work items that move spec → plan → build → verify →
// review → ship, each one backed by one otto-flows run. Mirrors the Factory
// contract (docs/contracts/api.md "Factory"; Rust serde snake_case, same
// names). Live changes arrive as `factory_item_updated` events (types/events.ts):
// the client refetches the item and its list row. Factory v2 (rc.11) adds
// repositories from anywhere, an item's own flow and settings, the preview
// ("How it will run"), workspace settings with a start queue, and the flow
// runs Factory did not start.
import type { FlowDepth, FlowPresetConfig, FlowRole, FlowRoleAssignment, FlowRunStatus, FlowSpend, FlowStepKind, FlowWait } from './thread-flows';
import type { PromptImage } from './agent-runtime/sessions';

export type FactoryStage = 'spec' | 'plan' | 'build' | 'verify' | 'review' | 'ship' | 'deploy';
export type FactoryState =
  | 'queued' // not started yet
  | 'running' // agents are working
  | 'needs_you' // an open gate blocks progress
  | 'waiting' // waiting on something external (CI, a reviewer, a usage limit, a lock)
  | 'failing' // a check is failing and Otto is still trying
  | 'paused' // paused by a person or by a daemon restart
  | 'done' // finished (PR opened or work accepted without one)
  | 'stopped' // stopped by a person
  | 'failed'; // gave up; `error` says why
export type FactoryKind = 'feature' | 'bug' | 'performance' | 'chore';
export type FactoryDepth = 'quick' | 'standard' | 'deep';
export type FactoryAutonomy = 'ask_every_gate' | 'ask_before_ship' | 'hands_off';
export type StageStatus = 'pending' | 'running' | 'needs_you' | 'failing' | 'done' | 'skipped';

export interface FactoryCost {
  usd: number | null;
  estimated: boolean;
  tokens_in: number;
  tokens_out: number;
  as_of: string | null;
}
export interface FactorySource {
  kind: 'manual' | 'thread' | 'issue';
  ref: string | null;
  url: string | null;
}
export interface FactoryPrRef {
  number: number;
  url: string;
  /** The daemon reports only what it opened: `draft` or `open`. */
  state: 'open' | 'draft' | 'merged' | 'closed';
  title: string;
}

export interface FactoryItemSummary {
  /** ULID. */
  id: string;
  /** "F-142": per-workspace sequence, never reused. */
  key: string;
  workspace_id: string;
  title: string;
  kind: FactoryKind;
  source: FactorySource;
  repo_id: string | null;
  repo_name: string | null;
  stage: FactoryStage;
  state: FactoryState;
  /** One line: what is happening or what is needed. */
  now: string;
  /** e.g. "CI · 2 of 4 checks", "Claude usage limit, resets 16:00". */
  waiting_on: string | null;
  open_gates: number;
  /** The track; 6 entries in slice 1 (no deploy). */
  stages: { stage: FactoryStage; status: StageStatus }[];
  /** User id of the creator. */
  created_by: string;
  created_at: string;
  updated_at: string;
  finished_at: string | null;
  /** Wall time, daemon clock. */
  elapsed_secs: number;
  /** Agent working time. */
  active_secs: number;
  cost: FactoryCost;
  pr: FactoryPrRef | null;
  /** Bumps on every change. */
  rev: number;
  /** The flow it runs (absent on older daemons). */
  flow_name?: string | null;
  /** 1-based place in the start queue; null = not waiting to start by itself. */
  position?: number | null;
  /** Why it waits: "Waiting for a free slot: 3 of 3 running". */
  queue_reason?: string | null;
  /** Queued but not in the start queue: a person starts, queues or runs it next. */
  held?: boolean;
  /** Why it is paused: `restart` = Otto restarted and could not carry it on by
   *  itself, `limit` = a provider limit or a budget, `person` = somebody
   *  paused it, `problem` = the run parked itself (`now` says why). `restart`
   *  and `limit` count like `needs_you`. null = not paused. */
  paused_by?: 'restart' | 'limit' | 'person' | 'problem' | null;
  /** `resume` (paused) or `retry` (failed) goes on where it stopped. */
  can_continue?: boolean;
  /** `start_over` starts it again from its request with a fresh run. */
  can_start_over?: boolean;
}

/** A partial flow config an item sets over its flow (unknown keys are refused).
 *  Objects merge, lists replace; a key set here always wins. */
export type FactoryConfigPatch = Partial<Omit<FlowPresetConfig, 'roles'>> & { roles?: Partial<Record<FlowRole, Partial<FlowRoleAssignment>>> };

/** What an item runs with, on top of its flow. */
export interface FactorySetupReq {
  /** Default: the workspace's flow for the kind. */
  flow_id?: string;
  config?: FactoryConfigPatch;
  skills?: string[];
  links?: string[];
  instructions?: string;
  /** PNG, JPEG, GIF, WebP and PDF: at most 6, 20 MiB in all. */
  attachments?: PromptImage[];
}

export interface CreateFactoryItemReq extends FactorySetupReq {
  /** The person's words, kept verbatim. */
  request: string;
  /** Default: first line of request, ≤ 80 chars. */
  title?: string;
  kind?: FactoryKind;
  /** `repo_id` or `path`. */
  repo_id?: string;
  /** An absolute (or `~`) folder; a Git work tree is registered in this workspace. */
  path?: string;
  /** Default: the repo's current branch. */
  base_branch?: string;
  depth?: FactoryDepth;
  autonomy?: FactoryAutonomy;
  source?: FactorySource;
  provider?: string;
  model?: string;
  /** Default true; false = leave 'queued'. */
  start?: boolean;
}

export interface FactoryEstimate {
  mins_low: number;
  mins_high: number;
  usd_low: number | null;
  usd_high: number | null;
  basis: string;
}

export interface FactoryItemDetail extends FactoryItemSummary {
  request: string;
  depth: FactoryDepth;
  autonomy: FactoryAutonomy;
  base_branch: string | null;
  /** null = in the person's checkout. */
  branch: string | null;
  /** The otto-flows run behind it (the UI may deep-link). */
  flow_run_id: string | null;
  thread_session_id: string | null;
  error: string | null;
  estimate: FactoryEstimate | null;
  stage_info: FactoryStageInfo[];
  /** Open first, newest first. */
  gates: FactoryGate[];
  criteria: FactoryCriterion[];
  questions: FactoryQuestion[];
  plan: { approach: string | null; risks: string[]; tasks: FactoryTask[] };
  changes: {
    base: string | null; files: FactoryFileChange[]; additions: number; deletions: number;
    /** Why `files` is empty although the run may have changed some. */
    missing?: string | null;
    /** Every repository of the run, also one with no finished change yet. */
    repos?: FactoryRepoChanges[];
    /** What the tasks being built now changed in their own worktrees: not on
     *  the branch, nor counted above. */
    working?: FactoryTaskChanges[];
  };
  checks: FactoryCheck[];
  /** verify→build loops, oldest first. */
  attempts: FactoryAttempt[];
  findings: FactoryFinding[];
  /** Live ones first. */
  agents: FactoryAgent[];
  /** Newest last, capped at 200. */
  log: FactoryLogEntry[];
  /** Set when the Summary step finished, or on failure/stop. */
  result: FactoryResult | null;
  /** Factory v2 (absent on older daemons). */
  flow?: FactoryFlowRef | null;
  /** The EFFECTIVE settings: the run's once started, else what would run now. */
  config?: FlowPresetConfig | null;
  /** The keys this item itself set. */
  config_changes?: string[];
  skills?: string[];
  links?: string[];
  instructions?: string;
  /** Set when the item works in a folder outside Git. */
  folder?: string | null;
  /** The files added to it (their content is not sent back). */
  attachments?: { name: string | null; mime: string; bytes: number }[];
  /** The folder to open its work in: the run's own copy with all its
   *  repositories while it is there, else the checkout; null = none is there. */
  work_folder?: string | null;
  /** Who named `base_branch`, which the run is then built from; null = nobody: it is what was checked out. */
  base_from?: 'item' | 'workspace' | null;
  /** Whether a pull request can be opened now and, when not, why (no remote,
   *  no account, not in Git, not finished, open already). */
  pull_request?: { can_open: boolean; reason: string | null };
  /** One entry per repository a finished run changed, the picked one first. */
  pr_repos?: FactoryPrRepo[];
  /** What its run waits for now, and what was decided about it before. */
  waits?: FlowWait[];
  /** How long its run should work, in seconds; it stops nothing. */
  expected_secs?: number | null;
  /** What its agents used, per step and role. */
  spent?: FlowSpend[];
}

/** A repository the item's run changed, and its pull request. */
export interface FactoryPrRepo {
  /** Its folder in the run; '' when the run worked inside it. */
  repo: string;
  name: string;
  can_open: boolean;
  reason: string | null;
  pr: FactoryPrRef | null;
}

/** `POST /factory/items/{id}/repositories`: `repo_id` or `path`. */
export interface AddFactoryRepositoryReq {
  repo_id?: string;
  path?: string;
  /** What to do there; the lead reads it. */
  note?: string;
}

export interface FactoryFlowRef {
  id: string;
  name: string;
  icon: string;
  builtin: boolean;
  /** The flow was deleted since. */
  missing?: boolean;
}

export interface FactoryStageInfo {
  stage: FactoryStage;
  status: StageStatus;
  started_at: string | null;
  finished_at: string | null;
  active_secs: number;
  /** One or two sentences the stage produced. */
  summary: string | null;
  /** 1 = the first try, 0 = not started. */
  attempt?: number;
  /** Why the last try was needed; null while `attempt` is at most 1. */
  retry_reason?: string | null;
}

export type FactoryGateKind = 'question' | 'approve_plan' | 'finding' | 'check_decision' | 'permission' | 'wait' | 'open_pr' | 'resume' | 'conflict' | 'limit';
export interface FactoryGateAction {
  id: string;
  label: string;
  style: 'primary' | 'default' | 'ghost' | 'danger';
  needs_answer?: boolean;
  /** Honest one-liner of what it costs, e.g. "Adds one audit record and a test, re-runs 5 checks (≈4 min)". */
  effect?: string;
}
export interface FactoryGate {
  id: string;
  stage: FactoryStage;
  kind: FactoryGateKind;
  title: string;
  body: string;
  ref: { type: 'question' | 'finding' | 'check' | 'permission' | 'wait' | 'pr'; id: string } | null;
  actions: FactoryGateAction[];
  status: 'open' | 'resolved' | 'expired';
  created_at: string;
  resolved_at: string | null;
  /** Display name of the person who resolved it (not a user id). */
  resolved_by: string | null;
  resolution: string | null;
}

export interface FactoryCriterion {
  id: string;
  text: string;
  status: 'pending' | 'met' | 'unmet';
  check_ids: string[];
}
export interface FactoryQuestion {
  id: string;
  text: string;
  why: string | null;
  blocking: boolean;
  status: 'open' | 'answered' | 'dismissed';
  answer: string | null;
  answered_by: 'you' | 'otto' | null;
  answered_by_name: string | null;
  asked_at: string;
}
export interface FactoryTask {
  id: string;
  title: string;
  files: string[];
  owner: string;
  provider: string | null;
  /** `skipped`: the run left it out (a follow-up made it moot, or a stop). */
  status: 'pending' | 'running' | 'done' | 'failed' | 'blocked' | 'skipped';
  /** Times an agent built it (1 = the first try, 0 = not started). */
  attempt?: number;
  /** The most `attempt` can reach before Otto gives up on the task; Continue
   *  can raise it. null = the task is over. */
  max_attempts?: number | null;
  /** Why it was built again the last time. */
  retry_reason?: string | null;
}
export interface FactoryFileChange {
  path: string;
  additions: number;
  deletions: number;
  status: 'added' | 'modified' | 'deleted' | 'renamed';
  task_id: string | null;
}
/** One repository of a run and its finished changes. */
export interface FactoryRepoChanges {
  /** Its folder, which its paths start with; '' for the only one. */
  repo: string;
  name: string;
  files: number;
  additions: number;
  deletions: number;
}
/** The unfinished changes of one task. */
export interface FactoryTaskChanges {
  task_id: string;
  title: string;
  /** The folder of the repository it works in, as in `repos`. */
  repo: string;
  files: FactoryFileChange[];
  /** Changed files beyond the ones listed. */
  more: number;
}
export interface FactoryCheck {
  id: string;
  title: string;
  criterion_id: string | null;
  task_ids: string[];
  kind: 'command' | 'screenshot' | 'manual';
  command: string | null;
  status: 'pending' | 'running' | 'passed' | 'failed' | 'blocked' | 'waived';
  run_by: 'agent' | 'otto' | null;
  /** An agent judged it by reading: no command ran, nobody observed one. */
  judged?: boolean;
  exit_code: number | null;
  duration_secs: number | null;
  output_tail: string | null;
  /** Was already failing before this change. */
  preexisting: boolean;
  blocked_reason: string | null;
  at: string | null;
}
export interface FactoryAttempt {
  n: number;
  at: string;
  summary: string;
  failing_check_ids: string[];
  metric: string | null;
}
export interface FactoryFinding {
  id: string;
  severity: 'critical' | 'major' | 'minor' | 'note';
  title: string;
  claim: string;
  file: string | null;
  line: number | null;
  /** The code AT the finding's line. */
  excerpt: { start_line: number; lines: string[] } | null;
  status: 'open' | 'fixing' | 'fixed' | 'dismissed' | 'accepted';
  status_note: string | null;
  /** Which agent/model raised it. */
  reviewer: string | null;
}
export interface FactoryAgent {
  id: string;
  role: string;
  provider: string;
  model: string | null;
  task_id: string | null;
  task_title: string | null;
  status: 'starting' | 'working' | 'waiting' | 'quiet' | 'stalled' | 'done' | 'failed';
  /** Live line: "editing crates/x/src/y.rs", "running cargo test -p x". */
  activity: string | null;
  /** The last thing it said, ≤ 400 chars. */
  last_message: string | null;
  /** Since the last sign of life. */
  quiet_secs: number;
  active_secs: number;
  budget_secs: number | null;
  /** To open its thread. */
  session_id: string | null;
  stage: FactoryStage;
}
export interface FactoryLogEntry {
  at: string;
  by: 'you' | 'otto' | 'agent' | 'system';
  by_name: string | null;
  text: string;
  stage: FactoryStage | null;
}
export interface FactoryResult {
  outcome: 'done' | 'failed' | 'stopped';
  /** What was done, in plain words. */
  summary: string;
  criteria_met: number;
  criteria_total: number;
  checks_passed: number;
  checks_total: number;
  findings_fixed: number;
  findings_accepted: number;
  findings_open: number;
  known_issues: string[];
  not_done: string[];
  how_to_try: string | null;
  finished_at: string;
}
export interface FactoryPrPreview {
  repository: string;
  base: string;
  head: string;
  head_guard: string;
  /** Editable defaults; body lists criteria, checks, accepted findings. */
  title: string;
  body: string;
  files: FactoryFileChange[];
  blocked_files: string[];
  can_open: boolean;
  reason: string | null;
  /** Who will see it, e.g. "Everyone with access to org/repo". */
  visibility: string;
}

/** On an item without a run: `resume` (or `retry`) = start now, over the running
 *  limit; `queue` = to the end of the start queue; `run_next` = to its front,
 *  held or not; `hold` = out of it. */
export type FactoryControlAction = 'pause' | 'resume' | 'stop' | 'retry' | 'queue' | 'run_next' | 'hold' | 'start_over';
export interface FactoryControlReq {
  action: FactoryControlAction;
  reason?: string;
}
export interface FactoryGateReq {
  action: string;
  answer?: string;
  note?: string;
}
export interface FactoryDirectionReq {
  message: string;
  rethink?: boolean;
}
export interface FactoryPatchReq extends FactorySetupReq {
  title?: string;
  kind?: FactoryKind;
  autonomy?: FactoryAutonomy;
  /** From here and the set-up above: only until the item has a run (else 409). */
  depth?: FactoryDepth;
}
export interface FactoryDiffResp {
  base: string | null;
  files: FactoryFileChange[];
  /** Why there is no list. */
  missing?: string | null;
  /** Unified diff, only with `path`. */
  patch?: string;
}
export interface FactoryPullRequestReq {
  title: string;
  body: string;
  draft: boolean;
  head_guard: string;
  /** The repository's folder in a run that changed several (required there). */
  repo?: string;
}

// ── Repositories ─────────────────────────────────────────────────────────

export type FactoryRepoSource = 'workspace' | 'other_workspace' | 'disk';
export interface FactoryRepo {
  /** Set only for a repository of this workspace; the others are created by `path`. */
  id: string | null;
  name: string;
  path: string;
  source: FactoryRepoSource;
  workspace_name: string | null;
  last_used_at: string | null;
}
export interface FactoryReposResp {
  repos: FactoryRepo[];
  /** A search of this Mac still runs: ask again for the rest. */
  scanning: boolean;
  /** Not everything: more match than `limit`, or the search was cut short. */
  truncated: boolean;
  /** The folders searched on this Mac. */
  roots: string[];
  /** Folders macOS guards, searched only when the settings name them. */
  not_searched: string[];
}

// ── How it will run ──────────────────────────────────────────────────────

export type FactoryValueSource = 'item' | 'flow' | 'workspace' | 'default';
export interface FactoryTeamRow {
  role: string;
  label: string;
  provider: string;
  provider_name: string;
  model: string | null;
  model_label: string | null;
  effort: string | null;
  source: FactoryValueSource;
}
export interface FactoryPreviewLimits {
  /** What the settings ask for… */
  parallel_agents: number;
  /** …and what this Mac's limits let run (`reasons` says why fewer). */
  effective_parallel_agents: number;
  worktrees: number;
  review_fix_iterations: number;
  verify_fix_rounds: number;
  run_budget_secs: number | null;
  run_budget_tokens: number | null;
  /** How long the run is expected to work; null when a time budget is set. */
  expected_secs?: number | null;
  max_total_tokens: number | null;
  reasons: string[];
}
/** `POST /workspaces/{wid}/factory/preview`: what a create would run. Creates nothing. */
export interface FactoryPreview {
  flow: FactoryFlowRef;
  config: FlowPresetConfig;
  steps: { key: string; title: string; kind: FlowStepKind; roles: string[] }[];
  team: FactoryTeamRow[];
  limits: FactoryPreviewLimits;
  starts: 'now' | 'queued';
  queue_reason: string | null;
  /** Items that hold a slot now, and the slots there are (absent on older daemons). */
  running?: number;
  max_running?: number;
  warnings: string[];
}
export type FactoryPreviewReq = Omit<CreateFactoryItemReq, 'request' | 'attachments'> & { request?: string };

// ── Workspace settings ───────────────────────────────────────────────────

export interface FactorySettings {
  /** null = Otto's default flow for the kind. */
  flow_by_kind: Record<FactoryKind, string | null>;
  depth: FlowDepth;
  autonomy: FactoryAutonomy;
  base_branch: string | null;
  /** Default models per role; null = the flow's own. */
  roles: Partial<Record<FlowRole, FlowRoleAssignment | null>>;
  max_running_items: number;
  /** A cap over every flow; null = each flow's own number. */
  max_parallel_agents: number | null;
  run_budget_secs: number | null;
  run_budget_tokens: number | null;
  auto_start: boolean;
  /** Extra folders the repository search covers. */
  scan_roots: string[];
}
/** What is in force right now; null = not known. */
export interface FactoryLimitsNow {
  running_items: number | null;
  max_running_items: number | null;
  queued_items: number | null;
  open_agents: number | null;
  max_linked_open: number | null;
  heavy_slots: number | null;
  free_disk_gb: number | null;
  min_free_disk_gb: number | null;
  ram_percent: number | null;
}
export interface FactorySettingsResp {
  settings: FactorySettings;
  defaults: FactorySettings;
  limits: FactoryLimitsNow;
  /** What each role runs with when the workspace names nothing for it. */
  flow_roles?: FactoryFlowRole[];
}
export interface FactoryFlowRole {
  role: FlowRole;
  label: string;
  /** The flows of the four kinds do not agree. */
  varies: boolean;
  /** One entry per flow that uses the role. */
  flows: {
    flow_id: string; flow_name: string; kinds: FactoryKind[];
    provider: string; provider_name: string;
    model: string | null; model_label: string | null; effort: string | null;
  }[];
}

// ── Flow runs Factory did not start ──────────────────────────────────────

export interface FactoryEarlierRun {
  run_id: string;
  title: string;
  flow_name: string;
  status: FlowRunStatus;
  created_at: string;
  finished_at: string | null;
  root_session_id: string | null;
}
