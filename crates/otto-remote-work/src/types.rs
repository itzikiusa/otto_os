//! The JSON of `/remote-work/*` (docs/contracts/api.md, *Remote work*;
//! mirrored by `ui/src/lib/api/types/remoteWork.ts`).

use otto_core::Id;
use serde::{Deserialize, Serialize};

/// A file left at home, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedFile {
    pub path: String,
    pub reason: String,
}

/// `POST /remote-work/preview`: what a run would send, before anything is.
#[derive(Debug, Clone, Serialize)]
pub struct SendPreview {
    /// The repository's top folder: this is what is sent.
    pub root: String,
    pub repo_name: String,
    /// Where in it the command runs ('' = the top).
    pub subdir: String,
    pub file_count: u64,
    pub total_bytes: u64,
    /// The first files, by name (`file_count` says how many there are).
    pub files: Vec<String>,
    pub skipped: Vec<SkippedFile>,
    pub skipped_count: u64,
}

/// The short form of a [`SendPreview`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outline {
    pub root: String,
    pub subdir: String,
    pub file_count: u64,
    pub total_bytes: u64,
}

/// How busy a computer is.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Load {
    pub cores: u32,
    pub load1: Option<f64>,
    pub memory_pressure: Option<String>,
    pub ram_bytes: Option<u64>,
    pub disk_free_bytes: Option<u64>,
}

/// `GET /remote-work/worker/status`, asked by a paired computer.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerStatus {
    pub name: String,
    pub os: String,
    pub arch: String,
    pub load: Load,
    pub running: u32,
    pub queued: u32,
    pub max_jobs: u32,
    pub cpu_limit: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerState {
    Online,
    /// No answer at its address.
    Offline,
    /// It answered with another certificate: nothing was sent.
    IdentityChanged,
    /// It answered, and refuses this Mac (removed there, or turned off).
    Refused,
}

/// A computer this Mac may send work to.
#[derive(Debug, Clone, Serialize)]
pub struct Computer {
    pub id: Id,
    pub name: String,
    pub address: String,
    pub fingerprint: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub state: ComputerState,
    pub detail: Option<String>,
    pub status: Option<WorkerStatus>,
    /// The one "least busy" would pick now.
    pub least_busy: bool,
}

/// A Mac on this network that offers to run work (Bonjour).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Nearby {
    pub name: String,
    pub address: String,
    pub fingerprint: Option<String>,
    pub paired: bool,
}

/// Asking a computer to accept this Mac, seen from this Mac.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asking {
    pub id: Id,
    pub name: String,
    pub address: String,
    pub fingerprint: String,
    /// Six digits; the other Mac shows the same ones.
    pub code: String,
    pub expires_at: String,
    /// `waiting`: for the person there. `allowed`: they said yes, and the person
    /// here has not said that the codes match. `approved`: both did, and the
    /// computer is in the list. `denied | expired | failed`: it is not.
    pub status: String,
    /// The person here said that both screens show the same code.
    pub confirmed: bool,
    /// Both answers are in and acted on: too late for another one.
    #[serde(skip)]
    pub settled: bool,
    pub error: Option<String>,
    pub computer_id: Option<Id>,
}

/// A computer asking this Mac, waiting for the person here.
#[derive(Debug, Clone, Serialize)]
pub struct PendingClient {
    pub id: Id,
    pub name: String,
    pub peer_ip: String,
    pub code: String,
    pub expires_at: String,
}

/// A computer allowed to run work here.
#[derive(Debug, Clone, Serialize)]
pub struct AllowedClient {
    pub id: Id,
    pub name: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub last_ip: Option<String>,
}

/// A job another computer runs here.
#[derive(Debug, Clone, Serialize)]
pub struct HostJob {
    pub id: Id,
    pub client_name: String,
    pub repo_name: String,
    pub command: String,
    pub state: String,
    pub created_at: String,
    pub started_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderKind {
    /// The files and caches of one repository of another computer.
    #[default]
    Repository,
    /// Output and result files of the commands one computer ran here.
    Runs,
    /// What this Mac sent of one of its own repositories, kept so that the
    /// next run sends the changes only.
    Snapshot,
}

/// Disk space remote work takes on this Mac. `client_id` is '' for a snapshot,
/// `repo_key` for the runs of a computer.
#[derive(Debug, Clone, Serialize)]
pub struct HostFolder {
    pub kind: FolderKind,
    pub client_id: Id,
    pub client_name: String,
    pub repo_key: String,
    pub repo_name: String,
    pub bytes: u64,
    pub in_use: bool,
}

/// `GET /remote-work/host`: this Mac as a worker.
#[derive(Debug, Clone, Serialize)]
pub struct HostView {
    pub supported: bool,
    pub enabled: bool,
    pub can_manage: bool,
    pub max_jobs: u32,
    pub cpu_limit: u32,
    pub cores: u32,
    pub name: String,
    /// Empty while the network listener is off: nobody can reach this Mac.
    pub addresses: Vec<String>,
    pub fingerprint: Option<String>,
    pub pending: Vec<PendingClient>,
    pub clients: Vec<AllowedClient>,
    pub jobs: Vec<HostJob>,
}

/// A file a run brought back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Where a run is. `done` has an exit code, whatever it is; `lost` means Otto
/// cannot tell how it ended, and does not run it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Preparing,
    Sending,
    Queued,
    Running,
    Collecting,
    Done,
    Failed,
    Cancelled,
    Lost,
}

impl RunState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Sending => "sending",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Collecting => "collecting",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Lost => "lost",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "preparing" => Self::Preparing,
            "sending" => Self::Sending,
            "queued" => Self::Queued,
            "running" => Self::Running,
            "collecting" => Self::Collecting,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::Lost,
        }
    }

    pub fn ended(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Failed | Self::Cancelled | Self::Lost
        )
    }
}

/// A run on another computer, seen from the Mac that sent it.
#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub id: Id,
    pub by_agent: bool,
    pub computer_id: Option<Id>,
    pub computer_name: String,
    pub folder: String,
    pub repo_name: String,
    pub command: String,
    pub results: Vec<String>,
    pub state: RunState,
    pub exit_code: Option<i64>,
    pub error: Option<String>,
    pub sent_files: u64,
    pub sent_bytes: u64,
    /// What went over the network (only the changes since the last run).
    pub transfer_bytes: u64,
    pub output_bytes: u64,
    pub files: Vec<ResultFile>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// Since when the other computer does not answer; the run goes on there.
    pub reconnecting_since: Option<String>,
    pub cancelling: bool,
}

/// `POST /remote-work/runs`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRun {
    pub folder: String,
    pub command: String,
    /// A computer's id or name; none = the least busy one.
    #[serde(default)]
    pub computer: Option<String>,
    #[serde(default)]
    pub results: Vec<String>,
    /// Set by the `otto.remote_run` tool: an agent asked, a person approved.
    #[serde(default)]
    pub by_agent: bool,
    /// The top folder of the repository the person saw. The run sends nothing
    /// when `folder` belongs to another one by then.
    #[serde(default)]
    pub repository: Option<String>,
}

/// A piece of output. `data` is text: bytes that are not UTF-8 are replaced.
#[derive(Debug, Clone, Serialize)]
pub struct OutputPiece {
    pub offset: u64,
    /// Ask again from here.
    pub next: u64,
    pub total: u64,
    pub data: String,
    pub run: Run,
}

// ---- between the two computers --------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStart {
    pub name: String,
    /// SHA-256 of this side's nonce, sent before the other side shows its own.
    pub commitment: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStarted {
    pub pairing_id: Id,
    pub name: String,
    pub nonce: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairReveal {
    pub pairing_id: Id,
    pub nonce: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairRevealed {
    pub poll_secret: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairPoll {
    pub pairing_id: Id,
    pub poll_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairPolled {
    /// `waiting | approved | denied | expired`
    pub status: String,
    /// Once, with `approved`.
    pub token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoHead {
    pub head: Option<String>,
}

/// `POST /remote-work/worker/jobs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitJob {
    pub id: Id,
    pub repo: String,
    pub repo_name: String,
    pub subdir: String,
    pub commit: String,
    pub command: String,
    pub results: Vec<String>,
}

/// A job as its sender sees it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobView {
    pub id: Id,
    /// `queued | running | done | failed | cancelled | lost`
    pub state: RunState,
    pub exit_code: Option<i64>,
    pub error: Option<String>,
    pub output_bytes: u64,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub files: Vec<ResultFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobOutput {
    pub job: JobView,
    pub next: u64,
    /// Base64: the bytes as the command wrote them.
    pub data: String,
}
