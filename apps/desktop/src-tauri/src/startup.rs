//! Desktop startup phase profiling, cold-vs-reopen accounting, active-pane
//! priority scheduling, deferred indexing gate, and opt-in content-free startup
//! diagnostics (OT-38.04, OT-38.05, OT-38.06, OT-38.07, OT-38.18).
//!
//! All state persists inside the provided data directory (isolated in tests)
//! via atomic JSON writes without touching the installed launchd supervisor.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const ACTIVE_PANE_FILE: &str = "last-active-pane.json";
const DIAGNOSTICS_PREFS_FILE: &str = "startup-diagnostics-prefs.json";
/// Quiet period after first user interaction before background indexing starts.
pub const DEFAULT_INDEXING_SETTLE_MS: u64 = 600;
/// Bounded maximum wait so indexing still runs if the app launches unattended.
pub const DEFAULT_INDEXING_MAX_WAIT_MS: u64 = 8_000;

/// Distinguishes a cold process launch from reopening an already-running app
/// window (e.g. clicking the Dock icon after hiding/closing windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchKind {
    ColdLaunch,
    WindowReopen,
}

/// One measured startup phase between process launch and first interaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupPhaseRecord {
    pub phase: String,
    pub start_ms: u64,
    pub duration_ms: u64,
    pub blocks_first_interaction: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Structured summary answering which startup phase delayed first interaction
/// (OT-38.04) while keeping cold launch separate from window reopens (OT-38.05).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupSummary {
    pub launch_kind: LaunchKind,
    pub cold_launch_ms: Option<u64>,
    pub first_interaction_ms: Option<u64>,
    pub slowest_phase: Option<String>,
    pub slowest_phase_ms: u64,
    pub delayed_reason: Option<String>,
    pub phases: Vec<StartupPhaseRecord>,
    pub reopen_count: u32,
    pub last_reopen_ms: Option<u64>,
    pub reopen_samples_ms: Vec<u64>,
    pub active_pane_first: bool,
    pub background_dashboards_deferred: bool,
    pub indexing_state: IndexingGateState,
}

/// Persisted identity of the pane/route the user was working in before exit so
/// the next launch restores it ahead of background dashboards (OT-38.06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastActivePane {
    pub window_label: String,
    pub pane_id: String,
    pub route: String,
    pub recorded_at: i64,
}

/// Priority tier assigned to startup workloads (OT-38.06).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadPriority {
    ActivePane = 0,
    PrimaryChrome = 1,
    BackgroundDashboard = 2,
    BackgroundIndex = 3,
}

/// Lifecycle of the background indexing deferral gate (OT-38.07).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexingGateState {
    PendingFirstInteraction,
    Settling,
    Released,
}

/// Pure, deterministic gate that defers background indexing until the first
/// user interaction settles (OT-38.07).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexingGate {
    pub state: IndexingGateState,
    pub settle_ms: u64,
    pub max_wait_ms: u64,
    pub first_interaction_at_ms: Option<u64>,
    pub released_at_ms: Option<u64>,
    pub deferred_tasks: Vec<String>,
}

impl Default for IndexingGate {
    fn default() -> Self {
        Self::new(DEFAULT_INDEXING_SETTLE_MS, DEFAULT_INDEXING_MAX_WAIT_MS)
    }
}

impl IndexingGate {
    pub fn new(settle_ms: u64, max_wait_ms: u64) -> Self {
        Self {
            state: IndexingGateState::PendingFirstInteraction,
            settle_ms,
            max_wait_ms,
            first_interaction_at_ms: None,
            released_at_ms: None,
            deferred_tasks: Vec::new(),
        }
    }

    /// Queue an indexing task; returns `true` if it may run immediately, or
    /// `false` if it was deferred until first interaction settles.
    pub fn enqueue(&mut self, task_id: impl Into<String>) -> bool {
        if self.state == IndexingGateState::Released {
            return true;
        }
        let id = task_id.into();
        if !self.deferred_tasks.contains(&id) {
            self.deferred_tasks.push(id);
        }
        false
    }

    /// Record a user interaction at `elapsed_ms` since launch.
    pub fn record_interaction(&mut self, elapsed_ms: u64) {
        if self.state == IndexingGateState::Released {
            return;
        }
        self.first_interaction_at_ms = Some(elapsed_ms);
        self.state = IndexingGateState::Settling;
    }

    /// Advance the clock to `now_ms`. Releases deferred indexing tasks once
    /// the first interaction has settled for `settle_ms`, or once `max_wait_ms`
    /// has elapsed unattended. Returns any tasks newly released to run.
    pub fn poll(&mut self, now_ms: u64) -> Vec<String> {
        if self.state == IndexingGateState::Released {
            return Vec::new();
        }
        let should_release = match self.first_interaction_at_ms {
            Some(at) => now_ms.saturating_sub(at) >= self.settle_ms,
            None => now_ms >= self.max_wait_ms,
        };
        if should_release {
            self.state = IndexingGateState::Released;
            self.released_at_ms = Some(now_ms);
            std::mem::take(&mut self.deferred_tasks)
        } else {
            Vec::new()
        }
    }
}

/// Opt-in preference for collecting startup diagnostics (OT-38.18).
/// Disabled by default so nothing is collected unless explicitly enabled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupDiagnosticsPrefs {
    pub enabled: bool,
    pub updated_at: i64,
}

/// Content-free startup diagnostics bundle (OT-38.18): strictly structural
/// phase timings, launch kind, version, and redaction metadata — zero file
/// paths, window titles, URLs, or user document text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupDiagnosticsBundle {
    pub schema_version: u32,
    pub captured_at: i64,
    pub app_version: String,
    pub os: String,
    pub arch: String,
    pub launch_kind: LaunchKind,
    pub cold_launch_ms: Option<u64>,
    pub first_interaction_ms: Option<u64>,
    pub slowest_phase: Option<String>,
    pub slowest_phase_ms: u64,
    pub reopen_count: u32,
    pub phases: Vec<StartupPhaseRecord>,
    pub active_pane_first: bool,
    pub indexing_state: IndexingGateState,
    pub content_excluded: bool,
    pub redacted_fields: Vec<String>,
}

struct StartupTracker {
    boot_instant: Instant,
    cold_launch_ms: Option<u64>,
    first_interaction_ms: Option<u64>,
    open_phases: BTreeMap<String, (u64, bool)>,
    phases: Vec<StartupPhaseRecord>,
    reopen_samples_ms: Vec<u64>,
    active_pane_ready: bool,
    background_dashboards_deferred: bool,
    indexing_gate: IndexingGate,
}

impl StartupTracker {
    fn new() -> Self {
        Self {
            boot_instant: Instant::now(),
            cold_launch_ms: None,
            first_interaction_ms: None,
            open_phases: BTreeMap::new(),
            phases: Vec::new(),
            reopen_samples_ms: Vec::new(),
            active_pane_ready: false,
            background_dashboards_deferred: true,
            indexing_gate: IndexingGate::default(),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        self.boot_instant.elapsed().as_millis() as u64
    }

    fn begin_phase(&mut self, phase: &str, blocks_first_interaction: bool) {
        let start = self.elapsed_ms();
        self.open_phases
            .insert(phase.to_string(), (start, blocks_first_interaction));
    }

    fn end_phase(&mut self, phase: &str, detail: Option<String>) {
        let now = self.elapsed_ms();
        if let Some((start, blocks)) = self.open_phases.remove(phase) {
            self.phases.push(StartupPhaseRecord {
                phase: sanitize_phase_name(phase),
                start_ms: start,
                duration_ms: now.saturating_sub(start),
                blocks_first_interaction: blocks,
                detail: detail.map(|d| redact_diagnostic_detail(&d)),
            });
        }
    }

    fn record_phase_direct(&mut self, record: StartupPhaseRecord) {
        self.phases.push(StartupPhaseRecord {
            phase: sanitize_phase_name(&record.phase),
            detail: record.detail.map(|d| redact_diagnostic_detail(&d)),
            ..record
        });
    }

    fn mark_first_interaction(&mut self, elapsed_override_ms: Option<u64>) {
        let ms = elapsed_override_ms.unwrap_or_else(|| self.elapsed_ms());
        if self.first_interaction_ms.is_none() {
            self.first_interaction_ms = Some(ms);
        }
        if self.cold_launch_ms.is_none() {
            self.cold_launch_ms = Some(ms);
        }
        self.active_pane_ready = true;
        self.background_dashboards_deferred = false;
        self.indexing_gate.record_interaction(ms);
    }

    fn record_reopen(&mut self, duration_ms: u64) {
        if self.reopen_samples_ms.len() >= 64 {
            self.reopen_samples_ms.remove(0);
        }
        self.reopen_samples_ms.push(duration_ms);
    }

    fn summary(&self) -> StartupSummary {
        summarize_phases(
            LaunchKind::ColdLaunch,
            self.cold_launch_ms,
            self.first_interaction_ms,
            &self.phases,
            &self.reopen_samples_ms,
            self.active_pane_ready,
            self.background_dashboards_deferred,
            self.indexing_gate.state,
        )
    }
}

static TRACKER: LazyLock<Mutex<StartupTracker>> =
    LazyLock::new(|| Mutex::new(StartupTracker::new()));

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn sanitize_phase_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(64)
        .collect()
}

/// Strip user paths, tokens, emails, and potential document snippets so
/// startup diagnostics never leak document content (OT-38.18).
pub fn redact_diagnostic_detail(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(160));
    for word in input.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        let is_path = word.starts_with('/')
            || word.starts_with("~/")
            || word.contains("/Users/")
            || word.contains("\\Users\\");
        let is_secret = lower.starts_with("bearer")
            || lower.starts_with("sk-")
            || lower.starts_with("ghp_")
            || lower.starts_with("xoxb-")
            || lower.contains("token=")
            || lower.contains("secret=");
        let is_url = lower.starts_with("http://") || lower.starts_with("https://");
        let is_email = word.contains('@') && word.contains('.');
        if is_path {
            out.push_str("[redacted-path]");
        } else if is_secret {
            out.push_str("[redacted-secret]");
        } else if is_url {
            out.push_str("[redacted-url]");
        } else if is_email {
            out.push_str("[redacted-email]");
        } else {
            out.push_str(word);
        }
        if out.len() >= 160 {
            out.truncate(160);
            break;
        }
    }
    out
}

/// Pure analyzer identifying which blocking phase delayed first interaction
/// (OT-38.04) and separating cold launch from window reopen timings (OT-38.05).
#[allow(clippy::too_many_arguments)]
pub fn summarize_phases(
    launch_kind: LaunchKind,
    cold_launch_ms: Option<u64>,
    first_interaction_ms: Option<u64>,
    phases: &[StartupPhaseRecord],
    reopen_samples_ms: &[u64],
    active_pane_first: bool,
    background_dashboards_deferred: bool,
    indexing_state: IndexingGateState,
) -> StartupSummary {
    let slowest = phases
        .iter()
        .filter(|p| p.blocks_first_interaction)
        .max_by_key(|p| p.duration_ms)
        .or_else(|| phases.iter().max_by_key(|p| p.duration_ms));

    let (slowest_phase, slowest_phase_ms, delayed_reason) = match slowest {
        Some(p) if p.duration_ms > 0 => {
            let reason = format!(
                "{} took {} ms before first interaction",
                p.phase, p.duration_ms
            );
            (Some(p.phase.clone()), p.duration_ms, Some(reason))
        }
        Some(p) => (Some(p.phase.clone()), 0, None),
        None => (None, 0, None),
    };

    StartupSummary {
        launch_kind,
        cold_launch_ms,
        first_interaction_ms,
        slowest_phase,
        slowest_phase_ms,
        delayed_reason,
        phases: phases.to_vec(),
        reopen_count: reopen_samples_ms.len() as u32,
        last_reopen_ms: reopen_samples_ms.last().copied(),
        reopen_samples_ms: reopen_samples_ms.to_vec(),
        active_pane_first,
        background_dashboards_deferred,
        indexing_state,
    }
}

/// Order startup tasks so the persisted last active pane loads ahead of
/// background dashboards and background indexing (OT-38.06).
#[allow(dead_code)]
pub fn order_startup_loads(
    last_active: Option<&LastActivePane>,
    dashboards: &[String],
    index_jobs: &[String],
) -> Vec<(LoadPriority, String)> {
    let mut plan = Vec::new();
    if let Some(pane) = last_active {
        plan.push((
            LoadPriority::ActivePane,
            format!("{}:{}", pane.window_label, pane.route),
        ));
    }
    for dash in dashboards {
        if last_active.is_some_and(|p| p.route == *dash) {
            continue;
        }
        plan.push((LoadPriority::BackgroundDashboard, dash.clone()));
    }
    for job in index_jobs {
        plan.push((LoadPriority::BackgroundIndex, job.clone()));
    }
    plan.sort_by_key(|(prio, _)| *prio);
    plan
}

pub fn begin_phase(phase: &str, blocks_first_interaction: bool) {
    TRACKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .begin_phase(phase, blocks_first_interaction);
}

pub fn end_phase(phase: &str, detail: Option<String>) {
    TRACKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .end_phase(phase, detail);
}

#[allow(dead_code)]
pub fn record_phase(phase: &str, start_ms: u64, duration_ms: u64, blocks_first_interaction: bool) {
    TRACKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record_phase_direct(StartupPhaseRecord {
            phase: phase.to_string(),
            start_ms,
            duration_ms,
            blocks_first_interaction,
            detail: None,
        });
}

pub fn mark_first_interaction(elapsed_override_ms: Option<u64>) -> StartupSummary {
    let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    tracker.mark_first_interaction(elapsed_override_ms);
    tracker.summary()
}

pub fn record_reopen_duration(elapsed: Duration) {
    TRACKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record_reopen(elapsed.as_millis() as u64);
}

pub fn snapshot_summary() -> StartupSummary {
    TRACKER.lock().unwrap_or_else(|e| e.into_inner()).summary()
}

static ACTIVE_PANE_READY: LazyLock<(Mutex<bool>, std::sync::Condvar)> =
    LazyLock::new(|| (Mutex::new(false), std::sync::Condvar::new()));

/// Signal that the restored active pane has rendered/mounted so deferred
/// dashboards and secondary windows may now proceed (OT-38.06).
pub fn mark_active_pane_ready(route: &str) -> StartupSummary {
    {
        let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
        tracker.active_pane_ready = true;
        tracker.background_dashboards_deferred = false;
        tracker.end_phase("active_pane_restore", Some(route.to_string()));
    }
    let (lock, cvar) = &*ACTIVE_PANE_READY;
    let mut ready = lock.lock().unwrap_or_else(|e| e.into_inner());
    *ready = true;
    cvar.notify_all();
    snapshot_summary()
}

/// Wait up to `timeout` for the active pane to signal readiness before loading
/// deferred background dashboards or secondary windows (OT-38.06).
pub fn wait_for_active_pane_ready(timeout: Duration) -> bool {
    let (lock, cvar) = &*ACTIVE_PANE_READY;
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if *guard {
        return true;
    }
    let (next, _) = cvar
        .wait_timeout_while(guard, timeout, |ready| !*ready)
        .unwrap_or_else(|e| e.into_inner());
    *next
}

/// Extract the route that should be restored directly on `window_label`
/// (including single-window `"main"` restarts) before background dashboards
/// load (OT-38.06).
pub fn restore_route_for_window(
    last_pane: Option<&LastActivePane>,
    window_label: &str,
) -> Option<String> {
    let pane = last_pane?;
    if pane.window_label != window_label {
        return None;
    }
    let route = pane.route.trim();
    if route.is_empty() || route == "/" || route.starts_with("/tray") || route.starts_with("/bar") {
        return None;
    }
    Some(route.to_string())
}

type DeferredJob = Box<dyn FnOnce() + Send + 'static>;

static DEFERRED_JOBS: LazyLock<Mutex<BTreeMap<String, DeferredJob>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static DEFERRED_POLLER_RUNNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn enqueue_indexing_task(task_id: &str) -> bool {
    TRACKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .indexing_gate
        .enqueue(task_id)
}

pub fn poll_indexing_gate() -> Vec<String> {
    let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    let now = tracker.elapsed_ms();
    let released = tracker.indexing_gate.poll(now);
    drop(tracker);
    run_released_deferred_jobs(&released);
    released
}

fn run_released_deferred_jobs(released: &[String]) {
    if released.is_empty() {
        return;
    }
    let mut jobs = Vec::new();
    {
        let mut map = DEFERRED_JOBS.lock().unwrap_or_else(|e| e.into_inner());
        for id in released {
            if let Some(job) = map.remove(id) {
                jobs.push(job);
            }
        }
    }
    for job in jobs {
        job();
    }
}

/// Gate a real background indexing/warm task behind [`IndexingGate`] so it
/// never competes with first interaction, then automatically releases and runs
/// once first interaction settles or the unattended wait ceiling elapses
/// (OT-38.07).
pub fn schedule_deferred_indexing(
    task_id: impl Into<String>,
    work: impl FnOnce() + Send + 'static,
) -> bool {
    let id = task_id.into();
    if enqueue_indexing_task(&id) {
        work();
        return true;
    }
    DEFERRED_JOBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, Box::new(work));
    if !DEFERRED_POLLER_RUNNING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        let _ = std::thread::Builder::new()
            .name("otto-deferred-indexing-gate".into())
            .spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_millis(100));
                    let _ = poll_indexing_gate();
                    let state = TRACKER
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .indexing_gate
                        .state;
                    if state == IndexingGateState::Released {
                        // Drain any jobs queued concurrently with release.
                        let leftover: Vec<DeferredJob> = DEFERRED_JOBS
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .drain_all_values();
                        for job in leftover {
                            job();
                        }
                        DEFERRED_POLLER_RUNNING.store(false, std::sync::atomic::Ordering::Release);
                        break;
                    }
                }
            });
    }
    false
}

trait DrainValues<V> {
    fn drain_all_values(&mut self) -> Vec<V>;
}

impl<K, V> DrainValues<V> for BTreeMap<K, V> {
    fn drain_all_values(&mut self) -> Vec<V> {
        std::mem::take(self).into_values().collect()
    }
}

fn data_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library/Application Support/Otto")
}

pub fn save_last_active_pane(dir: &Path, pane: &LastActivePane) -> Result<(), String> {
    let path = dir.join(ACTIVE_PANE_FILE);
    crate::fs_atomic::write_atomic_json_pretty(&path, pane, Some(0o600))
        .map_err(|e| format!("could not save last active pane: {e}"))
}

pub fn load_last_active_pane(dir: &Path) -> Option<LastActivePane> {
    let bytes = std::fs::read(dir.join(ACTIVE_PANE_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn last_active_pane() -> Option<LastActivePane> {
    load_last_active_pane(&data_dir())
}

pub fn record_active_pane(window_label: &str, pane_id: &str, route: &str) -> Result<(), String> {
    let clean = route.trim().trim_start_matches('#');
    mark_active_pane_ready(if clean.is_empty() { "/" } else { clean });
    if clean.is_empty() || clean == "/" {
        return Ok(());
    }
    let pane = LastActivePane {
        window_label: window_label.to_string(),
        pane_id: pane_id.to_string(),
        route: clean.to_string(),
        recorded_at: now_secs(),
    };
    save_last_active_pane(&data_dir(), &pane)
}

pub fn load_diagnostics_prefs(dir: &Path) -> StartupDiagnosticsPrefs {
    std::fs::read(dir.join(DIAGNOSTICS_PREFS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_diagnostics_prefs(
    dir: &Path,
    enabled: bool,
) -> Result<StartupDiagnosticsPrefs, String> {
    let prefs = StartupDiagnosticsPrefs {
        enabled,
        updated_at: now_secs(),
    };
    crate::fs_atomic::write_atomic_json_pretty(
        &dir.join(DIAGNOSTICS_PREFS_FILE),
        &prefs,
        Some(0o600),
    )
    .map_err(|e| format!("could not save startup diagnostics preference: {e}"))?;
    Ok(prefs)
}

/// Build an opt-in startup diagnostics bundle (OT-38.18). Returns `Err` when
/// the user has not opted in, and strips all document content, file paths,
/// URLs, and credentials from any phase details.
pub fn build_startup_diagnostics_bundle(
    prefs: &StartupDiagnosticsPrefs,
    summary: &StartupSummary,
    app_version: &str,
) -> Result<StartupDiagnosticsBundle, String> {
    if !prefs.enabled {
        return Err("Startup diagnostics collection is disabled (opt-in required).".into());
    }
    let mut redacted_fields = Vec::new();
    let sanitized_phases: Vec<StartupPhaseRecord> = summary
        .phases
        .iter()
        .map(|p| {
            let clean_detail = p.detail.as_deref().map(|raw| {
                let red = redact_diagnostic_detail(raw);
                if red != raw {
                    redacted_fields.push(format!("phase:{}.detail", p.phase));
                }
                red
            });
            StartupPhaseRecord {
                phase: sanitize_phase_name(&p.phase),
                start_ms: p.start_ms,
                duration_ms: p.duration_ms,
                blocks_first_interaction: p.blocks_first_interaction,
                detail: clean_detail,
            }
        })
        .collect();
    Ok(StartupDiagnosticsBundle {
        schema_version: 1,
        captured_at: now_secs(),
        app_version: app_version.to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        launch_kind: summary.launch_kind,
        cold_launch_ms: summary.cold_launch_ms,
        first_interaction_ms: summary.first_interaction_ms,
        slowest_phase: summary.slowest_phase.clone(),
        slowest_phase_ms: summary.slowest_phase_ms,
        reopen_count: summary.reopen_count,
        phases: sanitized_phases,
        active_pane_first: summary.active_pane_first,
        indexing_state: summary.indexing_state,
        content_excluded: true,
        redacted_fields,
    })
}

pub fn startup_get_diagnostics_opt_in() -> StartupDiagnosticsPrefs {
    load_diagnostics_prefs(&data_dir())
}

pub fn startup_set_diagnostics_opt_in(enabled: bool) -> Result<StartupDiagnosticsPrefs, String> {
    save_diagnostics_prefs(&data_dir(), enabled)
}

pub fn startup_diagnostics_bundle() -> Result<StartupDiagnosticsBundle, String> {
    let prefs = load_diagnostics_prefs(&data_dir());
    let summary = snapshot_summary();
    build_startup_diagnostics_bundle(&prefs, &summary, env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "otto-startup-{tag}-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn identifies_slowest_blocking_startup_phase_and_separates_reopens() {
        let phases = vec![
            StartupPhaseRecord {
                phase: "menu_build".into(),
                start_ms: 0,
                duration_ms: 25,
                blocks_first_interaction: true,
                detail: None,
            },
            StartupPhaseRecord {
                phase: "daemon_health".into(),
                start_ms: 25,
                duration_ms: 1420,
                blocks_first_interaction: true,
                detail: Some("waiting for ottod socket".into()),
            },
            StartupPhaseRecord {
                phase: "background_telemetry".into(),
                start_ms: 1450,
                duration_ms: 2600,
                blocks_first_interaction: false,
                detail: None,
            },
        ];
        // Cold launch = 1520 ms; subsequent window reopens = 42 ms, 38 ms.
        let summary = summarize_phases(
            LaunchKind::ColdLaunch,
            Some(1520),
            Some(1520),
            &phases,
            &[42, 38],
            true,
            false,
            IndexingGateState::Settling,
        );
        assert_eq!(summary.slowest_phase.as_deref(), Some("daemon_health"));
        assert_eq!(summary.slowest_phase_ms, 1420);
        assert!(summary
            .delayed_reason
            .as_deref()
            .unwrap()
            .contains("daemon_health took 1420 ms"));
        assert_eq!(summary.cold_launch_ms, Some(1520));
        assert_eq!(summary.reopen_count, 2);
        assert_eq!(summary.last_reopen_ms, Some(38));
        assert_eq!(summary.reopen_samples_ms, vec![42, 38]);
    }

    #[test]
    fn loads_last_active_pane_before_background_dashboards_in_isolated_dir() {
        let dir = temp_dir("active-pane");
        let pane = LastActivePane {
            window_label: "main".into(),
            pane_id: "pane-editor".into(),
            route: "/threads/t-42".into(),
            recorded_at: 1_700_000_000,
        };
        save_last_active_pane(&dir, &pane).unwrap();
        let restored = load_last_active_pane(&dir).expect("persisted pane");
        assert_eq!(restored, pane);

        let plan = order_startup_loads(
            Some(&restored),
            &["/home".into(), "/usage".into(), "/threads/t-42".into()],
            &["vault-fts".into()],
        );
        assert_eq!(
            plan[0],
            (LoadPriority::ActivePane, "main:/threads/t-42".into())
        );
        assert_eq!(plan[1].0, LoadPriority::BackgroundDashboard);
        assert_eq!(plan[2].0, LoadPriority::BackgroundDashboard);
        assert_eq!(plan[3], (LoadPriority::BackgroundIndex, "vault-fts".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn defers_indexing_until_first_user_interaction_settles() {
        let mut gate = IndexingGate::new(600, 8_000);
        assert!(!gate.enqueue("vault-index"));
        assert!(!gate.enqueue("git-status-warm"));
        // Still pending before interaction and before max wait.
        assert!(gate.poll(500).is_empty());
        assert_eq!(gate.state, IndexingGateState::PendingFirstInteraction);

        // User interacts at t=700ms -> enters Settling.
        gate.record_interaction(700);
        assert_eq!(gate.state, IndexingGateState::Settling);
        assert!(gate.poll(1_100).is_empty(), "only 400ms since interaction");

        // At t=1300ms (600ms quiet window passed), indexing tasks release.
        let released = gate.poll(1_300);
        assert_eq!(released, vec!["vault-index", "git-status-warm"]);
        assert_eq!(gate.state, IndexingGateState::Released);
        assert!(gate.enqueue("late-index"), "runs immediately once released");
    }

    #[test]
    fn opt_in_startup_diagnostics_refuses_when_disabled_and_redacts_content() {
        let dir = temp_dir("diag-optin");
        let default_prefs = load_diagnostics_prefs(&dir);
        assert!(!default_prefs.enabled);

        let summary = summarize_phases(
            LaunchKind::ColdLaunch,
            Some(900),
            Some(900),
            &[StartupPhaseRecord {
                phase: "restore".into(),
                start_ms: 10,
                duration_ms: 400,
                blocks_first_interaction: true,
                detail: Some(
                    "opened /Users/alice/secret.md token=sk-live123 alice@example.com".into(),
                ),
            }],
            &[],
            true,
            false,
            IndexingGateState::Released,
        );

        assert!(build_startup_diagnostics_bundle(&default_prefs, &summary, "0.8.6").is_err());

        let opted_in = save_diagnostics_prefs(&dir, true).unwrap();
        assert!(load_diagnostics_prefs(&dir).enabled);
        let bundle =
            build_startup_diagnostics_bundle(&opted_in, &summary, "0.8.6").expect("opt-in bundle");
        assert!(bundle.content_excluded);
        let detail = bundle.phases[0].detail.as_deref().unwrap();
        assert!(!detail.contains("/Users/alice/secret.md"), "{detail}");
        assert!(!detail.contains("sk-live123"), "{detail}");
        assert!(!detail.contains("alice@example.com"), "{detail}");
        assert!(detail.contains("[redacted-path]"), "{detail}");
        assert!(detail.contains("[redacted-secret]"), "{detail}");
        assert!(detail.contains("[redacted-email]"), "{detail}");
        assert_eq!(bundle.redacted_fields, vec!["phase:restore.detail"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_window_restart_restores_active_route_before_dashboards_ot38_06() {
        let dir = temp_dir("one-window-ide");
        let pane = LastActivePane {
            window_label: "main".into(),
            pane_id: "main".into(),
            route: "/ide/workspace-a".into(),
            recorded_at: 1_700_000_000,
        };
        save_last_active_pane(&dir, &pane).unwrap();
        let loaded = load_last_active_pane(&dir);
        assert_eq!(
            restore_route_for_window(loaded.as_ref(), "main").as_deref(),
            Some("/ide/workspace-a")
        );
        assert_eq!(restore_route_for_window(loaded.as_ref(), "w2"), None);

        // One-window startup plan puts main:/ide/workspace-a strictly before dashboards & indexers.
        let plan = order_startup_loads(
            loaded.as_ref(),
            &["/home".into(), "/usage".into()],
            &["plugin-compat-index".into()],
        );
        assert_eq!(
            plan[0],
            (LoadPriority::ActivePane, "main:/ide/workspace-a".into())
        );
        assert_eq!(plan[1].0, LoadPriority::BackgroundDashboard);
        assert_eq!(
            plan.last().unwrap(),
            &(LoadPriority::BackgroundIndex, "plugin-compat-index".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn indexing_gate_releases_on_timeout_when_unattended_ot38_07() {
        let mut gate = IndexingGate::new(600, 3_000);
        assert!(!gate.enqueue("plugin-compat-index"));
        assert!(!gate.enqueue("workspace-index-warm"));
        assert!(gate.poll(2_500).is_empty());
        assert_eq!(gate.state, IndexingGateState::PendingFirstInteraction);
        let released = gate.poll(3_000);
        assert_eq!(
            released,
            vec!["plugin-compat-index", "workspace-index-warm"]
        );
        assert_eq!(gate.state, IndexingGateState::Released);
    }
}
