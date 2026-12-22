// Contract mirror: sessions. Part of lib/api/types (see ../types.ts, the barrel).
// Mirrors docs/contracts/api.md + ws.md — change them together.

import type {
  Id, SessionKind, SessionStatus,
} from './core';

/** One user MCP server the launcher could not attach at the last spawn
 *  (`meta.mcp_skipped`, api.md "MCP servers"). */
export interface McpSkippedServer {
  server: string;
  reason: string;
}

/** Session meta: free-form JSON, plus the few keys the UI reads typed. */
export type SessionMeta = Record<string, unknown> & {
  /** Set at each spawn; absent when every enabled server attached. */
  mcp_skipped?: McpSkippedServer[];
  /** An IDE Terminal shell (stamped on create by the IDE). */
  ide_terminal?: boolean;
  /** Client-owned: list this IDE terminal in Agents (default: hidden). */
  show_in_agents?: boolean;
};

export interface Session {
  id: Id;
  workspace_id: Id;
  kind: SessionKind;
  provider: string;
  title: string;
  status: SessionStatus;
  cwd: string;
  provider_session_id: string | null;
  connection_id: Id | null;
  created_by: Id;
  created_at: string;
  last_active_at: string;
  archived: boolean;
  meta: SessionMeta;
  /** Transient (list/get only): a PTY is live for this session right now.
   *  Absent on payloads that return the bare domain row (archive, events). */
  live?: boolean;
  /** Transient (list/get only): attached `/ws/term` viewer count. */
  viewers?: number;
  /** Transient (list/get only): the live PTY runs in a PTY holder and
   *  session persistence is on — it survives a daemon restart. */
  held?: boolean;
  /** Transient (list/get only): a live PTY shows an interactive decision.
   *  Updated by session_attention prompt_open / prompt_closed. */
  prompt_waiting?: boolean;
  /** Transient (list/get only): what a live agent waits on its owner for, or
   *  null. A `question` ended the agent's turn: the session takes messages as
   *  usual, so only an `approval` also sets `prompt_waiting`. Updated by
   *  session_attention prompt_* / question_*. */
  waiting?: SessionWaiting | null;
  /** Transient (list/get only): how an agent's working / idle is known.
   *  `turns` = it reports them; `screen` = estimated from terminal output, so
   *  an idle one reads "Quiet". Absent for shells and connections, and from an
   *  older daemon. */
  status_source?: 'turns' | 'screen';
  /** Transient (list/get only): the child agents (background agents,
   *  teammates, the agents those started) that keep a `working` session
   *  working after its own turn ended. Absent when there are none, and on an
   *  older daemon. Updated by `session_agents`. */
  working_agents?: number;
  /** Transient (list/get only): the turn of a `working` Antigravity session is
   *  over, and it goes on by itself when its own background command ends.
   *  Absent when false. Updated by `session_agents`. */
  waits_for_command?: boolean;
}

/** `text` is the question; null for an approval dialog. */
export interface SessionWaiting {
  kind: 'approval' | 'question';
  text: string | null;
}

/** Query for `GET /workspaces/{id}/sessions` (#17) and the cross-workspace
 *  `GET /sessions` (#17b; there `archived` defaults to `false`). Every filter
 *  runs in SQL. `limit` (1–1000) keeps the newest N rows (still oldest-first);
 *  `before` is an RFC 3339 `created_at` cursor for paging back. */
export interface SessionListQuery {
  archived?: boolean;
  kind?: SessionKind;
  /** Exact `meta.source`; `'none'` = no string source (foreground sessions). */
  source?: string;
  status?: SessionStatus;
  limit?: number;
  before?: string;
}

/** Body for `POST /sessions/bulk`. */
export interface BulkSessionsReq {
  action: 'archive' | 'delete' | 'kill';
  ids: Id[];
}

/** Per-id outcome of `POST /sessions/bulk`. */
export interface BulkSessionResult {
  id: Id;
  ok: boolean;
  error?: string;
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

export interface CreateSessionReq {
  kind: SessionKind;
  provider?: string | null;
  title?: string | null;
  cwd?: string | null;
  connection_id?: Id | null;
  meta?: Record<string, unknown> | null;
  /** Model to pin for THIS session only (copied into `meta.model`, expanded via
   *  the provider's model-flag template). Absent/empty = provider default. */
  model?: string | null;
}

export interface UpdateSessionReq {
  title?: string | null;
  /** Shallow-merged into the session's existing meta (e.g. `extra_dirs`). */
  meta?: Record<string, unknown> | null;
}

/** POST /sessions/{id}/input — write text into a session's PTY server-side. */
export interface SendInputReq {
  /** Text to write into the PTY. */
  text: string;
  /** Append a newline so the agent runs it immediately. `null`/`true` submits;
   *  `false` sends verbatim so the user can inspect/edit before pressing Enter. */
  submit?: boolean | null;
}

/** POST /workspaces/{id}/sessions/open — open an agent session for a delegating
 *  lead and queue its opening prompt once the TUI is up. */
export interface OpenAgentSessionReq {
  provider: string;
  title?: string | null;
  cwd?: string | null;
  model?: string | null;
  /** Submitted as the session's first user message (async; see `prompt_dispatch`). */
  prompt?: string | null;
  meta?: Record<string, unknown> | null;
}

export interface OpenAgentSessionResp {
  session: Session;
  /** `"queued"` when an opening prompt is being delivered, `"none"` otherwise. */
  prompt_dispatch: 'queued' | 'none';
}

/** POST /sessions/{id}/message — one message to ONE live agent session (typed + Enter). */
export interface SessionMessageReq {
  text: string;
  from_session_id?: Id | null;
}

export interface SessionMessageResp {
  session_id: Id;
  delivered: boolean;
}

/** GET /sessions/{id}/wait — the session once an awaited status was reached, or at the deadline. */
export interface WaitSessionResp {
  session: Session;
  reached: boolean;
}

// ---------------------------------------------------------------------------
// Per-session tokens + cost (review A5) — GET /sessions/{id}/usage and
// GET /workspaces/{wid}/sessions/usage
// ---------------------------------------------------------------------------

/** One session's usage sums (otto-usage `SessionTotals`). */
export interface SessionTotals {
  session_id: Id;
  workspace_id: Id;
  provider: string;
  events: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

/** `GET /workspaces/{wid}/sessions/usage?days=` — sessions without usage are absent. */
export interface WorkspaceSessionsUsage {
  /** False when the usage engine is unavailable: hide tokens/cost UI. */
  available: boolean;
  days: number;
  sessions: SessionTotals[];
}

// ── Session list query (perf: Agents page, F1/F3) ────────────────────────────
/** Query of `GET /workspaces/{id}/sessions` (#17) and `GET /sessions` (#17b).
 *  Every field narrows in SQL. Comma lists are sent comma-joined. */
export interface SessionListQuery {
  archived?: boolean;
  kind?: 'agent' | 'connection';
  /** Exact `meta.source`; `'none'` = no string source. */
  source?: string;
  status?: SessionStatus;
  /** Newest N matching rows (1–1000), still returned oldest-first. */
  limit?: number;
  /** RFC 3339 cursor: rows created strictly before it. */
  before?: string;
  /** `true` = sidebar rows (connections + foreground agents + `with_sources`);
   *  `false` = background agents only. */
  foreground?: boolean;
  /** Background sources to keep with `foreground=true` (≤ 64), e.g. `channel`. */
  with_sources?: string[];
  /** Fetch-by-id (≤ 64). On #17b it also lifts the `archived=false` default. */
  ids?: Id[];
}
