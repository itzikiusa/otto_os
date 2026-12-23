//! Core domain entities, mirrored 1:1 by the SQLite schema and the UI types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Id;

/// Role of a user inside one workspace. Ordering: Viewer < Editor < Admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceRole {
    Viewer,
    Editor,
    Admin,
}

impl WorkspaceRole {
    /// Parse from the lowercase string stored in SQLite.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "viewer" => Some(Self::Viewer),
            "editor" => Some(Self::Editor),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    /// Lowercase string form stored in SQLite.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Editor => "editor",
            Self::Admin => "admin",
        }
    }
}

/// A user account. Passwords live in `users.password_hash`, never in this struct.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: Id,
    pub username: String,
    pub display_name: String,
    pub is_root: bool,
    pub disabled: bool,
    pub created_at: DateTime<Utc>,
}

/// Fixed id of the daemon's system-owned **scratch** workspace — the home of
/// workspace-less sessions. A well-known constant rather than a `kind` column:
/// `new_id()` ULIDs can never collide with it, so the id alone is the
/// discriminator. The row is created (and healed) at boot by
/// `WorkspacesRepo::ensure_scratch`, hidden from user-facing workspace lists,
/// and every authenticated user is implicitly an Editor there.
pub const SCRATCH_WORKSPACE_ID: &str = "scratch";

/// A workspace: a project directory plus its sessions, connections and repos.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub id: Id,
    pub name: String,
    pub root_path: String,
    pub settings: Value,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
}

impl Workspace {
    /// Whether this is the daemon-owned scratch workspace (never user-editable).
    pub fn is_system(&self) -> bool {
        self.id == SCRATCH_WORKSPACE_ID
    }
}

/// What kind of process a session hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// An agent CLI (claude, codex) or plain shell.
    Agent,
    /// A terminal opened from a connection profile (ssh, db client, custom).
    Connection,
}

impl SessionKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "agent" => Some(Self::Agent),
            "connection" => Some(Self::Connection),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Connection => "connection",
        }
    }
}

/// Live status of a session, derived from PTY activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Child alive, no recent output classification yet.
    Running,
    /// Output flowed within the activity window — the agent is doing work.
    Working,
    /// No output for the idle window.
    Idle,
    /// Child exited.
    Exited,
    /// Daemon restarted and this session can be reconnected on demand.
    Reconnectable,
}

impl SessionStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "running" => Some(Self::Running),
            "working" => Some(Self::Working),
            "idle" => Some(Self::Idle),
            "exited" => Some(Self::Exited),
            "reconnectable" => Some(Self::Reconnectable),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Working => "working",
            Self::Idle => "idle",
            Self::Exited => "exited",
            Self::Reconnectable => "reconnectable",
        }
    }
}

/// A terminal session living in the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Id,
    pub workspace_id: Id,
    pub kind: SessionKind,
    /// Provider name for agent sessions ("claude", "codex", "shell") or the
    /// connection kind for connection sessions ("ssh", "mysql", ...).
    pub provider: String,
    pub title: String,
    pub status: SessionStatus,
    pub cwd: String,
    /// Provider-side session id (e.g. claude session uuid) used for resume.
    pub provider_session_id: Option<String>,
    pub connection_id: Option<Id>,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub last_active_at: DateTime<Utc>,
    /// Archived sessions keep their row + history but have no live PTY; they
    /// are hidden from the active list and shown in an "Archived" section.
    pub archived: bool,
    pub meta: Value,
}

/// Meta `source` values stamped on **background/automation** agent sessions —
/// ones owned by an engine (channel tickets, review agents, skill eval/review,
/// product analysis, swarm roles, canvas/mockup/db assist panels, workflow
/// steps, vault docs/refine writers, PR drafts, insights/scheduled/goal-loop
/// runners, finding agents, run-with-otto stages, discovery chats) rather than
/// opened by the user. Any other value — or no `source` at all — marks a
/// **foreground** session: one listed in the sidebar's "Agents" group.
///
/// THIS ARRAY IS THE SINGLE SOURCE OF TRUTH. The UI mirror
/// (`BACKGROUND_SOURCES` in `ui/src/lib/stores/sessionBuckets.ts`) must be
/// kept byte-identical, and every engine that stamps a `meta.source` on the
/// sessions it owns must list that source here — otherwise its sessions render
/// as foreground agents AND become durable (exempt from volume cleanup).
pub const BACKGROUND_SESSION_SOURCES: [&str; 29] = [
    "channel",
    "review",
    "review_summarizer",
    "skilleval",
    "skillreview",
    "product-analysis",
    "product_refine",
    "swarm",
    "canvas_assist",
    "canvas_assist_preview",
    "mockup_assist",
    "db_assist",
    "workflow",
    "vault-docs",
    "vault-docs-review",
    "pr-draft",
    "commit-draft",
    "insights",
    "run_with_otto",
    "goal_loop",
    "discovery_chat",
    "scheduled_task",
    "finding",
    // Otto Assistant threads: resumed on demand, reached through the
    // Assistant module (never the sidebar's Agents group).
    "assistant",
    // Design Hall's agent-assist runs and the in-app browser's one-turn page
    // summaries: throwaway sessions owned by their page, like `db_assist`.
    "design_assist",
    "browser_summarize",
    // Smart mode's planner turn: one throwaway session per plan or steer,
    // owned by its production.
    "production_plan",
    // Thread Flows orchestrator worker threads (owned by their flow run).
    "thread_flow",
    // Fill gaps in an API read from a repository: one throwaway session per
    // run, owned by its collection.
    "api_repo_gaps",
];

impl Session {
    /// Whether this is a **foreground** agent session — one the user sees in
    /// the sidebar's "Agents" group. Foreground sessions are DURABLE: no
    /// daemon sweep may auto-delete them (they can sit idle for 30+ days and
    /// must still be there); only an explicit archive/delete removes them.
    /// Background sessions keep their volume-driven cleanup.
    pub fn is_foreground_agent(&self) -> bool {
        self.kind == SessionKind::Agent
            && !self
                .meta
                .get("source")
                .and_then(|v| v.as_str())
                .is_some_and(|s| BACKGROUND_SESSION_SOURCES.contains(&s))
    }
}

/// Supported connection kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    Ssh,
    Mysql,
    Redis,
    Mongodb,
    Clickhouse,
    Postgres,
    Custom,
}

impl ConnectionKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ssh" => Some(Self::Ssh),
            "mysql" => Some(Self::Mysql),
            "redis" => Some(Self::Redis),
            "mongodb" => Some(Self::Mongodb),
            "clickhouse" => Some(Self::Clickhouse),
            "postgres" => Some(Self::Postgres),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Mysql => "mysql",
            Self::Redis => "redis",
            Self::Mongodb => "mongodb",
            Self::Clickhouse => "clickhouse",
            Self::Postgres => "postgres",
            Self::Custom => "custom",
        }
    }
}

/// Deployment environment a connection points at. Drives the write-gate and the
/// UI danger styling: `Prod` connections refuse writes/DDL without an explicit
/// confirm flag, exactly like a `read_only` connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Environment {
    /// Local / development (default; no guardrail).
    #[default]
    Dev,
    /// Pre-production / staging (no guardrail by default).
    Staging,
    /// Production — writes are gated behind an explicit confirmation.
    Prod,
}

impl Environment {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "dev" => Some(Self::Dev),
            "staging" => Some(Self::Staging),
            "prod" => Some(Self::Prod),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Staging => "staging",
            Self::Prod => "prod",
        }
    }

    /// True when this environment is treated as dangerous (production).
    pub fn is_production(&self) -> bool {
        matches!(self, Self::Prod)
    }
}

/// A saved connection profile. Secrets are NEVER stored here — only a
/// Keychain reference in `secret_ref`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Connection {
    pub id: Id,
    /// None = global profile (root-managed), visible to all workspaces.
    pub workspace_id: Option<Id>,
    pub name: String,
    pub kind: ConnectionKind,
    /// Non-secret parameters: host, port, user, db, identity_file, jump,
    /// conn_string_public, command_template — per kind.
    pub params: Value,
    /// Keychain item name holding the password/secret, if any.
    pub secret_ref: Option<String>,
    /// Optional command written to the PTY right after connect.
    pub first_command: Option<String>,
    /// Section this profile belongs to (workspace-scoped); None = ungrouped.
    pub section_id: Option<Id>,
    /// Deployment environment (defaults to `Dev`). `Prod` is treated as
    /// dangerous: writes/DDL require explicit confirmation.
    #[serde(default)]
    pub environment: Environment,
    /// When true, the connection refuses writes/DDL without confirmation —
    /// independent of `environment` (so a non-prod profile can still be locked).
    #[serde(default)]
    pub read_only: bool,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    /// Last time this connection was opened (via DB Explorer or "Open as
    /// terminal"). Absent when never opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_opened_at: Option<DateTime<Utc>>,
    /// When true the connection is surfaced in a "Pinned" group above "Recent"
    /// regardless of recency. Defaults to false.
    #[serde(default)]
    pub pinned: bool,
}

impl Connection {
    /// True when this profile is guarded: production OR explicitly read-only.
    /// Guarded connections reject write/DDL statements unless the caller passes
    /// an explicit confirm flag.
    pub fn is_write_guarded(&self) -> bool {
        self.read_only || self.environment.is_production()
    }
}

/// A user-defined grouping of connection profiles within a workspace.
/// Sections nest into a tree via `parent_id` (None = top-level).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionSection {
    pub id: Id,
    pub workspace_id: Id,
    /// Parent section, or None for a top-level section.
    pub parent_id: Option<Id>,
    pub name: String,
    pub position: i64,
    /// Which tree this section belongs to: "connections" (the Connections page)
    /// or "db" (the Database Explorer). Keeps the two hierarchies independent.
    pub scope: String,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
}

/// A user-configured MCP (Model Context Protocol) server for a workspace.
/// Enabled servers are merged into the workspace's `.mcp.json` (alongside Otto's
/// own managed entries) when an agent session spawns there. Never auto-enabled.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServer {
    pub id: Id,
    pub workspace_id: Id,
    /// Key under `.mcp.json`'s `mcpServers` map; unique within the workspace.
    pub name: String,
    pub command: String,
    /// Command arguments, in order.
    pub args: Vec<String>,
    /// Extra environment passed to the server process — NON-secret pairs only.
    /// Secret values are stored in the macOS Keychain (see `secret_env_keys` /
    /// `secret_ref`) and resolved only when `.mcp.json` is rendered at spawn.
    pub env: std::collections::BTreeMap<String, String>,
    /// Names of env vars whose values live in the Keychain (values are never
    /// returned over REST). Shares the Control Plane's storage convention:
    /// one blob per server under ref `mcp-{id}`.
    #[serde(default)]
    pub secret_env_keys: Vec<String>,
    /// Opaque Keychain ref for this server's secret blob, when any secrets
    /// exist. Never contains a secret itself.
    #[serde(default)]
    pub secret_ref: Option<String>,
    /// Off by default: a server is only written to `.mcp.json` once enabled.
    pub enabled: bool,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Git hosting providers supported for PR workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitProviderKind {
    Github,
    Bitbucket,
    Gitlab,
}

impl GitProviderKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "github" => Some(Self::Github),
            "bitbucket" => Some(Self::Bitbucket),
            "gitlab" => Some(Self::Gitlab),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Bitbucket => "bitbucket",
            Self::Gitlab => "gitlab",
        }
    }
}

/// A stored git hosting account. Token lives in Keychain under `token_ref`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitAccount {
    pub id: Id,
    pub user_id: Id,
    pub provider: GitProviderKind,
    pub label: String,
    pub username: String,
    pub token_ref: String,
    /// Custom API base for self-hosted instances (GitLab), else None.
    pub api_base_url: Option<String>,
    /// Namespace to scope remote-repo listing: Bitbucket workspace, GitHub org,
    /// GitLab group. None means the user has not configured it yet.
    pub namespace: Option<String>,
    /// When the token expires, if known. Auto-detected where the provider
    /// exposes it (GitHub/GitLab); otherwise user-entered (Bitbucket). Drives
    /// expiry notifications. None = unknown / no expiry.
    pub token_expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Issue tracking providers supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueProviderKind {
    Jira,
    /// Linear (GraphQL API at api.linear.app; the token is an API key).
    Linear,
}

impl IssueProviderKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "jira" => Some(Self::Jira),
            "linear" => Some(Self::Linear),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Jira => "jira",
            Self::Linear => "linear",
        }
    }
}

/// A stored issue-tracking account. Token lives in Keychain under `token_ref`.
/// The DB columns are `username` (email) and `api_base_url` (base_url) to
/// mirror the git_accounts table layout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueAccount {
    pub id: Id,
    pub user_id: Id,
    pub provider: IssueProviderKind,
    pub label: String,
    /// The user's Jira account email (serialised as `email`; stored as `username`).
    pub email: String,
    /// Keychain item name holding the API token.
    #[serde(skip_serializing)]
    pub token_ref: String,
    /// The Jira instance base URL (serialised as `base_url`; stored as `api_base_url`).
    pub base_url: String,
    /// When the token expires, if known (user-entered for Jira). Drives expiry
    /// notifications. None = unknown / no expiry.
    pub token_expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// A persisted notification surfaced in the notification center. Created by the
/// credential monitor, session events, and other sources; streamed live via
/// `Event::Notification` and listed at `GET /api/v1/notifications`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notice {
    pub id: Id,
    pub created_at: DateTime<Utc>,
    pub read: bool,
    pub kind: NoticeKind,
    pub severity: NoticeSeverity,
    pub title: String,
    pub body: String,
    /// Stable key for de-duping recurring notices (e.g.
    /// `"git_account:<id>:expiry"`, `"session:<id>:exited"`). None = always new.
    pub source_key: Option<String>,
    /// Optional action the UI can offer (open URL, focus session, re-auth).
    pub action: Option<NoticeAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    Credential,
    Session,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeSeverity {
    Info,
    Warn,
    Error,
}

/// What the UI does when the user clicks a notice's action button.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NoticeAction {
    /// Open a URL in the system browser.
    OpenUrl { url: String },
    /// Focus an existing session.
    OpenSession { session_id: Id },
    /// Prompt the user to re-authenticate. `target` is e.g. "claude", "codex",
    /// `git:<account_id>`, or `issue:<account_id>`.
    Reauth { target: String },
    /// Open an in-app route (hash path without `#/`), e.g.
    /// `workflows/<wf>/runs/<run>`, `scheduled-tasks/<task>`, `loops/<loop>`,
    /// `personal-agents/<agent>/runs`. `workspace_id` names the workspace the
    /// target lives in (the UI switches to it first). Automation notices.
    OpenRoute {
        route: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<Id>,
    },
}

/// One append-only entry in the security audit log, listed (root only) at
/// `GET /api/v1/audit-log` and surfaced in the Trust & Safety Center. Written
/// best-effort by `ServerCtx::audit` at sensitive sites (login, token
/// mint/revoke, settings/network-listener changes, confirmed DB writes). Never
/// updated or deleted — treat the stream as forward-only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: Id,
    pub ts: DateTime<Utc>,
    /// Acting user; None for an unauthenticated actor (e.g. a failed login for
    /// an unknown username) or a daemon-internal caller.
    pub user_id: Option<Id>,
    /// Stable snake_case verb, e.g. `"login.success"`, `"token.mint"`.
    pub action: String,
    /// Optional subject of the action (a username, token id, connection name…).
    pub target: Option<String>,
    /// Optional action-specific context.
    pub detail: Option<Value>,
    /// Optional client IP (the real socket peer; forwarding headers untrusted).
    pub ip: Option<String>,
}

// ---------------------------------------------------------------------------
// Agent activity: per-session live trail + normalized task tracker
// ---------------------------------------------------------------------------

/// Who produced a trail entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrailSource {
    /// A human action in Otto (e.g. a note, or an injected command).
    User,
    /// The agent CLI (a tool it ran, a skill it loaded, its reply).
    Agent,
    /// Otto itself (lifecycle: session spawned, resumed, archived).
    Otto,
}

impl TrailSource {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "user" => Some(Self::User),
            "agent" => Some(Self::Agent),
            "otto" => Some(Self::Otto),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::Otto => "otto",
        }
    }
}

/// Coarse category of a trail entry — drives the UI icon and grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrailKind {
    /// Session lifecycle (started, resumed, finished, archived).
    Session,
    /// A user prompt submitted to the agent.
    Prompt,
    /// A skill was loaded/invoked.
    Skill,
    /// A shell command was run.
    Command,
    /// A generic tool call (MCP tool, Task sub-agent, …).
    Tool,
    /// A file was read/written/edited.
    File,
    /// A web fetch/search.
    Web,
    /// A change to the task tracker.
    Task,
    /// A free-form note (typically authored by a human).
    Note,
    Other,
}

impl TrailKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "session" => Some(Self::Session),
            "prompt" => Some(Self::Prompt),
            "skill" => Some(Self::Skill),
            "command" => Some(Self::Command),
            "tool" => Some(Self::Tool),
            "file" => Some(Self::File),
            "web" => Some(Self::Web),
            "task" => Some(Self::Task),
            "note" => Some(Self::Note),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Prompt => "prompt",
            Self::Skill => "skill",
            Self::Command => "command",
            Self::Tool => "tool",
            Self::File => "file",
            Self::Web => "web",
            Self::Task => "task",
            Self::Note => "note",
            Self::Other => "other",
        }
    }
}

/// Severity of a trail entry — drives row coloring and notification raising.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrailLevel {
    Info,
    Warn,
    Error,
}

impl TrailLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// One entry in a session's live activity trail.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrailEvent {
    pub id: Id,
    pub session_id: Id,
    pub workspace_id: Id,
    pub ts: DateTime<Utc>,
    pub source: TrailSource,
    pub kind: TrailKind,
    pub level: TrailLevel,
    /// One-line human summary ("$ cargo build", "Loaded skill: brainstorming").
    pub summary: String,
    /// Optional structured payload (raw tool input, etc.). `null` when absent.
    pub detail: Option<Value>,
}

/// Status of a tracked agent task — the union over provider-native states
/// (Claude TodoWrite `pending|in_progress|completed`, plus blocked/cancelled).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    Blocked,
    Cancelled,
}

impl TaskStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" | "done" => Some(Self::Completed),
            "blocked" => Some(Self::Blocked),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A compact per-session roll-up of the task tracker + trail, for the
/// multi-agent overview (sidebar chips). Built by `ActivityRepo::workspace_summary`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionActivitySummary {
    pub session_id: Id,
    pub total: i64,
    pub done: i64,
    /// Title of the first in-progress task, if any (what the agent is doing now).
    pub in_progress: Option<String>,
    /// Timestamp of the most recent trail entry, if any.
    pub last_ts: Option<DateTime<Utc>>,
}

/// One task in a session's normalized task tracker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTask {
    pub id: Id,
    pub session_id: Id,
    pub workspace_id: Id,
    /// Provider-native id when the source supplies a stable one (else `None`).
    pub ext_id: Option<String>,
    pub title: String,
    pub status: TaskStatus,
    pub position: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Who created the row: `"agent"` (the provider's plan sync — TodoWrite /
    /// TaskCreate) or `"user"` (added from the Tasks panel / Mission Control
    /// board via `POST /sessions/{id}/tasks`). User rows survive plan syncs.
    #[serde(default = "default_task_source")]
    pub source: String,
    /// Free-form detail for a board-added task (sent to the agent in the nudge).
    #[serde(default)]
    pub description: Option<String>,
    /// A user task the nudge sweep has not yet handed to the agent.
    #[serde(default)]
    pub nudge_pending: bool,
    /// When the nudge prompt was submitted to the session (user tasks only).
    #[serde(default)]
    pub nudged_at: Option<DateTime<Utc>>,
}

fn default_task_source() -> String {
    "agent".to_string()
}

/// A Jira project (key + display name) returned by the project listing endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueProject {
    pub key: String,
    pub name: String,
}

/// A brief issue summary returned by search.
///
/// The optional tail (parent, assignee, fix versions, updated) lets a raw-JQL
/// caller (release lists, epic breakdowns) group results without one
/// `get_issue` per hit; each is omitted from the JSON when Jira has no value.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IssueSummary {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub issue_type: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fix_versions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
}

/// One of the caller's assigned issues (the Focus view's "my work" list),
/// carrying parent + project context so the client can rebuild the
/// epic → story → subtask hierarchy without extra round-trips.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyWorkIssue {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub issue_type: String,
    pub url: String,
    pub project_key: String,
    pub project_name: String,
    /// Direct parent (epic for stories, story for subtasks); None at the top.
    pub parent_key: Option<String>,
    pub parent_summary: Option<String>,
    pub parent_type: Option<String>,
    pub priority: Option<String>,
    /// Raw Jira `updated` timestamp (ISO-8601); None when absent.
    pub updated_at: Option<String>,
}

/// Full issue detail returned by the single-issue fetch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueDetail {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub issue_type: String,
    pub url: String,
    pub description: String,
    pub assignee: String,
}

/// Supported messaging channel kinds for workspace integrations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Slack,
    Telegram,
    /// Inbound HTTP webhook: an external system POSTs a prompt to
    /// `/api/v1/webhooks/{workspace_id}` (authenticated by a per-webhook key)
    /// to trigger an agent session. Unlike Slack/Telegram it has no listener —
    /// it's purely request-driven — and replies are POSTed to a callback URL.
    Webhook,
}

impl Channel {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "slack" => Some(Self::Slack),
            "telegram" => Some(Self::Telegram),
            "webhook" => Some(Self::Webhook),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Slack => "slack",
            Self::Telegram => "telegram",
            Self::Webhook => "webhook",
        }
    }
}

/// A workspace integration with a messaging channel (Slack / Telegram).
/// Tokens are never exposed; `has_bot_token`/`has_app_token` indicate presence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Integration {
    pub workspace_id: Id,
    pub channel: Channel,
    pub enabled: bool,
    pub allowed_users: String,
    /// Explicit "open to everyone" opt-in: with a BLANK `allowed_users` list,
    /// every sender may drive the bot. Off ⇒ a blank list admits NOBODY (fail
    /// closed). Set by migration on integrations that predate the flag (their
    /// blank list used to mean everyone) so they keep working — loudly logged
    /// and flagged in Settings → Channels.
    #[serde(default)]
    pub open_to_all: bool,
    pub agent_reply: bool,
    pub reply_instructions: String,
    pub channel_id: String,
    /// Preferred agent CLI for this channel's sessions. Empty = use the
    /// workspace/global default agent (then "claude" as the last resort).
    pub preferred_cli: String,
    /// True when a bot token is stored in the keychain.
    pub has_bot_token: bool,
    /// True when a Slack app-level token is stored in the keychain.
    pub has_app_token: bool,
    pub updated_at: DateTime<Utc>,
}

/// A git repository registered inside a workspace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repo {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    pub path: String,
    pub remote_url: Option<String>,
    pub provider: Option<GitProviderKind>,
    pub git_account_id: Option<Id>,
    pub created_at: DateTime<Utc>,
    /// Forge discriminator computed live from `remote_url` by the git API
    /// layer (otto-state leaves it None): `"github" | "bitbucket" | "gitlab"`
    /// for supported hosts, `"unrecognized"` when a remote exists but no
    /// supported forge matches (e.g. Bitbucket Server/DC), and `null` when the
    /// repo has no remote at all.
    #[serde(default)]
    pub forge: Option<String>,
}

// ---------------------------------------------------------------------------
// PR review agents
// ---------------------------------------------------------------------------

/// Status of a PR agent review run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Running,
    Done,
    Error,
    /// The run was cancelled by a user while it was still running: its agent
    /// sessions are torn down and no further findings are persisted.
    Cancelled,
}

impl ReviewStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "error" => Some(Self::Error),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Severity of a draft review comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentSeverity {
    Info,
    Warn,
    Bug,
}

impl CommentSeverity {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "bug" => Some(Self::Bug),
            _ => None,
        }
    }

    /// Total, case-insensitive mapping from ANY reviewer/summarizer severity
    /// token (`Critical`, `HIGH`, `medium`, `blocker`, …) onto the comment
    /// scale, through [`crate::finding::FindingSeverity::normalize`]. The
    /// exact-match [`Self::parse`] collapsed every summarizer severity outside
    /// `info|warn|bug` to `info`, so a "critical" finding became a nit.
    pub fn normalize(s: &str) -> Self {
        use crate::finding::FindingSeverity;
        match FindingSeverity::normalize(s) {
            FindingSeverity::Critical | FindingSeverity::High => Self::Bug,
            FindingSeverity::Medium => Self::Warn,
            FindingSeverity::Low | FindingSeverity::Info => Self::Info,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Bug => "bug",
        }
    }
}

/// State of a draft review comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentState {
    Draft,
    Approved,
    Declined,
}

impl CommentState {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "draft" => Some(Self::Draft),
            "approved" => Some(Self::Approved),
            "declined" => Some(Self::Declined),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
            Self::Declined => "declined",
        }
    }
}

/// A single comment produced by the review agents.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: Id,
    pub review_id: Id,
    /// File path the comment refers to (None for general comments).
    pub path: Option<String>,
    /// Line number within the file (None for general comments).
    pub line: Option<u32>,
    pub severity: CommentSeverity,
    pub body: String,
    pub state: CommentState,
    /// True when the comment has been posted to the PR via the provider API.
    pub posted: bool,
    pub created_at: DateTime<Utc>,
}

/// A model and reasoning effort for one provider; empty = the provider's default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPick {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
}

impl ModelPick {
    pub fn is_empty(&self) -> bool {
        self.model.trim().is_empty() && self.effort.trim().is_empty()
    }
}

/// Configuration for one review agent lens.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ReviewAgentCfg {
    pub name: String,
    /// "claude" | "codex" | "agy" — backward-compat single provider field.
    /// Effective providers = `providers` when non-empty, else `[provider]`.
    pub provider: String,
    /// List of CLIs to run this agent on (expands to one run per entry).
    /// When empty the effective provider list is `[provider]`.
    #[serde(default)]
    pub providers: Vec<String>,
    /// Model hint: "haiku" | "sonnet" | "opus" | "" (empty = provider default).
    pub model: String,
    /// Lens prompt — what this agent looks for.
    pub prompt: String,
    /// Optional Library/bundled skill name. When non-empty, the skill's full
    /// instructional text (its `SKILL.md` body plus every `references/*.md`
    /// beside it) is resolved at review time and inlined into this agent's
    /// prompt, so every provider (claude/codex/agy/…) runs the full skill
    /// method — not only providers that have a native skill loader. Empty =
    /// nothing inlined (the `prompt` is used verbatim).
    #[serde(default)]
    pub skill: String,
    /// Reasoning effort on `provider`, beside `model` (empty = provider default).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    /// Model and effort per provider (key = provider slug); wins over
    /// `model` / `effort` on that provider.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub picks: std::collections::BTreeMap<String, ModelPick>,
}

/// How the review engine runs its lenses: one reviewer session per
/// lens × provider (`FanOut`, the default), or one ORCHESTRATOR session per
/// provider that runs every lens as its own sub-agents (`Orchestrator`).
/// Both end with the same single summarizer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    #[default]
    FanOut,
    Orchestrator,
}

impl ReviewMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewMode::FanOut => "fan_out",
            ReviewMode::Orchestrator => "orchestrator",
        }
    }
    /// Parse the wire form; anything else is `None` (callers 400 / ignore).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "fan_out" => Some(ReviewMode::FanOut),
            "orchestrator" => Some(ReviewMode::Orchestrator),
            _ => None,
        }
    }
}

/// One finding produced by a single review agent (before summarization), for
/// the expandable per-agent view in the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub path: Option<String>,
    pub line: Option<u32>,
    /// Last line of a multi-line finding (inclusive), when the agent gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// "info" | "warn" | "bug".
    pub severity: String,
    pub body: String,
    /// Lens slug that produced this finding (orchestrator mode writes one
    /// per-lens file per provider and keeps the label through the merge).
    /// Absent for fan-out reviewers and pre-field rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<String>,
}

/// Live state of one review agent during a run (stored as agents_json).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewAgentState {
    pub name: String,
    pub provider: String,
    pub model: String,
    /// "pending" | "running" | "waiting" | "done" | "error" | "skipped".
    /// "waiting" means the agent appears blocked on input (e.g. a prompt the
    /// guard couldn't auto-accept) — the user should Open it and respond.
    /// "skipped" means it failed and was NOT retried because a sibling row
    /// (same `lens`, another provider) had already finished the lens.
    pub status: String,
    /// Short preview — first ~80 chars of output, "N findings", or error msg.
    pub note: String,
    pub comment_count: u32,
    /// The live session this agent runs in (openable in the UI). None until
    /// spawned, or for the headless summarizer.
    #[serde(default)]
    pub session_id: Option<String>,
    /// This agent's own findings (before summarization). Empty until it
    /// completes; powers the per-agent expandable list.
    #[serde(default)]
    pub findings: Vec<ReviewFinding>,
    /// True on the summarizer row when its output came from the deterministic
    /// Rust-side dedupe/rank fallback (claude summarizer unavailable) rather
    /// than the claude summarizer. Rides in agents_json — no schema change;
    /// old rows deserialize to false and old readers ignore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fallback: bool,
    /// The configured reviewer (lens) this row runs — the `ReviewAgentCfg.name`
    /// it expanded from. Rows sharing a `lens` are the SAME lens on different
    /// providers; a failed one is not retried once a sibling finished (its
    /// status becomes "skipped"). Empty on the summarizer row and on rows
    /// persisted before this field existed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lens: String,
    /// Orchestrator reviewer only: the lens slugs it delegates to sub-agents
    /// (one per-lens findings file each). Persisted so a Retry re-spawns the
    /// row as the SAME orchestrator — with its sub-agent tool and per-lens
    /// file check — instead of a fan-out reviewer that cannot follow its own
    /// prompt. Empty for fan-out rows, the summarizer and pre-field rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lens_slugs: Vec<String>,
    /// The lens's own 0–10 rating of the change through its lens (10 = no
    /// concern, 0 = must not merge). On the summarizer row: the verifier's
    /// overall rating. None when the agent omitted it, and on older rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<u8>,
    /// One sentence on why that score.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub score_reason: String,
    /// The effort the agent runs with (empty = the provider's default).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    /// `session_id` names a runtime thread, not a terminal session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thread: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// Skills review (Skills Lab) — a multi-agent audit of a SKILL.md package
// ---------------------------------------------------------------------------

/// One finding from a skills review (static or agent), matching the
/// skills-reviewer rubric shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillFinding {
    /// "Critical" | "High" | "Medium" | "Low".
    pub severity: String,
    /// Machine code, e.g. "NO_EXAMPLES", "GENERIC_DESCRIPTION".
    pub code: String,
    pub title: String,
    /// File/line or quote pointing at the issue.
    pub evidence: String,
    /// Why it matters.
    pub why: String,
    /// The concrete fix.
    pub fix: String,
}

/// One scorecard row (area scored 0-5, with a note).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillScoreRow {
    pub area: String,
    pub score: u8,
    pub notes: String,
}

/// The deterministic static-analysis result (native port of the reviewer script).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillStaticReport {
    /// "Ready" | "Ready with fixes" | "Do not publish".
    pub verdict: String,
    pub average_score: f32,
    pub scorecard: Vec<SkillScoreRow>,
    pub findings: Vec<SkillFinding>,
}

/// Live state of one skills-review agent (stored as agents_json), mirroring
/// [`ReviewAgentState`] so the UI can reuse the embedded-terminal pattern.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillReviewAgent {
    pub name: String,
    pub provider: String,
    pub model: String,
    /// "pending" | "running" | "waiting" | "done" | "error".
    pub status: String,
    /// Short preview — first output line, "N findings", or error message.
    pub note: String,
    /// The live session this agent runs in (openable/embeddable in the UI).
    /// None until spawned, or for the headless summarizer row.
    #[serde(default)]
    pub session_id: Option<String>,
    /// This agent's own findings (before summarization).
    #[serde(default)]
    pub findings: Vec<SkillFinding>,
}

/// The summarizer's aggregated, deduped report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillReviewSummary {
    pub verdict: String,
    pub average_score: f32,
    pub scorecard: Vec<SkillScoreRow>,
    pub findings: Vec<SkillFinding>,
    /// Ordered, highest-leverage-first remediation steps.
    #[serde(default)]
    pub patch_plan: Vec<String>,
}

/// A skills-review run over one skill package.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillReview {
    pub id: Id,
    pub workspace_id: Id,
    pub skill_name: String,
    /// "library" | "bundled".
    pub skill_source: String,
    /// "running" | "done" | "error" | "cancelled".
    pub status: String,
    /// "static" (deterministic only) | "agents" (static + provider agents + summarizer).
    pub agent_mode: String,
    /// Extra user-supplied reviewer instructions, appended to every agent and
    /// summarizer prompt (e.g. "recent commits fix the previous review round").
    #[serde(default)]
    pub instructions: String,
    /// Live per-agent state (empty in static mode; last row is the summarizer in agents mode).
    #[serde(default)]
    pub agents: Vec<SkillReviewAgent>,
    /// The apply-fixes agent (spawned on demand after the review completes; it
    /// edits the real skill directory, unlike reviewers which see a staged copy).
    #[serde(default)]
    pub fix_agent: Option<SkillReviewAgent>,
    /// The deterministic static-analysis result (present once the run starts).
    #[serde(default)]
    pub static_report: Option<SkillStaticReport>,
    /// The summarizer's aggregated report (agents mode, when it completes).
    #[serde(default)]
    pub summary: Option<SkillReviewSummary>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A PR agent review run, together with all its draft comments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewScopeLens {
    pub name: String,
    pub reason: String,
    pub instructions: String,
}

/// Persisted preflight assessment; evidence describes inspected paths, not a quality score.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewFindingDisposition {
    pub finding_id: String,
    /// fixed | still_open | not_relevant; evidence is mandatory.
    pub disposition: String,
    pub evidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewScopePlan {
    #[serde(default)]
    pub base_sha: String,
    #[serde(default)]
    pub head_sha: String,
    pub summary: String,
    /// Agents often answer `{path, relationship}` objects for these; that
    /// must never abort the review, so any shape folds into one line each.
    #[serde(default, deserialize_with = "scope_text_list")]
    pub related_modules: Vec<String>,
    #[serde(default, deserialize_with = "scope_text_list")]
    pub risks: Vec<String>,
    pub lenses: Vec<ReviewScopeLens>,
    #[serde(default)]
    pub prior_findings: Vec<ReviewFindingDisposition>,
    #[serde(default)]
    pub verification_notes: Vec<String>,
    #[serde(default)]
    pub source: String,
    /// Run every selected lens on every configured provider (LARGE PRs).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_providers: bool,
    /// `small` | `medium` | `large` by changed lines; empty on older plans.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub size: String,
    /// Changed lines (tests included) in the reviewed diff.
    #[serde(default)]
    pub changed_lines: u64,
}

/// Deserialize a list of free-text scope entries that a model may emit as
/// strings, objects (`{path, relationship}`, `{risk, evidence}`, …) or a
/// single string. Objects become their string values joined with " — ".
fn scope_text_list<'de, D>(de: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    fn text(v: Value) -> Option<String> {
        let s = match v {
            Value::Null => return None,
            Value::String(s) => s,
            Value::Object(map) => {
                // serde_json maps iterate alphabetically; lead with the subject
                // so `{risk, evidence}` reads "risk — evidence", not backwards.
                const LEAD: [&str; 7] =
                    ["path", "file", "module", "name", "risk", "title", "summary"];
                let mut pairs: Vec<_> = map.into_iter().collect();
                pairs.sort_by_key(|(k, _)| LEAD.iter().position(|l| l == k).unwrap_or(LEAD.len()));
                pairs
                    .into_iter()
                    .filter_map(|(_, v)| text(v))
                    .collect::<Vec<_>>()
                    .join(" — ")
            }
            Value::Array(items) => items
                .into_iter()
                .filter_map(text)
                .collect::<Vec<_>>()
                .join(", "),
            other => other.to_string(),
        };
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }
    Ok(match Value::deserialize(de)? {
        Value::Array(items) => items.into_iter().filter_map(text).collect(),
        other => text(other).into_iter().collect(),
    })
}

/// A PR agent review run, together with all its draft comments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Review {
    pub id: Id,
    pub repo_id: Id,
    pub pr_number: u64,
    pub status: ReviewStatus,
    /// Error message when status == "error".
    pub error: Option<String>,
    pub comments: Vec<ReviewComment>,
    /// Live state of each configured agent (populated during the run).
    #[serde(default)]
    pub agents: Vec<ReviewAgentState>,
    pub created_at: DateTime<Utc>,
    /// Overall verdict: "approved" | "changes_requested" | "needs_review".
    /// Computed from comment severity/state after the summarizer completes.
    #[serde(default)]
    pub verdict: Option<String>,
    /// Count of bug-severity comments still in draft state (merge blocker count).
    #[serde(default)]
    pub blocker_count: Option<u32>,
    /// Short markdown summary of findings (generated by the summarizer).
    #[serde(default)]
    pub summary_md: Option<String>,
    /// Some(true) when the final comments came from the deterministic
    /// summarizer fallback (claude unavailable) — derived from the agents'
    /// `fallback` flags so the UI can badge the summary. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_fallback: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_plan: Option<ReviewScopePlan>,
    /// The branch the run compared against ("main"), when it recorded one:
    /// working-tree reviews and the reviews a workflow runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

// ===========================================================================
// Goal Loops — bounded, goal-directed multi-agent iteration engine.
// A loop runs Plan → Execute → Evaluate → Digest cycles toward a goal with
// machine-checked acceptance criteria, on an isolated git branch, until the
// goal is met or a hard limit (iterations / active time) is hit.
// ===========================================================================

/// Lifecycle status of a goal loop. The controller is the sole writer.
/// `Blocked` = the loop has stopped pending the user (an executor needs input);
/// it requires an explicit Resume (no auto-continue). `Exhausted` = a hard
/// limit was reached before the goal was met. Terminal: Succeeded/Failed/Stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalLoopStatus {
    Draft,
    Running,
    Paused,
    Blocked,
    Succeeded,
    Exhausted,
    Failed,
    Stopped,
}

impl GoalLoopStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "draft" => Some(Self::Draft),
            "running" => Some(Self::Running),
            "paused" => Some(Self::Paused),
            "blocked" => Some(Self::Blocked),
            "succeeded" => Some(Self::Succeeded),
            "exhausted" => Some(Self::Exhausted),
            "failed" => Some(Self::Failed),
            "stopped" => Some(Self::Stopped),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::Succeeded => "succeeded",
            Self::Exhausted => "exhausted",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    /// True for states the controller will never leave on its own.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Exhausted | Self::Failed | Self::Stopped
        )
    }
}

/// The phase a loop's controller is currently in. `Waiting` = an executor looks
/// blocked on input. `Done` = no phase active (between/after iterations).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalLoopPhase {
    Planning,
    Executing,
    Evaluating,
    Digesting,
    Waiting,
    Done,
}

impl GoalLoopPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Planning => "planning",
            Self::Executing => "executing",
            Self::Evaluating => "evaluating",
            Self::Digesting => "digesting",
            Self::Waiting => "waiting",
            Self::Done => "done",
        }
    }
}

/// One acceptance criterion — the loop's machine-checkable contract. When
/// `verify_kind == "command"`, `verify_cmd` is run in the worktree and exit 0
/// is treated as ground truth (overriding the evaluator's opinion).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcceptanceCriterion {
    pub id: String,
    pub text: String,
    /// How to check this criterion (a test command, a file to inspect, behavior).
    pub verify: String,
    /// "command" | "agent" | "human". Legacy "manual" means agent-assessed.
    #[serde(default = "default_verify_kind")]
    pub verify_kind: String,
    /// Shell command run in the worktree when `verify_kind == "command"`.
    #[serde(default)]
    pub verify_cmd: Option<String>,
}

fn default_verify_kind() -> String {
    "manual".to_string()
}

/// The refined, structured goal. `acceptance_criteria` are authoritative for
/// the stop decision; `success_signal` is human-facing prose only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalLoopDefinition {
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub objectives: Vec<String>,
    pub acceptance_criteria: Vec<AcceptanceCriterion>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub out_of_scope: Vec<String>,
    #[serde(default)]
    pub success_signal: String,
}

/// Hard limits, enforced at phase boundaries. `max_runtime_secs` counts ACTIVE
/// time (pausing does not refund it). `max_cost_usd` is reserved: accounting
/// is not wired and non-null limits are rejected. `per_phase_timeout_secs` wraps every agent turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalLoopLimits {
    pub max_iterations: u32,
    pub max_runtime_secs: u64,
    pub per_phase_timeout_secs: u64,
    #[serde(default)]
    pub max_cost_usd: Option<f64>,
    #[serde(default = "default_max_attempts_per_executor")]
    pub max_attempts_per_executor: u32,
}

fn default_max_attempts_per_executor() -> u32 {
    3
}

impl Default for GoalLoopLimits {
    fn default() -> Self {
        Self {
            max_iterations: 5,
            max_runtime_secs: 1800,
            per_phase_timeout_secs: 600,
            max_cost_usd: None,
            max_attempts_per_executor: 3,
        }
    }
}

/// One executor agent in the loop's lineup. v1 runs executors sequentially.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GoalLoopAgentCfg {
    pub name: String,
    /// "claude" | "codex" | "agy".
    pub provider: String,
    /// Model hint ("" = provider default).
    #[serde(default)]
    pub model: String,
    /// Appended to the executor's base prompt (extra focus/persona).
    #[serde(default)]
    pub prompt_extra: String,
}

/// A non-executor role (planner / evaluator / digester / definer) — a managed
/// agent turn with its own provider, prompt and model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GoalLoopRoleCfg {
    pub provider: String,
    #[serde(default)]
    pub model: String,
    pub prompt: String,
}

/// A bounded task DAG; dependencies are verified before a node can execute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalLoopGraph {
    pub nodes: Vec<GoalGraphNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalGraphNode {
    pub id: String,
    pub title: String,
    pub instructions: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub criterion_ids: Vec<String>,
}

/// Durable controller evidence, not a task author's completion claim.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalGraphNodeState {
    pub node_id: String,
    /// pending | running | passed | blocked
    pub status: String,
    pub iteration: u32,
    pub evidence: String,
    pub criteria: Vec<EvalCriterion>,
}

/// Full loop configuration. Sensible defaults ship so a user can launch with
/// just a goal + budget.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalLoopConfig {
    #[serde(default)]
    pub graph: Option<GoalLoopGraph>,
    /// Local commits require explicit opt-in. Push and publishing are never implicit.
    #[serde(default)]
    pub allow_commits: bool,
    #[serde(default = "default_goal_mode")]
    pub mode: String,
    #[serde(default)]
    pub source_links: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub require_review: bool,
    pub executors: Vec<GoalLoopAgentCfg>,
    pub planner: GoalLoopRoleCfg,
    pub evaluator: GoalLoopRoleCfg,
    pub digester: GoalLoopRoleCfg,
    pub definer: GoalLoopRoleCfg,
}

fn default_goal_mode() -> String {
    "build".into()
}

impl Default for GoalLoopConfig {
    fn default() -> Self {
        Self {
            graph: None,
            allow_commits: false,
            mode: default_goal_mode(),
            source_links: Vec::new(),
            skills: Vec::new(),
            require_review: false,
            executors: vec![GoalLoopAgentCfg {
                name: "Executor".to_string(),
                provider: "claude".to_string(),
                model: String::new(),
                prompt_extra: String::new(),
            }],
            planner: GoalLoopRoleCfg {
                provider: "claude".to_string(),
                model: "sonnet".to_string(),
                prompt: DEFAULT_PLANNER_PROMPT.to_string(),
            },
            evaluator: GoalLoopRoleCfg {
                provider: "claude".to_string(),
                model: "sonnet".to_string(),
                prompt: DEFAULT_EVALUATOR_PROMPT.to_string(),
            },
            digester: GoalLoopRoleCfg {
                provider: "claude".to_string(),
                model: "haiku".to_string(),
                prompt: DEFAULT_DIGESTER_PROMPT.to_string(),
            },
            definer: GoalLoopRoleCfg {
                provider: "claude".to_string(),
                model: "sonnet".to_string(),
                prompt: DEFAULT_DEFINER_PROMPT.to_string(),
            },
        }
    }
}

pub const DEFAULT_DEFINER_PROMPT: &str = "You are refining a rough goal into a precise, loop-executable spec for an autonomous coding loop working in this repository. Read the codebase as needed. Produce a goal a small team of agents can iterate toward, with acceptance criteria that are CONCRETE and ideally machine-checkable (a test command, a file/behavior to verify). Avoid vague criteria like \"works correctly\".";

pub const DEFAULT_PLANNER_PROMPT: &str = "You are the planner for one iteration of a goal loop. Given the goal, its acceptance criteria, the running context digest, and the previous iteration's evaluation (unmet criteria + feedback), produce a concrete, minimal plan for THIS iteration: what to change and why, and (if multiple executors) what each should do. Focus on closing the unmet criteria. Keep it actionable.";

pub const DEFAULT_EVALUATOR_PROMPT: &str = "You are the evaluator for a goal loop. The executors just worked in this repository (worktree). For EACH acceptance criterion decide met=true/false with concrete EVIDENCE (run the verify command, read the file, check the behavior). Be skeptical: do not mark a criterion met without evidence. Then give an overall progress_pct (0-100), a verdict (achieved only if ALL criteria are met; continue if more work remains; blocked if progress requires human input), and feedback for the next iteration.";

pub const DEFAULT_DIGESTER_PROMPT: &str = "You are the memory of a goal loop. Compress the prior context plus this iteration's plan, executor results, and evaluation into a concise running summary (a few hundred words max): what is done, the current state, what remains, key decisions, and blockers. This summary is auxiliary memory; the git worktree is the source of truth.";

/// Live state of one executor during an iteration (stored in agents_json).
/// Shape mirrors `ReviewAgentState` minus review-only fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopAgentState {
    pub name: String,
    pub provider: String,
    pub model: String,
    /// "pending" | "running" | "waiting" | "done" | "error". "waiting" means the
    /// executor looks blocked on input — Open its session to respond.
    pub status: String,
    /// Short preview / error message.
    pub note: String,
    /// The live session this executor runs in (openable). None until spawned.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Short summary of the executor's result (parsed from its result JSON).
    #[serde(default)]
    pub output_summary: Option<String>,
}

/// Per-criterion evaluation outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalCriterion {
    pub id: String,
    pub met: bool,
    #[serde(default)]
    pub evidence: String,
}

/// The evaluator's output for one iteration. The stop decision is
/// `verdict == "achieved" && all criteria met` (command-verify criteria are
/// ground-truthed by exit code, overriding the model).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalLoopEvaluation {
    pub progress_pct: u32,
    /// "achieved" | "continue" | "blocked".
    pub verdict: String,
    #[serde(default)]
    pub criteria: Vec<EvalCriterion>,
    #[serde(default)]
    pub feedback: String,
    #[serde(default)]
    pub rationale: String,
}

/// Human records are written only by authenticated checkpoint endpoints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalHumanVerification {
    pub criterion_id: String,
    pub criterion_revision: String,
    pub verified_by: Id,
    pub evidence: String,
    pub verified_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalQuestion {
    pub id: Id,
    pub question: String,
    pub answer: Option<String>,
    pub answered_by: Option<Id>,
    pub answered_at: Option<DateTime<Utc>>,
}

/// Structured durable handoff alongside the narrative digest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GoalLoopLedger {
    #[serde(default)]
    pub graph_nodes: Vec<GoalGraphNodeState>,
    /// Re-evaluate this existing iteration after explicit executor retry. Kept
    /// through pause/restart until its evaluation/digest/review decision settles.
    #[serde(default)]
    pub resume_evaluation_iteration: Option<u32>,
    #[serde(default)]
    pub verifications: Vec<GoalHumanVerification>,
    #[serde(default)]
    pub questions: Vec<GoalQuestion>,
    #[serde(default)]
    pub next_action: String,
    #[serde(default)]
    pub last_failure_signature: String,
    #[serde(default)]
    pub repeated_failures: u32,
    #[serde(default)]
    pub review_summary: String,
    #[serde(default)]
    pub review_passed: bool,
}

impl AcceptanceCriterion {
    /// Exact serialized contract, independent of evaluator prose.
    pub fn revision(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

impl GoalLoopLedger {
    pub fn verification(&self, criterion: &AcceptanceCriterion) -> Option<&GoalHumanVerification> {
        self.verifications.iter().find(|v| {
            v.criterion_id == criterion.id
                && v.criterion_revision == criterion.revision()
                && !v.evidence.trim().is_empty()
        })
    }
}

/// A goal loop run: the goal + config + live progress pointer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalLoop {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    pub repo_path: String,
    pub definition: GoalLoopDefinition,
    pub limits: GoalLoopLimits,
    pub config: GoalLoopConfig,
    pub status: GoalLoopStatus,
    pub phase: GoalLoopPhase,
    /// Immutable counter (controller-only); the iteration-cap gate basis.
    pub iterations_started: u32,
    /// Display pointer: the iteration index in flight or last completed.
    pub current_iteration: u32,
    /// Last evaluator progress score, 0..100.
    pub progress_pct: u32,
    /// Running narrative memory (secondary; the worktree is primary context).
    #[serde(default)]
    pub context_digest: String,
    #[serde(default)]
    pub ledger: GoalLoopLedger,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    /// HEAD commit captured at launch (the diff base for the loop's branch).
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// Wall-clock anchor for the current active window (None when not Running).
    #[serde(default)]
    pub run_started_at: Option<DateTime<Utc>>,
    /// Accumulated active seconds across run windows (pause does not refund).
    pub elapsed_secs: u64,
    /// Best-effort accumulated cost (lands late).
    pub cost_usd: f64,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
}

impl GoalLoop {
    /// Total active seconds so far: accumulated windows plus the current open
    /// window when Running. `now` is supplied by the caller.
    pub fn elapsed_secs_at(&self, now: DateTime<Utc>) -> u64 {
        let open = self
            .run_started_at
            .map(|s| (now - s).num_seconds().max(0) as u64)
            .unwrap_or(0);
        self.elapsed_secs + open
    }
}

/// One Plan→Execute→Evaluate→Digest cycle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalLoopIteration {
    pub id: Id,
    pub loop_id: Id,
    pub workspace_id: Id,
    /// 1-based iteration index.
    pub idx: u32,
    /// "planning" | "executing" | "evaluating" | "digesting" | "done" | "error".
    pub status: String,
    #[serde(default)]
    pub plan: String,
    #[serde(default)]
    pub agents: Vec<LoopAgentState>,
    #[serde(default)]
    pub evaluation: Option<GoalLoopEvaluation>,
    #[serde(default)]
    pub context_in: String,
    #[serde(default)]
    pub context_out: String,
    pub tokens_input: u64,
    pub tokens_output: u64,
    pub cost_usd: f64,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
}

/// One captured command run (`sh -c <cmd>`): combined output, exit code, wall
/// time. Produced by goal-loop and skill-eval verification commands.
#[derive(Debug, Clone)]
pub struct CmdRun {
    pub success: bool,
    pub exit_code: i32,
    pub output: String,
    pub duration_ms: u64,
}

/// A loop together with its iterations (the detail view payload).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalLoopDetail {
    #[serde(rename = "loop")]
    pub loop_: GoalLoop,
    pub iterations: Vec<GoalLoopIteration>,
}

// ---------------------------------------------------------------------------
// Skills Evaluator (test-and-improve a skill across scored iterations)
// ---------------------------------------------------------------------------

/// Overall lifecycle status of a skill-evaluation run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillEvalStatus {
    Running,
    Done,
    Error,
    Cancelled,
}

impl SkillEvalStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "error" => Some(Self::Error),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A single problem a validation agent found, with the concrete fix it suggests.
/// This is the unit the UI renders ("what was wrong" + "how to fix it").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalFinding {
    /// "info" | "warn" | "fail". `fail` findings fail the validation.
    pub severity: String,
    /// What is wrong or missing.
    pub issue: String,
    /// The concrete suggested fix for this issue.
    #[serde(default)]
    pub suggestion: String,
    /// Optional location/context (e.g. a file path or symbol name).
    #[serde(default)]
    pub location: Option<String>,
}

/// Live state of one validation agent (one validation × one provider) within an
/// iteration. Stored inside the iteration's `agents_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalValidationState {
    /// The validation this agent runs (e.g. "logs", "docs", "naming").
    pub validation: String,
    /// Display name, e.g. "logs · claude" when one validation fans across CLIs.
    pub name: String,
    pub provider: String,
    pub model: String,
    /// "pending" | "running" | "waiting" | "done" | "error".
    pub status: String,
    /// Short note: a preview, "N issues", or an error message.
    pub note: String,
    /// Whether the validation passed (no `fail`-severity findings).
    #[serde(default)]
    pub passed: bool,
    /// 0–100 score this validation gives the produced code/skill.
    #[serde(default)]
    pub score: f64,
    /// Live session this agent runs in (openable in the UI).
    #[serde(default)]
    pub session_id: Option<String>,
    /// The issues this validation found, each with a suggested fix.
    #[serde(default)]
    pub findings: Vec<EvalFinding>,
}

/// One iteration (round) of a skill evaluation: the skill copy used, the
/// implementation it produced, the validations' findings, a score, and the
/// improvement the improver applied to seed the next iteration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalIteration {
    pub id: Id,
    pub eval_id: Id,
    /// 1-based iteration number.
    pub iter: u32,
    /// Iteration this one's skill was derived from (None for the first).
    #[serde(default)]
    pub base_iter: Option<u32>,
    /// Name of the temporary skill copy used this iteration
    /// (e.g. `golang-feature-implementation-run-ab12-iter2`).
    pub skill_name: String,
    /// The skill content used (and tested) this iteration.
    pub skill_before: String,
    /// The improved skill content produced for the NEXT iteration (None when
    /// this is the last iteration or no improvement was made).
    #[serde(default)]
    pub skill_after: Option<String>,
    /// Provider that ran the implementation.
    pub impl_provider: String,
    /// Live implementation session (openable in the UI).
    #[serde(default)]
    pub impl_session_id: Option<String>,
    /// Short summary the implementation agent reported.
    #[serde(default)]
    pub impl_summary: String,
    /// Filesystem path of the git worktree this iteration ran in.
    #[serde(default)]
    pub worktree_path: Option<String>,
    /// "pending" | "implementing" | "validating" | "improving" | "done" | "error".
    pub status: String,
    #[serde(default)]
    pub note: String,
    /// 0–100 aggregate score for this iteration (mean of its validations).
    #[serde(default)]
    pub score: f64,
    /// Per-validation live state + findings.
    #[serde(default)]
    pub agents: Vec<EvalValidationState>,
    /// What the improver changed and why (seeds the next iteration).
    #[serde(default)]
    pub improvement_summary: String,
    /// Unified-ish diff between this iteration's skill and the improved one.
    #[serde(default)]
    pub skill_diff: String,
    /// Multi-signal score (tests, lint, diff, review, human) for this iteration's
    /// produced code. `None` until the scoring pipeline has run.
    #[serde(default)]
    pub scoring: Option<EvalScore>,
    /// Human quality rating 0–5 (None when not yet rated).
    #[serde(default)]
    pub human_rating: Option<u8>,
    #[serde(default)]
    pub human_note: String,
    #[serde(default)]
    pub human_rater: String,
    pub created_at: DateTime<Utc>,
}

/// A complete skill-evaluation run: a skill tested against a task and a set of
/// validations across one or more scored, self-improving iterations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillEval {
    pub id: Id,
    pub workspace_id: Id,
    /// The original skill's display name.
    pub source_skill: String,
    /// The task the implementation agent was asked to perform.
    pub task: String,
    /// The single CLI that performed the implementation.
    pub impl_cli: String,
    /// Number of iterations requested.
    pub target_iterations: u32,
    pub status: SkillEvalStatus,
    #[serde(default)]
    pub error: Option<String>,
    /// Final human-readable summary of the run.
    #[serde(default)]
    pub summary: String,
    /// Iteration that scored highest.
    #[serde(default)]
    pub best_iteration: Option<u32>,
    #[serde(default)]
    pub best_score: Option<f64>,
    /// All iterations, oldest first.
    #[serde(default)]
    pub iterations: Vec<EvalIteration>,
    /// The original `StartSkillEvalReq` JSON (task, validations, improver, …) so
    /// a single validation can be re-run and the run can be relaunched.
    #[serde(default)]
    pub config: Value,
    /// "generate" (agent implements the task) | "score_only" (no agent — score an
    /// existing target).
    #[serde(default)]
    pub mode: String,
    /// Golden task this run evaluates, when started from one.
    #[serde(default)]
    pub golden_task_id: Option<String>,
    /// Matrix this run is a cell of, plus the cell's dimensions.
    #[serde(default)]
    pub matrix_id: Option<String>,
    #[serde(default)]
    pub dim_provider: Option<String>,
    #[serde(default)]
    pub dim_skill: Option<String>,
    #[serde(default)]
    pub dim_prompt: Option<String>,
    /// Best iteration's composite score (0–100) — the run's headline number.
    #[serde(default)]
    pub composite_score: Option<f64>,
    /// Whether the run's winning skill was promoted to the library.
    #[serde(default)]
    pub promoted: bool,
    #[serde(default)]
    pub promoted_at: Option<String>,
    #[serde(default)]
    pub promoted_by: Option<String>,
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Eval lab — multi-signal scoring, golden tasks, matrices, promote gate
// ---------------------------------------------------------------------------

/// One scored signal (tests, lint, review) on a 0–100 scale. `ran=false` means the
/// signal was not collected (e.g. no lint command) and is excluded from the
/// composite's denominator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SignalScore {
    pub ran: bool,
    pub score: f64,
    #[serde(default)]
    pub detail: String,
}

/// The diff-quality signal: parsimony + risk of the produced change.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffScore {
    pub ran: bool,
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
    /// Count of risky files touched (migrations, lockfiles, secrets, …).
    pub risky: u32,
    pub score: f64,
    #[serde(default)]
    pub detail: String,
}

/// The human-rating signal.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HumanScore {
    pub rating: Option<u8>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub rater: String,
    pub score: f64,
}

/// Relative weights for the composite. Renormalized over the signals that ran.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoreWeights {
    pub tests: f64,
    pub lint: f64,
    pub diff: f64,
    pub review: f64,
    pub human: f64,
}

impl Default for ScoreWeights {
    fn default() -> Self {
        Self {
            tests: 0.35,
            lint: 0.10,
            diff: 0.15,
            review: 0.25,
            human: 0.15,
        }
    }
}

/// The full multi-signal score for one iteration's produced code, plus the proof
/// pack's derived status/score (the gate reads these).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EvalScore {
    pub tests: SignalScore,
    pub lint: SignalScore,
    pub diff: DiffScore,
    pub review: SignalScore,
    pub human: HumanScore,
    pub weights: ScoreWeights,
    /// Weighted mean over the signals that ran, 0–100.
    pub composite: f64,
    /// Proof pack status: missing|partial|passed|failed|waived.
    #[serde(default)]
    pub proof_status: String,
    /// Proof done-contract score 0–100.
    #[serde(default)]
    pub done_score: u8,
}

/// A reusable, per-repo evaluation task — the golden corpus an eval runs against.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoldenTask {
    pub id: Id,
    pub workspace_id: Id,
    /// Repo identity: a registered repo id, else the workspace id.
    pub repo_key: String,
    pub name: String,
    pub prompt: String,
    #[serde(default)]
    pub skill: String,
    #[serde(default)]
    pub test_cmd: String,
    #[serde(default)]
    pub lint_cmd: String,
    #[serde(default)]
    pub build_cmd: String,
    #[serde(default)]
    pub rubric: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// "manual" | "regression".
    pub origin: String,
    #[serde(default)]
    pub source_eval_id: Option<String>,
    #[serde(default)]
    pub source_iter_id: Option<String>,
    pub enabled: bool,
    pub created_by: Id,
    pub created_at: String,
    pub updated_at: String,
}

/// Whether a run's winning skill may be promoted, with the reasons if not.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromoteGate {
    pub allowed: bool,
    pub score: f64,
    pub threshold: f64,
    pub proof_status: String,
    pub require_proof: bool,
    pub score_ok: bool,
    pub proof_ok: bool,
    pub reasons: Vec<String>,
}

/// One prompt column-input of a matrix: a golden task or an inline task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatrixPrompt {
    pub label: String,
    pub task: String,
    #[serde(default)]
    pub golden_task_id: Option<String>,
}

/// One executed cell of a matrix (a single skill_eval run).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatrixCell {
    pub eval_id: Id,
    pub provider: String,
    pub skill: String,
    pub prompt: String,
    pub status: String,
    #[serde(default)]
    pub composite_score: Option<f64>,
    #[serde(default)]
    pub proof_status: String,
    #[serde(default)]
    pub best_iteration: Option<u32>,
}

/// A provider × skill × prompt comparison run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalMatrix {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub repo_key: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub providers: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub prompts: Vec<MatrixPrompt>,
    #[serde(default)]
    pub cells: Vec<MatrixCell>,
    pub created_at: String,
}

// ---------------------------------------------------------------------------
// Agent self-improvement (scheduled workspace self-reflection)
// ---------------------------------------------------------------------------

/// What kicked off an improvement run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprovementTrigger {
    Scheduled,
    Manual,
    /// The in-loop evolver: fired after a watched interaction concludes.
    Live,
}
impl ImprovementTrigger {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "scheduled" => Some(Self::Scheduled),
            "manual" => Some(Self::Manual),
            "live" => Some(Self::Live),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Manual => "manual",
            Self::Live => "live",
        }
    }
}

/// Lifecycle of an improvement run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprovementRunStatus {
    Running,
    Done,
    Skipped,
    Failed,
}
impl ImprovementRunStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "skipped" => Some(Self::Skipped),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }
}

/// What an edit targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprovementTarget {
    Skill,
    Memory,
}
impl ImprovementTarget {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "skill" => Some(Self::Skill),
            "memory" => Some(Self::Memory),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Memory => "memory",
        }
    }
}

/// Nature of the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprovementEditKind {
    Add,
    Modify,
    Remove,
}
impl ImprovementEditKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "add" => Some(Self::Add),
            "modify" => Some(Self::Modify),
            "remove" => Some(Self::Remove),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Modify => "modify",
            Self::Remove => "remove",
        }
    }
}

/// Risk classification of an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprovementRisk {
    Low,
    Structural,
}
impl ImprovementRisk {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "low" => Some(Self::Low),
            "structural" => Some(Self::Structural),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Structural => "structural",
        }
    }
}

/// Status of a single edit in the version log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprovementEditStatus {
    Pending,
    Applied,
    Rejected,
    RolledBack,
    Conflict,
}
impl ImprovementEditStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "applied" => Some(Self::Applied),
            "rejected" => Some(Self::Rejected),
            "rolled_back" => Some(Self::RolledBack),
            "conflict" => Some(Self::Conflict),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Applied => "applied",
            Self::Rejected => "rejected",
            Self::RolledBack => "rolled_back",
            Self::Conflict => "conflict",
        }
    }
}

/// Per-workspace autonomy policy for applying edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Autonomy {
    /// Low-risk auto-applies; structural queues.
    #[default]
    Tiered,
    /// Everything queues for approval.
    Propose,
    /// Everything auto-applies.
    Auto,
}
impl Autonomy {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tiered" => Some(Self::Tiered),
            "propose" => Some(Self::Propose),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Tiered => "tiered",
            Self::Propose => "propose",
            Self::Auto => "auto",
        }
    }
}

/// A self-reflection run record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImprovementRun {
    pub id: Id,
    pub workspace_id: Id,
    pub trigger: ImprovementTrigger,
    pub status: ImprovementRunStatus,
    pub summary: String,
    pub sessions_reviewed: i64,
    pub applied: i64,
    pub pending: i64,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// A single edit in the version log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImprovementEdit {
    pub id: Id,
    pub run_id: Id,
    pub workspace_id: Id,
    pub target: ImprovementTarget,
    pub target_ref: String,
    pub target_path: String,
    pub kind: ImprovementEditKind,
    pub risk: ImprovementRisk,
    pub status: ImprovementEditStatus,
    pub rationale: String,
    pub evidence: Vec<String>,
    /// File content before this edit. `None` when the file did not exist (add).
    pub before_content: Option<String>,
    /// Full file content this edit writes.
    pub after_content: String,
    pub applied_at: Option<DateTime<Utc>>,
    pub actor: Option<String>,
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// API client ("Postman" section) — workspace-scoped
// ---------------------------------------------------------------------------

/// A collection (or nested folder via `parent_id`) of saved API requests.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiCollection {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    /// Parent collection for folder nesting; None = top-level.
    pub parent_id: Option<Id>,
    pub position: i64,
    pub created_at: DateTime<Utc>,
}

/// A saved HTTP request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiRequest {
    pub id: Id,
    pub workspace_id: Id,
    pub collection_id: Option<Id>,
    pub name: String,
    pub method: String,
    pub url: String,
    /// `[{ "key", "value", "enabled" }]`
    pub headers: Value,
    /// `[{ "key", "value", "enabled" }]`
    pub query: Value,
    /// `none | json | raw | form | graphql`
    pub body_mode: String,
    pub body: String,
    /// `{ "type": "none|bearer|basic|api_key", ... }`
    pub auth: Value,
    /// Optional `ssh`-kind connection id to tunnel this request through (SOCKS5
    /// over SSH, so it egresses from the bastion's whitelisted IP). None = send
    /// directly.
    #[serde(default)]
    pub ssh_connection_id: Option<Id>,
    /// Send through a Kubernetes cluster by port-forward instead; never
    /// together with `ssh_connection_id`. None = the environment's route, if it
    /// has one (`extras.settings.send_direct` keeps the request direct).
    #[serde(default)]
    pub k8s_route: Option<crate::k8s_route::ForwardTarget>,
    /// Versioned extension object holding the once-draft-only fields:
    /// `{ v, transport, graphql_variables, docs_md, scripts:{pre,post},
    ///    settings:{timeout_ms,follow_redirects,tls_verify} }`.
    /// The UI owns the shape (like `auth`); the server validates only that it
    /// is an object and within the size cap. None = never set.
    #[serde(default)]
    pub extras: Option<Value>,
    pub position: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A named set of `{{variable}}` values applied at execute time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiEnvironment {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    /// `{ "<key>": "<value>" }` — non-secret variables only; keys listed in
    /// `secret_keys` have their values in the Keychain (`otto.api.env.<id>`)
    /// and are never returned here.
    pub variables: Value,
    /// Names of variables whose values live in the Keychain. Resolution
    /// happens server-side at execute time only.
    #[serde(default)]
    pub secret_keys: Vec<String>,
    /// The Kubernetes route of requests that choose none themselves, so one
    /// collection runs against several clusters.
    #[serde(default)]
    pub k8s_route: Option<crate::k8s_route::ForwardTarget>,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

/// One past request execution + its response snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiHistoryEntry {
    pub id: Id,
    pub workspace_id: Id,
    pub method: String,
    pub url: String,
    pub status: Option<i64>,
    pub duration_ms: Option<i64>,
    /// Snapshot of the executed request fields.
    pub request: Value,
    /// `{ status, status_text, headers, body, size_bytes, content_type }`
    pub response: Value,
    pub executed_at: DateTime<Utc>,
}

/// List metadata only; fetch ApiHistoryEntry to replay a retained request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiHistorySummary {
    pub id: Id,
    pub workspace_id: Id,
    pub method: String,
    pub url: String,
    pub status: Option<i64>,
    pub duration_ms: Option<i64>,
    pub executed_at: DateTime<Utc>,
    pub request_id: Option<String>,
    pub source: ApiHistorySourceSummary,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiHistorySourceSummary {
    pub kind: String,
    pub session_id: Option<String>,
    pub via: Option<String>,
}

/// A saved automation: an ordered sequence of saved-request executions with
/// optional per-step assertions and variable extraction (chained across steps).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiAutomation {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    /// `[{ "request_id", "assertions": [{ "kind": "status|json_path|duration_ms",
    ///   "path"?, "op": "eq|ne|contains|lt|gt", "value" }],
    ///   "extract": [{ "path", "var" }] }]`
    pub steps: Value,
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// RBAC: per-user, per-feature access ladder
// ---------------------------------------------------------------------------

/// The level of access a user holds for a given feature.
/// Variant order is significant: `None < View < Edit < Admin` (derived `Ord`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    None,
    View,
    Edit,
    Admin,
}

impl Capability {
    /// Parse from the lowercase string stored in SQLite / JSON.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "view" => Some(Self::View),
            "edit" => Some(Self::Edit),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    /// Lowercase string form stored in SQLite / JSON.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::View => "view",
            Self::Edit => "edit",
            Self::Admin => "admin",
        }
    }
}

/// A scheduled task: a recurring, workspace-scoped job that runs an agent on a
/// cadence (interval/daily/weekly), captures its final reply as a Markdown report,
/// and delivers it to a destination. v1 `kind` is `agent_prompt`. `schedule` and
/// `destination` are opaque JSON the engine/cadence interpret. `last_run_at` is the
/// scheduler cursor (advanced on run completion). `report_*` are output-only.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub kind: String,
    pub prompt: String,
    pub skill: Option<String>,
    pub provider: String,
    pub model: String,
    pub cwd: String,
    /// `{cadence:"interval"|"daily"|"weekly"|"cron", every_min, at:"HH:MM", weekday, expr}`.
    pub schedule: serde_json::Value,
    /// `{type:"none"|"slack"|"telegram"|"email"|"webhook", ...}`.
    pub destination: serde_json::Value,
    pub enabled: bool,
    // --- v2 ---
    /// IANA timezone (e.g. `Europe/London`) the daily/weekly/cron times are
    /// interpreted in. Default `UTC` (pre-v2 behaviour).
    pub timezone: String,
    /// For `kind = "workflow"`: the workflow this task launches instead of an agent.
    pub workflow_id: Option<String>,
    /// `none` (run in `cwd`) | `worktree` (run in a fresh isolated git worktree).
    pub sandbox: String,
    /// Extra agent attempts on failure (total attempts = 1 + max_retries).
    pub max_retries: i64,
    /// Deliver the report only when it meaningfully differs from the last ok run.
    pub notify_on_change: bool,
    /// For a scheduled shell only, release child processes after the shell exits successfully.
    #[serde(default)]
    pub keep_background_jobs: bool,
    /// Internal dispatch/settlement ownership; never accepted from API clients.
    #[serde(skip)]
    pub schedule_generation: i64,
    /// Internal eligibility epoch for pending dispatch; never supplied over HTTP.
    #[serde(skip)]
    pub admission_generation: i64,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub next_run_at: Option<String>,
    /// When the schedule was last (re)armed — created, resumed, or given a new
    /// cadence/timezone. The due check never looks before it (missed fires
    /// while paused are not caught up). `None` on pre-0147 rows.
    #[serde(default)]
    pub armed_at: Option<String>,
    pub created_by: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// One execution of a [`ScheduledTask`]. The `summary` is the extracted head of the
/// report; the full report lives at `report_path` (served by run id). `delivered`
/// records best-effort destination delivery. `session_id` is the visible agent
/// session the run drove (v2: every agent run is an openable session).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScheduledTaskRun {
    pub id: String,
    pub task_id: String,
    pub workspace_id: String,
    pub status: String,
    pub trigger: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub summary: String,
    pub report_path: Option<String>,
    pub report_rel: Option<String>,
    pub delivered: bool,
    pub delivery_error: Option<String>,
    pub error: Option<String>,
    pub session_id: Option<String>,
    // --- v2 ---
    /// Normalized hash of the report — backs `notify_on_change` change detection.
    pub report_hash: Option<String>,
    /// Total agent attempts made (1 + retries used).
    pub attempts: i64,
    /// Delivery was suppressed because the report didn't meaningfully change.
    pub skipped_delivery: bool,
    /// For `kind = "workflow"`: the workflow run this task launched.
    pub workflow_run_id: Option<String>,
    pub created_at: String,
}

/// A built-in scheduled-task template the UI offers to pre-fill the create form.
/// Pure data (no special engine path). Ships `ticket-followup-review` so the
/// motivating example works out of the box.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScheduledTaskPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub prompt: String,
    pub schedule: serde_json::Value,
    pub suggested_destination: serde_json::Value,
    pub skill: Option<String>,
}

/// The 30 independently-gatable product features.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    Agents,
    Connections,
    Database,
    Git,
    Issues,
    Product,
    ApiClient,
    Workflows,
    Channels,
    SkillEval,
    Skills,
    Insights,
    Usage,
    SelfImprovement,
    Context,
    Settings,
    Users,
    Canvas,
    /// Design Hall — the artifact graph (projects, artifacts, versions, links,
    /// search, signals). Granted wherever `Canvas` was (the Hall absorbs it).
    Design,
    Mcp,
    /// Scheduled Tasks — recurring agent jobs with reports + delivery.
    ScheduledTasks,
    /// Browser — in-app reader/annotate tabs + on-demand page fetch.
    Browser,
    /// AWS — account (profile) management for the AWS console module.
    /// `Admin` adds/edits/removes accounts; `View` lists them + runs probes.
    Aws,
    /// AWS S3 — bucket/object browsing + download (read-only by design).
    AwsS3,
    /// AWS SQS — queue listing/peek (`View`), send/delete/purge (`Edit`).
    AwsSqs,
    /// AWS EC2 — instance listing (`View`), start/stop/reboot (`Edit`).
    AwsEc2,
    /// AWS Athena — catalog browsing + history (`View`), execute (`Edit`).
    AwsAthena,
    /// AWS EKS — cluster listing (`View`), kubeconfig import (`Edit`).
    AwsEks,
    /// AWS RDS — DB instance listing + CloudWatch metrics (`View` only —
    /// the console has no RDS mutations).
    AwsRds,
    /// Kubernetes — cluster/context management (`Admin`), read (`View`),
    /// exec/restart/rollout/Argo actions (`Edit`).
    Kubernetes,
    /// Containers — local Docker/Kiri daemon console: read (`View`),
    /// lifecycle/exec/run/pull/prune (`Edit`), context switch & embedded runtime
    /// start/stop/restart (`Admin`).
    Containers,
    /// CI — today its one provider, Jenkins: read controllers and builds
    /// (`View`), build / abort / replay / answer inputs (`Edit`), controller
    /// management (`Admin`). Key `ci`; `jenkins` (0.7.1-rc.1) still reads.
    #[serde(alias = "jenkins")]
    Ci,
}

impl Feature {
    /// All product features in a stable iteration order.
    pub const ALL: &'static [Self] = &[
        Self::Agents,
        Self::Connections,
        Self::Database,
        Self::Git,
        Self::Issues,
        Self::Product,
        Self::ApiClient,
        Self::Workflows,
        Self::Channels,
        Self::SkillEval,
        Self::Skills,
        Self::Insights,
        Self::Usage,
        Self::SelfImprovement,
        Self::Context,
        Self::Settings,
        Self::Users,
        Self::Canvas,
        Self::Design,
        Self::Mcp,
        Self::ScheduledTasks,
        Self::Browser,
        Self::Aws,
        Self::AwsS3,
        Self::AwsSqs,
        Self::AwsEc2,
        Self::AwsAthena,
        Self::AwsEks,
        Self::AwsRds,
        Self::Kubernetes,
        Self::Containers,
        Self::Ci,
    ];

    /// Parse from the snake_case string stored in SQLite / JSON.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "agents" => Some(Self::Agents),
            "connections" => Some(Self::Connections),
            "database" => Some(Self::Database),
            "git" => Some(Self::Git),
            "issues" => Some(Self::Issues),
            "product" => Some(Self::Product),
            "api_client" => Some(Self::ApiClient),
            "workflows" => Some(Self::Workflows),
            "channels" => Some(Self::Channels),
            "skill_eval" => Some(Self::SkillEval),
            "skills" => Some(Self::Skills),
            "insights" => Some(Self::Insights),
            "usage" => Some(Self::Usage),
            "self_improvement" => Some(Self::SelfImprovement),
            "context" => Some(Self::Context),
            "settings" => Some(Self::Settings),
            "users" => Some(Self::Users),
            "canvas" => Some(Self::Canvas),
            "design" => Some(Self::Design),
            "mcp" => Some(Self::Mcp),
            "scheduled_tasks" => Some(Self::ScheduledTasks),
            "browser" => Some(Self::Browser),
            "aws" => Some(Self::Aws),
            "aws_s3" => Some(Self::AwsS3),
            "aws_sqs" => Some(Self::AwsSqs),
            "aws_ec2" => Some(Self::AwsEc2),
            "aws_athena" => Some(Self::AwsAthena),
            "aws_eks" => Some(Self::AwsEks),
            "aws_rds" => Some(Self::AwsRds),
            "kubernetes" => Some(Self::Kubernetes),
            "containers" => Some(Self::Containers),
            "ci" | "jenkins" => Some(Self::Ci),
            _ => None,
        }
    }

    /// Snake_case string form stored in SQLite / JSON.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Connections => "connections",
            Self::Database => "database",
            Self::Git => "git",
            Self::Issues => "issues",
            Self::Product => "product",
            Self::ApiClient => "api_client",
            Self::Workflows => "workflows",
            Self::Channels => "channels",
            Self::SkillEval => "skill_eval",
            Self::Skills => "skills",
            Self::Insights => "insights",
            Self::Usage => "usage",
            Self::SelfImprovement => "self_improvement",
            Self::Context => "context",
            Self::Settings => "settings",
            Self::Users => "users",
            Self::Canvas => "canvas",
            Self::Design => "design",
            Self::Mcp => "mcp",
            Self::ScheduledTasks => "scheduled_tasks",
            Self::Browser => "browser",
            Self::Aws => "aws",
            Self::AwsS3 => "aws_s3",
            Self::AwsSqs => "aws_sqs",
            Self::AwsEc2 => "aws_ec2",
            Self::AwsAthena => "aws_athena",
            Self::AwsEks => "aws_eks",
            Self::AwsRds => "aws_rds",
            Self::Kubernetes => "kubernetes",
            Self::Containers => "containers",
            Self::Ci => "ci",
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn scope_plan_accepts_object_shaped_modules_and_risks() {
        // The exact shape that made every review error with "invalid type:
        // map, expected a string" (2026-11-08/09): no lens ever ran.
        let plan: super::ReviewScopePlan = serde_json::from_str(
            r#"{"summary":"s","related_modules":[{"path":"a.go:1-9","relationship":"used by b"},"c.go"],
               "risks":[{"risk":"drift","evidence":"x.go:3"}],
               "lenses":[{"name":"Correctness review","reason":"r","instructions":"i"}]}"#,
        )
        .unwrap();
        assert_eq!(plan.related_modules, vec!["a.go:1-9 — used by b", "c.go"]);
        assert_eq!(plan.risks, vec!["drift — x.go:3"]);
        let plan: super::ReviewScopePlan =
            serde_json::from_str(r#"{"summary":"s","related_modules":"one.go","lenses":[]}"#)
                .unwrap();
        assert_eq!(plan.related_modules, vec!["one.go"]);
        assert!(plan.risks.is_empty());
    }

    /// Summarizer severities beyond `info|warn|bug` (any case) keep their
    /// weight instead of collapsing to `info`.
    #[test]
    fn comment_severity_normalize_is_total_and_case_insensitive() {
        use super::CommentSeverity as C;
        for (raw, want) in [
            ("Critical", C::Bug),
            ("HIGH", C::Bug),
            ("bug", C::Bug),
            ("blocker", C::Bug),
            ("Medium", C::Warn),
            ("warning", C::Warn),
            ("Low", C::Info),
            ("nit", C::Info),
            ("???", C::Info),
        ] {
            assert_eq!(C::normalize(raw), want, "{raw}");
        }
    }

    use super::{Capability, Feature, ReviewStatus};

    #[test]
    fn goal_loop_defaults_forbid_commits_and_keep_review_explicit() {
        let value = serde_json::to_value(super::GoalLoopConfig::default()).unwrap();
        assert_eq!(value["allow_commits"], false);
        assert_eq!(value["mode"], "build");
        assert_eq!(value["require_review"], false);
    }

    #[test]
    fn capability_orders_and_roundtrips() {
        assert!(Capability::View < Capability::Edit && Capability::Edit < Capability::Admin);
        assert_eq!(Capability::parse("edit"), Some(Capability::Edit));
        assert_eq!(Feature::parse("database"), Some(Feature::Database));
        assert_eq!(Feature::Database.as_str(), "database");
        assert_eq!(
            Feature::parse("scheduled_tasks"),
            Some(Feature::ScheduledTasks)
        );
        assert_eq!(Feature::ScheduledTasks.as_str(), "scheduled_tasks");
        assert_eq!(Feature::parse("swarm"), None);
        assert_eq!(Feature::parse("proof_pack"), None);
        assert_eq!(Feature::parse("mission_control"), None);
        assert_eq!(Feature::parse("run_with_otto"), None);
        assert_eq!(Feature::parse("browser"), Some(Feature::Browser));
        assert_eq!(Feature::Browser.as_str(), "browser");
        assert_eq!(Feature::parse("design"), Some(Feature::Design));
        assert_eq!(Feature::Design.as_str(), "design");
        for (k, f) in [
            ("aws", Feature::Aws),
            ("aws_s3", Feature::AwsS3),
            ("aws_sqs", Feature::AwsSqs),
            ("aws_ec2", Feature::AwsEc2),
            ("aws_athena", Feature::AwsAthena),
            ("aws_eks", Feature::AwsEks),
            ("aws_rds", Feature::AwsRds),
            ("kubernetes", Feature::Kubernetes),
            ("containers", Feature::Containers),
            ("ci", Feature::Ci),
        ] {
            assert_eq!(Feature::parse(k), Some(f));
            assert_eq!(f.as_str(), k);
        }
        // A grant or token saved by 0.7.1-rc.1 names the feature "jenkins".
        assert_eq!(Feature::parse("jenkins"), Some(Feature::Ci));
        let old: Feature = serde_json::from_str(r#""jenkins""#).unwrap();
        assert_eq!(old, Feature::Ci);
        assert_eq!(serde_json::to_string(&Feature::Ci).unwrap(), r#""ci""#);
    }

    #[test]
    fn review_status_cancelled_roundtrips() {
        assert_eq!(
            ReviewStatus::parse("cancelled"),
            Some(ReviewStatus::Cancelled)
        );
        assert_eq!(ReviewStatus::Cancelled.as_str(), "cancelled");
        // Existing variants unaffected.
        assert_eq!(ReviewStatus::parse("running"), Some(ReviewStatus::Running));
        assert_eq!(ReviewStatus::parse("nope"), None);
    }

    #[test]
    fn foreground_agent_detection_mirrors_the_agents_tab_filter() {
        use super::{Session, SessionKind, SessionStatus, BACKGROUND_SESSION_SOURCES};
        let session = |kind: SessionKind, meta: serde_json::Value| Session {
            id: "s1".into(),
            workspace_id: "w1".into(),
            kind,
            provider: "claude".into(),
            title: "t".into(),
            status: SessionStatus::Reconnectable,
            cwd: "/tmp".into(),
            provider_session_id: Some("psid".into()),
            connection_id: None,
            created_by: "u1".into(),
            created_at: chrono::Utc::now(),
            last_active_at: chrono::Utc::now(),
            archived: false,
            meta,
        };
        // No source at all → the user's own session → foreground.
        assert!(session(SessionKind::Agent, serde_json::json!({})).is_foreground_agent());
        // An UNKNOWN source also shows in the Agents tab (blacklist filter) → foreground.
        assert!(session(
            SessionKind::Agent,
            serde_json::json!({"source": "someday-new"})
        )
        .is_foreground_agent());
        // Every background source is excluded.
        for src in BACKGROUND_SESSION_SOURCES {
            assert!(
                !session(SessionKind::Agent, serde_json::json!({"source": src}))
                    .is_foreground_agent(),
                "{src} must classify as background"
            );
        }
        // Non-agent kinds are never foreground *agent* sessions.
        assert!(!session(SessionKind::Connection, serde_json::json!({})).is_foreground_agent());
        // Malformed meta (source not a string) reads as no source → foreground.
        assert!(
            session(SessionKind::Agent, serde_json::json!({"source": 7})).is_foreground_agent()
        );
    }

    /// Every engine that stamps a `meta.source` must be classified background —
    /// this list mirrors the actual creation sites in otto-server/otto-channels.
    /// A source missing here (and from the array) renders as a foreground agent
    /// and becomes durable, which is a bug (2026-09-01 review: pr-draft et al).
    #[test]
    fn background_sources_cover_every_engine() {
        use super::BACKGROUND_SESSION_SOURCES;
        // Sources that are NOT a background engine's session, each reviewed:
        // anything else stamped as a `"source": "<x>"` literal anywhere in the
        // workspace sources must be in BACKGROUND_SESSION_SOURCES, so a new
        // engine can't ship its sessions as durable foreground agents
        // (2026-10 review: design_assist / browser_summarize were missed).
        const NOT_BACKGROUND: &[&str] = &[
            // Deliberately listed in the Agents tab (engine-owned via
            // `work.origin`, see personal_agents_engine.rs).
            "personal_agent",
            // Embedded structured-runtime threads (`EMBEDDED_THREAD_SOURCES`
            // in agent_runtime.rs): a person opened them inside the PR or
            // connection page and is watching them there — not an engine's
            // unattended work, so never admission-gated or hidden as
            // background. Threads folds them into their own sections and the
            // runtime closes (never deletes) them after
            // `embedded_thread_auto_close_hours` idle.
            "pr-agent",
            "connection-diagnose",
            // A Connection-kind sign-in terminal, never an agent session.
            "provider-login",
            // Not session meta: canvas/excalidraw document `source`, API
            // history request origin, state-row fixtures.
            "otto",
            "automation_run",
            "agent",
            "manual",
            // A posed model's design provenance and meta (otto-media productions/pose.rs).
            "pose",
            // Connection / cluster import origins (otto-connections, otto-k8s).
            "mysql_workbench",
            "kubeconfig",
            "eks",
            // Test fixtures (incl. a case-sensitivity probe: "Review") (workflow edges, refs, foreground probes).
            "a",
            "abc",
            "b",
            "main",
            "preview",
            "gate",
            "someday-new",
            "Review",
            // Workflow-graph edge fixtures (secgate's human_approval tests).
            "implement",
            "approve",
            "approve2",
            // Antigravity (`agy`) JSONL transcript record `source` values (otto-transcript, acp_sideband).
            "MODEL",
            "SYSTEM",
            "USER_EXPLICIT",
            "CORTEX_STEP_SOURCE_MODEL",
            "CORTEX_STEP_SOURCE_SYSTEM",
            "CORTEX_STEP_SOURCE_USER_EXPLICIT",
            // IDE plugin install `source` URL test fixture (otto-ide).
            "https://example.com/plugin",
            // A workflow run's chat attachment origin (`AttachmentSource`), not a session.
            "start",
            "steer",
            // Smart mode: a model taken from the Forge library (version provenance and
            // artifact meta in otto-media's productions), not a session.
            "library",
            // Cloudflare GraphQL `firewallEventsAdaptive` test fixtures (otto-security/cloudflare.rs), not a session.
            "firewallCustom",
            "firewallManaged",
            // A Thread Flow check's origin (`ThreadFlowCheck.source`, otto-flows), not a session.
            "plan",
        ];
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates dir");
        let mut found = std::collections::BTreeMap::<String, String>::new();
        let mut stack = vec![crates.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                if path.is_dir() {
                    if name != "target" && name != "node_modules" {
                        stack.push(path);
                    }
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for lit in source_literals(&text) {
                    found
                        .entry(lit)
                        .or_insert_with(|| path.display().to_string());
                }
            }
        }
        assert!(
            found.contains_key("db_assist"),
            "the scan must see the engine call sites (found {found:?})"
        );
        for (src, file) in &found {
            assert!(
                BACKGROUND_SESSION_SOURCES.contains(&src.as_str())
                    || NOT_BACKGROUND.contains(&src.as_str()),
                "`\"source\": \"{src}\"` ({file}) is neither in BACKGROUND_SESSION_SOURCES \
                 nor reviewed as NOT_BACKGROUND — classify it"
            );
        }
        for src in [
            "design_assist",
            "browser_summarize",
            "db_assist",
            "assistant",
            "production_plan",
        ] {
            assert!(BACKGROUND_SESSION_SOURCES.contains(&src), "{src}");
        }
        assert_eq!(BACKGROUND_SESSION_SOURCES.len(), 29);
    }

    /// Every `"source": "<literal>"` / `"source":"<literal>"` in `text`.
    fn source_literals(text: &str) -> Vec<String> {
        const KEY: &str = "\"source\"";
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(i) = rest.find(KEY) {
            rest = &rest[i + KEY.len()..];
            let t = rest.trim_start();
            let Some(t) = t.strip_prefix(':') else {
                continue;
            };
            let t = t.trim_start();
            let Some(t) = t.strip_prefix('"') else {
                continue;
            };
            let Some(end) = t.find('"') else { continue };
            let lit = &t[..end];
            if !lit.is_empty()
                && lit
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                out.push(lit.to_string());
            }
        }
        out
    }
}
