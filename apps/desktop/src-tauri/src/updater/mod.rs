//! Updates for release builds: check the manifest (60 s after launch, every
//! 30 min, and on Otto ▸ Check for Updates…), download + minisign-verify (the
//! version is part of the signed comment), stage and
//! codesign-check the bundle, then — only when the person clicks Restart —
//! hand over to the detached finisher and quit. "Install updates
//! automatically" only downloads and stages; nothing restarts unattended.
//! A check reads GitHub's latest release, which is never a pre-release; with
//! "Include release candidates" it reads the newest release of any kind.
//!
//! The SPA drives it through the `update_*` commands and listens to
//! [`EVENT`] (the whole [`UpdateState`] on every change). A source build
//! (deploy.sh or a plain Cargo build) never fetches anything.

mod fetch;
mod finish;
mod policy;
mod readiness;
mod stage;
#[cfg(test)]
mod testkit;
mod verify;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::native::AppHandle;
use serde::{Deserialize, Serialize};
mod manifest;
use manifest::Update;
use tokio::sync::Notify;

#[allow(unused_imports)]
pub use fetch::DiskHeadroomReport;
pub use finish::LastResult;
#[allow(unused_imports)]
pub use policy::{
    BackgroundFailureHistory, BandwidthCap, DeferralReason, PluginCompatibilityReport,
    ReleaseNoteItem, RestartDeferral,
};
#[allow(unused_imports)]
pub use readiness::{
    ActiveWorkItem, CheckpointManifest, ReadinessInventory, WorkDisposition, WorkKind,
};
#[allow(unused_imports)]
pub use stage::SpaceRequirementBreakdown;
#[allow(unused_imports)]
pub use verify::{UpgradeVerification, EXPECTED_API_VERSION};

pub const EVENT: &str = "otto://update";
pub const MENU_ID: &str = "check-updates";
/// Otto ▸ Restart to Update to <version>, present only while an update is staged.
pub const RESTART_MENU_ID: &str = "restart-update";
/// System-wide Applications install path (`~/Applications/Otto.app` is also supported).
const INSTALL_PATH: &str = "/Applications/Otto.app";
const META_URL: &str = "http://127.0.0.1:7700/api/v1/meta";
const HEALTH_URL: &str = "http://127.0.0.1:7700/api/v1/health";
const FIRST_CHECK: Duration = Duration::from_secs(60);
/// A check is one small manifest read; a busy updater (downloading, restarting)
/// skips the tick, while a staged updater checks for an even newer release.
const EVERY: Duration = Duration::from_secs(30 * 60);
/// Cap the quick pre-restart check so an offline or slow network never stalls
/// installing an already-staged bundle.
const PRE_RESTART_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Staged,
    Restarting,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Release,
    #[default]
    Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// No connection to GitHub.
    Offline,
    /// This copy can't install (location / permissions) — see `blocked`.
    Blocked,
    /// Not enough free disk space.
    Disk,
    /// A signature, identity, version or archive check failed.
    Verify,
    Failed,
}

/// A release newer than the bundle already staged on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewerUpdate {
    pub version: String,
    pub notes: Option<String>,
    /// RFC 3339.
    pub date: Option<String>,
    /// Archive bytes, when the manifest says.
    pub size: Option<u64>,
    pub release_url: Option<String>,
}

/// Everything the UI shows; sent whole with every [`EVENT`].
#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateState {
    pub phase: Phase,
    pub channel: Channel,
    pub current: String,
    pub version: Option<String>,
    pub notes: Option<String>,
    /// RFC 3339.
    pub date: Option<String>,
    /// Archive bytes, when the manifest or the download says.
    pub size: Option<u64>,
    pub received: u64,
    pub error: Option<String>,
    pub error_kind: Option<ErrorKind>,
    /// Why this copy can't install updates (None = it can).
    pub blocked: Option<String>,
    pub skipped: Option<String>,
    pub auto_install: bool,
    /// Release candidates are offered too.
    pub prereleases: bool,
    /// Unix seconds of the last finished check.
    pub last_check: Option<i64>,
    /// The last install's outcome, until the UI calls `update_result_seen`.
    pub last_result: Option<LastResult>,
    pub release_url: Option<String>,
    /// True while checking for a release newer than the already-staged bundle.
    pub checking_newer: bool,
    /// A release newer than the staged bundle (present only while `Staged`).
    pub newer: Option<NewerUpdate>,
    /// Remaining disk headroom relative to the critical state reserve (OT-38.03).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_headroom: Option<fetch::DiskHeadroomReport>,
    /// Active tasks checkpointed right before the last update restart (OT-38.01).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored_checkpoint: Option<readiness::CheckpointManifest>,
    /// Post-upgrade desktop/daemon/API/DB/window verification checklist (OT-38.02).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_upgrade: Option<verify::UpgradeVerification>,
    /// Bandwidth cap settings (including active-call throttling) (OT-38.12).
    pub bandwidth_cap: policy::BandwidthCap,
    /// Combined free-space requirement for staging, rollback, and local reserve (OT-38.14).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_breakdown: Option<stage::SpaceRequirementBreakdown>,
    /// Persisted user-selected restart deferral across launches (OT-38.15).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart_deferral: Option<policy::RestartDeferral>,
    /// True while a matching persisted restart deferral is actively suppressing
    /// restart reminders for the currently staged version (OT-38.15).
    #[serde(default)]
    pub restart_prompt_suppressed: bool,
    /// Repeated background update failure history & explanation for Settings (OT-38.16).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_history: Option<policy::BackgroundFailureHistory>,
    /// Preview of installed plugin compatibility with the pending release (OT-38.11).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_compatibility: Option<policy::PluginCompatibilityReport>,
}

/// Snapshot of a staged bundle held while downloading a superseding release so
/// a failed download/verify restores `Phase::Staged` with the older bundle intact.
#[derive(Debug, Clone)]
struct StagedSnapshot<U = Update> {
    version: Option<String>,
    notes: Option<String>,
    date: Option<String>,
    size: Option<u64>,
    received: u64,
    release_url: Option<String>,
    update: Option<U>,
    attempted_newer: NewerUpdate,
    attempted_update: U,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckMode {
    Background,
    Manual,
    PreRestart,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Prefs {
    #[serde(default)]
    auto_install: bool,
    #[serde(default)]
    prereleases: bool,
    #[serde(default)]
    skipped: Option<String>,
    #[serde(default)]
    last_check: Option<i64>,
    #[serde(default)]
    bandwidth_cap: policy::BandwidthCap,
    #[serde(default)]
    restart_deferral: Option<policy::RestartDeferral>,
    #[serde(default)]
    failure_history: policy::BackgroundFailureHistory,
}

/// Where the updater keeps its files.
#[derive(Debug, Clone)]
struct Paths {
    /// `~/Library/Application Support/Otto`
    data: PathBuf,
    /// The installed bundle.
    app: PathBuf,
}

impl Paths {
    fn updates(&self) -> PathBuf {
        self.data.join("updates")
    }
    fn prefs(&self) -> PathBuf {
        self.data.join("updater.json")
    }
    fn slot(&self) -> PathBuf {
        stage::staged_app(&self.updates())
    }
    fn previous(&self) -> PathBuf {
        self.updates().join("previous").join(stage::BUNDLE)
    }
}

struct Inner {
    state: UpdateState,
    update: Option<Update>,
    newer_update: Option<Update>,
    staged_fallback: Option<StagedSnapshot>,
    check_wait: Option<Arc<Notify>>,
    prefs: Prefs,
    paths: Paths,
    signers: Vec<String>,
}

static INNER: OnceLock<Mutex<Inner>> = OnceLock::new();

/// Release builds only: the release workflow compiles with
/// `OTTO_UPDATE_CHANNEL=release`; a debug build, or one built from the TEST
/// release identity, never counts.
pub fn channel() -> Channel {
    release_channel(
        cfg!(debug_assertions) || test_config(RELEASE_IDENTITY, DESKTOP_CONF),
        option_env!("OTTO_UPDATE_CHANNEL"),
    )
}

fn release_channel(not_release: bool, flag: Option<&str>) -> Channel {
    if !not_release && flag == Some("release") {
        Channel::Release
    } else {
        Channel::Source
    }
}

/// Allowed bundle locations that Otto may update in place: `/Applications/Otto.app`
/// and `~/Applications/Otto.app` (OT-38.02).
fn allowed_install_paths(home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from(INSTALL_PATH)];
    if let Some(h) = home {
        paths.push(h.join("Applications").join("Otto.app"));
    }
    paths
}

/// Resolve the target install path for the running bundle, preferring the
/// matching allowed path (`/Applications/Otto.app` or `~/Applications/Otto.app`).
fn resolve_install_path(bundle: Option<&Path>, home: Option<&Path>) -> PathBuf {
    let allowed = allowed_install_paths(home);
    if let Some(b) = bundle {
        if let Some(matched) = allowed.iter().find(|p| p.as_path() == b) {
            return matched.clone();
        }
    }
    PathBuf::from(INSTALL_PATH)
}

/// Like [`install_blocker`], accepting any path in `allowed_paths`
/// (`/Applications/Otto.app` or `~/Applications/Otto.app`).
fn install_blocker_for_paths(
    bundle: &Path,
    allowed_paths: &[PathBuf],
    staging: &Path,
) -> Option<String> {
    if let Some(matched) = allowed_paths.iter().find(|p| p.as_path() == bundle) {
        return install_blocker(bundle, matched, staging);
    }
    Some(format!(
        "Move Otto to the Applications folder (/Applications or ~/Applications) to get updates (it runs from {}).",
        bundle.display()
    ))
}

/// Why the bundle at `bundle` can't replace itself, if it can't.
fn install_blocker(bundle: &Path, install_path: &Path, staging: &Path) -> Option<String> {
    if bundle != install_path {
        return Some(format!(
            "Move Otto to the Applications folder to get updates (it runs from {}).",
            bundle.display()
        ));
    }
    let writable = |p: &Path| {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::CString::new(p.as_os_str().as_bytes())
            // SAFETY: a valid NUL-terminated path.
            .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
    };
    let parent = install_path.parent().unwrap_or(Path::new("/"));
    if !writable(parent) || !writable(install_path) {
        return Some(format!(
            "This account can't replace apps in {}. Install the new version from the DMG, or ask an administrator.",
            parent.display()
        ));
    }
    // The swap is one rename(2): the staging dir must be on the same volume.
    use std::os::unix::fs::MetadataExt;
    let dev = |p: &Path| {
        p.ancestors()
            .find_map(|a| std::fs::metadata(a).ok())
            .map(|m| m.dev())
    };
    if dev(parent) != dev(staging) {
        return Some(format!(
            "Otto can't update itself: {} is on another disk than its data folder. Install the new version from the DMG.",
            parent.display()
        ));
    }
    None
}

/// Apply the last install's outcome: show it, and skip a version that failed
/// (persisted, so automatic checks stop offering it). True when `prefs` changed.
fn apply_result(state: &mut UpdateState, prefs: &mut Prefs, r: Option<LastResult>) -> bool {
    let skip = r.as_ref().filter(|r| !r.ok && r.skip).map(|r| r.to.clone());
    state.last_result = r;
    if skip.is_none() || prefs.skipped == skip {
        return false;
    }
    prefs.skipped = skip.clone();
    state.skipped = skip;
    true
}

/// Apply a startup-recovered install outcome. Returns `(should_publish, prefs_changed)`:
/// always publishes whenever a result was recovered (even if skip prefs didn't change)
/// so windows that read initial state before recovery still receive `last_result`.
fn apply_recovered_result(
    state: &mut UpdateState,
    prefs: &mut Prefs,
    r: Option<LastResult>,
) -> (bool, bool) {
    let recovered = r.is_some();
    let prefs_changed = apply_result(state, prefs, r);
    (recovered || prefs_changed, prefs_changed)
}

/// Apply the post-upgrade verification checklist before declaring an upgrade
/// successful (OT-38.02). A failed verification downgrades `last_result` to a
/// rollback notice and persistently skips the broken version. Returns `true`
/// if `prefs` changed.
fn apply_post_upgrade_verification(
    state: &mut UpdateState,
    prefs: &mut Prefs,
    verification: verify::UpgradeVerification,
) -> bool {
    let ok = verification.ok;
    let summary = verification.summary.clone();
    state.post_upgrade = Some(verification);
    if ok {
        return false;
    }
    let downgraded = match state.last_result.take() {
        Some(mut prev) => {
            prev.ok = false;
            prev.skip = true;
            prev.reason = summary;
            prev
        }
        None => LastResult {
            ok: false,
            skip: true,
            from: String::new(),
            to: state.current.clone(),
            reason: summary,
            log: String::new(),
        },
    };
    apply_result(state, prefs, Some(downgraded))
}

/// Semver comparison: true iff `candidate` is strictly newer than `baseline`.
fn is_newer_version(candidate: &str, baseline: &str) -> bool {
    let parse = |s: &str| semver::Version::parse(s.trim().trim_start_matches('v')).ok();
    match (parse(candidate), parse(baseline)) {
        (Some(c), Some(b)) => c > b,
        _ => false,
    }
}

/// Apply the result of a check that ran while `staged_version` was staged.
/// Returns `(should_auto_download, should_save_prefs)`.
/// Never clobbers `Phase::Staged` on network error, and discards the result if
/// the updater moved off `Staged` or staged a different version in the meantime.
fn apply_staged_check<U>(
    state: &mut UpdateState,
    newer_update: &mut Option<U>,
    prefs: &mut Prefs,
    staged_version: &str,
    mode: CheckMode,
    now: i64,
    found: Result<Option<(NewerUpdate, U)>, ()>,
) -> (bool, bool) {
    state.checking_newer = false;
    if state.phase != Phase::Staged || state.version.as_deref() != Some(staged_version) {
        return (false, false);
    }
    prefs.last_check = Some(now);
    state.last_check = Some(now);
    match found {
        Ok(Some((newer, update)))
            if is_newer_version(&newer.version, staged_version)
                && (mode == CheckMode::Manual
                    || prefs.skipped.as_deref() != Some(newer.version.as_str())) =>
        {
            state.newer = Some(newer);
            *newer_update = Some(update);
            let auto =
                mode == CheckMode::Background && prefs.auto_install && state.blocked.is_none();
            (auto, true)
        }
        Ok(_) => {
            state.newer = None;
            *newer_update = None;
            state.error = None;
            state.error_kind = None;
            (false, true)
        }
        Err(()) => {
            // Keep Phase::Staged (and any previously known `newer`) intact so
            // the staged bundle stays installable offline.
            (false, true)
        }
    }
}

/// Restore the previously staged bundle after a failed supersede download when
/// `slot_exists` is true, putting the attempted newer release back into
/// `state.newer` so the user can retry it or still install the staged bundle.
/// Returns true if restored to `Phase::Staged`, or false if no staged bundle
/// remains and state fell back to `Phase::Error`.
#[allow(clippy::too_many_arguments)]
fn restore_staged_on_failure<U>(
    state: &mut UpdateState,
    update_slot: &mut Option<U>,
    newer_slot: &mut Option<U>,
    fallback: Option<StagedSnapshot<U>>,
    slot_exists: bool,
    background: bool,
    kind: ErrorKind,
    msg: String,
) -> bool {
    let Some(fb) = fallback.filter(|_| slot_exists) else {
        state.phase = Phase::Error;
        state.error_kind = Some(kind);
        state.error = Some(msg);
        return false;
    };
    state.phase = Phase::Staged;
    state.version = fb.version;
    state.notes = fb.notes;
    state.date = fb.date;
    state.size = fb.size;
    state.received = fb.received;
    state.release_url = fb.release_url;
    state.newer = Some(fb.attempted_newer);
    state.checking_newer = false;
    *update_slot = fb.update;
    *newer_slot = Some(fb.attempted_update);
    if background {
        state.error = None;
        state.error_kind = None;
    } else {
        state.error = Some(msg);
        state.error_kind = Some(kind);
    }
    true
}

/// Skip `version` (or unskip with None). Skipping the offered version hides
/// it; unskipping while an update is known offers it again. While `Staged`,
/// skipping/unskipping applies to the superseding `state.newer` release.
fn apply_skip(
    state: &mut UpdateState,
    prefs: &mut Prefs,
    version: Option<String>,
    known: bool,
    known_newer: Option<&NewerUpdate>,
) {
    prefs.skipped = version.clone();
    state.skipped = version;
    if state.phase == Phase::Available && state.skipped == state.version {
        state.phase = Phase::Idle;
    } else if state.phase == Phase::Idle && state.skipped.is_none() && known {
        state.phase = Phase::Available;
    } else if state.phase == Phase::Staged {
        if state.skipped.is_some()
            && state.newer.as_ref().map(|n| n.version.as_str()) == state.skipped.as_deref()
        {
            state.newer = None;
            state.error = None;
            state.error_kind = None;
        } else if state.skipped.is_none() && state.newer.is_none() {
            if let Some(n) = known_newer {
                if state
                    .version
                    .as_deref()
                    .is_some_and(|v| is_newer_version(&n.version, v))
                {
                    state.newer = Some(n.clone());
                }
            }
        }
    }
}

/// Staged → Restarting in ONE step under the lock, so a second Restart click
/// finds it taken. When `expected_version` is given, it must match the staged
/// version (otherwise a background supersede promoted a newer bundle while the
/// confirm sheet was open). Returns the version to install.
fn begin_restart(
    state: &mut UpdateState,
    expected_version: Option<&str>,
) -> Result<String, String> {
    if state.phase != Phase::Staged {
        return Err("no update is ready to install".into());
    }
    let Some(to) = state.version.clone() else {
        return Err("no update is ready to install".into());
    };
    if let Some(exp) = expected_version {
        if exp != to {
            return Err(format!(
                "Otto {to} is now ready instead of {exp}. Review the update and restart again."
            ));
        }
    }
    state.phase = Phase::Restarting;
    Ok(to)
}

impl UpdateState {
    /// Forget the offered release (a check found none, or failed).
    fn forget_release(&mut self) {
        (
            self.version,
            self.notes,
            self.date,
            self.size,
            self.release_url,
        ) = (None, None, None, None, None);
        self.received = 0;
        self.checking_newer = false;
        self.newer = None;
    }
}

/// `…/Otto.app` of the running executable (`…/Otto.app/Contents/MacOS/x`).
fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.parent()?.to_path_buf())
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn load_prefs(path: &Path) -> Prefs {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_prefs(path: &Path, prefs: &Prefs) {
    let _ = crate::fs_atomic::write_atomic_json_pretty(path, prefs, None);
}

fn plugin_config(_app: &AppHandle) -> serde_json::Value {
    let config: serde_json::Value =
        serde_json::from_str(DESKTOP_CONF).expect("desktop configuration");
    #[cfg(test)]
    if let Some(test) = &_app.update_test {
        let mut cfg = config["plugins"]["updater"].clone();
        cfg["pubkey"] = serde_json::json!(test.0);
        return cfg;
    }
    config["plugins"]["updater"].clone()
}

fn endpoint(cfg: &serde_json::Value) -> Option<reqwest::Url> {
    cfg.get("endpoints")?.get(0)?.as_str()?.parse().ok()
}

/// The accepted code-signing identities of the file
/// packaging/release-artifacts.sh signs and checks with, so the TEST identity
/// is replaced in that one place: `acceptedTeams` (Apple Developer ID Team
/// IDs — a renewed certificate of the same team stays accepted) and
/// `acceptedLeaves` (SHA-1 of a leaf certificate; the self-signed TEST one).
/// Another team or leaf is added there next to the old one for at least one
/// release.
const RELEASE_IDENTITY: &str = include_str!("../../release-identity.json");

use crate::native::DESKTOP_CONF;

/// The throwaway TEST certificate leaf and update key the repo carries until
/// the owner's real ones replace them (packaging/release-manifest.py refuses
/// the same values).
const TEST_LEAF: &str = "e2fd4736e55446f39c4151e258a6f260b1ae40cc";
const TEST_UPDATE_KEY: &str = "RWTyiF3QLup9KFyJGN8hznaMtX/zcuCEU/GZgVSIqZ5XDDir1/SNLm8G";

/// A build from the TEST release config: no `"test": false` marker, the TEST
/// certificate among the accepted leaves, or the TEST update key (the key
/// line itself, whatever the comment line says).
fn test_config(identity: &str, desktop_conf: &str) -> bool {
    use base64::Engine as _;
    let v: serde_json::Value = serde_json::from_str(identity).unwrap_or_default();
    let leaves = v.get("acceptedLeaves").and_then(|a| a.as_array());
    let test_leaf = leaves.is_some_and(|a| {
        a.iter().any(|l| {
            l.as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(TEST_LEAF))
        })
    });
    let conf: serde_json::Value = serde_json::from_str(desktop_conf).unwrap_or_default();
    let pubkey = conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .unwrap_or_default();
    let key = base64::engine::general_purpose::STANDARD
        .decode(pubkey.trim())
        .unwrap_or_default();
    let test_key = String::from_utf8_lossy(&key)
        .lines()
        .any(|l| l.trim() == TEST_UPDATE_KEY);
    v.get("test").and_then(|t| t.as_bool()) != Some(false) || test_leaf || test_key
}

fn signers(identity: &str) -> Vec<String> {
    let v: serde_json::Value = serde_json::from_str(identity).unwrap_or_default();
    let list = |key: &str| -> Vec<String> {
        let items = v.get(key).and_then(|a| a.as_array());
        let strs = items.into_iter().flatten().filter_map(|s| s.as_str());
        strs.map(str::to_owned).collect()
    };
    let leaves = list("acceptedLeaves")
        .into_iter()
        .filter(|s| s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|leaf| format!("certificate leaf = H\"{}\"", leaf.to_ascii_lowercase()));
    // Apple's Developer ID chain (its intermediate and leaf markers) issued
    // to that team: what Gatekeeper itself checks.
    let teams = list("acceptedTeams")
        .into_iter()
        .filter(|s| {
            s.len() == 10
                && s.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
        .map(|team| {
            format!(
                "(anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
                 and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
                 and certificate leaf[subject.OU] = \"{team}\")"
            )
        });
    leaves.chain(teams).collect()
}

/// `https://github.com/<o>/<r>/releases/tag/v<version>` from the endpoint.
fn release_url(endpoint: &reqwest::Url, version: &str) -> Option<String> {
    let mut segs = endpoint.path_segments()?;
    let (owner, repo) = (segs.next()?, segs.next()?);
    (endpoint.host_str() == Some("github.com") && segs.next() == Some("releases"))
        .then(|| format!("https://github.com/{owner}/{repo}/releases/tag/v{version}"))
}

/// GitHub's API list of the newest releases of the endpoint's repository,
/// pre-releases included.
fn listing_url(endpoint: &reqwest::Url) -> Option<reqwest::Url> {
    let mut segs = endpoint.path_segments()?;
    let (owner, repo) = (segs.next()?, segs.next()?);
    if endpoint.host_str() != Some("github.com") {
        return None;
    }
    format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=5")
        .parse()
        .ok()
}

/// The `latest.json` of the highest version in that list (a final version
/// is higher than its candidates). Releases without one don't count: the
/// rolling ones, and those made before the updater.
fn newest_manifest(listing: &serde_json::Value) -> Option<reqwest::Url> {
    let manifest = |release: &serde_json::Value| {
        let tag = release["tag_name"].as_str()?.strip_prefix('v')?;
        let assets = release["assets"].as_array()?;
        let asset = assets.iter().find(|a| a["name"] == "latest.json")?;
        let url = asset["browser_download_url"].as_str()?.parse().ok()?;
        Some((semver::Version::parse(tag).ok()?, url))
    };
    let found = listing.as_array()?.iter().filter_map(manifest);
    found.max_by(|a, b| a.0.cmp(&b.0)).map(|(_, url)| url)
}

/// "Include release candidates": the manifest of the newest release in
/// `listing`. When GitHub refuses the list (its API limits anonymous
/// requests per address) or it has no such release, the endpoint stays: the
/// latest final release.
async fn manifest_url(endpoint: &reqwest::Url, listing: &reqwest::Url) -> reqwest::Url {
    let listed = fetch::get(listing, fetch::LISTING_MAX, |_, _| {})
        .await
        .ok();
    listed
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .and_then(|json| newest_manifest(&json))
        .unwrap_or_else(|| endpoint.clone())
}

struct Fail(ErrorKind, String);

impl From<fetch::FetchError> for Fail {
    fn from(e: fetch::FetchError) -> Fail {
        match e {
            fetch::FetchError::Offline(m) => Fail(
                ErrorKind::Offline,
                format!("Otto couldn't reach GitHub ({m}). Check the connection and try again."),
            ),
            fetch::FetchError::InsufficientDisk(_, m) => Fail(ErrorKind::Disk, m),
            fetch::FetchError::Refused(m) => Fail(ErrorKind::Failed, m),
        }
    }
}

/// Fetch the manifest (allowed host, capped) and let the plugin parse it,
/// compare versions and pick this platform's entry. The download URL must be
/// an allowed host too, before anything is downloaded.
async fn find_update(app: &AppHandle, endpoint: &reqwest::Url) -> Result<Option<Update>, Fail> {
    let bytes = fetch::get(endpoint, fetch::MANIFEST_MAX, |_, _| {}).await?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        Fail(
            ErrorKind::Failed,
            format!("the update manifest is not valid JSON: {e}"),
        )
    })?;
    let update = Update::read(app, json).map_err(|e| {
        Fail(
            ErrorKind::Failed,
            format!("the update manifest was refused: {e}"),
        )
    })?;
    if let Some(u) = &update {
        if !fetch::allowed(&u.download_url) {
            return Err(Fail(
                ErrorKind::Verify,
                format!(
                    "the update points at {}, which is not an allowed download host",
                    u.download_url.host_str().unwrap_or("?")
                ),
            ));
        }
    }
    Ok(update)
}

/// Download (capped, disk-headroom guarded, and release-identity resumable),
/// verify the minisign signature and its signed version (the plugin), then
/// unpack and codesign-check the bundle.
async fn download_and_stage(
    update: &Update,
    updates: PathBuf,
    signers: Vec<String>,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, Fail> {
    let guard = fetch::DiskHeadroomGuard::for_critical_state(&updates);
    let _ = stage::private_dir(&updates);
    let fetched = fetch::get_resumable(
        &update.download_url,
        fetch::ARCHIVE_MAX,
        &updates,
        &update.version,
        &update.signature,
        Some(&guard),
        || with(|i| i.prefs.bandwidth_cap.effective_bytes_per_sec()).flatten(),
        progress,
    )
    .await?;
    if fetched.resumed_from_bytes > 0 {
        crate::lifecycle::event(&format!(
            "update: resumed {} from {} bytes after identity check",
            update.version, fetched.resumed_from_bytes
        ));
    } else if let Some(reason) = fetched.restart_reason {
        crate::lifecycle::event(&format!(
            "update: restarted {} download cleanly ({reason})",
            update.version
        ));
    }
    let bytes = fetched.bytes;
    update.verify(&bytes).map_err(|e| {
        Fail(
            ErrorKind::Verify,
            format!("the download's signature did not check out: {e}"),
        )
    })?;
    let version = update.version.clone();
    tokio::task::spawn_blocking(move || stage::stage(&bytes, &updates, &version, &signers))
        .await
        .map_err(|e| Fail(ErrorKind::Failed, e.to_string()))?
        .map_err(|e| Fail(ErrorKind::Verify, format!("the update was refused: {e}")))
}

fn with<T>(f: impl FnOnce(&mut Inner) -> T) -> Option<T> {
    INNER
        .get()
        .map(|m| f(&mut m.lock().unwrap_or_else(|p| p.into_inner())))
}

fn publish(app: &AppHandle) {
    if let Some(state) = with(|i| i.state.clone()) {
        // On the main thread: a menu call from here would block on it.
        let (h, label) = (app.clone(), restart_label(&state));
        let _ = app.run_on_main_thread(move || sync_restart_menu(&h, label));
        let _ = app.emit(EVENT, state);
    }
}

// The Otto menu (set once by `build_menu`) and the restart item while shown.
thread_local! {
    static APP_MENU: std::cell::OnceCell<muda::Submenu> = const {std::cell::OnceCell::new()};
    static RESTART_ITEM: std::cell::RefCell<Option<(String,muda::MenuItem)>> = const {std::cell::RefCell::new(None)};
}
pub fn attach_menu(menu: &muda::Submenu) {
    APP_MENU.with(|m| {
        let _ = m.set(menu.clone());
    });
}

/// "Restart to Update to <version>" while an update is staged, else none.
/// Honors any active persisted restart deferral for that version (OT-38.15).
fn restart_label(s: &UpdateState) -> Option<String> {
    let v = s.version.as_deref().filter(|_| s.phase == Phase::Staged)?;
    if s.restart_deferral
        .as_ref()
        .is_some_and(|d| d.is_active_for(v, now_secs()))
    {
        return None;
    }
    Some(format!("Restart to Update to {v}"))
}

/// Show / rename / remove the restart item right under Check for Updates….
fn sync_restart_menu(_: &AppHandle, label: Option<String>) {
    let Some(menu) = APP_MENU.with(|m| m.get().cloned()) else {
        return;
    };
    RESTART_ITEM.with_borrow_mut(|item| match (label, item.take()) {
        (Some(l), Some((shown, it))) => {
            if shown != l {
                it.set_text(&l);
            }
            *item = Some((l, it));
        }
        (Some(l), None) => {
            let it = muda::MenuItem::with_id(RESTART_MENU_ID, &l, true, None);
            if menu.insert(&it, 2).is_ok() {
                *item = Some((l, it));
            }
        }
        (None, Some((_, it))) => {
            let _ = menu.remove(&it);
        }
        (None, None) => {}
    });
}

fn fail(app: &AppHandle, err: Fail) {
    fail_with_origin(app, err, false);
}

fn fail_with_origin(app: &AppHandle, Fail(kind, msg): Fail, is_background: bool) {
    crate::lifecycle::durable(&format!("update: {msg}"));
    with(|i| {
        i.state.phase = Phase::Error;
        i.state.error_kind = Some(kind);
        i.state.error = Some(msg.clone());
        if is_background {
            i.prefs.failure_history.record(kind, &msg, now_secs());
            i.state.failure_history = Some(i.prefs.failure_history.clone());
            save_prefs(&i.paths.prefs(), &i.prefs);
        }
    });
    publish(app);
}

fn update_date(u: &Update) -> Option<String> {
    u.raw_json
        .get("pub_date")
        .and_then(|v| v.as_str())
        .map(String::from)
}

fn update_size(u: &Update) -> Option<u64> {
    u.raw_json
        .pointer(&format!("/platforms/{}/size", manifest::target()))
        .and_then(|v| v.as_u64())
}

fn newer_from_update(u: &Update, endpoint_url: Option<&reqwest::Url>) -> NewerUpdate {
    NewerUpdate {
        version: u.version.clone(),
        notes: u.body.clone(),
        date: update_date(u),
        size: update_size(u),
        release_url: endpoint_url.and_then(|url| release_url(url, &u.version)),
    }
}

/// Clears `Inner::check_wait` and wakes any waiters even on early return.
struct CheckWaitGuard(Arc<Notify>);

impl Drop for CheckWaitGuard {
    fn drop(&mut self) {
        with(|i| {
            if i.check_wait
                .as_ref()
                .is_some_and(|w| Arc::ptr_eq(w, &self.0))
            {
                i.check_wait = None;
            }
        });
        self.0.notify_waiters();
    }
}

static RECOVERY_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static RECOVERY_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static RECOVERY_NOTIFY: OnceLock<Notify> = OnceLock::new();

async fn await_startup_recovery() {
    if !RECOVERY_STARTED.load(std::sync::atomic::Ordering::Acquire)
        || RECOVERY_DONE.load(std::sync::atomic::Ordering::Acquire)
    {
        return;
    }
    let notify = RECOVERY_NOTIFY.get_or_init(Notify::new);
    let notified = notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if !RECOVERY_DONE.load(std::sync::atomic::Ordering::Acquire) {
        notified.await;
    }
}

/// Call once in `setup`: initialize update state synchronously on the main
/// thread, then perform stale staging cleanup and interrupted-install recovery
/// on a background worker while gating update checks behind recovery.
pub fn init(app: &AppHandle) {
    let home = dirs::home_dir();
    let data = home
        .clone()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library/Application Support/Otto");
    let running = running_bundle();
    let allowed_paths = allowed_install_paths(home.as_deref());
    let paths = Paths {
        data: data.clone(),
        app: resolve_install_path(running.as_deref(), home.as_deref()),
    };
    let current = env!("CARGO_PKG_VERSION").to_string();
    let updates = paths.updates();
    let slot = paths.slot();
    let previous = paths.previous();
    let mut prefs = load_prefs(&paths.prefs());
    // Clear any restart deferral that has expired or already landed (OT-38.15).
    if prefs
        .restart_deferral
        .as_ref()
        .is_some_and(|d| d.version == current || !d.is_active_for(&d.version, now_secs()))
    {
        prefs.restart_deferral = None;
        save_prefs(&paths.prefs(), &prefs);
    }
    let channel = channel();
    let blocked = match running {
        Some(b) => install_blocker_for_paths(&b, &allowed_paths, &paths.data),
        None => Some("Otto could not tell where it is installed.".into()),
    };
    let failure_history =
        (prefs.failure_history.consecutive_failures > 0).then(|| prefs.failure_history.clone());
    let state = UpdateState {
        channel,
        current: current.clone(),
        blocked,
        skipped: prefs.skipped.clone(),
        auto_install: prefs.auto_install,
        prereleases: prefs.prereleases,
        last_check: prefs.last_check,
        bandwidth_cap: prefs.bandwidth_cap.clone(),
        restart_deferral: prefs.restart_deferral.clone(),
        failure_history,
        ..UpdateState::default()
    };
    let _ = INNER.set(Mutex::new(Inner {
        state,
        update: None,
        newer_update: None,
        staged_fallback: None,
        check_wait: None,
        prefs,
        paths,
        signers: signers(RELEASE_IDENTITY),
    }));
    RECOVERY_STARTED.store(true, std::sync::atomic::Ordering::Release);
    let handle = app.clone();
    tokio::spawn(async move {
        let updates_bg = updates.clone();
        let current_bg = current.clone();
        let (in_flight, landed, restored_ckpt) = tokio::task::spawn_blocking(move || {
            // An interrupted supersede unpack leaves only `staging.new`; never
            // touched by the finisher, so always sweep it off the main thread.
            let _ = std::fs::remove_dir_all(updates_bg.join(stage::STAGING_NEW));
            let in_flight = finish::recover(&updates_bg, &slot, &previous, &current_bg);
            if !in_flight {
                // The slot holds the OLD app while a finisher verifies this one.
                let _ = std::fs::remove_dir_all(updates_bg.join("staging"));
                finish::prune_logs(&updates_bg);
            }
            let landed = (!in_flight)
                .then(|| finish::read_result(&updates_bg))
                .flatten();
            let restored_ckpt = readiness::read_checkpoint(&updates_bg);
            (in_flight, landed, restored_ckpt)
        })
        .await
        .unwrap_or((false, None, None));

        // Before committing upgrade success, validate desktop+daemon versions,
        // UI API compatibility, SQLite DB state, and restored windows (OT-38.02).
        let verification = if landed.as_ref().is_some_and(|r| r.ok && r.to == current) {
            Some(
                verify::verify_live_upgrade(
                    &current,
                    verify::EXPECTED_API_VERSION,
                    META_URL,
                    HEALTH_URL,
                    &data,
                    Duration::from_secs(15),
                )
                .await,
            )
        } else {
            None
        };

        let should_publish = with(|i| {
            let mut changed = false;
            if let Some(ckpt) = restored_ckpt {
                i.state.restored_checkpoint = Some(ckpt);
                changed = true;
            }
            let (recovered_pub, mut prefs_changed) =
                apply_recovered_result(&mut i.state, &mut i.prefs, landed);
            if let Some(ver) = verification {
                if apply_post_upgrade_verification(&mut i.state, &mut i.prefs, ver) {
                    prefs_changed = true;
                }
                changed = true;
            }
            if prefs_changed {
                save_prefs(&i.paths.prefs(), &i.prefs);
            }
            recovered_pub || changed
        })
        .unwrap_or(false);
        RECOVERY_DONE.store(true, std::sync::atomic::Ordering::Release);
        RECOVERY_NOTIFY.get_or_init(Notify::new).notify_waiters();
        if should_publish {
            publish(&handle);
        }

        if channel != Channel::Release {
            return;
        }
        // This app was opened by a finisher that is still verifying it:
        // pick its result up when it lands.
        if in_flight {
            for _ in 0..120 {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if !finish::in_flight(&updates) {
                    // Always settle first: the finisher may have died with
                    // only its journal, next to an older run's result.
                    let (slot, prev) = (
                        updates.join("staging").join(stage::BUNDLE),
                        updates.join("previous").join(stage::BUNDLE),
                    );
                    let r = finish::settle(&updates, &slot, &prev, &current);
                    let ver = if r.as_ref().is_some_and(|res| res.ok && res.to == current) {
                        Some(
                            verify::verify_live_upgrade(
                                &current,
                                verify::EXPECTED_API_VERSION,
                                META_URL,
                                HEALTH_URL,
                                &data,
                                Duration::from_secs(15),
                            )
                            .await,
                        )
                    } else {
                        None
                    };
                    with(|i| {
                        let mut save = apply_result(&mut i.state, &mut i.prefs, r);
                        if let Some(v) = ver {
                            if apply_post_upgrade_verification(&mut i.state, &mut i.prefs, v) {
                                save = true;
                            }
                        }
                        if save {
                            save_prefs(&i.paths.prefs(), &i.prefs);
                        }
                    });
                    publish(&handle);
                    break;
                }
            }
        }
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            check(&handle, CheckMode::Background).await;
            tokio::time::sleep(EVERY).await;
        }
    });
}

enum CheckStart {
    Normal {
        cfg: serde_json::Value,
        prereleases: bool,
        notify: Arc<Notify>,
    },
    Staged {
        staged_version: String,
        cfg: serde_json::Value,
        prereleases: bool,
        notify: Arc<Notify>,
    },
    Wait(Arc<Notify>),
    Skip,
}

/// One check. Single-flight: callers arriving while a check is already running
/// join its `check_wait` notification (bounded on `PreRestart`), and checks
/// while `Staged` look for an even newer release without disturbing the staged
/// bundle. An automatic check hides a skipped version and, with "Install
/// updates automatically", goes on to download and stage (or supersede).
async fn check(app: &AppHandle, mode: CheckMode) {
    await_startup_recovery().await;
    let start = with(|i| {
        if i.state.channel != Channel::Release {
            return CheckStart::Skip;
        }
        if i.state.phase == Phase::Checking || i.state.checking_newer {
            return match &i.check_wait {
                Some(w) if mode != CheckMode::Background => CheckStart::Wait(w.clone()),
                _ => CheckStart::Skip,
            };
        }
        if matches!(i.state.phase, Phase::Downloading | Phase::Restarting) {
            return CheckStart::Skip;
        }
        let notify = Arc::new(Notify::new());
        if i.state.phase == Phase::Staged {
            let Some(staged_version) = i.state.version.clone() else {
                return CheckStart::Skip;
            };
            i.state.checking_newer = true;
            i.check_wait = Some(notify.clone());
            return CheckStart::Staged {
                staged_version,
                cfg: plugin_config(app),
                prereleases: i.prefs.prereleases,
                notify,
            };
        }
        if mode == CheckMode::PreRestart {
            return CheckStart::Skip;
        }
        i.state.phase = Phase::Checking;
        i.state.error = None;
        i.state.error_kind = None;
        i.check_wait = Some(notify.clone());
        CheckStart::Normal {
            cfg: plugin_config(app),
            prereleases: i.prefs.prereleases,
            notify,
        }
    })
    .unwrap_or(CheckStart::Skip);

    match start {
        CheckStart::Skip => {}
        CheckStart::Wait(wait) => {
            let fut = wait.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            let still_active =
                with(|i| i.check_wait.as_ref().is_some_and(|w| Arc::ptr_eq(w, &wait)))
                    .unwrap_or(false);
            if still_active {
                match mode {
                    CheckMode::PreRestart => {
                        let _ = tokio::time::timeout(PRE_RESTART_TIMEOUT, fut).await;
                    }
                    CheckMode::Manual => fut.await,
                    CheckMode::Background => {}
                }
            }
        }
        CheckStart::Staged {
            staged_version,
            cfg,
            prereleases,
            notify,
        } => {
            let guard = CheckWaitGuard(notify);
            publish(app);
            let Some(url) = endpoint(&cfg) else {
                with(|i| {
                    let (_, save) = apply_staged_check::<Update>(
                        &mut i.state,
                        &mut i.newer_update,
                        &mut i.prefs,
                        &staged_version,
                        mode,
                        now_secs(),
                        Err(()),
                    );
                    if save {
                        save_prefs(&i.paths.prefs(), &i.prefs);
                    }
                });
                drop(guard);
                publish(app);
                return;
            };
            let fetch_fut = async {
                let manifest = match listing_url(&url).filter(|_| prereleases) {
                    Some(listing) => manifest_url(&url, &listing).await,
                    None => url.clone(),
                };
                find_update(app, &manifest).await
            };
            let found = if mode == CheckMode::PreRestart {
                match tokio::time::timeout(PRE_RESTART_TIMEOUT, fetch_fut).await {
                    Ok(res) => res,
                    Err(_) => Err(Fail(
                        ErrorKind::Offline,
                        "timed out checking for a newer update".into(),
                    )),
                }
            } else {
                fetch_fut.await
            };
            let mapped = match &found {
                Ok(Some(u)) => Ok(Some((newer_from_update(u, Some(&url)), u.clone()))),
                Ok(None) => Ok(None),
                Err(Fail(_, msg)) => {
                    crate::lifecycle::durable(&format!("update: staged newer-check failed: {msg}"));
                    Err(())
                }
            };
            let auto = with(|i| {
                let (auto, save) = apply_staged_check(
                    &mut i.state,
                    &mut i.newer_update,
                    &mut i.prefs,
                    &staged_version,
                    mode,
                    now_secs(),
                    mapped,
                );
                if save {
                    save_prefs(&i.paths.prefs(), &i.prefs);
                }
                auto
            })
            .unwrap_or(false);
            drop(guard);
            publish(app);
            if auto {
                download_newer(app, true);
            }
        }
        CheckStart::Normal {
            cfg,
            prereleases,
            notify,
        } => {
            let guard = CheckWaitGuard(notify);
            let manual = mode == CheckMode::Manual;
            publish(app);
            let Some(url) = endpoint(&cfg) else {
                drop(guard);
                return fail_with_origin(
                    app,
                    Fail(ErrorKind::Failed, "no update endpoint is configured".into()),
                    !manual,
                );
            };
            let manifest = match listing_url(&url).filter(|_| prereleases) {
                Some(listing) => manifest_url(&url, &listing).await,
                None => url.clone(),
            };
            let found = find_update(app, &manifest).await;
            let auto = with(|i| {
                i.prefs.last_check = Some(now_secs());
                i.state.last_check = i.prefs.last_check;
                if found.is_ok() {
                    // OT-38.16 & OT-38.27: record real successful contact and reset consecutive failure history.
                    i.prefs.failure_history.record_success(now_secs());
                    i.state.failure_history = None;
                }
                save_prefs(&i.paths.prefs(), &i.prefs);
                i.state.checking_newer = false;
                i.state.newer = None;
                i.newer_update = None;
                match &found {
                    Ok(Some(u))
                        if manual || i.prefs.skipped.as_deref() != Some(u.version.as_str()) =>
                    {
                        i.state.phase = Phase::Available;
                        i.state.version = Some(u.version.clone());
                        i.state.notes = u.body.clone();
                        i.state.date = update_date(u);
                        i.state.size = update_size(u);
                        i.state.received = 0;
                        i.state.release_url = release_url(&url, &u.version);
                        i.state.plugin_compatibility = Some(policy::preview_plugin_compatibility(
                            &i.paths.data,
                            &u.version,
                            verify::EXPECTED_API_VERSION,
                        ));
                        let avail = stage::free_bytes(&i.paths.updates());
                        i.state.space_breakdown = Some(stage::space_requirement_breakdown(
                            &i.paths.app,
                            i.state.size,
                            avail,
                        ));
                        i.update = Some(u.clone());
                        !manual && i.prefs.auto_install && i.state.blocked.is_none()
                    }
                    Ok(_) => {
                        i.state.phase = Phase::UpToDate;
                        i.state.forget_release();
                        i.update = None;
                        false
                    }
                    Err(_) => {
                        i.state.forget_release();
                        i.update = None;
                        false
                    }
                }
            })
            .unwrap_or(false);
            drop(guard);
            match found {
                Err(e) => fail_with_origin(app, e, !manual),
                Ok(_) => {
                    publish(app);
                    if auto {
                        download(app, true);
                    }
                }
            }
        }
    }
}

/// Start the download + staging of the announced update (returns at once;
/// progress arrives as events).
fn download(app: &AppHandle, is_background: bool) {
    let job = with(|i| {
        if i.state.channel != Channel::Release {
            return Err(None);
        }
        if let Some(why) = &i.state.blocked {
            return Err(Some(Fail(ErrorKind::Blocked, why.clone())));
        }
        let ready = matches!(i.state.phase, Phase::Available)
            || (i.state.phase == Phase::Error && i.update.is_some());
        let Some(update) = i.update.clone().filter(|_| ready) else {
            return Err(None);
        };
        let need = stage::needed_bytes(&i.paths.app);
        let _ = stage::private_dir(&i.paths.updates());
        let guard = fetch::DiskHeadroomGuard::for_critical_state(&i.paths.updates());
        match guard.check(need) {
            Ok(report) => {
                i.state.disk_headroom = report;
            }
            Err(fetch::FetchError::InsufficientDisk(report, msg)) => {
                i.state.disk_headroom = Some(report);
                return Err(Some(Fail(ErrorKind::Disk, msg)));
            }
            Err(e) => return Err(Some(e.into())),
        }
        i.state.phase = Phase::Downloading;
        i.state.received = 0;
        i.state.error = None;
        i.state.error_kind = None;
        Ok((update, i.paths.updates(), i.signers.clone()))
    });
    let (update, updates, signers) = match job {
        Some(Ok(j)) => j,
        Some(Err(Some(e))) => return fail_with_origin(app, e, is_background),
        _ => return,
    };
    publish(app);
    let handle = app.clone();
    tokio::spawn(async move {
        let mut last_pct = 0;
        let res = download_and_stage(&update, updates, signers, |got, total| {
            with(|i| {
                i.state.received = got;
                if total.is_some() {
                    i.state.size = total;
                }
            });
            // ≤ 100 events per download.
            let pct = total.map(|t| got * 100 / t.max(1)).unwrap_or(got >> 22);
            if pct != last_pct {
                last_pct = pct;
                publish(&handle);
            }
        })
        .await;
        match res {
            Ok(_) => {
                with(|i| {
                    i.state.phase = Phase::Staged;
                    i.prefs.failure_history.record_success(now_secs());
                    i.state.failure_history = None;
                    i.state.restart_prompt_suppressed = i
                        .prefs
                        .restart_deferral
                        .as_ref()
                        .is_some_and(|d| d.is_active_for(&update.version, now_secs()));
                    i.state.plugin_compatibility = Some(policy::preview_plugin_compatibility(
                        &i.paths.data,
                        &update.version,
                        verify::EXPECTED_API_VERSION,
                    ));
                    save_prefs(&i.paths.prefs(), &i.prefs);
                });
                crate::lifecycle::durable(&format!("update: {} staged", update.version));
                publish(&handle);
            }
            Err(e) => fail_with_origin(&handle, e, is_background),
        }
    });
}

/// Download and verify the superseding `state.newer` release while another
/// bundle is already staged. Keeps the existing staged bundle untouched on disk
/// until verify succeeds; restores `Phase::Staged` with the older bundle on
/// failure so it stays installable.
fn download_newer(app: &AppHandle, background: bool) {
    let job = with(|i| {
        if i.state.channel != Channel::Release || i.state.phase != Phase::Staged {
            return Err(false);
        }
        if let Some(why) = &i.state.blocked {
            if !background {
                i.state.error = Some(why.clone());
                i.state.error_kind = Some(ErrorKind::Blocked);
                return Err(true);
            }
            return Err(false);
        }
        let (Some(newer_meta), Some(newer_u)) = (i.state.newer.clone(), i.newer_update.clone())
        else {
            return Err(false);
        };
        let need = stage::needed_bytes(&i.paths.app);
        let _ = stage::private_dir(&i.paths.updates());
        let guard = fetch::DiskHeadroomGuard::for_critical_state(&i.paths.updates());
        match guard.check(need) {
            Ok(report) => {
                i.state.disk_headroom = report;
            }
            Err(fetch::FetchError::InsufficientDisk(report, msg)) => {
                i.state.disk_headroom = Some(report);
                if !background {
                    i.state.error = Some(msg);
                    i.state.error_kind = Some(ErrorKind::Disk);
                    return Err(true);
                }
                return Err(false);
            }
            Err(_) => return Err(false),
        }
        i.staged_fallback = Some(StagedSnapshot {
            version: i.state.version.clone(),
            notes: i.state.notes.clone(),
            date: i.state.date.clone(),
            size: i.state.size,
            received: i.state.received,
            release_url: i.state.release_url.clone(),
            update: i.update.clone(),
            attempted_newer: newer_meta.clone(),
            attempted_update: newer_u.clone(),
        });
        // Flipping to Downloading under the lock immediately prevents
        // `begin_restart` from launching the old bundle concurrently.
        i.state.phase = Phase::Downloading;
        i.state.version = Some(newer_meta.version);
        i.state.notes = newer_meta.notes;
        i.state.date = newer_meta.date;
        i.state.size = newer_meta.size;
        i.state.received = 0;
        i.state.release_url = newer_meta.release_url;
        i.state.newer = None;
        i.state.checking_newer = false;
        i.state.error = None;
        i.state.error_kind = None;
        i.update = Some(newer_u.clone());
        i.newer_update = None;
        Ok((
            newer_u,
            i.paths.updates(),
            i.paths.slot(),
            i.signers.clone(),
        ))
    });
    let (update, updates, slot, signers) = match job {
        Some(Ok(j)) => j,
        Some(Err(true)) => {
            publish(app);
            return;
        }
        _ => return,
    };
    publish(app);
    let handle = app.clone();
    tokio::spawn(async move {
        let mut last_pct = 0;
        let res = download_and_stage(&update, updates, signers, |got, total| {
            with(|i| {
                i.state.received = got;
                if total.is_some() {
                    i.state.size = total;
                }
            });
            let pct = total.map(|t| got * 100 / t.max(1)).unwrap_or(got >> 22);
            if pct != last_pct {
                last_pct = pct;
                publish(&handle);
            }
        })
        .await;
        match res {
            Ok(_) => {
                with(|i| {
                    i.staged_fallback = None;
                    i.state.phase = Phase::Staged;
                    i.state.error = None;
                    i.state.error_kind = None;
                });
                crate::lifecycle::durable(&format!(
                    "update: {} staged (superseded)",
                    update.version
                ));
                publish(&handle);
            }
            Err(Fail(kind, msg)) => {
                crate::lifecycle::durable(&format!("update: supersede download failed: {msg}"));
                let slot_exists = slot.exists();
                with(|i| {
                    let fb = i.staged_fallback.take();
                    restore_staged_on_failure(
                        &mut i.state,
                        &mut i.update,
                        &mut i.newer_update,
                        fb,
                        slot_exists,
                        background,
                        kind,
                        msg,
                    );
                });
                publish(&handle);
            }
        }
    });
}

/// Hand the staged bundle to the finisher and quit. Enforces the pre-update
/// readiness gate (blocking blind restart while uncheckpointed writes are in
/// flight unless `force` is true), flushes active drafts/windows, and persists
/// a checkpoint manifest so every task is accounted for after restart (OT-38.01).
fn restart(app: &AppHandle, expected_version: Option<String>, force: bool) -> Result<(), String> {
    let inv = readiness::snapshot_inventory();
    readiness::evaluate_restart_gate(&inv, force)?;

    let job = with(|i| {
        begin_restart(&mut i.state, expected_version.as_deref())
            .map(|to| (i.paths.clone(), i.state.current.clone(), to))
    });
    let (paths, from, to) = match job {
        Some(Ok(j)) => j,
        Some(Err(e)) => {
            publish(app);
            return Err(e);
        }
        None => return Err("no update is ready to install".into()),
    };
    let (updates, slot, previous) = (paths.updates(), paths.slot(), paths.previous());
    match stage::bundle_version(&slot) {
        Ok(got) if got == to => {}
        Ok(got) => {
            let msg = format!("staged bundle is {got}, expected {to}");
            fail(app, Fail(ErrorKind::Verify, msg.clone()));
            return Err(msg);
        }
        Err(e) => {
            let msg = format!("staged update is missing or unreadable: {e}");
            fail(app, Fail(ErrorKind::Verify, msg.clone()));
            return Err(msg);
        }
    }
    if let Err(e) = readiness::prepare_restart_checkpoint(app, &updates, &from, &to, force) {
        with(|i| i.state.phase = Phase::Staged);
        publish(app);
        return Err(e);
    }
    let launched = finish::launch(&finish::Job {
        updates: &updates,
        app: &paths.app,
        slot: &slot,
        previous: &previous,
        from: &from,
        to: &to,
        app_pid: std::process::id(),
        meta_url: META_URL,
    });
    if let Err(e) = launched {
        readiness::clear_checkpoint(&updates);
        fail(
            app,
            Fail(
                ErrorKind::Failed,
                format!("Could not start the installer: {e}"),
            ),
        );
        with(|i| i.state.phase = Phase::Staged);
        publish(app);
        return Err(e);
    }
    publish(app);
    crate::quit::quit_app(app, &format!("update restart {from} → {to}"));
    Ok(())
}

/// Otto ▸ Check for Updates…: bring the main window forward (also when
/// hidden or minimized), ask its SPA to open the update dialog, and check.
pub fn on_menu(app: &AppHandle) {
    tell_main(app, MENU_ID);
    let handle = app.clone();
    tokio::spawn(async move { check(&handle, CheckMode::Manual).await });
}

/// Otto ▸ Restart to Update to <version>: the main window's SPA counts what
/// keeps running, confirms once, then calls `update_restart`.
pub fn on_restart_menu(app: &AppHandle) {
    tell_main(app, RESTART_MENU_ID);
}

/// Bring the main window forward (also when hidden or minimized) and hand
/// its SPA the menu id.
fn tell_main(app: &AppHandle, id: &str) {
    let _ = crate::popout::open_in_otto(app.clone(), None);
    if let Some(win) = crate::windows::primary_window(app) {
        let _ = app.emit_to(String::from(win.label()), "otto://menu", id);
    }
}

fn snapshot() -> UpdateState {
    with(|i| i.state.clone()).unwrap_or_default()
}

pub fn update_state() -> UpdateState {
    snapshot()
}

/// A manual check (shows a skipped version too), or a quick pre-restart check
/// (`quick: true`, capped at 4 s); resolves after it ends.
pub async fn update_check(app: AppHandle, quick: Option<bool>) -> UpdateState {
    let mode = if quick.unwrap_or(false) {
        CheckMode::PreRestart
    } else {
        CheckMode::Manual
    };
    check(&app, mode).await;
    snapshot()
}

pub fn update_download(app: AppHandle) -> UpdateState {
    download(&app, false);
    snapshot()
}

/// Download and verify the superseding `state.newer` release instead of
/// installing the older staged bundle.
pub fn update_download_newer(app: AppHandle) -> UpdateState {
    download_newer(&app, false);
    snapshot()
}

pub fn update_restart(app: AppHandle, expected_version: Option<String>) -> Result<(), String> {
    restart(&app, expected_version, false)
}

#[allow(dead_code)]
pub fn update_restart_forced(
    app: AppHandle,
    expected_version: Option<String>,
    force: bool,
) -> Result<(), String> {
    restart(&app, expected_version, force)
}

/// Snapshot of active work items and detached panes before restarting (OT-38.01).
#[allow(dead_code)]
pub fn update_readiness() -> ReadinessInventory {
    readiness::snapshot_inventory()
}

/// Register/update an active in-flight task (workflow write, unsaved draft, build)
/// in the pre-update readiness inventory (OT-38.01).
#[allow(dead_code)]
pub fn update_report_work(item: ActiveWorkItem) -> ReadinessInventory {
    readiness::register_work(item);
    readiness::snapshot_inventory()
}

/// Mark an active task as cleanly checkpointed/flushed (OT-38.01).
#[allow(dead_code)]
pub fn update_mark_checkpointed(id: String) -> ReadinessInventory {
    readiness::mark_checkpointed(&id);
    readiness::snapshot_inventory()
}

/// Remove a completed task from the pre-update readiness inventory (OT-38.01).
#[allow(dead_code)]
pub fn update_clear_work(id: String) -> ReadinessInventory {
    readiness::clear_work(&id);
    readiness::snapshot_inventory()
}

/// Live disk headroom snapshot relative to the critical state reserve (OT-38.03).
#[allow(dead_code)]
pub fn update_disk_headroom() -> Option<DiskHeadroomReport> {
    with(|i| {
        let guard = fetch::DiskHeadroomGuard::for_critical_state(&i.paths.updates());
        let need = stage::needed_bytes(&i.paths.app);
        let avail = guard.available_bytes()?;
        let report = guard.evaluate(avail, need);
        i.state.disk_headroom = Some(report.clone());
        Some(report)
    })
    .flatten()
}

/// "Install updates automatically" (download + stage in the background).
pub fn update_set_auto(app: AppHandle, on: bool) -> UpdateState {
    with(|i| {
        i.prefs.auto_install = on;
        i.state.auto_install = on;
        save_prefs(&i.paths.prefs(), &i.prefs);
    });
    publish(&app);
    snapshot()
}

/// "Include release candidates", then a check with the new choice: it offers
/// a candidate, or forgets the one on offer.
pub fn update_set_prereleases(app: AppHandle, on: bool) -> UpdateState {
    with(|i| {
        i.prefs.prereleases = on;
        i.state.prereleases = on;
        save_prefs(&i.paths.prefs(), &i.prefs);
    });
    publish(&app);
    let handle = app.clone();
    tokio::spawn(async move { check(&handle, CheckMode::Background).await });
    snapshot()
}

/// Skip `version` (hidden from automatic checks), or unskip with `null`.
pub fn update_skip(app: AppHandle, version: Option<String>) -> UpdateState {
    let url = endpoint(&plugin_config(&app));
    with(|i| {
        let known = i.update.is_some();
        let known_newer = i
            .newer_update
            .as_ref()
            .map(|u| newer_from_update(u, url.as_ref()));
        apply_skip(
            &mut i.state,
            &mut i.prefs,
            version,
            known,
            known_newer.as_ref(),
        );
        save_prefs(&i.paths.prefs(), &i.prefs);
    });
    publish(&app);
    snapshot()
}

/// The UI showed `last_result` (toast / inline notice): forget it.
pub fn update_result_seen(app: AppHandle) -> UpdateState {
    with(|i| {
        i.state.last_result = None;
        i.state.post_upgrade = None;
        i.state.restored_checkpoint = None;
        finish::clear_result(&i.paths.updates());
        readiness::clear_checkpoint(&i.paths.updates());
    });
    publish(&app);
    snapshot()
}

/// Preview compatibility of installed plugins against the candidate update
/// version (OT-38.11).
pub fn update_plugin_compatibility(target_version: Option<String>) -> PluginCompatibilityReport {
    with(|i| {
        let ver = target_version
            .or_else(|| i.state.version.clone())
            .unwrap_or_else(|| i.state.current.clone());
        let report =
            policy::preview_plugin_compatibility(&i.paths.data, &ver, verify::EXPECTED_API_VERSION);
        i.state.plugin_compatibility = Some(report.clone());
        report
    })
    .unwrap_or_else(|| {
        policy::evaluate_plugin_compatibility(
            &[],
            env!("CARGO_PKG_VERSION"),
            verify::EXPECTED_API_VERSION,
        )
    })
}

/// Apply a bandwidth cap preference update while keeping transient `active_call`
/// state strictly host-owned so changing presets from a stale panel never turns
/// off active-call throttling (OT-38.12).
fn apply_bandwidth_cap_preferences(
    cap: &mut policy::BandwidthCap,
    manual_kbps: Option<u32>,
    active_call_kbps: Option<u32>,
) {
    cap.manual_kbps = manual_kbps;
    if let Some(c) = active_call_kbps {
        cap.active_call_kbps = c.max(32);
    }
}

/// Update bandwidth cap settings (including automatic throttling during active
/// calls) and persist across launches (OT-38.12).
pub fn update_set_bandwidth_cap(
    app: AppHandle,
    manual_kbps: Option<u32>,
    active_call_kbps: Option<u32>,
    _active_call: Option<bool>,
) -> UpdateState {
    with(|i| {
        // Keep transient room/call state strictly host-owned (`set_active_call_from_host`).
        apply_bandwidth_cap_preferences(&mut i.prefs.bandwidth_cap, manual_kbps, active_call_kbps);
        i.state.bandwidth_cap = i.prefs.bandwidth_cap.clone();
        save_prefs(&i.paths.prefs(), &i.prefs);
    });
    publish(&app);
    snapshot()
}

/// Combined free-space breakdown for staging + rollback + critical reserve (OT-38.14).
pub fn update_space_requirements() -> SpaceRequirementBreakdown {
    with(|i| {
        let avail = stage::free_bytes(&i.paths.updates());
        let breakdown = stage::space_requirement_breakdown(&i.paths.app, i.state.size, avail);
        i.state.space_breakdown = Some(breakdown.clone());
        breakdown
    })
    .unwrap_or_else(|| {
        let fallback = PathBuf::from(INSTALL_PATH);
        stage::space_requirement_breakdown(&fallback, None, stage::free_bytes(&fallback))
    })
}

/// Acknowledge completion (or failure) of a pre-update checkpoint flush from
/// an open app window (OT-38.01).
pub fn update_checkpoint_ack(
    request_id: String,
    window_label: String,
    ok: bool,
    error: Option<String>,
    checkpointed_ids: Vec<String>,
) -> bool {
    readiness::acknowledge_checkpoint(&request_id, &window_label, ok, error, checkpointed_ids)
}

/// Update active-call throttling state directly from live desktop call/room
/// lifecycle events so ongoing transfers throttle immediately (OT-38.12).
pub fn set_active_call_from_host(app: &AppHandle, active: bool) {
    let changed = with(|i| {
        if i.prefs.bandwidth_cap.active_call == active {
            return false;
        }
        i.prefs.bandwidth_cap.active_call = active;
        i.state.bandwidth_cap = i.prefs.bandwidth_cap.clone();
        true
    })
    .unwrap_or(false);
    if changed {
        publish(app);
    }
}

/// Persist or clear a user-selected restart deferral across launches (OT-38.15).
pub fn update_defer_restart(
    app: AppHandle,
    version: Option<String>,
    hours: Option<u32>,
    reason: Option<DeferralReason>,
) -> UpdateState {
    with(|i| {
        match (version, hours) {
            (Some(v), Some(h)) if h > 0 => {
                let now = now_secs();
                let deferral = RestartDeferral {
                    version: v.clone(),
                    until_epoch_secs: now.saturating_add(i64::from(h) * 3600),
                    reason: reason.unwrap_or(DeferralReason::ForHours),
                    set_at: now,
                };
                i.state.restart_prompt_suppressed = i
                    .state
                    .version
                    .as_deref()
                    .is_some_and(|sv| deferral.is_active_for(sv, now));
                i.prefs.restart_deferral = Some(deferral.clone());
                i.state.restart_deferral = Some(deferral);
            }
            _ => {
                i.prefs.restart_deferral = None;
                i.state.restart_deferral = None;
                i.state.restart_prompt_suppressed = false;
            }
        }
        save_prefs(&i.paths.prefs(), &i.prefs);
    });
    publish(&app);
    snapshot()
}

/// Filter pending release notes by enabled modules and attach canonical
/// command/setting deep-links (OT-38.17).
pub fn update_filtered_notes(
    enabled_modules: Vec<String>,
    notes_override: Option<String>,
) -> Vec<ReleaseNoteItem> {
    let notes = notes_override.or_else(|| with(|i| i.state.notes.clone()).flatten());
    match notes {
        Some(md) => policy::filter_release_notes(&md, &enabled_modules),
        None => Vec::new(),
    }
}

/// True while an update download or restart handover is active (used by
/// `quit::inspect_quit_blockers` for OT-38.19).
pub fn is_busy_for_quit() -> Option<String> {
    with(|i| match i.state.phase {
        Phase::Downloading => Some(format!(
            "Downloading Otto {}",
            i.state.version.as_deref().unwrap_or("update")
        )),
        Phase::Restarting => Some("Handing off staged update to installer".into()),
        _ => None,
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use testkit::{temp_dir, Kit, Minisign, Server};

    #[test]
    fn the_test_identity_is_never_the_release_channel() {
        use base64::Engine as _;
        let real_conf = r#"{"plugins": {"updater": {"pubkey": "dW50cnVzdGVkIGNvbW1lbnQ6IHJlYWwKUldRUkVBTEtFWQo="}}}"#;
        let real =
            r#"{"test": false, "acceptedLeaves": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}"#;
        assert!(!test_config(real, real_conf));
        assert!(test_config(
            r#"{"test": true, "acceptedLeaves": []}"#,
            real_conf
        ));
        assert!(test_config("{}", real_conf), "no marker counts as TEST");
        // The TEST certificate, even marked not-test (any case).
        assert!(test_config(
            r#"{"test": false, "acceptedLeaves": ["E2FD4736E55446F39C4151E258A6F260B1AE40CC"]}"#,
            real_conf
        ));
        // The TEST update key, under any comment line and stray whitespace.
        let test_key = "untrusted comment: my key\r\n RWTyiF3QLup9KFyJGN8hznaMtX/zcuCEU/GZgVSIqZ5XDDir1/SNLm8G \r\n";
        let conf = format!(
            r#"{{"plugins": {{"updater": {{"pubkey": "{}"}}}}}}"#,
            base64::engine::general_purpose::STANDARD.encode(test_key)
        );
        assert!(test_config(real, &conf));
        // The repo carries the owner's Developer ID team and update key.
        assert_eq!(
            release_channel(test_config(RELEASE_IDENTITY, DESKTOP_CONF), Some("release")),
            Channel::Release
        );
    }

    #[test]
    fn only_a_release_compile_is_on_the_release_channel() {
        assert_eq!(release_channel(false, Some("release")), Channel::Release);
        assert_eq!(
            release_channel(true, Some("release")),
            Channel::Source,
            "debug builds never update"
        );
        assert_eq!(
            release_channel(false, None),
            Channel::Source,
            "deploy.sh / cargo build"
        );
        assert_eq!(release_channel(false, Some("Release")), Channel::Source);
        // This test binary is itself a source build.
        assert_eq!(channel(), Channel::Source);
    }

    #[test]
    fn a_copy_outside_applications_or_without_write_access_is_blocked() {
        let dir = temp_dir("blocker");
        let apps = dir.join("apps");
        let app = apps.join("X.app");
        std::fs::create_dir_all(&app).unwrap();
        assert_eq!(install_blocker(&app, &app, &dir), None);
        // C1-026: the staging dir on another volume would make the swap fail (EXDEV).
        assert!(install_blocker(&app, &app, Path::new("/dev"))
            .unwrap()
            .contains("another disk"));
        let elsewhere = dir.join("Downloads/X.app");
        assert!(install_blocker(&elsewhere, &app, &dir)
            .unwrap()
            .contains("Move Otto to the Applications folder"));
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o555)).unwrap();
        let why = install_blocker(&app, &app, &dir).unwrap();
        assert!(
            why.contains("can't replace apps") && why.contains("DMG"),
            "{why}"
        );
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_gives_the_endpoint_the_signers_and_the_release_page() {
        let cfg = serde_json::json!({
            "pubkey": "x",
            "endpoints": ["https://github.com/acme/otto/releases/latest/download/latest.json"],
        });
        let url = endpoint(&cfg).unwrap();
        let leaf = "E2FD4736E55446F39C4151E258A6F260B1AE40CC";
        let two = format!(
            r#"{{"acceptedLeaves": ["{leaf}", "{}", "not-a-hash\" or anchor apple"]}}"#,
            "a".repeat(40)
        );
        assert_eq!(
            signers(&two),
            [
                format!("certificate leaf = H\"{}\"", leaf.to_lowercase()),
                format!("certificate leaf = H\"{}\"", "a".repeat(40))
            ],
            "hex leaves only — nothing else reaches the requirement"
        );
        assert_eq!(
            signers(r#"{"acceptedTeams": ["ABCDE12345", "x\" or anchor apple", "abcde12345"]}"#),
            [
                "(anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
              and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
              and certificate leaf[subject.OU] = \"ABCDE12345\")"
            ],
            "Team IDs only"
        );
        assert_eq!(
            signers(RELEASE_IDENTITY).len(),
            1,
            "the shipped file parses"
        );
        assert_eq!(
            release_url(&url, "0.5.5").unwrap(),
            "https://github.com/acme/otto/releases/tag/v0.5.5"
        );
        assert!(signers("{}").is_empty(), "missing = none = fail closed");
        assert!(release_url(&"https://example.com/a/b/releases/x".parse().unwrap(), "1").is_none());
    }

    fn mock_app(pubkey: &str, version: &str) -> AppHandle {
        AppHandle {
            update_test: Some(Arc::new((pubkey.into(), version.into()))),
        }
    }

    fn manifest(version: &str, url: &str, sig: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "version": version,
            "notes": "## What's new\n- things",
            "pub_date": "2026-11-25T12:00:00Z",
            "platforms": {(super::manifest::target()): {"url": url, "signature": sig, "size": 1234}},
        }))
        .unwrap()
    }

    /// End to end on loopback: TEST-signed latest.json + archive served
    /// locally, the plugin's parsing/comparison/minisign + version binding,
    /// then staging with codesign checks — and each way it must refuse.
    #[tokio::test]
    async fn a_served_update_is_found_verified_and_staged_and_bad_ones_are_refused() {
        let keys = Minisign::new();
        let kit = Kit::new("e2e");
        let leaf = kit.identity("Otto Updater TEST E2E");
        let signers = vec![format!("certificate leaf = H\"{leaf}\"")];
        let archive = kit.archive(&kit.bundle("v123", "1.2.3", "Otto Updater TEST E2E", false));
        let srv = Server::start(vec![("/update.tar.gz", 200, archive.clone(), None)]);
        let archive_url = srv.url("/update.tar.gz").to_string();
        let app = mock_app(&keys.pubkey(), "1.2.2");
        let handle = app;
        let latest = srv.url("/latest.json");
        let updates = temp_dir("e2e-updates");

        // Happy path.
        srv.set(
            "/latest.json",
            200,
            manifest("1.2.3", &archive_url, &keys.sign(&archive, Some("1.2.3"))),
        );
        let u = find_update(&handle, &latest)
            .await
            .ok()
            .unwrap()
            .expect("1.2.3 > 1.2.2");
        assert_eq!(u.version, "1.2.3");
        let mut seen = 0;
        let app_dir = download_and_stage(&u, updates.clone(), signers.clone(), |got, _| seen = got)
            .await
            .ok()
            .unwrap();
        assert_eq!(seen, archive.len() as u64);
        assert_eq!(stage::bundle_version(&app_dir).unwrap(), "1.2.3");

        // Not newer: nothing to do.
        srv.set(
            "/latest.json",
            200,
            manifest("1.2.2", &archive_url, &keys.sign(&archive, Some("1.2.2"))),
        );
        assert!(find_update(&handle, &latest).await.ok().unwrap().is_none());

        // A newer version number paired with an older signed archive (replay).
        srv.set(
            "/latest.json",
            200,
            manifest("9.0.0", &archive_url, &keys.sign(&archive, Some("1.2.3"))),
        );
        let u = find_update(&handle, &latest).await.ok().unwrap().unwrap();
        let Err(Fail(kind, msg)) =
            download_and_stage(&u, updates.clone(), signers.clone(), |_, _| {}).await
        else {
            panic!("replay accepted")
        };
        assert_eq!(kind, ErrorKind::Verify, "{msg}");

        // A signature that binds no version at all.
        srv.set(
            "/latest.json",
            200,
            manifest("1.2.3", &archive_url, &keys.sign(&archive, None)),
        );
        let u = find_update(&handle, &latest).await.ok().unwrap().unwrap();
        assert!(
            download_and_stage(&u, updates.clone(), signers.clone(), |_, _| {})
                .await
                .is_err()
        );

        // Another key's signature.
        let other = Minisign::new();
        srv.set(
            "/latest.json",
            200,
            manifest("1.2.3", &archive_url, &other.sign(&archive, Some("1.2.3"))),
        );
        let u = find_update(&handle, &latest).await.ok().unwrap().unwrap();
        assert!(
            download_and_stage(&u, updates.clone(), signers.clone(), |_, _| {})
                .await
                .is_err()
        );

        // A tampered archive under a valid manifest.
        let mut bad = archive.clone();
        let mid = bad.len() / 2;
        bad[mid] ^= 0xff;
        srv.set("/update.tar.gz", 200, bad);
        srv.set(
            "/latest.json",
            200,
            manifest("1.2.3", &archive_url, &keys.sign(&archive, Some("1.2.3"))),
        );
        let u = find_update(&handle, &latest).await.ok().unwrap().unwrap();
        let Err(Fail(kind, _)) =
            download_and_stage(&u, updates.clone(), signers.clone(), |_, _| {}).await
        else {
            panic!("tampered accepted")
        };
        assert_eq!(kind, ErrorKind::Verify);

        // A download URL off the allowed hosts is refused before any download.
        srv.set(
            "/latest.json",
            200,
            manifest(
                "1.2.3",
                "https://evil.example/update.tar.gz",
                &keys.sign(&archive, Some("1.2.3")),
            ),
        );
        let Err(Fail(kind, msg)) = find_update(&handle, &latest).await else {
            panic!("evil host accepted")
        };
        assert!(
            kind == ErrorKind::Verify && msg.contains("evil.example"),
            "{msg}"
        );

        // An oversized manifest is refused before it is parsed.
        srv.set(
            "/latest.json",
            200,
            vec![b' '; fetch::MANIFEST_MAX as usize + 1],
        );
        let Err(Fail(_, msg)) = find_update(&handle, &latest).await else {
            panic!("huge manifest parsed")
        };
        assert!(msg.contains("larger"), "{msg}");
        let _ = std::fs::remove_dir_all(&updates);
    }

    #[test]
    fn release_candidates_come_from_the_highest_listed_version_with_a_manifest() {
        let endpoint = "https://github.com/acme/otto/releases/latest/download/latest.json";
        assert_eq!(
            listing_url(&endpoint.parse().unwrap()).unwrap().as_str(),
            "https://api.github.com/repos/acme/otto/releases?per_page=5"
        );
        assert!(listing_url(&"https://example.com/a/b/latest.json".parse().unwrap()).is_none());

        let release = |tag: &str, assets: &[&str]| {
            let asset = |name: &&str| {
                let url = format!("https://github.com/acme/otto/releases/download/{tag}/{name}");
                serde_json::json!({"name": name, "browser_download_url": url})
            };
            serde_json::json!({"tag_name": tag, "assets": assets.iter().map(asset).collect::<Vec<_>>()})
        };
        let mut releases = vec![
            release("walkthroughs", &["latest.json"]),
            release("v0.6.1-rc.2", &["latest.json"]),
            release("v0.6.1-rc.10", &["Otto.dmg", "latest.json"]),
            release("v0.7.0", &["Otto.dmg"]),
            release("v0.6.0", &["latest.json"]),
        ];
        let newest = |releases: &[serde_json::Value]| {
            newest_manifest(&serde_json::json!(releases)).map(|u| u.to_string())
        };
        assert_eq!(
            newest(&releases).unwrap(),
            "https://github.com/acme/otto/releases/download/v0.6.1-rc.10/latest.json",
            "rc.10 > rc.2; 0.7.0 has no manifest"
        );
        releases.push(release("v0.6.1", &["latest.json"]));
        assert_eq!(
            newest(&releases).unwrap(),
            "https://github.com/acme/otto/releases/download/v0.6.1/latest.json",
            "the final version is higher than its candidates"
        );
        assert_eq!(newest(&[]), None);
        let refused = serde_json::json!({"message": "API rate limit exceeded"});
        assert_eq!(newest_manifest(&refused), None);
    }

    #[tokio::test]
    async fn a_refused_or_empty_listing_leaves_the_latest_final_release() {
        let srv = Server::start(vec![("/empty", 200, b"[]".to_vec(), None)]);
        let (endpoint, rc) = (srv.url("/latest.json"), srv.url("/rc/latest.json"));
        srv.set("/limited", 403, b"{\"message\": \"rate limit\"}".to_vec());
        let listing = serde_json::json!([{
            "tag_name": "v1.2.3-rc.1",
            "assets": [{"name": "latest.json", "browser_download_url": rc.as_str()}],
        }]);
        srv.set("/releases", 200, serde_json::to_vec(&listing).unwrap());
        assert_eq!(manifest_url(&endpoint, &srv.url("/releases")).await, rc);
        assert_eq!(
            manifest_url(&endpoint, &srv.url("/limited")).await,
            endpoint
        );
        assert_eq!(manifest_url(&endpoint, &srv.url("/empty")).await, endpoint);
    }

    /// C1-012: a version that failed is skipped persistently the moment its
    /// result is applied — at launch or when an in-flight finisher's lands.
    #[test]
    fn a_failed_version_is_skipped_once_its_result_is_applied() {
        let (mut st, mut prefs) = (UpdateState::default(), Prefs::default());
        let r = |ok, skip| LastResult {
            ok,
            skip,
            from: "1.0.0".into(),
            to: "1.0.1".into(),
            reason: String::new(),
            log: String::new(),
        };
        assert!(!apply_result(&mut st, &mut prefs, Some(r(true, false))));
        assert_eq!(prefs.skipped, None);
        assert!(
            !apply_result(&mut st, &mut prefs, Some(r(false, false))),
            "interrupted: not skipped"
        );
        assert!(apply_result(&mut st, &mut prefs, Some(r(false, true))));
        assert_eq!(
            (prefs.skipped.as_deref(), st.skipped.as_deref()),
            (Some("1.0.1"), Some("1.0.1"))
        );
        assert!(st.last_result.is_some());
        assert!(
            !apply_result(&mut st, &mut prefs, Some(r(false, true))),
            "already skipped: nothing to save"
        );
    }

    #[test]
    fn recovery_broadcasts_whenever_a_result_landed_even_when_prefs_unchanged() {
        let r = |ok, skip| LastResult {
            ok,
            skip,
            from: "1.0.0".into(),
            to: "1.0.1".into(),
            reason: String::new(),
            log: String::new(),
        };
        let mut st = UpdateState::default();
        let mut prefs = Prefs::default();
        assert_eq!(
            apply_recovered_result(&mut st, &mut prefs, None),
            (false, false)
        );
        // Successful install: prefs unchanged, MUST still publish!
        assert_eq!(
            apply_recovered_result(&mut st, &mut prefs, Some(r(true, false))),
            (true, false)
        );
        // Rollback without skip: prefs unchanged, MUST still publish!
        assert_eq!(
            apply_recovered_result(&mut st, &mut prefs, Some(r(false, false))),
            (true, false)
        );
        // Rollback with new skip: both publish AND save prefs.
        assert_eq!(
            apply_recovered_result(&mut st, &mut prefs, Some(r(false, true))),
            (true, true)
        );
        // Rollback with already-skipped version: prefs unchanged, MUST still publish!
        assert_eq!(
            apply_recovered_result(&mut st, &mut prefs, Some(r(false, true))),
            (true, false)
        );
    }

    /// C1-029: Unskip brings a known update back; skip hides it; a check
    /// that finds nothing forgets the stale release.
    #[test]
    fn skip_and_unskip_move_the_offer_and_stale_releases_are_forgotten() {
        let (mut st, mut prefs) = (UpdateState::default(), Prefs::default());
        st.phase = Phase::Available;
        st.version = Some("1.0.1".into());
        st.notes = Some("n".into());
        apply_skip(&mut st, &mut prefs, Some("1.0.1".into()), true, None);
        assert_eq!(st.phase, Phase::Idle);
        apply_skip(&mut st, &mut prefs, None, true, None);
        assert_eq!((st.phase, prefs.skipped.clone()), (Phase::Available, None));
        st.forget_release();
        assert_eq!(
            (st.version.clone(), st.notes.clone(), st.release_url.clone()),
            (None, None, None)
        );
        st.phase = Phase::Idle;
        apply_skip(&mut st, &mut prefs, None, false, None);
        assert_eq!(st.phase, Phase::Idle, "nothing known: stays idle");
    }

    /// C1-026: two Restart clicks cannot both start a finisher.
    #[test]
    fn only_the_first_restart_click_begins_one() {
        let mut st = UpdateState {
            phase: Phase::Staged,
            version: Some("1.0.1".into()),
            ..Default::default()
        };
        assert_eq!(begin_restart(&mut st, None).as_deref(), Ok("1.0.1"));
        assert_eq!(st.phase, Phase::Restarting);
        assert!(begin_restart(&mut st, None).is_err());
    }

    #[test]
    fn is_newer_version_compares_semver() {
        assert!(is_newer_version("0.7.3", "0.7.2"));
        assert!(is_newer_version("0.7.10", "0.7.2"));
        assert!(is_newer_version("v0.7.3", "0.7.2"));
        assert!(is_newer_version("0.7.3", "0.7.3-rc.1"));
        assert!(is_newer_version("0.7.3-rc.2", "0.7.3-rc.1"));
        assert!(!is_newer_version("0.7.2", "0.7.2"));
        assert!(!is_newer_version("0.7.1", "0.7.2"));
        assert!(!is_newer_version("0.7.3-rc.1", "0.7.3"));
        assert!(!is_newer_version("not-a-version", "0.7.2"));
        assert!(!is_newer_version("0.7.3", "not-a-version"));
    }

    fn sample_newer(version: &str) -> NewerUpdate {
        NewerUpdate {
            version: version.into(),
            notes: Some(format!("Notes for {version}")),
            date: Some("2026-12-01T12:00:00Z".into()),
            size: Some(42_000),
            release_url: Some(format!("https://github.com/o/r/releases/tag/v{version}")),
        }
    }

    #[test]
    fn apply_staged_check_records_newer_and_auto_downloads_in_background() {
        let mut st = UpdateState {
            phase: Phase::Staged,
            version: Some("0.7.2".into()),
            checking_newer: true,
            ..Default::default()
        };
        let mut prefs = Prefs {
            auto_install: true,
            ..Default::default()
        };
        let mut newer_u: Option<&str> = None;

        let (auto, save) = apply_staged_check(
            &mut st,
            &mut newer_u,
            &mut prefs,
            "0.7.2",
            CheckMode::Background,
            1000,
            Ok(Some((sample_newer("0.7.3"), "u-0.7.3"))),
        );
        assert!(auto, "background + auto_install + unblocked auto-downloads");
        assert!(save);
        assert!(!st.checking_newer);
        assert_eq!(st.phase, Phase::Staged);
        assert_eq!(st.last_check, Some(1000));
        assert_eq!(prefs.last_check, Some(1000));
        assert_eq!(st.newer.as_ref().map(|n| n.version.as_str()), Some("0.7.3"));
        assert_eq!(newer_u, Some("u-0.7.3"));

        // Manual / PreRestart / blocked / auto_install=false record newer without auto-download.
        for (mode, auto_install, blocked) in [
            (CheckMode::Manual, true, None),
            (CheckMode::PreRestart, true, None),
            (CheckMode::Background, false, None),
            (CheckMode::Background, true, Some("not writable".into())),
        ] {
            st.checking_newer = true;
            st.newer = None;
            st.blocked = blocked;
            prefs.auto_install = auto_install;
            newer_u = None;
            let (auto, _) = apply_staged_check(
                &mut st,
                &mut newer_u,
                &mut prefs,
                "0.7.2",
                mode,
                1001,
                Ok(Some((sample_newer("0.7.3"), "u-0.7.3"))),
            );
            assert!(!auto, "{mode:?} auto={auto_install}");
            assert_eq!(st.newer.as_ref().map(|n| n.version.as_str()), Some("0.7.3"));
        }
    }

    #[test]
    fn apply_staged_check_clears_newer_when_same_older_none_or_skipped() {
        let mut st = UpdateState {
            phase: Phase::Staged,
            version: Some("0.7.2".into()),
            checking_newer: true,
            newer: Some(sample_newer("0.7.3")),
            ..Default::default()
        };
        let mut prefs = Prefs::default();
        let mut newer_u: Option<&str> = Some("u-0.7.3");

        // Same version clears newer.
        let (auto, _) = apply_staged_check(
            &mut st,
            &mut newer_u,
            &mut prefs,
            "0.7.2",
            CheckMode::Background,
            2000,
            Ok(Some((sample_newer("0.7.2"), "u-0.7.2"))),
        );
        assert!(!auto);
        assert!(st.newer.is_none() && newer_u.is_none());

        // Older version clears newer.
        st.newer = Some(sample_newer("0.7.3"));
        newer_u = Some("u-0.7.3");
        apply_staged_check(
            &mut st,
            &mut newer_u,
            &mut prefs,
            "0.7.2",
            CheckMode::Manual,
            2001,
            Ok(Some((sample_newer("0.7.1"), "u-0.7.1"))),
        );
        assert!(st.newer.is_none() && newer_u.is_none());

        // None clears newer.
        st.newer = Some(sample_newer("0.7.3"));
        newer_u = Some("u-0.7.3");
        apply_staged_check(
            &mut st,
            &mut newer_u,
            &mut prefs,
            "0.7.2",
            CheckMode::PreRestart,
            2002,
            Ok(None),
        );
        assert!(st.newer.is_none() && newer_u.is_none());

        // Skipped version is suppressed in Background and PreRestart, shown in Manual.
        prefs.skipped = Some("0.7.3".into());
        for mode in [CheckMode::Background, CheckMode::PreRestart] {
            apply_staged_check(
                &mut st,
                &mut newer_u,
                &mut prefs,
                "0.7.2",
                mode,
                2003,
                Ok(Some((sample_newer("0.7.3"), "u-0.7.3"))),
            );
            assert!(st.newer.is_none(), "{mode:?} must honour skipped");
        }
        apply_staged_check(
            &mut st,
            &mut newer_u,
            &mut prefs,
            "0.7.2",
            CheckMode::Manual,
            2004,
            Ok(Some((sample_newer("0.7.3"), "u-0.7.3"))),
        );
        assert_eq!(
            st.newer.as_ref().map(|n| n.version.as_str()),
            Some("0.7.3"),
            "manual check shows skipped newer release"
        );
    }

    #[test]
    fn apply_staged_check_preserves_staged_on_error_and_discards_stale_phase() {
        let mut st = UpdateState {
            phase: Phase::Staged,
            version: Some("0.7.2".into()),
            checking_newer: true,
            newer: Some(sample_newer("0.7.3")),
            ..Default::default()
        };
        let mut prefs = Prefs::default();
        let mut newer_u: Option<&str> = Some("u-0.7.3");

        // Network error must never clobber Phase::Staged or erase a known newer.
        let (auto, save) = apply_staged_check(
            &mut st,
            &mut newer_u,
            &mut prefs,
            "0.7.2",
            CheckMode::PreRestart,
            3000,
            Err(()),
        );
        assert!(!auto && save);
        assert!(!st.checking_newer);
        assert_eq!(st.phase, Phase::Staged);
        assert_eq!(st.version.as_deref(), Some("0.7.2"));
        assert_eq!(st.newer.as_ref().map(|n| n.version.as_str()), Some("0.7.3"));

        // Stale result when phase moved off Staged is discarded.
        st.phase = Phase::Downloading;
        st.checking_newer = true;
        st.newer = None;
        newer_u = None;
        let (auto, save) = apply_staged_check(
            &mut st,
            &mut newer_u,
            &mut prefs,
            "0.7.2",
            CheckMode::Background,
            3001,
            Ok(Some((sample_newer("0.7.4"), "u-0.7.4"))),
        );
        assert!(!auto && !save);
        assert!(!st.checking_newer);
        assert!(st.newer.is_none() && newer_u.is_none());
        assert_eq!(prefs.last_check, Some(3000));

        // Stale result when staged_version changed (0.7.3 promoted) is discarded.
        st.phase = Phase::Staged;
        st.version = Some("0.7.3".into());
        st.checking_newer = true;
        let (auto, save) = apply_staged_check(
            &mut st,
            &mut newer_u,
            &mut prefs,
            "0.7.2",
            CheckMode::Background,
            3002,
            Ok(Some((sample_newer("0.7.3"), "u-0.7.3"))),
        );
        assert!(!auto && !save);
        assert!(!st.checking_newer);
        assert_eq!(prefs.last_check, Some(3000));
    }

    #[test]
    fn supersede_download_restores_staged_on_failure() {
        let make_fallback = || StagedSnapshot {
            version: Some("0.7.2".into()),
            notes: Some("0.7.2 notes".into()),
            date: Some("2026-11-20T00:00:00Z".into()),
            size: Some(100),
            received: 100,
            release_url: Some("https://github.com/o/r/releases/tag/v0.7.2".into()),
            update: Some("u-0.7.2"),
            attempted_newer: sample_newer("0.7.3"),
            attempted_update: "u-0.7.3",
        };

        // Manual failure with intact staged bundle restores Staged(0.7.2) + newer(0.7.3) + error.
        let mut st = UpdateState {
            phase: Phase::Downloading,
            version: Some("0.7.3".into()),
            ..Default::default()
        };
        let (mut cur_u, mut newer_u) = (Some("u-0.7.3"), None);
        let restored = restore_staged_on_failure(
            &mut st,
            &mut cur_u,
            &mut newer_u,
            Some(make_fallback()),
            true,
            false,
            ErrorKind::Offline,
            "offline".into(),
        );
        assert!(restored);
        assert_eq!(st.phase, Phase::Staged);
        assert_eq!(st.version.as_deref(), Some("0.7.2"));
        assert_eq!(st.notes.as_deref(), Some("0.7.2 notes"));
        assert_eq!(st.newer.as_ref().map(|n| n.version.as_str()), Some("0.7.3"));
        assert_eq!(cur_u, Some("u-0.7.2"));
        assert_eq!(newer_u, Some("u-0.7.3"));
        assert_eq!(st.error.as_deref(), Some("offline"));
        assert_eq!(st.error_kind, Some(ErrorKind::Offline));

        // Background failure stays silent (no error banner) while still restoring 0.7.2 + newer 0.7.3.
        st.phase = Phase::Downloading;
        st.version = Some("0.7.3".into());
        let restored = restore_staged_on_failure(
            &mut st,
            &mut cur_u,
            &mut newer_u,
            Some(make_fallback()),
            true,
            true,
            ErrorKind::Offline,
            "offline".into(),
        );
        assert!(restored);
        assert_eq!(st.phase, Phase::Staged);
        assert_eq!(st.version.as_deref(), Some("0.7.2"));
        assert_eq!(st.newer.as_ref().map(|n| n.version.as_str()), Some("0.7.3"));
        assert!(st.error.is_none() && st.error_kind.is_none());

        // Missing slot on disk falls back to Phase::Error.
        st.phase = Phase::Downloading;
        st.version = Some("0.7.3".into());
        let restored = restore_staged_on_failure(
            &mut st,
            &mut cur_u,
            &mut newer_u,
            Some(make_fallback()),
            false,
            false,
            ErrorKind::Verify,
            "bad sig".into(),
        );
        assert!(!restored);
        assert_eq!(st.phase, Phase::Error);
        assert_eq!(st.error.as_deref(), Some("bad sig"));
        assert_eq!(st.error_kind, Some(ErrorKind::Verify));
    }

    #[test]
    fn begin_restart_checks_expected_version() {
        let mut st = UpdateState {
            phase: Phase::Staged,
            version: Some("0.7.3".into()),
            ..Default::default()
        };
        // Mismatch: user confirmed 0.7.2 while background staging promoted 0.7.3.
        let err = begin_restart(&mut st, Some("0.7.2")).unwrap_err();
        assert!(err.contains("0.7.3") && err.contains("0.7.2"), "{err}");
        assert_eq!(st.phase, Phase::Staged, "phase must not change on mismatch");

        // Matching version transitions Staged -> Restarting.
        assert_eq!(
            begin_restart(&mut st, Some("0.7.3")).as_deref(),
            Ok("0.7.3")
        );
        assert_eq!(st.phase, Phase::Restarting);
        assert!(begin_restart(&mut st, Some("0.7.3")).is_err());
    }

    #[test]
    fn skip_and_unskip_affect_newer_while_staged() {
        let newer = sample_newer("0.7.3");
        let mut st = UpdateState {
            phase: Phase::Staged,
            version: Some("0.7.2".into()),
            newer: Some(newer.clone()),
            error: Some("prev err".into()),
            error_kind: Some(ErrorKind::Offline),
            ..Default::default()
        };
        let mut prefs = Prefs::default();

        // Skipping 0.7.3 hides the newer banner but keeps 0.7.2 staged.
        apply_skip(
            &mut st,
            &mut prefs,
            Some("0.7.3".into()),
            true,
            Some(&newer),
        );
        assert_eq!(st.phase, Phase::Staged);
        assert_eq!(st.version.as_deref(), Some("0.7.2"));
        assert_eq!(st.skipped.as_deref(), Some("0.7.3"));
        assert_eq!(prefs.skipped.as_deref(), Some("0.7.3"));
        assert!(st.newer.is_none());
        assert!(st.error.is_none());

        // Unskipping brings 0.7.3 back into state.newer while 0.7.2 stays staged.
        apply_skip(&mut st, &mut prefs, None, true, Some(&newer));
        assert_eq!(st.phase, Phase::Staged);
        assert_eq!(st.skipped, None);
        assert_eq!(prefs.skipped, None);
        assert_eq!(st.newer.as_ref(), Some(&newer));
    }

    /// Otto ▸ Restart to Update to <version> exists only while an update is staged.
    #[test]
    fn the_restart_menu_item_is_there_only_while_staged() {
        let at = |phase| {
            restart_label(&UpdateState {
                phase,
                version: Some("0.7.2".into()),
                ..Default::default()
            })
        };
        assert_eq!(
            at(Phase::Staged).as_deref(),
            Some("Restart to Update to 0.7.2")
        );
        for p in [
            Phase::Idle,
            Phase::Checking,
            Phase::UpToDate,
            Phase::Available,
            Phase::Downloading,
            Phase::Restarting,
            Phase::Error,
        ] {
            assert_eq!(at(p), None, "{p:?}");
        }
        let unknown = UpdateState {
            phase: Phase::Staged,
            ..Default::default()
        };
        assert_eq!(restart_label(&unknown), None);
    }

    #[test]
    fn user_applications_folder_is_accepted_alongside_system_applications() {
        let dir = temp_dir("user-apps");
        let home = dir.join("home");
        let user_apps = home.join("Applications");
        let bundle_name = Path::new(INSTALL_PATH).file_name().unwrap();
        let user_app = user_apps.join(bundle_name);
        std::fs::create_dir_all(&user_app).unwrap();

        let allowed = allowed_install_paths(Some(&home));
        assert!(allowed.contains(&PathBuf::from(INSTALL_PATH)));
        assert!(allowed.contains(&user_app));

        assert_eq!(
            resolve_install_path(Some(&user_app), Some(&home)),
            user_app,
            "user Applications bundle resolves as its own install path"
        );
        assert_eq!(
            install_blocker_for_paths(&user_app, &allowed, &dir),
            None,
            "writable user Applications bundle on the same volume is allowed to self-update"
        );

        let downloads = home.join("Downloads").join(bundle_name);
        let blocked = install_blocker_for_paths(&downloads, &allowed, &dir).unwrap();
        assert!(
            blocked.contains("/Applications or ~/Applications"),
            "{blocked}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_label_honors_active_persisted_deferral_until_expiry() {
        let now = now_secs();
        let active = UpdateState {
            phase: Phase::Staged,
            version: Some("1.2.3".into()),
            restart_deferral: Some(RestartDeferral {
                version: "1.2.3".into(),
                until_epoch_secs: now + 3600,
                reason: DeferralReason::ForHours,
                set_at: now,
            }),
            ..Default::default()
        };
        assert_eq!(restart_label(&active), None);

        let expired = UpdateState {
            restart_deferral: Some(RestartDeferral {
                version: "1.2.3".into(),
                until_epoch_secs: now - 10,
                reason: DeferralReason::ForHours,
                set_at: now - 3610,
            }),
            ..active
        };
        assert_eq!(
            restart_label(&expired).as_deref(),
            Some("Restart to Update to 1.2.3")
        );
    }

    #[test]
    fn failed_post_upgrade_verification_downgrades_success_to_rollback_notice_and_skips() {
        let mut st = UpdateState {
            current: "1.2.3".into(),
            last_result: Some(LastResult {
                ok: true,
                skip: false,
                from: "1.2.2".into(),
                to: "1.2.3".into(),
                reason: "Updated to 1.2.3.".into(),
                log: "/tmp/finish.log".into(),
            }),
            ..Default::default()
        };
        let mut prefs = Prefs::default();
        let bad = verify::UpgradeVerification {
            ok: false,
            desktop_version: "1.2.3".into(),
            daemon_version: Some("1.2.3".into()),
            expected_api_version: verify::EXPECTED_API_VERSION,
            daemon_api_version: Some(99),
            checks: vec![],
            rollback_recommended: true,
            summary: "Post-upgrade verification failed: incompatible UI API v99.".into(),
        };
        assert!(apply_post_upgrade_verification(&mut st, &mut prefs, bad));
        assert_eq!(prefs.skipped.as_deref(), Some("1.2.3"));
        assert_eq!(st.skipped.as_deref(), Some("1.2.3"));
        let res = st.last_result.as_ref().unwrap();
        assert!(!res.ok && res.skip);
        assert!(res.reason.contains("incompatible UI API"), "{}", res.reason);
        assert!(st.post_upgrade.as_ref().unwrap().rollback_recommended);
    }

    #[test]
    fn changing_call_cap_preset_during_active_call_preserves_host_throttling_ot38_12() {
        let mut cap = policy::BandwidthCap {
            manual_kbps: None,
            active_call_kbps: 512,
            active_call: true,
        };
        assert_eq!(cap.effective_bytes_per_sec(), Some(512 * 1024));
        // Updating active_call_kbps preference must NEVER reset host-owned active_call=true.
        apply_bandwidth_cap_preferences(&mut cap, None, Some(256));
        assert!(cap.active_call);
        assert_eq!(cap.active_call_kbps, 256);
        assert_eq!(cap.effective_bytes_per_sec(), Some(256 * 1024));
    }
}
