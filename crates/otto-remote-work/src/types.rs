//! The JSON of `/remote-work/*` (docs/contracts/api.md, *Remote work*;
//! mirrored by `ui/src/lib/api/types/remoteWork.ts`).

use otto_core::Id;
use otto_screen_link::desktop::Permissions;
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

/// Whether a Mac can be controlled now, by the one that asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", from = "String")]
pub enum ControlState {
    Ready,
    /// Ready, and its screen is locked: it wants its password first.
    Locked,
    /// Another computer controls it.
    InUse,
    /// The person there pressed Stop.
    Stopped,
    /// Otto's app does not run there; it is opened when someone asks.
    NoApp,
    /// macOS does not let Otto show the screen there.
    NoCapture,
    Off,
}

impl From<String> for ControlState {
    /// A state this Otto does not know must not make the whole answer unreadable.
    fn from(s: String) -> Self {
        match s.as_str() {
            "ready" => Self::Ready,
            "locked" => Self::Locked,
            "in_use" => Self::InUse,
            "stopped" => Self::Stopped,
            "no_app" => Self::NoApp,
            "no_capture" => Self::NoCapture,
            _ => Self::Off,
        }
    }
}

/// What a computer may do with the screen of the one it asks. When it is not
/// `allowed`, the rest says no more than whether this is turned on there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputerControl {
    pub allowed: bool,
    pub state: ControlState,
    #[serde(default)]
    pub used_by: Option<String>,
    /// macOS there allows the screen, not the mouse and keyboard.
    #[serde(default)]
    pub view_only: bool,
    #[serde(default)]
    pub screens: u32,
}

/// The whole answer of `GET /remote-work/worker/status`. `control` is missing
/// when the other Otto is older than this.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusAnswer {
    #[serde(flatten)]
    pub work: WorkerStatus,
    #[serde(default)]
    pub control: Option<ComputerControl>,
    /// Every address it has, for when this one stops working. None: older Otto.
    #[serde(default)]
    pub addresses: Option<Vec<String>>,
}

/// How a computer is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetPath {
    Local,
    Direct,
    /// Through a relay of Tailscale: it works, with more delay.
    Relayed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerState {
    Online,
    /// No answer at its address.
    Offline,
    /// It answered with another certificate: nothing was sent.
    IdentityChanged,
    /// It answered, and does not know this Mac any more (removed there).
    Refused,
}

/// A computer this Mac may send work to.
#[derive(Debug, Clone, Serialize)]
pub struct Computer {
    pub id: Id,
    pub name: String,
    /// The one the person gave.
    pub address: String,
    /// All that it is known by, that one first.
    pub addresses: Vec<String>,
    pub fingerprint: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub state: ComputerState,
    pub detail: Option<String>,
    pub status: Option<WorkerStatus>,
    /// The one "least busy" would pick now.
    pub least_busy: bool,
    /// None while it does not answer, and when its Otto is older.
    pub control: Option<ComputerControl>,
    pub path: Option<NetPath>,
}

/// A Mac on this network that runs work or may be controlled (Bonjour), or one in
/// the tailnet whose Otto answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Nearby {
    pub name: String,
    /// The best one now.
    pub address: String,
    /// All it was found at, that one first.
    pub addresses: Vec<String>,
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

/// A computer with a right here: to run commands, to control this Mac, or both.
#[derive(Debug, Clone, Serialize)]
pub struct AllowedClient {
    pub id: Id,
    pub name: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub last_ip: Option<String>,
    pub can_work: bool,
    pub can_control: bool,
}

/// `GET /remote-work/host/apps`: an app on this Mac, to choose what others see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostApp {
    /// Its bundle id.
    pub id: String,
    pub name: String,
}

/// Who controls this Mac now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlSession {
    pub client_id: Id,
    pub client_name: String,
    pub since: String,
}

/// This Mac as one that others control.
#[derive(Debug, Clone, Serialize)]
pub struct ControlView {
    pub enabled: bool,
    /// Bundle ids of the only apps on view; None = every screen and app.
    pub apps: Option<Vec<String>>,
    /// Lock this Mac again after a session that unlocked it.
    pub relock: bool,
    /// Something else than Otto wrote these settings: `enabled` is off until a
    /// person here turns it on again.
    pub changed_outside: bool,
    /// The Keychain does not answer, so nobody can tell: nobody gets in.
    pub no_keychain: bool,
    pub app_running: bool,
    pub permissions: Option<Permissions>,
    /// The network listener serves: others can reach this Mac.
    pub reachable: bool,
    /// It is turned on, and starts with the next start of Otto.
    pub restart_needed: bool,
    /// The person here pressed Stop.
    pub stopped: bool,
    pub session: Option<ControlSession>,
}

/// `POST /remote-work/computers/{id}/screen`: this Mac views and controls that
/// one. The key is not in it: it goes to the app, never to a web view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScreenSession {
    pub session: Id,
    pub computer_id: Id,
    pub name: String,
    pub view_only: bool,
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
    pub control: ControlView,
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
    /// With the token: every address of the Mac that answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
}

/// `POST /remote-work/worker/screen`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenAsk {
    pub protocol: u32,
    /// End the session of another computer, if there is one.
    #[serde(default)]
    pub take_over: bool,
}

/// The answer: where the app there listens, and the key of this one session.
#[derive(Clone, Serialize, Deserialize)]
pub struct ScreenOpened {
    pub session: Id,
    pub key: String,
    pub port: u16,
    pub name: String,
    pub view_only: bool,
}

/// The key never reaches a log.
impl std::fmt::Debug for ScreenOpened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ScreenOpened({} on {})", self.session, self.name)
    }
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
