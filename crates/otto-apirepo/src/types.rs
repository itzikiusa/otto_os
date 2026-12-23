//! What the `/api-client/repo` routes say. The TypeScript mirror is
//! `ui/src/lib/api/types/api-repo.ts`; the contract is `docs/contracts/api.md`.

use chrono::{DateTime, Utc};
use otto_core::Id;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Where one part of an operation was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// An OpenAPI file kept in the repository.
    RepoSpec,
    Code,
    /// The Vault documentation of the repository.
    Docs,
    /// The person accepted what an agent proposed.
    Agent,
    #[default]
    Unknown,
}

/// Where an operation was found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OpSource {
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub request: Origin,
    #[serde(default)]
    pub response: Origin,
    #[serde(default)]
    pub auth: Origin,
}

/// How sure Otto is about one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpState {
    /// Found in the code, with its body, response and login.
    Checked,
    BodyUnknown,
    ResponseUnknown,
    LoginUnknown,
    /// Written in a spec or the docs, but no route in the code was found.
    NotInCode,
    /// The route left the code; the request stays until the person deletes it.
    Removed,
}

/// One request of the collection (or of a reading under review).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpRow {
    /// `"METHOD /path/{param}"`.
    pub key: String,
    pub method: String,
    pub path: String,
    pub name: String,
    pub folder: Option<String>,
    #[serde(flatten)]
    pub source: OpSource,
    /// `"NewOrder"`; `None` when the request takes no body or it is unnamed.
    pub body: Option<String>,
    pub returns: Option<String>,
    pub state: OpState,
    /// The saved request; `None` before the collection exists, or when the
    /// person deleted it.
    pub request_id: Option<Id>,
    /// What the person changed since it was generated: `name`, `url`, …
    pub edited: Vec<String>,
    /// `added` | `changed` by the last update.
    pub last_change: Option<String>,
}

/// A route that was seen and not understood.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub file: String,
    pub line: u32,
    pub text: String,
    pub reason: String,
}

/// The documentation spec that filled gaps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocsUsed {
    pub vault: String,
    pub path: String,
}

/// What a reading found, beside its operations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    /// The OpenAPI file in the repository, when the spec came from one.
    pub spec_file: Option<String>,
    pub docs: Option<DocsUsed>,
    /// Why a Vault spec that exists was not used.
    #[serde(default)]
    pub docs_error: Option<String>,
    pub files_scanned: u32,
    /// The repository was too large to read whole.
    pub truncated: bool,
    pub needs_look: Vec<Look>,
    pub only_in_spec: Vec<String>,
    pub only_in_code: Vec<String>,
    /// Empty: the document is a valid OpenAPI document.
    pub spec_errors: Vec<String>,
    /// Empty: every example fits its schema.
    pub example_errors: Vec<String>,
    /// Example values that looked like secrets and were replaced.
    pub secrets_hidden: usize,
    /// Why something is not known, a sentence each (a library that is not on
    /// this computer).
    #[serde(default)]
    pub notes: Vec<String>,
}

/// How many operations have their body, response and login from each origin
/// (an operation counts once, under its weakest part).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OriginCounts {
    pub repo_spec: usize,
    pub code: usize,
    pub docs: usize,
    pub agent: usize,
    pub unknown: usize,
}

/// One variable the environment gets. Never a value of a secret one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedVar {
    pub name: String,
    pub secret: bool,
    /// The address found in the spec; empty when the person must fill it.
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Changed,
    /// The route left the code: its request is flagged, never deleted.
    Removed,
    /// Still in the code, but the person deleted the request.
    DeletedByYou,
}

/// One line of "what an update will do".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub key: String,
    pub kind: ChangeKind,
    pub name: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    /// Fields that get the new generated value.
    pub updates: Vec<String>,
    /// Fields the person edited, which stay as they are.
    pub keeps: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Opening,
    Docs,
    Reading,
    Checking,
    Ready,
    Failed,
    Cancelled,
}

impl Stage {
    pub fn over(self) -> bool {
        matches!(self, Stage::Ready | Stage::Failed | Stage::Cancelled)
    }
}

/// The result of a reading, for the person to look at before anything is made.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Review {
    pub branch: Option<String>,
    pub commit: Option<String>,
    /// The folder has changes that are not committed.
    pub dirty: bool,
    pub report: Report,
    pub counts: OriginCounts,
    pub operations: Vec<OpRow>,
    pub variables: Vec<PlannedVar>,
    /// Only when the job updates a collection.
    pub changes: Option<Vec<Change>>,
}

/// One reading of a repository. Kept in memory: a daemon restart forgets it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
    pub root_path: String,
    pub repo_id: Option<Id>,
    /// The collection this reading updates; `None` when it makes a new one.
    pub collection_id: Option<Id>,
    pub stage: Stage,
    /// How much of the source files is read. Only while `reading`, once they
    /// are counted; the other steps have nothing to count.
    pub percent: Option<u8>,
    pub files_done: u32,
    pub files_total: u32,
    pub started_at: DateTime<Utc>,
    pub elapsed_ms: u64,
    pub error: Option<String>,
    /// Filled when `ready`; the job list leaves it out.
    pub review: Option<Review>,
}

/// `POST …/api-client/repo/jobs`: exactly one of the three.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartJobReq {
    #[serde(default)]
    pub repo_id: Option<Id>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub collection_id: Option<Id>,
}

/// Which environment gets the variables.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentPick {
    /// Add what is missing to this one; what it already has stays.
    #[serde(default)]
    pub id: Option<Id>,
    /// Or make a new one with this name.
    #[serde(default)]
    pub name: Option<String>,
}

/// `POST …/repo/jobs/{id}/apply`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyReq {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub environment: Option<EnvironmentPick>,
    #[serde(default)]
    pub base_url: Option<String>,
    /// An update applies only these changes; absent: all but `deleted_by_you`.
    #[serde(default)]
    pub keys: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyResp {
    pub collection_id: Id,
    pub environment_id: Option<Id>,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
}

/// One row of `GET …/repo/collections`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoLink {
    pub collection_id: Id,
    pub name: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub updated_at: String,
}

/// `GET …/collections/{id}/repo`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoCollection {
    pub collection_id: Id,
    pub workspace_id: Id,
    pub collection_name: String,
    pub name: String,
    pub repo_id: Option<Id>,
    pub root_path: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    /// The folder's commit now; differs from `commit` when there is news.
    pub commit_now: Option<String>,
    pub updated_at: String,
    pub environment_id: Option<Id>,
    pub environment_name: Option<String>,
    /// Variables of that environment that still have no value.
    pub missing_vars: Vec<String>,
    pub report: Report,
    pub counts: OriginCounts,
    pub operations: Vec<OpRow>,
    pub gaps: GapsView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapsStatus {
    /// Nothing started, or the last draft was accepted or thrown away.
    Off,
    Running,
    /// A draft waits for the person.
    Draft,
    Failed,
}

/// One proposed part, checked against the code. A failing one is shown and
/// cannot be accepted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proposal {
    /// `"<key> <part>"`.
    pub id: String,
    pub key: String,
    /// `request` | `response` | `auth`.
    pub part: String,
    /// What it says, as OpenAPI: a schema, or a security requirement list.
    /// Never an example or a default: those would be made up.
    pub value: Value,
    /// The type in the code it names.
    pub type_name: Option<String>,
    /// `file:line` places the agent read it from.
    pub evidence: Vec<String>,
    /// Empty: it fits the code.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GapsView {
    pub status: GapsStatus,
    /// How many operations have something unknown an agent could look for.
    pub open: usize,
    pub session_id: Option<Id>,
    pub provider: Option<String>,
    pub error: Option<String>,
    pub proposals: Vec<Proposal>,
}

/// `POST …/repo/gaps`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartGapsReq {
    #[serde(default)]
    pub provider: Option<String>,
}

/// `POST …/repo/gaps/accept`; absent ids: every proposal that fits.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptGapsReq {
    #[serde(default)]
    pub ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TryQuery {
    pub environment_id: Id,
}

/// One request of the "try" plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TryItem {
    pub request_id: Id,
    pub name: String,
    pub method: String,
    pub url: String,
    /// The host it would be sent to.
    pub host: Option<String>,
    /// Why it will not be sent; `None`: it can be.
    pub skip: Option<String>,
}

/// `GET …/repo/try`: what would be sent, and where. Nothing is sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TryPlan {
    pub environment_id: Id,
    pub environment: String,
    pub host: Option<String>,
    /// `scheme://host[:port]`: what the person agrees to, and all that is
    /// reached. No redirect is followed.
    pub origin: Option<String>,
    /// Set: this is production, and nothing will be sent.
    pub refused: Option<String>,
    /// Set: neither the environment nor the host says whether it is
    /// production, so sending needs `confirm_unknown`.
    pub unsure: Option<String>,
    pub requests: Vec<TryItem>,
}

/// `POST …/repo/try`. `origin` is what the person was shown and agreed to.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TryReq {
    pub environment_id: Id,
    pub origin: String,
    pub request_ids: Vec<Id>,
    #[serde(default)]
    pub confirm_new_host: bool,
    /// The person ticked that this is not production.
    #[serde(default)]
    pub confirm_unknown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TryResult {
    pub request_id: Id,
    pub status: Option<u16>,
    pub duration_ms: Option<i64>,
    pub history_id: Option<Id>,
    /// Whether the answer fits the response in the spec; `None`: not checked.
    pub fits: Option<bool>,
    pub note: Option<String>,
    /// The answer was a redirect there; it was not followed.
    pub redirects_to: Option<String>,
    /// A stored secret would reach a host it was not used with before.
    pub needs_confirm: bool,
    pub error: Option<String>,
}

/// `POST …/api-client/import-openapi`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportOpenApiReq {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedRequest {
    #[serde(rename = "folderPath")]
    pub folder_path: Vec<String>,
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: Value,
    pub query: Value,
    pub body_mode: String,
    pub body: String,
    pub auth: Value,
    pub extras: Option<Value>,
}

/// What the page's file import saves (`ImportedCollection` in importers.ts).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedCollection {
    pub name: String,
    pub format: String,
    pub requests: Vec<ImportedRequest>,
}
