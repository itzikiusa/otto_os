//! API client ("Postman" section). Collection/request/environment routes are.
//!
//! Split out of `api.rs` by area (re-exported from there, so every path is
//! still `otto_core::api::*`). Mirrored by `ui/src/lib/api/types/api-client.ts`.
use super::*;
pub use crate::k8s_route::ForwardTarget;

// ---------------------------------------------------------------------------
// API client ("Postman" section). Collection/request/environment routes are
// workspace-scoped (`/workspaces/{wid}/api-client/...`), so `workspace_id`
// comes from the path, not these bodies.
// ---------------------------------------------------------------------------

pub(super) fn default_body_mode() -> String {
    "none".to_string()
}

/// `POST/PATCH /workspaces/{wid}/api-client/collections[/{id}]`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertApiCollectionReq {
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<Id>,
}

/// `POST/PATCH /workspaces/{wid}/api-client/requests[/{id}]`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertApiRequestReq {
    #[serde(default)]
    pub collection_id: Option<Id>,
    pub name: String,
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: Value,
    #[serde(default)]
    pub query: Value,
    #[serde(default = "default_body_mode")]
    pub body_mode: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub auth: Value,
    /// Optional `ssh`-kind connection id to tunnel this request through.
    #[serde(default)]
    pub ssh_connection_id: Option<Id>,
    /// Send through a Kubernetes cluster by port-forward instead. Never
    /// together with `ssh_connection_id`.
    #[serde(default)]
    pub k8s_route: Option<ForwardTarget>,
    /// Versioned extension object (scripts / docs / settings / GraphQL
    /// variables / transport). Must be a JSON object when present; capped at
    /// 256 KiB. See `ApiRequest::extras`.
    #[serde(default)]
    pub extras: Option<Value>,
    /// Use exactly these presets (names or ids) instead of those in
    /// `extras.saved`: what the agent tool sends, which knows names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presets: Option<Vec<String>>,
    /// PATCH only: the `updated_at` of the version the edit started from. When
    /// the stored request is another version: 409, nothing written. Omitted:
    /// saved whatever is stored.
    #[serde(default)]
    pub expected_updated_at: Option<DateTime<Utc>>,
}

/// `POST/PATCH /workspaces/{wid}/api-client/environments[/{id}]`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertApiEnvironmentReq {
    pub name: String,
    /// Non-secret variables. Any key also listed in `secret_keys` is stripped
    /// from the row (its value belongs in `secret_values`).
    #[serde(default)]
    pub variables: Value,
    /// Names of variables whose values are Keychain-backed. On update,
    /// OMITTED (absent / `null`) keeps the stored set and its values — only an
    /// explicit list replaces it (a key dropped from the list loses its
    /// Keychain value). On create, omitted = none.
    #[serde(default)]
    pub secret_keys: Option<Vec<String>>,
    /// WRITE-ONLY: new/changed secret values, keyed by variable name. Absent
    /// keys keep their previously stored value; values are never echoed back.
    #[serde(default)]
    pub secret_values: std::collections::BTreeMap<String, String>,
    /// Update only: `{old_name: new_name}` for renamed secret variables — the
    /// stored Keychain value moves to the new name (no retyping, nothing
    /// lost). A value sent for the new name in `secret_values` still wins.
    #[serde(default)]
    pub secret_renames: std::collections::BTreeMap<String, String>,
    /// The Kubernetes route of requests that choose none themselves. On
    /// update, absent keeps the stored one and `null` clears it.
    #[serde(
        default,
        deserialize_with = "de_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub k8s_route: Option<Option<ForwardTarget>>,
}

/// `POST /workspaces/{wid}/api-client/execute` — run a request through the
/// daemon. `{{var}}` placeholders are substituted from `environment_id` (or the
/// workspace's active environment when absent). The run is recorded in history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteApiReq {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: Value,
    #[serde(default)]
    pub query: Value,
    #[serde(default = "default_body_mode")]
    pub body_mode: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub auth: Value,
    /// A saved login by id: replaces `auth`. Its secrets are held to the hosts
    /// a person let them go to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_auth: Option<Id>,
    #[serde(default)]
    pub environment_id: Option<Id>,
    /// Per-request execution settings (timeout, redirects, TLS verification).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub follow_redirects: Option<bool>,
    #[serde(default)]
    pub verify_ssl: Option<bool>,
    #[serde(default)]
    pub vars: Option<Value>,
    /// Optional `ssh`-kind connection id: route this request through a SOCKS5
    /// tunnel over that SSH bastion (for IP-whitelisted upstreams). None =
    /// send directly.
    #[serde(default)]
    pub ssh_connection_id: Option<Id>,
    /// Send through a Kubernetes cluster: Otto port-forwards to this target and
    /// connects there, keeping the URL's host for the Host header and the TLS
    /// name check. Never together with `ssh_connection_id`. None = the
    /// environment's route, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k8s_route: Option<ForwardTarget>,
    /// The person chose Direct: ignore the environment's route.
    #[serde(default)]
    pub send_direct: bool,
    /// A changing request through a cluster marked production: the target's
    /// name, typed by a person. Without it the send is refused with `409
    /// needs_confirm=k8s_prod`. An agent's credential can never confirm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_target: Option<String>,
    /// Confirms sending a stored secret to a host it isn't bound to (a
    /// `$secret` marker is bound to its owning saved request's host; an
    /// environment secret to the hosts of the workspace's human-authored saved
    /// requests). Without it such a send is refused with `409
    /// needs_confirm=new_host`. Honoured only for a person's credential —
    /// agent callers can never self-confirm.
    #[serde(default)]
    pub confirm_new_host: bool,
    /// An agent's IDE debug request (`otto.ui_ide_debug_request`) the person
    /// confirmed, naming that agent session. The URL must be on this Mac
    /// (localhost / 127.0.0.0/8 / `[::1]`); a PERSON's credential may then reach
    /// it for this one call without the workspace's `allow_local`. The send
    /// counts as that agent's: no new-host self-confirm, the response scrubbed
    /// of resolved secrets, history attributed to the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_session_id: Option<Id>,
}

/// Response of `POST .../api-client/execute`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiResponse {
    pub status: u16,
    pub status_text: String,
    /// `[{ "key", "value" }]`
    pub headers: Value,
    /// UTF-8 (lossy) body for display, truncated to a display cap when large.
    pub body: String,
    /// Full response bytes, base64-encoded — only for `image/*` bodies up to
    /// 5 MiB (the inline preview). Empty otherwise: an exact UTF-8 `body` is
    /// already the whole payload, and anything else is downloaded through
    /// `body_id`. Empty when the response is `too_large`.
    #[serde(default)]
    pub body_base64: String,
    /// Handle for `GET /workspaces/{wid}/api-client/responses/{body_id}/raw`
    /// (the full bytes, for "Save to disk") when neither `body` nor
    /// `body_base64` carries them — a truncated or non-UTF-8 body. Held in a
    /// bounded daemon-side cache (10 min, per user); absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_id: Option<String>,
    /// `body` was cut to the display cap (full bytes via `body_id`).
    #[serde(default)]
    pub truncated: bool,
    /// Body exceeded the inline cap: neither `body` nor `body_base64` is set.
    #[serde(default)]
    pub too_large: bool,
    pub duration_ms: i64,
    pub size_bytes: i64,
    pub content_type: Option<String>,
    /// Per-phase trace of the request lifecycle (resolved request, TTFB,
    /// download, redirects, completion) for the response "Trace" tab.
    #[serde(default)]
    pub trace: Vec<TraceStep>,
}

/// One step in a request's execution trace (see [`ApiResponse::trace`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceStep {
    pub label: String,
    pub detail: String,
    /// Duration of this phase in milliseconds, when measured.
    #[serde(default)]
    pub ms: Option<i64>,
    /// One of: info | timing | redirect | success | error (UI styling hint).
    #[serde(default)]
    pub level: String,
}

/// `POST /api-client/import-curl` — parse a curl command into request fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportCurlReq {
    pub curl: String,
}

/// Parsed request fields from a curl command (drop into a request form).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedCurl {
    pub method: String,
    pub url: String,
    pub headers: Value,
    pub query: Value,
    pub body_mode: String,
    pub body: String,
    pub auth: Value,
}

/// `POST/PATCH /workspaces/{wid}/api-client/automations[/{id}]`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertApiAutomationReq {
    pub name: String,
    #[serde(default)]
    pub steps: Value,
}

/// One step's result in an automation run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiRunStepResult {
    pub request_id: Id,
    pub name: String,
    pub status: Option<u16>,
    pub duration_ms: i64,
    /// True when the request succeeded AND every assertion passed.
    pub ok: bool,
    /// `[{ "desc", "passed" }]`
    pub assertions: Value,
    pub error: Option<String>,
    /// The first 2 KiB of the response body; kept only for a Thread Flow
    /// check's run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_excerpt: Option<String>,
}

/// One request a Thread Flow `api` check plans, run as one automation step:
/// `url` may use `{{base_url}}`; `assertions` and `extract` keep the
/// automation step's shape, and an extracted variable feeds later requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiPlannedRequest {
    pub name: String,
    #[serde(default = "get_method")]
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    /// A string is sent raw; any other JSON value is sent as JSON.
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub assertions: Vec<ApiStepAssertion>,
    #[serde(default)]
    pub extract: Vec<ApiStepExtract>,
}

fn get_method() -> String {
    "GET".into()
}

/// An automation step assertion: `kind` `status`, `json_path` (with `path`)
/// or `duration_ms`; `op` `eq`, `ne`, `contains`, `lt` or `gt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiStepAssertion {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default = "eq_op")]
    pub op: String,
    #[serde(default)]
    pub value: Value,
}

fn eq_op() -> String {
    "eq".into()
}

/// Save a response value into `{{var}}`: `path` is a JSON path, `status` or
/// `header:<name>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiStepExtract {
    pub path: String,
    pub var: String,
}

/// `POST /workspaces/{wid}/api-client/automations/{id}/run` → run report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiRunResult {
    pub automation_id: Id,
    pub steps: Vec<ApiRunStepResult>,
    /// True when every step was `ok`.
    pub passed: bool,
}

/// Run options. Dataset rows overlay the chosen environment independently;
/// values remain in memory and are never included in the persisted snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StartApiAutomationRunReq {
    #[serde(default)]
    pub environment_id: Option<Id>,
    #[serde(default)]
    pub stop_on_failure: bool,
    #[serde(default)]
    pub dataset: Vec<serde_json::Map<String, Value>>,
    /// Message connections a person confirmed for this run: production ones
    /// (and read-only Kafka clusters) refuse a step otherwise. Without them
    /// the start answers `409 needs_confirm=message`; an agent can't confirm.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirm_messages: Vec<Id>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiAutomationRun {
    pub id: Id,
    pub workspace_id: Id,
    pub automation_id: Id,
    pub environment_id: Option<Id>,
    pub created_by: Id,
    /// running | passed | failed | cancelled | interrupted
    pub status: String,
    pub created_at: String,
    pub finished_at: Option<String>,
    pub stop_on_failure: bool,
    pub dataset_rows: usize,
    /// Redacted, ordered request/step metadata as it was when this run started.
    pub snapshot: Value,
    pub report: ApiRunResult,
    /// Dataset row index (zero based) for each result in report.steps.
    pub result_rows: Vec<usize>,
    /// Stable identifiers for completed step executions, parallel to report.steps.
    #[serde(default)]
    pub result_ids: Vec<Id>,
    pub error: Option<String>,
    /// Completed step count — set on run-LIST rows, which omit `report.steps`
    /// (perf F2); absent on a single-run read, where `report.steps` is whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_total: Option<usize>,
    /// How many of those steps passed (list rows only, like `steps_total`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_passed: Option<usize>,
}

/// `GET /workspaces/{wid}/api-client/overview` — the agent-facing discovery view.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiOverview {
    /// Saved collection tree, without request contents.
    pub collections: Vec<ApiOverviewCollection>,
    /// Saved requests in a compact, secret-free shape.
    pub requests: Vec<ApiOverviewRequest>,
    /// Environments with secret values omitted or masked.
    pub environments: Vec<ApiOverviewEnvironment>,
    /// Saved automations in a compact shape.
    pub automations: Vec<ApiOverviewAutomation>,
    /// Saved logins, header groups and scripts by name.
    #[serde(default)]
    pub saved_parts: Vec<ApiOverviewSavedPart>,
}

/// One saved part in the overview: name only. Its id goes into a request's
/// `extras.saved`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiOverviewSavedPart {
    pub id: Id,
    pub kind: ApiSavedKind,
    pub name: String,
}

/// What a saved part holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiSavedKind {
    Auth,
    Headers,
    Script,
}

impl ApiSavedKind {
    /// As stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Headers => "headers",
            Self::Script => "script",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Auth, Self::Headers, Self::Script]
            .into_iter()
            .find(|kind| kind.as_str() == s)
    }
}

/// The language of a script: `extras.scripts.pre_lang` / `post_lang` of a
/// request and `lang` of a saved script. Absent is `js`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptLang {
    #[default]
    Js,
    Python,
    Shell,
    Go,
    Java,
    Rust,
}

impl ScriptLang {
    pub const ALL: [Self; 6] = [
        Self::Js,
        Self::Python,
        Self::Shell,
        Self::Go,
        Self::Java,
        Self::Rust,
    ];

    /// As stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Js => "js",
            Self::Python => "python",
            Self::Shell => "shell",
            Self::Go => "go",
            Self::Java => "java",
            Self::Rust => "rust",
        }
    }

    /// The stored member (`null`: absent); the error names what it can be.
    pub fn of(value: &Value) -> Result<Self, String> {
        let text = match value {
            Value::Null => return Ok(Self::Js),
            other => other.as_str().unwrap_or(""),
        };
        let known = Self::ALL.into_iter().find(|lang| lang.as_str() == text);
        known.ok_or_else(|| {
            let all = Self::ALL.map(Self::as_str).join(", ");
            format!("the language of a script is one of {all}")
        })
    }
}

/// A login, a group of headers or a script saved for use in many requests
/// (`…/api-client/saved-parts`). A request points at it from `extras.saved`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiSavedPart {
    pub id: Id,
    /// Origin workspace; the list is app-wide, as collections are.
    pub workspace_id: Id,
    pub kind: ApiSavedKind,
    pub name: String,
    /// `{auth}`, `{headers}` or `{code, lang?}`. A login's secret members are
    /// `$secret` markers, their values in the Keychain.
    pub data: Value,
    /// Requests the caller may see that use it.
    #[serde(default)]
    pub used_by: i64,
    /// A login's: the hosts a person let its secret go to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// A login whose secret nobody entered yet; a send with it stops.
    #[serde(default)]
    pub needs_key: bool,
    /// Made or last changed by an agent.
    #[serde(default)]
    pub by_agent: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `POST …/saved-parts` (`kind`, `name` and `data` needed) and `PATCH` (an
/// absent member stays).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpsertApiSavedPartReq {
    /// Fixed once saved.
    #[serde(default)]
    pub kind: Option<ApiSavedKind>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub data: Option<Value>,
    /// PATCH by a person: keep only these hosts. A new one is added by
    /// confirming a send to it, never here.
    #[serde(default)]
    pub hosts: Option<Vec<String>>,
    /// PATCH: `data` holds only the members that change (of a login, those
    /// inside `auth`).
    #[serde(default)]
    pub merge: bool,
    /// PATCH: the `updated_at` the edit started from; 409 when it is another.
    #[serde(default)]
    pub expected_updated_at: Option<DateTime<Utc>>,
}

/// `POST …/saved-parts/{id}/use`: put a part on many requests, or take it off.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UseApiSavedPartReq {
    /// Every request in this collection and its folders.
    #[serde(default)]
    pub collection_id: Option<Id>,
    #[serde(default)]
    pub request_ids: Vec<Id>,
    /// A script's: `pre` (before sending, the default) or `post`.
    #[serde(default)]
    pub slot: Option<String>,
    /// Take it off instead.
    #[serde(default)]
    pub remove: bool,
    /// A login: also where the request has another one.
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UseApiSavedPartResp {
    pub changed: Vec<ApiSavedPartUse>,
    pub skipped: Vec<ApiSavedPartSkip>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiSavedPartSkip {
    pub id: Id,
    pub name: String,
    pub reason: String,
}

/// `GET …/saved-parts/{id}/uses`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApiSavedPartUses {
    pub requests: Vec<ApiSavedPartUse>,
    /// Further requests, in workspaces the caller doesn't see.
    pub hidden: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiSavedPartUse {
    pub id: Id,
    pub name: String,
}

/// One collection in the agent-facing API-client overview.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiOverviewCollection {
    /// Collection id.
    pub id: Id,
    /// Human-authored collection name.
    pub name: String,
    /// Parent collection for folder nesting; None = top-level.
    pub parent_id: Option<Id>,
}

/// One saved request in the agent-facing API-client overview.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiOverviewRequest {
    /// Saved request id.
    pub id: Id,
    /// Human-authored request name.
    pub name: String,
    /// HTTP method as saved.
    pub method: String,
    /// URL template as saved — `{{var}}` placeholders are not substituted.
    pub url: String,
    /// Parent collection, when assigned.
    pub collection_id: Option<Id>,
    /// `auth.type` (`none|bearer|basic|api_key|oauth2|jwt`), of the saved
    /// login when the request uses one; never a value.
    pub auth_type: String,
    /// Whether execution uses an SSH connection.
    pub has_ssh: bool,
    /// Whether the request itself goes through a Kubernetes cluster.
    #[serde(default)]
    pub has_k8s: bool,
    /// True when `extras.agent` is set (created/edited through an agent session).
    pub agent_authored: bool,
    /// Last saved timestamp.
    pub updated_at: DateTime<Utc>,
    /// Sort position within its collection (the UI tree orders by it).
    #[serde(default)]
    pub position: i64,
}

/// One environment in the agent-facing API-client overview.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiOverviewEnvironment {
    /// Environment id.
    pub id: Id,
    /// Human-authored environment name.
    pub name: String,
    /// Whether this is the workspace's active environment.
    pub is_active: bool,
    /// Non-secret variables; values whose key is secret-shaped are masked `***`.
    pub variables: Value,
    /// Names of Keychain-backed variables; never their values.
    pub secret_keys: Vec<String>,
}

/// One automation in the agent-facing API-client overview.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiOverviewAutomation {
    /// Automation id.
    pub id: Id,
    /// Human-authored automation name.
    pub name: String,
    /// Number of saved request steps.
    pub steps: usize,
}

/// `POST /workspaces/{wid}/api-client/requests/{id}/execute`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSavedRequestReq {
    /// Explicit environment; None uses the active environment.
    #[serde(default)]
    pub environment_id: Option<Id>,
    /// Runtime variable overrides; string values must not contain `{{`.
    #[serde(default)]
    pub vars: Option<Value>,
    /// Execution timeout, clamped to 1..=60000 milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Required for methods other than GET, HEAD, and OPTIONS.
    #[serde(default)]
    pub confirm: bool,
    /// Required for an agent-authored request targeting an unknown host.
    #[serde(default)]
    pub confirm_new_host: bool,
    /// Response shape: `full` (default) or `agent`.
    #[serde(default)]
    pub shape: Option<String>,
    /// Decode safe JWT timing/issuer/audience claims; defaults to true.
    #[serde(default)]
    pub decode_jwt: Option<bool>,
}

/// Secret-free description of the saved request that was resolved and sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiResolvedRequest {
    /// Final HTTP method after the pre-request script.
    pub method: String,
    /// Substituted URL with every resolved secret string replaced by `***`.
    pub url: String,
    /// Selected environment id, when any.
    pub environment_id: Option<Id>,
    /// Selected environment name, when any.
    pub environment: Option<String>,
    /// Names of resolved secrets (environment keys and auth members), never values.
    pub secrets_used: Vec<String>,
}

/// Result of executing one saved API-client request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSavedRequestResp {
    /// Persisted API history entry id.
    pub history_id: Id,
    /// Saved request id.
    pub request_id: Id,
    /// Saved request name.
    pub name: String,
    /// Scrubbed upstream response.
    pub response: ApiResponse,
    /// Secret-free resolved request metadata.
    pub resolved: ApiResolvedRequest,
    /// Safe JWT claims keyed by JSON pointer or `text#n`; never tokens/signatures.
    #[serde(default)]
    pub jwt_claims: Option<Value>,
    /// Non-fatal post-response script errors.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Post-response script test results as `[{desc,passed}]`.
    #[serde(default)]
    pub script_tests: Value,
}

// ---------------------------------------------------------------------------
// API client storage gauge (perf N2)
// ---------------------------------------------------------------------------

/// `GET /workspaces/{wid}/api-client/storage`: how much the workspace's API
/// history and automation run reports hold. Counts and byte sizes only —
/// retention stays opt-in; the History list uses this to offer presets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiClientStorage {
    /// `api_history` rows.
    pub history_rows: i64,
    /// Stored bytes of those rows' request + response snapshots.
    pub history_bytes: i64,
    /// `api_automation_runs` rows (all automations).
    pub run_rows: i64,
    /// Step results recorded across those runs.
    pub step_rows: i64,
    /// Stored bytes of the run headers + step results.
    pub run_bytes: i64,
    /// The largest run count held by any one automation.
    pub max_runs_per_automation: i64,
}
