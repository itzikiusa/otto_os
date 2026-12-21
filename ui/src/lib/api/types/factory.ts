// Factory (slice 1) — work items that move spec → plan → build → verify →
// review → ship, each one backed by one otto-flows run. Mirrors the Factory
// contract (docs/contracts/api.md "Factory"; Rust serde snake_case, same
// names). Live changes arrive as `factory_item_updated` events (types/events.ts):
// the client refetches the item and its list row.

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
}

export interface CreateFactoryItemReq {
  /** The person's words, kept verbatim. */
  request: string;
  /** Default: first line of request, ≤ 80 chars. */
  title?: string;
  kind?: FactoryKind;
  repo_id: string;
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
  changes: { base: string | null; files: FactoryFileChange[]; additions: number; deletions: number };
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
}

export interface FactoryStageInfo {
  stage: FactoryStage;
  status: StageStatus;
  started_at: string | null;
  finished_at: string | null;
  active_secs: number;
  /** One or two sentences the stage produced. */
  summary: string | null;
}

export type FactoryGateKind = 'question' | 'approve_plan' | 'finding' | 'check_decision' | 'open_pr' | 'resume' | 'conflict' | 'limit';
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
  ref: { type: 'question' | 'finding' | 'check' | 'pr'; id: string } | null;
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
}
export interface FactoryFileChange {
  path: string;
  additions: number;
  deletions: number;
  status: 'added' | 'modified' | 'deleted' | 'renamed';
  task_id: string | null;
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

export type FactoryControlAction = 'pause' | 'resume' | 'stop' | 'retry';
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
export interface FactoryPatchReq {
  title?: string;
  kind?: FactoryKind;
  autonomy?: FactoryAutonomy;
}
export interface FactoryDiffResp {
  base: string | null;
  files: FactoryFileChange[];
  /** Unified diff, only with `path`. */
  patch?: string;
}
export interface FactoryPullRequestReq {
  title: string;
  body: string;
  draft: boolean;
  head_guard: string;
}
