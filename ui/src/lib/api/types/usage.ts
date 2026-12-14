// Usage dashboard and report responses. See docs/contracts/api.md.
import type { Id } from './core';

export interface ProviderUsage {
  provider: string;
  events: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

export interface DailyUsage {
  day: string;
  events: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

export interface SessionUsage {
  session_id: string;
  workspace_id: string;
  provider: string;
  /** The exact configured provider, where different from the canonical provider. */
  provider_slug?: string | null;
  /** Named login owned by this viewer, only when known. */
  account_label?: string | null;
  /** One recorded model from the session, empty if unavailable. */
  model: string;
  events: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
  /** Latest measurement in the window, or last recorded session activity
   *  for unmetered rows. Daemon-local YYYY-MM-DD HH:mm:ss.SSS. */
  last_active: string;
  /** A retained history entry has no live session to open. */
  historical?: boolean;
  /** Session creation time in the same daemon-local format, when available. */
  first_active?: string | null;
  /** Otto session title (pane name) — null for external sessions. */
  title: string | null;
  /** "review" | "product" | "channel" | "agent" | … — null for external. */
  kind: string | null;
  /** Human-readable workspace name — null for external. */
  workspace_name: string | null;
  /** True when cost was estimated via the Opus-tier FALLBACK (unrecognised
   *  model). The UI renders these as "estimated". */
  fallback_priced?: boolean | null;
}

/** Per-feature (by-kind) rollup: usage grouped by the kind of Otto work
 *  (review / product / channel / agent / connection / external …) rather than by
 *  provider. Built server-side by classifying each session. */
export interface FeatureUsage {
  /** "review" | "product" | "channel" | "agent" | "connection" | "external" | … */
  feature: string;
  events: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
  /** Distinct sessions that contributed to this bucket. */
  sessions: number;
}

export interface MetricPoint {
  ts: string;
  cpu_pct: number;
  mem_used_mb: number;
  mem_total_mb: number;
  mem_pct: number;
  load_avg_1: number;
  process_rss_mb: number;
  process_cpu_pct: number;
  active_sessions: number;
}

export interface UsageSummary {
  days: number;
  total_events: number;
  total_input_tokens: number;
  total_output_tokens: number;
  total_cache_read_tokens: number;
  total_cache_write_tokens: number;
  total_tokens: number;
  total_cost_usd: number;
  providers: ProviderUsage[];
  daily: DailyUsage[];
  /** The biggest 50 sessions of the window. */
  sessions: SessionUsage[];
  /** Sessions with usage (tokens or cost) in the window and scope. */
  session_count: number;
  /** Otto agent activity without a measured turn. Excluded from all token totals. */
  unmetered_session_count?: number;
  /** Per-feature (by-kind) rollup — review / product / channel / agent / … */
  by_kind: FeatureUsage[];
  /** Per-(provider, model) token rollup over the window, biggest first. */
  models?: ModelUsage[];
  /** Per-(day, provider, model) token rollup — feeds the model chart. */
  daily_models?: DailyModelUsage[];
  /** "all" (root: every session) | "own" (non-root: only sessions you created). */
  scope?: 'all' | 'own';
}

/** Token rollup for one (provider, model) pair. */
export interface ModelUsage {
  provider: string;
  model: string;
  events: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

/** Token rollup for one (day, provider, model) triple. */
export interface DailyModelUsage {
  day: string;
  provider: string;
  model: string;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

/** Token rollup for one calendar month (`YYYY-MM`). */
export interface MonthlyUsage {
  month: string;
  events: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

/** Four token buckets + their sum + the estimated cost. */
export interface TokenTotals {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

/** `GET /usage/report?days=N&otto_only=B` — ccusage-style report tables. */
export interface UsageReport {
  days: number;
  generated_at: string;
  priced_as_of: string;
  scope: 'all' | 'own';
  otto_only: boolean;
  totals: TokenTotals;
  daily: DailyUsage[];
  monthly: MonthlyUsage[];
  models: ModelUsage[];
  /** Only with `include=daily_models` (the export); empty otherwise. */
  daily_models: DailyModelUsage[];
  /** Up to `sessions_limit` (default 100, max 1000) measured sessions,
   *  highest usage first. `sessions_offset` skips that many rows separately
   *  in this list and in unmetered_sessions. */
  sessions: SessionUsage[];
  /** Only on request with `include=unmetered_sessions`. */
  unmetered_session_count?: number;
  unmetered_sessions?: SessionUsage[];
}

export interface CcusageDiffRow {
  provider: string;
  model: string;
  ours: TokenTotals;
  theirs: TokenTotals;
}

export interface CcusageDayRow {
  day: string;
  ours: TokenTotals;
  theirs: TokenTotals;
}

/** `POST /usage/ccusage-check {days?}` (root) — runs `npx ccusage` on demand
 *  and compares it with Otto's numbers over the same dates (all sessions,
 *  external included). `ran=false` + `error` when npx is missing, ccusage
 *  failed / timed out, or its output didn't parse. */
export interface CcusageCheck {
  ran: boolean;
  command: string;
  duration_ms: number;
  error?: string | null;
  since: string;
  until: string;
  totals_ours: TokenTotals;
  totals_theirs: TokenTotals;
  rows: CcusageDiffRow[];
  daily: CcusageDayRow[];
}

export interface UsageStatus {
  available: boolean;
  enabled: boolean;
  binary: string | null;
  version: string | null;
  data_dir: string;
  retention_days: number;
  /** Retain and expose titles in Usage after session deletion. Defaults to true. */
  retain_session_titles?: boolean;
  metrics_interval_secs: number;
  usage_rows: number;
  metric_rows: number;
  disk_bytes: number;
  /** Date the pricing rate table was last reconciled (YYYY-MM-DD). Used by the
   *  UI to label cost estimates as "priced as of <date>". */
  priced_as_of?: string | null;
  /** The transcript tailer's ingestion state (PC-2). Absent until the daemon
   *  starts one; `retrying` / `stopped` mean new usage isn't being recorded. */
  tailer?: { state: 'running' | 'retrying' | 'stopped'; cause?: string | null };
  /** When the usage database went down (RFC 3339); absent while it is up.
   *  The daemon retries in the background. */
  outage_since?: string | null;
  /** How full the ingestion journal is (0–1). At 1 new usage stops being
   *  recorded until the database is back. */
  journal_fill?: number | null;
}

export interface UsageConfigReq {
  enabled?: boolean;
  retention_days?: number;
  retain_session_titles?: boolean;
  metrics_interval_secs?: number;
  clickhouse_path?: string;
}

// --- Usage budgets (opt-in spend caps) ------------------------------------

export interface WorkspaceBudget {
  workspace_id: Id;
  /** USD cap over the window; 0 = no cap. */
  monthly_usd: number;
}

export interface ProviderBudget {
  provider: string;
  monthly_usd: number;
}

export interface UsageBudgetConfig {
  /** Master opt-in; false = budgets are informational only (default). */
  enforce: boolean;
  /** When enforcing, true = hard block on exceed; false = warn only (default). */
  block_on_exceed: boolean;
  /** Window the caps apply to, in days (default 30). */
  window_days: number;
  workspaces: WorkspaceBudget[];
  providers: ProviderBudget[];
}

export interface BudgetStatusRow {
  /** "workspace" | "provider". */
  scope: string;
  /** Workspace id or provider name. */
  key: string;
  /** Workspace name / provider name when resolvable. */
  label: string | null;
  limit_usd: number;
  spent_usd: number;
  /** spent / limit (0 when no limit). */
  used_fraction: number;
  /** Spend crossed the 80% warn line. */
  warning: boolean;
  /** Spend met/exceeded the cap. */
  exceeded: boolean;
}

export interface UsageBudgetStatus {
  config: UsageBudgetConfig;
  window_days: number;
  rows: BudgetStatusRow[];
  /** The usage engine couldn't report spend (error-handling-5-07): rows are
   *  not a zero-spend reading. Absent/false on a normal answer. */
  spend_unavailable?: boolean;
}

/** Local wall times are YYYY-MM-DDTHH:MM interpreted in the named IANA zone. */
export interface UnattendedBudget {
  login: string;
  window: string;
  reserve_percent: number;
  interval_minutes: number;
  timezone: string;
  stop_at: string;
  renew_until: string | null;
}

export type UnattendedUpdate = { action: 'enable'; config: UnattendedBudget } | { action: 'disable' };

export interface UnattendedWindow {
  login: string;
  window: string;
  label: string;
  left_percent: number | null;
  observed_at: string | null;
  resets_at: string | null;
  current: boolean;
}

export interface UnattendedStatus {
  config: UnattendedBudget | null;
  windows: UnattendedWindow[];
  checked_at: string;
  paused_reason: string | null;
  valid_until: string | null;
}
