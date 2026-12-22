//! Otto Insights — Phase 2: an opt-in, catch-up scheduler that runs the
//! `insights` skill on a cadence, plus the reports / config / run HTTP API.
//!
//! Insights are **global** (not per-workspace). The user opts in per cadence
//! (`daily` / `weekly` / `monthly`, all default OFF). A background supervisor
//! ticks ~hourly and, for each ENABLED cadence, computes the currently-due
//! period (previous calendar day / ISO week / month) and runs the skill iff that
//! period has no report yet (idempotency = the `insights` history index/files
//! the skill writes). One run at a time, bounded catch-up (only the most-recent
//! missed period per cadence).
//!
//! A "run" = spawning a real, headless agent session that executes the
//! `insights` skill for that period (mirroring how `product_agent::run_lens_session`
//! runs a product lens). The session runs on the global default provider in a
//! neutral cwd (the Insights report directory). If the `insights` skill is not
//! installed in the Library, the run is SKIPPED and a warning logged (it's a manual-install
//! skill; the UI tells the user to install it).
//!
//! Data dir layout the skill writes (mirrored here for parsing / idempotency):
//! ```text
//! <data_dir>/insights/
//!   config.json                                  ← THIS module's opt-in config
//!   index.json                                   ← rolling series + action ledger
//!   <kind>/                                       (daily | weekly | monthly)
//!     metrics-<kind>-<start>_<end>.json
//!     summary-<kind>-<start>_<end>.md
//!     report-<kind>-<start>_<end>.html
//! ```
//! where `<start>`/`<end>` are `YYYYMMDD`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::response::Html;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use otto_core::cancel_signal::CancelSignal;
use tracing::{info, warn};

use otto_core::event::Event;

mod ctx;
mod preview;
pub use ctx::InsightsCtx;
use ctx::{require_root, ApiError, ApiResult, CurrentUser};

// ---------------------------------------------------------------------------
// Cadence kind
// ---------------------------------------------------------------------------

/// One insights cadence. The wire / skill `--period` token is `day|week|month`;
/// the on-disk directory and file prefixes use `daily|weekly|monthly`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Day,
    Week,
    Month,
}

impl Kind {
    /// The three cadences, in catch-up order (cheap → expensive).
    pub const ALL: [Kind; 3] = [Kind::Day, Kind::Week, Kind::Month];

    /// The `--period` token the collector accepts (`day` / `week` / `month`).
    pub fn period(self) -> &'static str {
        match self {
            Kind::Day => "day",
            Kind::Week => "week",
            Kind::Month => "month",
        }
    }

    /// The on-disk subdir + file-prefix word (`daily` / `weekly` / `monthly`).
    pub fn word(self) -> &'static str {
        match self {
            Kind::Day => "daily",
            Kind::Week => "weekly",
            Kind::Month => "monthly",
        }
    }

    /// Parse the API `period` field (`day|week|month`). `None` for anything else.
    pub fn from_period(s: &str) -> Option<Kind> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("day") || s.eq_ignore_ascii_case("daily") {
            Some(Kind::Day)
        } else if s.eq_ignore_ascii_case("week") || s.eq_ignore_ascii_case("weekly") {
            Some(Kind::Week)
        } else if s.eq_ignore_ascii_case("month") || s.eq_ignore_ascii_case("monthly") {
            Some(Kind::Month)
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Config (opt-in per cadence) — persisted at <data_dir>/insights/config.json
// ---------------------------------------------------------------------------

/// Global opt-in config. ALL default `false` (insights are off until the user
/// turns a cadence on).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsightsConfig {
    #[serde(default)]
    pub daily: bool,
    #[serde(default)]
    pub weekly: bool,
    #[serde(default)]
    pub monthly: bool,
    /// Agent provider to generate reports on (built-in or custom, e.g. grok).
    /// Empty = the global default agent.
    #[serde(default)]
    pub provider: String,
    /// Optional model alias (empty = provider default).
    #[serde(default)]
    pub model: String,
}

impl InsightsConfig {
    /// Whether `kind` is opted in.
    pub fn enabled(&self, kind: Kind) -> bool {
        match kind {
            Kind::Day => self.daily,
            Kind::Week => self.weekly,
            Kind::Month => self.monthly,
        }
    }
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// Resolve `<data_dir>/insights` from the context library root
/// (`<data_dir>/library`). Falls back to the library root's own parent (or the
/// library root itself if it has no parent) so this never panics.
pub fn insights_dir(ctx: &dyn InsightsCtx) -> PathBuf {
    let lib = &ctx.library().root;
    let data_dir = lib.parent().unwrap_or(lib);
    data_dir.join("insights")
}

fn config_path(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

/// Read the config from `<insights>/config.json`, defaulting (all-off) when the
/// file is absent or malformed.
pub fn read_config(dir: &Path) -> InsightsConfig {
    let path = config_path(dir);
    match std::fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            // All-off is the safe fallback, but it silently disables a
            // user's scheduled insights — say why.
            tracing::warn!(path = %path.display(), "insights: config unreadable, using defaults: {e}");
            InsightsConfig::default()
        }),
        Err(_) => InsightsConfig::default(),
    }
}

/// Persist the config to `<insights>/config.json`, creating the dir as needed.
pub fn write_config(dir: &Path, cfg: &InsightsConfig) -> std::io::Result<()> {
    // Temp + rename (as `mark_stopped` does): a crash mid-write leaves the
    // old config, never a torn file that reads back as all-off.
    otto_core::fs_atomic::write_atomic_json_pretty(&config_path(dir), cfg, None)
}

/// `<path>.<pid>-<seq>.tmp`: a temp name no other writer in this (or another)
/// process shares (data-integrity-6-04). With one fixed temp name two
/// concurrent saves interleave their writes into one torn file; the second
/// rename then fails.
#[cfg(test)]
fn unique_temp(path: &Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}-{seq}.tmp", std::process::id()));
    path.with_file_name(name)
}

// ---------------------------------------------------------------------------
// Scheduled-run status (error-handling-6-03)
// ---------------------------------------------------------------------------

/// The last scheduled attempt of one cadence that did NOT produce a report.
/// Persisted in `<insights>/schedule-state.json` (keyed by cadence word) and
/// served inside `GET /insights/config` as `schedule_status`, so the page can
/// say "on, but the last runs failed" instead of "off". Cleared once the
/// cadence's report lands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleAttempt {
    /// The due period's key (`daily:20261022_20261022`).
    pub period: String,
    /// Scheduled attempts at that period so far.
    pub attempts: u32,
    /// Why the latest attempt produced no report.
    pub last_error: Option<String>,
    /// The scheduler stopped retrying this period (attempt cap reached).
    pub gave_up: bool,
    /// True when the period finished with zero agent sessions across providers.
    #[serde(default)]
    pub no_activity: bool,
    pub at: DateTime<Utc>,
}

/// `GET /insights/config`: the stored config plus the scheduled-run status.
#[derive(Debug, Clone, Serialize)]
pub struct InsightsConfigView {
    #[serde(flatten)]
    pub config: InsightsConfig,
    /// Cadence word (`daily` / `weekly` / `monthly`) → its last failed
    /// scheduled attempt; absent cadences are fine.
    pub schedule_status: std::collections::BTreeMap<String, ScheduleAttempt>,
    pub schedule_preview: Vec<preview::ScheduleRow>,
}

fn schedule_state_path(dir: &Path) -> PathBuf {
    dir.join("schedule-state.json")
}

/// The persisted scheduled-run status (empty when absent or unreadable).
pub fn read_schedule_status(dir: &Path) -> std::collections::BTreeMap<String, ScheduleAttempt> {
    std::fs::read_to_string(schedule_state_path(dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Set (`Some`) or clear (`None`) one cadence's status. Serialized in-process
/// so two cadences finishing together don't drop each other's entry.
fn write_schedule_status(dir: &Path, word: &str, attempt: Option<ScheduleAttempt>) {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_schedule_status(dir);
    let changed = match attempt {
        Some(a) => all.insert(word.to_string(), a.clone()) != Some(a),
        None => all.remove(word).is_some(),
    };
    if !changed {
        return;
    }
    if let Err(e) =
        otto_core::fs_atomic::write_atomic_json_pretty(&schedule_state_path(dir), &all, None)
    {
        warn!("insights: couldn't record the scheduled-run status: {e}");
    }
}

// ---------------------------------------------------------------------------
// Period computation + idempotency (pure, unit-testable)
// ---------------------------------------------------------------------------

/// The inclusive calendar range `[start, end]` that is "currently due" for
/// `kind` on the host-LOCAL calendar day `today` (see [`local_today`]):
/// - Day   → the previous calendar day.
/// - Week  → the previous ISO week (Monday..=Sunday).
/// - Month → the previous calendar month.
///
/// This is the `--offset 1` period the skill would generate for
/// `--as-of today`: the collector builds its windows in local wall time, so
/// the due check must use the same day. (It used the UTC date: at UTC−5 the
/// 00:00 UTC tick is 19:00 local, so "yesterday" was today — not over yet —
/// and scheduled keys disagreed with a manual Run's.)
pub fn due_period(kind: Kind, today: NaiveDate) -> (NaiveDate, NaiveDate) {
    match kind {
        Kind::Day => {
            let d = today.pred_opt().unwrap_or(today); // yesterday
            (d, d)
        }
        Kind::Week => {
            // Monday of THIS week, then step back 7 days for last week.
            let dow = today.weekday().num_days_from_monday(); // Mon=0
            let this_monday = today
                .checked_sub_days(Days::new(dow as u64))
                .unwrap_or(today);
            let start = this_monday
                .checked_sub_days(Days::new(7))
                .unwrap_or(this_monday);
            let end = start.checked_add_days(Days::new(6)).unwrap_or(start);
            (start, end)
        }
        Kind::Month => {
            let first_this =
                NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
            let start = first_this
                .checked_sub_months(Months::new(1))
                .unwrap_or(first_this);
            // Last day of the previous month = day before the 1st of this month.
            let end = first_this.pred_opt().unwrap_or(start);
            (start, end)
        }
    }
}

/// The host-local calendar day of the instant `now` in zone `tz` — the day
/// Python's `datetime.now()` (the collector's calendar) sees. Taking the
/// zone as a parameter keeps the scheduler's tests independent of the
/// machine's own timezone. A DST change never moves a calendar date, so the
/// date is exact on 23/25-hour days; the collector's own windows run from
/// local midnight to 23:59:59.999999 whatever the day's length.
pub fn local_today<Tz: chrono::TimeZone>(now: DateTime<Utc>, tz: &Tz) -> NaiveDate {
    now.with_timezone(tz).date_naive()
}

/// Resolve the collector's host-local calendar window for a run (manual or
/// scheduled, both pass a [`local_today`] date). Mirrors Python
/// `datetime.now()` and supports older offsets. The UI must not infer this in
/// a remote browser's zone.
fn requested_period(kind: Kind, offset: i64, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    let offset = u64::try_from(offset).ok()?;
    match kind {
        Kind::Day => {
            let day = today.checked_sub_days(Days::new(offset))?;
            Some((day, day))
        }
        Kind::Week => {
            let monday =
                today.checked_sub_days(Days::new(today.weekday().num_days_from_monday().into()))?;
            let start = monday.checked_sub_days(Days::new(offset.checked_mul(7)?))?;
            Some((start, start.checked_add_days(Days::new(6))?))
        }
        Kind::Month => {
            let first = today.with_day(1)?;
            let start = first.checked_sub_months(Months::new(u32::try_from(offset).ok()?))?;
            let end = start.checked_add_months(Months::new(1))?.pred_opt()?;
            Some((start, end))
        }
    }
}

/// `YYYYMMDD` for a date (the on-disk file-name component).
fn ymd(d: NaiveDate) -> String {
    d.format("%Y%m%d").to_string()
}

/// The `index.json` `period_key` for a period: `<word>:<start>_<end>` (e.g.
/// `weekly:20260610_20260616`), matching the collector's key scheme.
pub fn period_key(kind: Kind, start: NaiveDate, end: NaiveDate) -> String {
    format!("{}:{}_{}", kind.word(), ymd(start), ymd(end))
}

/// Legacy reports require both a published HTML report and its index entry.
/// New runs also publish a final completion manifest, keeping interrupted
/// collection/rendering attempts eligible for catch-up after a restart.
pub fn period_done(dir: &Path, kind: Kind, start: NaiveDate, end: NaiveDate) -> bool {
    let key = period_key(kind, start, end);
    let Some((base, stem)) = artifact_stem(dir, &key) else {
        return false;
    };
    if !index_has_period(dir, &key) || !base.join(format!("report-{stem}.html")).is_file() {
        return false;
    }
    let manifest = base.join(format!("completion-{stem}.json"));
    if !manifest.exists() {
        return true; // Reports generated before the completion handshake.
    }
    completion_manifest(&manifest)
        .is_some_and(|m| m["complete"] == true && m["no_activity"] != true)
        && base.join(format!("summary-{stem}.md")).is_file()
        && base.join(format!("metrics-{stem}.json")).is_file()
}

fn period_no_activity(dir: &Path, kind: Kind, start: NaiveDate, end: NaiveDate) -> bool {
    let key = period_key(kind, start, end);
    let Some((base, stem)) = artifact_stem(dir, &key) else {
        return false;
    };
    completion_manifest(&base.join(format!("completion-{stem}.json")))
        .is_some_and(|m| m["complete"] == true && m["no_activity"] == true)
}

fn artifact_stem(dir: &Path, key: &str) -> Option<(PathBuf, String)> {
    let (kind, range) = key.split_once(':')?;
    let kind = Kind::from_period(kind)?;
    let filename = format!("report-{}-{range}.html", kind.word());
    let (start, end) = parse_period_from_filename(&filename, kind.word())?;
    Some((
        dir.join(kind.word()),
        format!("{}-{start}_{end}", kind.word()),
    ))
}

/// The pending manifest is also the durable retry budget. Keep a manual
/// reset timestamp across retries so older failures cannot consume it.
fn write_pending_manifest(
    dir: &Path,
    key: &str,
    path: &Path,
    id: &str,
    manual: bool,
) -> std::io::Result<()> {
    let (attempt, reset) = if manual {
        (0, Some(Utc::now()))
    } else {
        let budget = catch_up_attempts(dir, key)
            .ok_or_else(|| std::io::Error::other("scheduled retries are paused"))?;
        (budget.used + 1, budget.reset)
    };
    let mut manifest = serde_json::json!({"run_id":id,"complete":false,"attempt":attempt});
    if let Some(reset) = reset {
        manifest["reset_at"] = serde_json::json!(reset);
    }
    otto_core::fs_atomic::write_atomic_json(path, &manifest, None)
}

/// Whether the hourly catch-up may (re)run a period, from its durable pending
/// manifest: not after a person stopped it, and at most
/// [`MAX_PERIOD_ATTEMPTS`] scheduled attempts — across daemon restarts too
/// (the in-memory counter alone reset on every restart).
fn catch_up_allowed(dir: &Path, key: &str) -> bool {
    catch_up_attempts(dir, key).is_some()
}

#[derive(Default)]
struct AttemptBudget {
    used: u32,
    reset: Option<DateTime<Utc>>,
}

/// Scheduled attempts already spent, or None if catch-up must stop. Restoring
/// this count keeps the displayed attempt and backoff aligned across restarts.
fn catch_up_attempts(dir: &Path, key: &str) -> Option<AttemptBudget> {
    let (base, stem) = artifact_stem(dir, key)?;
    let manifest = completion_manifest(&base.join(format!("completion-{stem}.json")));
    let pending = manifest.as_ref().filter(|m| m["complete"] != true);
    if manifest.as_ref().is_some_and(|m| {
        if m["complete"] == true {
            m["no_activity"] == true
        } else {
            m["stopped"] == true
        }
    }) {
        return None;
    }
    // Provider and session startup can fail before the pending manifest is
    // written. The scheduler still records those attempts in schedule-state.
    // A manual run starts a new budget without deleting that history.
    let reset =
        pending.and_then(|m| serde_json::from_value::<DateTime<Utc>>(m["reset_at"].clone()).ok());
    let mut used = u32::try_from(pending.and_then(|m| m["attempt"].as_u64()).unwrap_or(0)).ok()?;
    if pending.is_some() || manifest.is_none() {
        if let Some(row) = read_schedule_status(dir)
            .get(key.split_once(':')?.0)
            .filter(|row| {
                row.period == key
                    && row.last_error.is_some()
                    && reset.is_none_or(|when| row.at >= when)
            })
        {
            used = used.max(row.attempts);
        }
    }
    (used < MAX_PERIOD_ATTEMPTS).then_some(AttemptBudget { used, reset })
}

/// Mark a period's pending manifest as stopped by a person — only while it
/// still belongs to the run that was stopped.
fn mark_stopped(path: &Path, run_id: &str) -> std::io::Result<()> {
    let Some(mut m) = completion_manifest(path) else {
        return Ok(());
    };
    if m["run_id"] != run_id || m["complete"] == true {
        return Ok(());
    }
    m["stopped"] = serde_json::Value::Bool(true);
    otto_core::fs_atomic::write_atomic_json(path, &m, None)
}

fn completion_manifest(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Read `<insights>/index.json` and report whether its `series` array contains
/// a row whose `period_key` equals `key`. Cached by file signature so repeated
/// checks across active-run polls and catch-up scans skip re-reading/re-parsing
/// an unchanged `index.json`.
fn index_has_period(dir: &Path, key: &str) -> bool {
    use std::collections::{HashMap, HashSet};
    use std::sync::{Mutex as StdMutex, OnceLock};

    type CacheEntry = (DirSig, HashSet<String>);
    static INDEX_CACHE: OnceLock<StdMutex<HashMap<PathBuf, CacheEntry>>> = OnceLock::new();

    let path = dir.join("index.json");
    // Atomic replacement can preserve mtime and length. Include the inode
    // and change time on Unix so a restored index invalidates prior hits.
    let Some(sig) = file_signature(&path) else {
        return false;
    };
    let cache = INDEX_CACHE.get_or_init(Default::default);
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached, keys)) = guard.get(&path) {
            if *cached == sig {
                return keys.contains(key);
            }
        }
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    #[derive(Deserialize)]
    struct IndexPeriods {
        #[serde(default)]
        series: Vec<PeriodRow>,
    }
    #[derive(Deserialize)]
    struct PeriodRow {
        #[serde(default)]
        period_key: Option<String>,
    }
    let Ok(parsed) = serde_json::from_str::<IndexPeriods>(&raw) else {
        return false;
    };
    let keys: HashSet<String> = parsed
        .series
        .into_iter()
        .filter_map(|r| r.period_key)
        .collect();
    let hit = keys.contains(key);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 16 && !guard.contains_key(&path) {
        guard.clear();
    }
    guard.insert(path, (sig, keys));
    hit
}

// ---------------------------------------------------------------------------
// Report listing
// ---------------------------------------------------------------------------

/// One stored insights report, surfaced by `GET /insights/reports`.
#[derive(Debug, Clone, Serialize)]
pub struct ReportView {
    /// `daily` | `weekly` | `monthly`.
    pub kind: String,
    /// Inclusive period start (`YYYY-MM-DD`).
    pub period_start: String,
    /// Inclusive period end (`YYYY-MM-DD`).
    pub period_end: String,
    /// Absolute path of the `report-*.html`, when present.
    pub html_path: Option<String>,
    /// First ~80 lines of the `summary-*.md`, when present.
    pub summary: String,
    /// RFC3339-ish modified time of the report (or summary/metrics) file.
    pub created_at: String,
}

/// A bounded list hydrates only the requested page, after sorting filenames.
/// Status polling never enumerates the archive.
#[derive(Debug, Default, Deserialize)]
pub struct ReportsQuery {
    pub offset: Option<usize>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub summaries: bool,
    #[serde(default)]
    pub latest: bool,
}

pub fn list_reports(dir: &Path) -> Vec<ReportView> {
    report_page(
        dir,
        &ReportsQuery {
            summaries: true,
            ..Default::default()
        },
    )
}

#[cfg(unix)]
type DirSig = (u64, i64, i64, i64, i64, u64);
#[cfg(not(unix))]
type DirSig = (Option<std::time::SystemTime>, u64);

#[allow(clippy::disallowed_methods)] // called only by blocking archive readers
fn file_signature(path: &Path) -> Option<DirSig> {
    std::fs::metadata(path)
        .ok()
        .as_ref()
        .map(metadata_signature)
}

fn metadata_signature(meta: &std::fs::Metadata) -> DirSig {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (
            meta.ino(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
            meta.size(),
        )
    }
    #[cfg(not(unix))]
    {
        (meta.modified().ok(), meta.len())
    }
}

#[derive(Default)]
struct ArchivePeriodIndex {
    /// Per-kind directory signature (`daily`, `weekly`, `monthly`).
    sigs: [Option<DirSig>; 3],
    /// Per-kind periods sorted descending by `(end, start)`.
    by_kind: [Vec<(String, String)>; 3],
    /// At most one newest period per kind, sorted descending by `(end, start, kind)`.
    latest: Vec<(String, String, &'static str)>,
    /// All periods across all kinds, sorted descending by `(end, start, kind)`.
    all_desc: Vec<(String, String, &'static str)>,
}

#[cfg(test)]
thread_local! { static ARCHIVE_DIR_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

const SUMMARY_PREVIEW_CACHE_CAP: usize = 512;
const REPORT_PAGE_CACHE_CAP: usize = 32;

#[allow(clippy::disallowed_methods)] // called only by blocking archive readers
fn archive_dir_sigs(dir: &Path) -> [Option<DirSig>; 3] {
    [
        file_signature(&dir.join(Kind::Day.word())),
        file_signature(&dir.join(Kind::Week.word())),
        file_signature(&dir.join(Kind::Month.word())),
    ]
}

#[allow(clippy::disallowed_methods)] // synchronous archive work runs on the blocking pool
fn reconciled_periods_with_sigs(
    dir: &Path,
    current_sigs: [Option<DirSig>; 3],
    latest: bool,
    offset: usize,
    limit: usize,
) -> Vec<(String, String, &'static str)> {
    use std::collections::{BTreeSet, HashMap};
    use std::sync::{Mutex as StdMutex, OnceLock};

    static PERIOD_INDEX: OnceLock<StdMutex<HashMap<PathBuf, ArchivePeriodIndex>>> = OnceLock::new();

    let cache = PERIOD_INDEX.get_or_init(Default::default);
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = guard.get(dir) {
            if idx.sigs == current_sigs {
                return if latest {
                    idx.latest.clone()
                } else {
                    idx.all_desc
                        .iter()
                        .skip(offset)
                        .take(limit)
                        .cloned()
                        .collect()
                };
            }
        }
    }

    // Reconcile only the kind directories whose signature changed.
    let mut prev_sigs = [None, None, None];
    let mut prev_by_kind: [Vec<(String, String)>; 3] = Default::default();
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = guard.get(dir) {
            prev_sigs = idx.sigs;
            prev_by_kind = idx.by_kind.clone();
        }
    }

    let mut by_kind = prev_by_kind;
    for (slot, kind) in Kind::ALL.iter().enumerate() {
        if prev_sigs[slot] == current_sigs[slot] {
            continue;
        }
        let mut set: BTreeSet<(String, String)> = BTreeSet::new();
        if current_sigs[slot].is_some() {
            #[cfg(test)]
            ARCHIVE_DIR_SCANS.with(|c| c.set(c.get() + 1));
            if let Ok(entries) = std::fs::read_dir(dir.join(kind.word())) {
                for entry in entries.flatten() {
                    if let Some((start, end)) = parse_period_from_filename(
                        &entry.file_name().to_string_lossy(),
                        kind.word(),
                    ) {
                        if entry.file_type().is_ok_and(|t| t.is_file()) {
                            set.insert((end, start));
                        }
                    }
                }
            }
        }
        by_kind[slot] = set.into_iter().rev().collect();
    }

    let mut latest_rows: Vec<(String, String, &'static str)> = Vec::with_capacity(3);
    let mut all_desc: Vec<(String, String, &'static str)> =
        Vec::with_capacity(by_kind.iter().map(Vec::len).sum());
    for (slot, kind) in Kind::ALL.iter().enumerate() {
        if let Some((end, start)) = by_kind[slot].first() {
            latest_rows.push((end.clone(), start.clone(), kind.word()));
        }
        for (end, start) in &by_kind[slot] {
            all_desc.push((end.clone(), start.clone(), kind.word()));
        }
    }
    latest_rows.sort_by(|a, b| b.cmp(a));
    all_desc.sort_by(|a, b| b.cmp(a));

    let out = if latest {
        latest_rows.clone()
    } else {
        all_desc.iter().skip(offset).take(limit).cloned().collect()
    };

    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 16 && !guard.contains_key(dir) {
        guard.clear();
    }
    guard.insert(
        dir.to_path_buf(),
        ArchivePeriodIndex {
            sigs: current_sigs,
            by_kind,
            latest: latest_rows,
            all_desc,
        },
    );
    out
}

#[allow(clippy::disallowed_methods)] // synchronous archive work runs on the blocking pool
fn report_page(dir: &Path, q: &ReportsQuery) -> Vec<ReportView> {
    report_page_at(dir, q, std::time::Instant::now())
}

fn report_page_at(dir: &Path, q: &ReportsQuery, now: std::time::Instant) -> Vec<ReportView> {
    use std::collections::VecDeque;
    use std::sync::{Mutex as StdMutex, OnceLock};

    type PageKey = (PathBuf, [Option<DirSig>; 3], bool, bool, usize, usize);
    // In-place updates leave directory timestamps unchanged. Revalidate
    // the visible rows by the next 3-second poll, even on a hot page.
    const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(3);
    type PageCacheEntry = (PageKey, Vec<ReportView>, std::time::Instant);
    static PAGE_CACHE: OnceLock<StdMutex<VecDeque<PageCacheEntry>>> = OnceLock::new();

    let offset = if q.latest { 0 } else { q.offset.unwrap_or(0) };
    let limit = if q.latest {
        3
    } else {
        q.limit.unwrap_or(200).clamp(1, 200)
    };
    let current_sigs = archive_dir_sigs(dir);
    let key: PageKey = (
        dir.to_path_buf(),
        current_sigs,
        q.summaries,
        q.latest,
        offset,
        limit,
    );
    let cache = PAGE_CACHE.get_or_init(Default::default);
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = guard.iter().position(|(k, _, loaded)| {
            k == &key && now.saturating_duration_since(*loaded) < MAX_AGE
        }) {
            if let Some(entry) = guard.remove(pos) {
                let out = entry.1.clone();
                guard.push_back(entry);
                return out;
            }
        }
    }

    let out: Vec<ReportView> =
        reconciled_periods_with_sigs(dir, current_sigs, q.latest, offset, limit)
            .into_iter()
            .filter_map(|(end, start, kind)| {
                report_status(dir, &format!("{kind}:{start}_{end}"), q.summaries)
                    .ok()?
                    .report
            })
            .collect();

    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    // Drop stale pages for the same archive directory once any kind-dir signature changes.
    guard.retain(|(k, _, _)| k.0 != dir || (k.1 == current_sigs && k != &key));
    guard.push_back((key, out.clone(), now));
    while guard.len() > REPORT_PAGE_CACHE_CAP {
        guard.pop_front();
    }
    out
}

#[derive(Debug, Serialize)]
pub struct ReportStatus {
    pub report: Option<ReportView>,
    /// Only the HTML artifact determines completion; summary may land first.
    pub html_revision: Option<String>,
    /// Authoritative completion state (manifest + index + all three artifacts,
    /// or a terminal no-activity manifest).
    pub complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_activity: bool,
}

/// Three metadata reads and at most one bounded summary read, independent of
/// archive size. The strict key parser prevents directory traversal.
fn report_status(dir: &Path, key: &str, summary: bool) -> Result<ReportStatus, otto_core::Error> {
    report_status_checked(dir, key, summary, false)
}

fn report_status_checked(
    dir: &Path,
    key: &str,
    summary: bool,
    check_completion: bool,
) -> Result<ReportStatus, otto_core::Error> {
    let (kind, range) = key
        .split_once(':')
        .ok_or_else(|| otto_core::Error::Invalid("invalid report key".into()))?;
    let kind = Kind::from_period(kind)
        .ok_or_else(|| otto_core::Error::Invalid("invalid report kind".into()))?;
    let filename = format!("report-{}-{range}.html", kind.word());
    let (start, end) = parse_period_from_filename(&filename, kind.word())
        .ok_or_else(|| otto_core::Error::Invalid("invalid report period".into()))?;
    let stem = format!("{}-{start}_{end}", kind.word());
    let base = dir.join(kind.word());
    let html = base.join(format!("report-{stem}.html"));
    let summary_path = base.join(format!("summary-{stem}.md"));
    let metrics = base.join(format!("metrics-{stem}.json"));
    let meta: Vec<_> = [&html, &summary_path, &metrics]
        .into_iter()
        .map(|p| report_metadata(p).filter(|m| m.is_file()))
        .collect();
    let revision = |m: &std::fs::Metadata| {
        format!(
            "{}:{}",
            m.len(),
            m.modified().ok().map(fmt_systime).unwrap_or_default()
        )
    };
    let html_revision = meta[0].as_ref().map(revision);
    let (complete, completed_run_id, no_activity) = if check_completion {
        // Use the same canonical cadence as the resolved artifact filenames.
        let index_key = format!("{}:{range}", kind.word());
        let manifest_path = base.join(format!("completion-{stem}.json"));
        let manifest = completion_manifest(&manifest_path);
        let all_files = meta[0].is_some() && meta[1].is_some() && meta[2].is_some();
        match manifest {
            Some(m) => {
                let no_act = m["complete"] == true && m["no_activity"] == true;
                let complete = no_act
                    || (m["complete"] == true && all_files && index_has_period(dir, &index_key));
                let run_id = m["run_id"].as_str().filter(|_| complete).map(str::to_owned);
                (complete, run_id, no_act)
            }
            // Match period_done: legacy publications required only the HTML
            // and index. A broken manifest is not a legacy publication.
            None => (
                meta[0].is_some()
                    && matches!(manifest_path.try_exists(), Ok(false))
                    && index_has_period(dir, &index_key),
                None,
                false,
            ),
        }
    } else {
        (meta[0].is_some(), None, false)
    };
    if meta.iter().all(Option::is_none) {
        return Ok(ReportStatus {
            report: None,
            html_revision,
            complete,
            completed_run_id,
            no_activity,
        });
    }
    let created_at = meta
        .iter()
        .filter_map(|m| m.as_ref()?.modified().ok())
        .max()
        .map(fmt_systime)
        .unwrap_or_default();
    let text = if summary {
        summary_preview(&summary_path, meta[1].as_ref().map(metadata_signature))
    } else {
        String::new()
    };
    Ok(ReportStatus {
        report: Some(ReportView {
            kind: kind.word().into(),
            period_start: dashed(&start),
            period_end: dashed(&end),
            html_path: meta[0]
                .as_ref()
                .map(|_| html.to_string_lossy().into_owned()),
            summary: text,
            created_at,
        }),
        html_revision,
        complete,
        completed_run_id,
        no_activity,
    })
}

#[cfg(test)]
thread_local! { static REPORT_IO: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) }; }

#[allow(clippy::disallowed_methods)] // called only by blocking report readers
fn report_metadata(path: &Path) -> Option<std::fs::Metadata> {
    #[cfg(test)]
    REPORT_IO.with(|c| {
        let (stats, reads) = c.get();
        c.set((stats + 1, reads));
    });
    std::fs::metadata(path).ok()
}

#[allow(clippy::disallowed_methods)] // bounded synchronous read on the blocking pool
fn summary_preview(path: &Path, revision: Option<DirSig>) -> String {
    use std::io::Read;
    use std::sync::{Mutex as StdMutex, OnceLock};
    type Entry = (PathBuf, Option<DirSig>, String);
    static CACHE: OnceLock<StdMutex<std::collections::VecDeque<Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = guard
            .iter()
            .position(|(p, r, _)| p == path && r == &revision)
        {
            if let Some(entry) = guard.remove(i) {
                let text = entry.2.clone();
                guard.push_back(entry);
                return text;
            }
        }
    }
    let mut bytes = Vec::new();
    #[cfg(test)]
    REPORT_IO.with(|c| {
        let (stats, reads) = c.get();
        c.set((stats, reads + 1));
    });
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(64 * 1024).read_to_end(&mut bytes);
    }
    let text = truncate_lines(&String::from_utf8_lossy(&bytes), 80);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|(p, _, _)| p != path);
    guard.push_back((path.to_owned(), revision, text.clone()));
    while guard.len() > SUMMARY_PREVIEW_CACHE_CAP {
        guard.pop_front();
    }
    text
}

/// Parse `(startYMD, endYMD)` out of an insights artifact filename of the form
/// `<prefix>-<word>-<start>_<end>.<ext>` where `<word>` is the kind word. Returns
/// `None` for non-matching names. Accepts `report-`, `summary-`, `metrics-`.
fn parse_period_from_filename(name: &str, word: &str) -> Option<(String, String)> {
    // Pagination and "latest" select periods before loading their files. A
    // backup or unfinished temp file must never occupy a real report's slot.
    let stem = name
        .strip_prefix("report-")
        .and_then(|s| s.strip_suffix(".html"))
        .or_else(|| name.strip_prefix("summary-")?.strip_suffix(".md"))
        .or_else(|| name.strip_prefix("metrics-")?.strip_suffix(".json"))?;
    // now: <word>-<start>_<end>
    let rest = stem.strip_prefix(word)?.strip_prefix('-')?;
    let (start, end) = rest.split_once('_')?;
    // Both halves must be pure YYYYMMDD digits — these strings are re-joined
    // into on-disk paths by `list_reports`, so anything else is rejected here.
    if start.len() == 8
        && end.len() == 8
        && start.chars().all(|c| c.is_ascii_digit())
        && end.chars().all(|c| c.is_ascii_digit())
        && start <= end
        && NaiveDate::parse_from_str(start, "%Y%m%d").is_ok()
        && (start == end || NaiveDate::parse_from_str(end, "%Y%m%d").is_ok())
    {
        Some((start.to_string(), end.to_string()))
    } else {
        None
    }
}

/// `YYYYMMDD` → `YYYY-MM-DD` (best-effort; returns the input if not 8 digits).
fn dashed(ymd: &str) -> String {
    if ymd.len() == 8 {
        format!("{}-{}-{}", &ymd[0..4], &ymd[4..6], &ymd[6..8])
    } else {
        ymd.to_string()
    }
}

fn truncate_lines(s: &str, max: usize) -> String {
    s.lines().take(max).collect::<Vec<_>>().join("\n")
}

fn fmt_systime(t: std::time::SystemTime) -> String {
    DateTime::<Utc>::from(t).to_rfc3339()
}

// ---------------------------------------------------------------------------
// The run: spawn a headless session that executes the insights skill
// ---------------------------------------------------------------------------

const INSIGHTS_SKILL: &str = "insights";

/// Hard cap on one insights run (the skill collects, classifies, renders
/// HTML). Liveness is NOT this wall clock (S4-19b): a run is over when its
/// report lands, its session exits/archives, or the session sits idle past
/// [`RUN_IDLE_GRACE`] — this cap only bounds a session that keeps "working"
/// forever. (A fixed 15 min used to declare a slow-but-working run dead,
/// letting a second Run spawn a duplicate agent, and archived it mid-run.)
const RUN_HARD_CAP: Duration = Duration::from_secs(2 * 3600);
/// A run whose session has been idle this long without landing its report
/// is stalled (the skill gave up or waits on input nobody will give).
const RUN_IDLE_GRACE: Duration = Duration::from_secs(10 * 60);
/// How often the post-run watcher re-checks liveness.
const RUN_POLL: Duration = Duration::from_secs(30);

/// Is a run's SESSION still working (S4-19b)? Pure, for tests: not exited or
/// archived, inside the hard cap, and — when idle — idle for less than the
/// grace (a session goes idle between tool calls and while it waits on the
/// model, so a short idle spell is normal).
fn session_working(
    status: otto_core::domain::SessionStatus,
    archived: bool,
    last_active_at: DateTime<Utc>,
    started_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    use otto_core::domain::SessionStatus as S;
    let cap = chrono::Duration::from_std(RUN_HARD_CAP).unwrap_or_default();
    let idle_grace = chrono::Duration::from_std(RUN_IDLE_GRACE).unwrap_or_default();
    if archived || now - started_at > cap {
        return false;
    }
    match status {
        // Reconnectable = no live process: suspended by the idle sweep (a
        // background session is suspended after 5 min unwatched — before
        // this run's own 10-min idle grace) or left by a daemon restart.
        // Counting it as working kept a dead run "generating" for the whole
        // 2 h cap, attached new Runs to it and blocked its period.
        S::Exited | S::Reconnectable => false,
        S::Idle => now - last_active_at < idle_grace,
        S::Running | S::Working => true,
    }
}

// ---------------------------------------------------------------------------
// In-progress runs — one per report period
// ---------------------------------------------------------------------------

/// One insights run in flight: the session doing the work and the report it
/// will (re)write. Serialized as `GET /insights/runs/active` rows so a page
/// that was left and re-opened restores its "generating…" banner.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ActiveRun {
    pub run_id: String,
    pub report_key: String,
    /// HTML revision before the run — a different one means it has landed.
    pub report_revision: Option<String>,
    pub started_at: DateTime<Utc>,
}

/// Runs in flight, keyed by `<insights dir>|<period key>` (the dir keeps two
/// daemons/tests in one process apart). A second "Run" for the same period
/// ATTACHES to the live run instead of spawning a duplicate agent.
#[derive(Default)]
pub struct ActiveRuns {
    runs: std::collections::HashMap<String, ActiveRun>,
}

impl ActiveRuns {
    fn slot(dir: &Path, key: &str) -> String {
        format!("{}|{key}", dir.display())
    }

    pub fn register(&mut self, dir: &Path, run: ActiveRun) {
        self.runs.insert(Self::slot(dir, &run.report_key), run);
    }

    /// The live run for a period, pruning it when `alive` says it's over
    /// (session gone, report landed, or past the run timeout).
    pub fn live(
        &mut self,
        dir: &Path,
        key: &str,
        alive: impl Fn(&ActiveRun) -> bool,
    ) -> Option<ActiveRun> {
        let slot = Self::slot(dir, key);
        let run = self.runs.get(&slot)?.clone();
        if alive(&run) {
            Some(run)
        } else {
            self.runs.remove(&slot);
            None
        }
    }

    /// Every run under `dir` that `alive` keeps (dead ones are pruned).
    pub fn all_live(&mut self, dir: &Path, alive: impl Fn(&ActiveRun) -> bool) -> Vec<ActiveRun> {
        let prefix = format!("{}|", dir.display());
        self.runs
            .retain(|slot, run| !slot.starts_with(&prefix) || alive(run));
        let mut out: Vec<ActiveRun> = self
            .runs
            .iter()
            .filter(|(slot, _)| slot.starts_with(&prefix))
            .map(|(_, r)| r.clone())
            .collect();
        out.sort_by_key(|r| r.started_at);
        out
    }

    pub fn remove_run(&mut self, dir: &Path, run_id: &str) -> Option<ActiveRun> {
        let prefix = format!("{}|", dir.display());
        let slot = self
            .runs
            .iter()
            .find(|(slot, r)| slot.starts_with(&prefix) && r.run_id == run_id)
            .map(|(slot, _)| slot.clone())?;
        self.runs.remove(&slot)
    }
}

/// Process-wide registry; held across check → spawn → register so two
/// concurrent requests can't both start a run for one period.
static ACTIVE_RUNS: std::sync::LazyLock<Mutex<ActiveRuns>> =
    std::sync::LazyLock::new(|| Mutex::new(ActiveRuns::default()));

/// Is this registered run still working? Its session must be working (see
/// [`session_working`]) and its report must not have changed since it started.
async fn run_alive(ctx: &dyn InsightsCtx, dir: &Path, run: &ActiveRun) -> bool {
    if let Some(age) = pending_age(run) {
        // A slot reserved while its session spawns (S4-19a): alive until the
        // spawn settles it, bounded so a crashed spawn can't wedge the period.
        return age < pending_spawn_grace();
    }
    let session_live = match ctx.manager().get(&run.run_id).await {
        Ok(s) => session_working(
            s.status,
            s.archived,
            s.last_active_at,
            run.started_at,
            Utc::now(),
        ),
        Err(_) => false,
    };
    if !session_live {
        return false;
    }
    let (d, run) = (dir.to_path_buf(), run.clone());
    !ctx::blocking(move || run_completed(&d, &run)).await
}

fn run_completed(dir: &Path, run: &ActiveRun) -> bool {
    let Some((base, stem)) = artifact_stem(dir, &run.report_key) else {
        return false;
    };
    let Some(manifest) = completion_manifest(&base.join(format!("completion-{stem}.json"))) else {
        return false;
    };
    if manifest["complete"] != true || manifest["run_id"].as_str() != Some(run.run_id.as_str()) {
        return false;
    }
    if manifest["no_activity"] == true {
        return true;
    }
    index_has_period(dir, &run.report_key)
        && [
            format!("report-{stem}.html"),
            format!("summary-{stem}.md"),
            format!("metrics-{stem}.json"),
        ]
        .iter()
        .all(|name| base.join(name).is_file())
}

/// Poll until the run session `id` is archived (or gone), at most
/// [`RUN_HARD_CAP`] plus one poll.
async fn wait_run_archived(ctx: &dyn InsightsCtx, id: &otto_core::Id) {
    let deadline = tokio::time::Instant::now() + RUN_HARD_CAP + RUN_POLL;
    while tokio::time::Instant::now() < deadline {
        match ctx.manager().get(id).await {
            Ok(s) if !s.archived => tokio::time::sleep(RUN_POLL).await,
            _ => return,
        }
    }
}

/// Run-id prefix of a slot reserved under the registry lock while the PTY
/// spawns OUTSIDE it (S4-19a) — the spawn used to hold the global lock, so
/// `GET /insights/runs/active` and cancel stalled behind every spawn.
const PENDING_PREFIX: &str = "pending:";
/// How long a pending reservation counts as alive.
fn pending_spawn_grace() -> chrono::Duration {
    chrono::Duration::seconds(120)
}

fn pending_age(run: &ActiveRun) -> Option<chrono::Duration> {
    run.run_id
        .starts_with(PENDING_PREFIX)
        .then(|| Utc::now() - run.started_at)
}

/// Live runs under `dir`, with liveness evaluated (async) before the prune.
async fn live_runs(ctx: &dyn InsightsCtx, dir: &Path) -> Vec<ActiveRun> {
    let candidates = ACTIVE_RUNS.lock().await.all_live(dir, |_| true);
    let mut dead = Vec::new();
    for r in &candidates {
        if !run_alive(ctx, dir, r).await {
            dead.push(r.run_id.clone());
        }
    }
    let mut reg = ACTIVE_RUNS.lock().await;
    // Pending reservations stay registered but are not attachable runs.
    reg.all_live(dir, |r| !dead.contains(&r.run_id))
        .into_iter()
        .filter(|r| !r.run_id.starts_with(PENDING_PREFIX))
        .collect()
}

/// Manual requests explicitly regenerate; catch-up keeps per-period idempotency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    Manual,
    Scheduled,
    /// Finish artifacts left by an interrupted attempt, even if HTML already exists.
    Recovery,
}

/// Build the headless prompt that drives the `insights` skill for one period.
pub fn build_run_prompt(
    kind: Kind,
    offset: i64,
    as_of: NaiveDate,
    collector: &Path,
    mode: RunMode,
) -> String {
    format!(
        "Run the `insights` skill to generate the usage report for the {period} \
         period at --offset {offset} (the previous {period} when offset is 1). \
         Use the pinned collector at {collector} for every collection step (including \
         facet extraction and re-collection) with `--period {period} --offset {offset} \
         --as-of {as_of}{force}`. Keep this calendar reference even if the date changes. Follow \
         the skill's full method (collect, classify facet-less sessions, compare \
         to the prior comparable period, render the self-contained HTML report), \
         and store all three artifacts (report HTML, summary markdown, metrics \
         JSON) plus update index.json. The report is for the period that ended; \
         do not ask the user any questions — run it end-to-end and stop when the \
         all artifacts are written. {existing}",
        period = kind.period(),
        offset = offset,
        as_of = as_of,
        force = if mode != RunMode::Scheduled {
            " --force"
        } else {
            ""
        },
        existing = if mode == RunMode::Manual {
            "The user explicitly requested generation: replace this period's report even if it already exists. Retain --force for every collection step."
        } else if mode == RunMode::Recovery {
            "The previous attempt was interrupted. Retain --force for every collection step and finish ALL artifacts and index.action_ledger even if HTML already exists."
        } else {
            "If the period was already generated, note that and stop."
        },
        collector = serde_json::to_string(&collector.to_string_lossy()).unwrap_or_default(),
    )
}

/// A daemon-owned, content-addressed collector keeps the calendar contract even
/// when the installed skill is older. Never edits the user's skill directory.
fn materialize_collector(dir: &Path) -> std::io::Result<PathBuf> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let source = otto_skills::bundled_file(INSIGHTS_SKILL, "scripts/collect_insights.py")
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "bundled insights collector missing",
            )
        })?;
    let collectors = dir.join("collectors");
    std::fs::create_dir_all(&collectors)?;
    let path = collectors.join(format!(
        "{}.py",
        hex::encode(Sha256::digest(source.as_bytes()))
    ));
    let mut pending = tempfile::NamedTempFile::new_in(&collectors)?;
    pending.write_all(source.as_bytes())?;
    match pending.persist_noclobber(&path) {
        Ok(_) => {}
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            if std::fs::read_to_string(&path)? != source {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "pinned insights collector changed",
                ));
            }
        }
        Err(e) => return Err(e.error),
    }
    Ok(path)
}

/// Spawn a real, openable agent session that runs the `insights` skill for
/// `(kind, offset)`. The session uses the global default provider, runs in a
/// neutral cwd (the Insights report directory), and is NOT awaited to completion
/// here — it runs headlessly like the planner / product lens sessions.
///
/// Returns the spawned session id on success. Returns `Ok(None)` (a no-op) when
/// the `insights` skill is not installed in the Library — the caller logs a
/// warning and the UI tells the user to install it.
pub async fn run_insights(
    ctx: &Arc<dyn InsightsCtx>,
    kind: Kind,
    offset: i64,
    as_of: NaiveDate,
    mode: RunMode,
) -> otto_core::Result<Option<otto_core::Id>> {
    // The insights skill is manual-install. If absent, skip (don't spawn a
    // session that would just say "no such skill").
    let installed = match ctx.library().skill_path(INSIGHTS_SKILL) {
        Some(p) => tokio::fs::try_exists(&p).await.unwrap_or(false),
        None => false,
    };
    if !installed {
        warn!("insights: skill '{INSIGHTS_SKILL}' not installed in the library — skipping run; install it from Settings → Skills");
        return Ok(None);
    }

    // Pick a host workspace + actor user. Insights are global, but a session
    // row needs a valid workspace_id + created_by FK, so use the first
    // non-archived workspace and one of its members (a root user if available).
    let Some((ws, user_id)) = pick_host(ctx.as_ref()).await else {
        warn!("insights: no workspace/user available to host the run — skipping");
        return Ok(None);
    };

    // Agent sessions cannot start in Otto's data root. The report directory is
    // an allowed agent work area; create it for first runs before cwd validation.
    let dir = insights_dir(ctx.as_ref());
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| otto_core::Error::Internal(format!("prepare insights directory: {e}")))?;
    let cwd = dir.to_string_lossy().into_owned();

    // Provider/model come from the insights config (built-in or custom, e.g.
    // grok); an empty provider falls back to the host workspace's default agent,
    // then the global default.
    let dir_for_cfg = dir.clone();
    let cfg = ctx::blocking(move || read_config(&dir_for_cfg)).await;
    let provider = if cfg.provider.trim().is_empty() {
        ctx.resolve_provider(Some(&ws), None).await?
    } else {
        cfg.provider.trim().to_string()
    };
    otto_sessions::trust::ensure_trusted(&provider, &cwd);

    // One run per period: a live run for the same report is returned instead of
    // spawning a second agent (a double-click, or Run after leaving the page).
    let report_key = requested_period(kind, offset.max(0), as_of)
        .map(|(s, e)| period_key(kind, s, e))
        .ok_or_else(|| otto_core::Error::Invalid("report offset is out of range".into()))?;
    if let Some(run) = live_runs(ctx.as_ref(), &dir)
        .await
        .into_iter()
        .find(|r| r.report_key == report_key)
    {
        info!(session = %run.run_id, key = %report_key, "insights: attaching to the run already in progress");
        return Ok(Some(run.run_id));
    }
    let pending_id = format!("{PENDING_PREFIX}{}", otto_core::new_id());
    {
        let mut registry = ACTIVE_RUNS.lock().await;
        // Re-check under the lock (another request may have registered meanwhile).
        if let Some(run) = registry.live(&dir, &report_key, |_| true) {
            if run.run_id.starts_with(PENDING_PREFIX) {
                return Err(otto_core::Error::Conflict(
                    "an insights run for this period is starting — try again in a moment".into(),
                ));
            }
            return Ok(Some(run.run_id));
        }
        // Reserve the period, then spawn OUTSIDE the lock (S4-19a).
        registry.register(
            &dir,
            ActiveRun {
                run_id: pending_id.clone(),
                report_key: report_key.clone(),
                report_revision: None,
                started_at: Utc::now(),
            },
        );
    }
    // Any early return below must release the reservation.
    struct Unreserve(std::path::PathBuf, String, bool);
    impl Drop for Unreserve {
        fn drop(&mut self) {
            if self.2 {
                return;
            }
            let (dir, id) = (std::mem::take(&mut self.0), std::mem::take(&mut self.1));
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move {
                    ACTIVE_RUNS.lock().await.remove_run(&dir, &id);
                });
            }
        }
    }
    let mut unreserve = Unreserve(dir.clone(), pending_id.clone(), false);
    let report_revision = {
        let (d, k) = (dir.clone(), report_key.clone());
        ctx::blocking(move || report_status(&d, &k, false))
            .await
            .ok()
            .and_then(|s| s.html_revision)
    };

    let (artifact_dir, stem) = artifact_stem(&dir, &report_key)
        .ok_or_else(|| otto_core::Error::Invalid("invalid insights report key".into()))?;
    let manifest_path = artifact_dir.join(format!("completion-{stem}.json"));
    let (collector, mode) = {
        let (d, rk, ad, st, mp) = (
            dir.clone(),
            report_key.clone(),
            artifact_dir.clone(),
            stem.clone(),
            manifest_path.clone(),
        );
        ctx::blocking(move || -> std::io::Result<(PathBuf, RunMode)> {
            let collector = materialize_collector(&d)?;
            let resolved_mode = if mode == RunMode::Scheduled
                && (mp.exists()
                    || index_has_period(&d, &rk)
                    || ad.join(format!("metrics-{st}.json")).exists()
                    || ad.join(format!("report-{st}.html")).exists())
            {
                RunMode::Recovery
            } else {
                mode
            };
            Ok((collector, resolved_mode))
        })
        .await
        .map_err(|e| otto_core::Error::Internal(format!("prepare insights collector: {e}")))?
    };
    let mut prompt = build_run_prompt(kind, offset, as_of, &collector, mode);
    let mut meta = serde_json::json!({ "source": "insights" });
    if !cfg.model.trim().is_empty() {
        meta["model"] = serde_json::json!(cfg.model.trim());
    }
    let req = otto_core::api::CreateSessionReq {
        kind: otto_core::domain::SessionKind::Agent,
        provider: Some(provider.clone()),
        title: Some(format!("Insights: {}", kind.word())),
        cwd: Some(cwd.clone()),
        connection_id: None,
        model: None,
        meta: Some(meta),
    };

    let session = ctx.manager().create(&ws, &user_id, req, None).await?;
    let sid = session.id.clone();
    info!(session = %sid, kind = kind.word(), offset, provider = %provider, "insights: started run");
    let (dir_for_watch, report_key_for_watch, report_revision_for_watch) =
        (dir.clone(), report_key.clone(), report_revision.clone());
    {
        // Verify our reservation is still current, then drop ACTIVE_RUNS before
        // doing disk I/O for the completion manifest so concurrent polls and
        // cancellations never block behind filesystem writes.
        let mut registry = ACTIVE_RUNS.lock().await;
        if registry.live(&dir, &report_key, |_| true).map(|r| r.run_id) != Some(pending_id.clone())
        {
            drop(registry);
            let _ = ctx.manager().archive(&sid).await;
            return Err(otto_core::Error::Conflict(
                "insights admission expired; retry the run".into(),
            ));
        }
    }
    // Fence this period before dispatch. A crash or failed submission now
    // leaves a pending manifest, so catch-up must finish the partial report.
    let (path, id) = (manifest_path.clone(), sid.clone());
    let manual = mode == RunMode::Manual;
    let budget_key = report_key.clone();
    let budget_dir = dir.clone();
    let prepared = ctx::blocking(move || -> std::io::Result<()> {
        write_pending_manifest(&budget_dir, &budget_key, &path, &id, manual)
    })
    .await;
    if let Err(error) = prepared {
        let _ = ctx.manager().archive(&sid).await;
        return Err(otto_core::Error::Internal(format!(
            "prepare insights completion: {error}"
        )));
    }
    {
        // Swap the reservation for the real run (same period slot).
        let mut registry = ACTIVE_RUNS.lock().await;
        if registry.live(&dir, &report_key, |_| true).map(|r| r.run_id) != Some(pending_id.clone())
        {
            drop(registry);
            let _ = ctx.manager().archive(&sid).await;
            return Err(otto_core::Error::Conflict(
                "insights admission expired; retry the run".into(),
            ));
        }
        registry.remove_run(&dir, &pending_id);
        registry.register(
            &dir,
            ActiveRun {
                run_id: sid.to_string(),
                report_key,
                report_revision,
                started_at: Utc::now(),
            },
        );
        unreserve.2 = true;
    }
    tell_runs_changed(ctx.as_ref());

    let manifest_final =
        serde_json::to_string(&manifest_path.to_string_lossy()).unwrap_or_default();
    let manifest_temp =
        serde_json::to_string(&format!("{}.tmp", manifest_path.display())).unwrap_or_default();
    let completion = serde_json::json!({"run_id":sid,"complete":true});
    let no_activity_completion =
        serde_json::json!({"run_id":sid,"complete":true,"no_activity":true});
    prompt.push_str(&format!(
        "\n\nIf the collector fails or returns an error, report it and leave the pending manifest in place \
         so the scheduler can retry. Only if the command succeeds and explicitly returns `\"no_activity\": true`, \
         write {no_activity_completion} to {manifest_temp} and atomically rename it to {manifest_final} \
         instead of creating empty report artifacts, then stop. \
         Otherwise, update `index.json` atomically via a temp file + rename (`os.replace`), and after \
         ALL report HTML, summary markdown, metrics JSON, index.json and index.action_ledger \
         updates are complete and closed, write exactly {completion} to {manifest_temp}. \
         Your LAST action must be an atomic rename from {manifest_temp} to {manifest_final}, \
         replacing its pending manifest. Never write directly to the final manifest."
    ));

    // Inject the prompt once the TUI has drawn + settled, then let it run
    // headlessly (no result-file watch — the skill writes its own artifacts).
    let host = Arc::clone(ctx);
    let watched = ActiveRun {
        run_id: sid.to_string(),
        report_key: report_key_for_watch,
        report_revision: report_revision_for_watch,
        started_at: Utc::now(),
    };
    tokio::spawn(async move {
        if !host.submit_prompt(&sid, &prompt).await {
            warn!(session = %sid, "insights: session TUI never became ready — archiving immediately");
            ACTIVE_RUNS.lock().await.remove_run(&dir_for_watch, &sid);
            let _ = host.manager().archive(&sid).await;
            tell_runs_changed(host.as_ref());
            return;
        }
        // Once the run is over — report landed, session exited, stalled idle,
        // or the hard cap (S4-19b: never a fixed 15 min while it still
        // works) — archive the throwaway session so it doesn't linger in the
        // Agents list. Insights is a global scheduled job and its report
        // artifacts are written to disk independently, so the session itself
        // is disposable — mirrors the review-session cleanup.
        while run_alive(host.as_ref(), &dir_for_watch, &watched).await {
            tokio::time::sleep(RUN_POLL).await;
        }
        let _ = host.manager().archive(&sid).await;
        tell_runs_changed(host.as_ref());
    });

    Ok(Some(session.id))
}

/// Tell open pages that a run started or is over, whoever started it. Not
/// `insight_ready`: that one also triggers workflows and channel notices, and
/// is sent for scheduled reports only.
fn tell_runs_changed(ctx: &dyn InsightsCtx) {
    let _ = ctx.events().send(Event::ResourceChanged {
        kind: "insight_report".into(),
        op: otto_core::event::ResourceOp::Updated,
        workspace_id: None,
        id: None,
        user_id: None,
        origin: None,
    });
}

/// First non-archived workspace + a member user id to attribute the run to.
/// Prefers a root member; falls back to any member. User-facing list: the
/// scratch workspace is created at boot (so it would sort first) and has no
/// members, which would leave insights with no host on a fresh install.
async fn pick_host(ctx: &dyn InsightsCtx) -> Option<(otto_core::domain::Workspace, otto_core::Id)> {
    let workspaces = ctx.workspaces().list_user_all().await.ok()?;
    let ws = workspaces.into_iter().find(|w| !w.archived)?;
    let members = ctx.workspaces().members(&ws.id).await.ok()?;
    // Prefer the workspace admin/first member as the actor.
    let user_id = members.first().map(|m| m.user_id.clone())?;
    Some((ws, user_id))
}

// ---------------------------------------------------------------------------
// HTTP API (mounted under /api/v1 as a sibling router)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct RunReq {
    /// `"day" | "week" | "month"`.
    pub period: String,
    /// `--offset` (previous period = 1). Defaults to 1 (the most-recent
    /// complete period), matching the scheduler.
    #[serde(default = "default_offset")]
    pub offset: i64,
}

fn default_offset() -> i64 {
    1
}

#[derive(Debug, Serialize)]
pub struct RunResp {
    pub started: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Requested collector period, resolved in the daemon's local timezone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_key: Option<String>,
    pub report_revision: Option<String>,
    /// Set when `started == false` to explain why (e.g. skill not installed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// True when a run for this period was already in progress and this
    /// request attached to it (`run_id` is that run) instead of starting one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attached: bool,
}

/// Insights API routes. Paths are relative to the `/api/v1` mount; auth is
/// applied by the host middleware (writes additionally require root).
pub fn routes(ctx: Arc<dyn InsightsCtx>) -> Router {
    Router::new()
        .route("/insights/config", get(get_config).put(put_config))
        .route("/insights/reports", get(get_reports))
        .route("/insights/report", get(get_report))
        .route("/insights/report-status", get(get_report_status))
        .route("/insights/run", post(post_run))
        .route("/insights/runs/active", get(get_active_runs))
        .route("/insights/runs/{id}/cancel", post(cancel_run))
        .with_state(ctx)
}

/// `GET /insights/runs/active` — runs still generating (oldest first), so the
/// page restores its progress banner after being left and re-opened.
async fn get_active_runs(
    State(ctx): State<Arc<dyn InsightsCtx>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<ActiveRun>>> {
    require_root(&user)?;
    let dir = insights_dir(ctx.as_ref());
    Ok(Json(live_runs(ctx.as_ref(), &dir).await))
}

/// `POST /insights/runs/{id}/cancel` — stop a run: kill its session and drop
/// it from the registry. Root only, like starting one. 404 for an unknown run.
async fn cancel_run(
    State(ctx): State<Arc<dyn InsightsCtx>>,
    CurrentUser(user): CurrentUser,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<axum::http::StatusCode> {
    require_root(&user)?;
    let dir = insights_dir(ctx.as_ref());
    let run = ACTIVE_RUNS
        .lock()
        .await
        .remove_run(&dir, &id)
        .ok_or_else(|| ApiError(otto_core::Error::NotFound("insights run".into())))?;
    let sid: otto_core::Id = run.run_id;
    let _ = ctx.manager().kill_session(&sid).await;
    let _ = ctx.manager().archive(&sid).await;
    // A Stop means "don't auto-retry this period" — not one more attempt the
    // hourly catch-up re-spawns an hour later.
    if let Some((base, stem)) = artifact_stem(&dir, &run.report_key) {
        let (path, id) = (base.join(format!("completion-{stem}.json")), sid.clone());
        let _ = ctx::blocking(move || mark_stopped(&path, &id)).await;
    }
    info!(session = %sid, "insights: run cancelled");
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn get_config(
    State(ctx): State<Arc<dyn InsightsCtx>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<InsightsConfigView>> {
    require_root(&user)?;
    Ok(Json(preview::config_view(ctx.as_ref(), None).await))
}

async fn put_config(
    State(ctx): State<Arc<dyn InsightsCtx>>,
    CurrentUser(user): CurrentUser,
    Json(cfg): Json<InsightsConfig>,
) -> ApiResult<Json<InsightsConfigView>> {
    require_root(&user)?;
    let dir = insights_dir(ctx.as_ref());
    let to_write = cfg.clone();
    tokio::task::spawn_blocking(move || write_config(&dir, &to_write))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))
        .and_then(|r| r)
        .map_err(|e| {
            ApiError(otto_core::Error::Internal(format!(
                "write insights config: {e}"
            )))
        })?;
    Ok(Json(preview::config_view(ctx.as_ref(), Some(cfg)).await))
}

async fn get_reports(
    State(ctx): State<Arc<dyn InsightsCtx>>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<ReportsQuery>,
) -> ApiResult<Json<Vec<ReportView>>> {
    require_root(&user)?;
    let dir = insights_dir(ctx.as_ref());
    // ~300 reads + ~900 stats of synchronous std::fs: off the async runtime
    // (the Insights page polls this every 3 s during a run — backlog B6 / SE-17).
    let reports = tokio::task::spawn_blocking(move || report_page(&dir, &q))
        .await
        .map_err(|e| {
            ApiError(otto_core::Error::Internal(format!(
                "list insights reports: {e}"
            )))
        })?;
    Ok(Json(reports))
}

#[derive(Deserialize)]
struct StatusQuery {
    key: String,
    #[serde(default)]
    summary: bool,
}

async fn get_report_status(
    State(ctx): State<Arc<dyn InsightsCtx>>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<StatusQuery>,
) -> ApiResult<Json<ReportStatus>> {
    require_root(&user)?;
    let dir = insights_dir(ctx.as_ref());
    let status = ctx::blocking(move || report_status_checked(&dir, &q.key, q.summary, true))
        .await
        .map_err(ApiError)?;
    Ok(Json(status))
}

/// Query for serving a single report's HTML (`?path=<absolute html_path>`).
#[derive(Deserialize)]
struct ReportQuery {
    path: String,
}

/// Resolve and validate `requested` against the report artifacts the UI reads
/// under `dir`: `<dir>/index.json` and `<dir>/{daily,weekly,monthly}/`
/// `{report,summary,metrics}-<word>-<YYYYMMDD>_<YYYYMMDD>.{html,md,json}` regular
/// files. Never `config.json`, `.mcp.json`, `schedule-state.json`, index
/// backups, completion markers, `collectors/*.py` or arbitrary files/symlinks.
/// A permitted name that is not on disk is NotFound, not Forbidden.
fn resolve_report_artifact_path(dir: &Path, requested: &str) -> Result<PathBuf, otto_core::Error> {
    use std::path::Component::Normal;
    let base = std::fs::canonicalize(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => otto_core::Error::NotFound("report".into()),
        _ => otto_core::Error::Internal(format!("insights dir: {e}")),
    })?;
    let req = std::fs::canonicalize(Path::new(requested))
        .map_err(|_| otto_core::Error::NotFound("report".into()))?;
    let Ok(rel) = req.strip_prefix(&base) else {
        return Err(otto_core::Error::Forbidden(
            "path is outside the insights directory".into(),
        ));
    };
    let mut comps = rel.components();
    let allowed = match (comps.next(), comps.next(), comps.next()) {
        (Some(Normal(f)), None, None) => f == "index.json",
        (Some(Normal(w)), Some(Normal(f)), None) => match (w.to_str(), f.to_str()) {
            (Some(word @ ("daily" | "weekly" | "monthly")), Some(name)) => {
                parse_period_from_filename(name, word).is_some_and(|(s, e)| {
                    [("report", "html"), ("summary", "md"), ("metrics", "json")]
                        .iter()
                        .any(|(pre, ext)| name == format!("{pre}-{word}-{s}_{e}.{ext}"))
                })
            }
            _ => false,
        },
        _ => false,
    };
    if !allowed || !req.is_file() {
        return Err(otto_core::Error::Forbidden(
            "path is not an indexed insights report".into(),
        ));
    }
    Ok(req)
}

/// Serve one report artifact by path (see [`resolve_report_artifact_path`]),
/// gated to root. The UI loads the HTML (with the bearer token) into the
/// report iframe and reads the summary, metrics and `index.json` as text.
async fn get_report(
    State(ctx): State<Arc<dyn InsightsCtx>>,
    CurrentUser(user): CurrentUser,
    Query(q): Query<ReportQuery>,
) -> ApiResult<Html<String>> {
    require_root(&user)?;
    // Canonicalize + validate + read on the blocking pool, not a runtime worker.
    let dir = insights_dir(ctx.as_ref());
    let html = tokio::task::spawn_blocking(move || -> Result<String, ApiError> {
        let req = resolve_report_artifact_path(&dir, &q.path).map_err(ApiError)?;
        std::fs::read_to_string(&req)
            .map_err(|_| ApiError(otto_core::Error::NotFound("report".into())))
    })
    .await
    .map_err(|e| ApiError(otto_core::Error::Internal(format!("join: {e}"))))??;
    Ok(Html(html))
}

async fn post_run(
    State(ctx): State<Arc<dyn InsightsCtx>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<RunReq>,
) -> ApiResult<Json<RunResp>> {
    require_root(&user)?;
    let kind = Kind::from_period(&req.period).ok_or_else(|| {
        ApiError(otto_core::Error::Invalid(format!(
            "period must be day|week|month, got '{}'",
            req.period
        )))
    })?;
    let offset = req.offset.max(0);
    let as_of = local_today(Utc::now(), &chrono::Local);
    let (start, end) = requested_period(kind, offset, as_of).ok_or_else(|| {
        ApiError(otto_core::Error::Invalid(
            "report offset is out of range".into(),
        ))
    })?;

    let dir = insights_dir(ctx.as_ref());
    let key = period_key(kind, start, end);
    // A run for this period is already generating: attach to it (same run id,
    // its pre-run revision) instead of starting a duplicate agent.
    if let Some(run) = live_runs(ctx.as_ref(), &dir)
        .await
        .into_iter()
        .find(|r| r.report_key == key)
    {
        return Ok(Json(RunResp {
            started: true,
            run_id: Some(run.run_id),
            report_key: Some(run.report_key),
            report_revision: run.report_revision,
            reason: None,
            attached: true,
        }));
    }
    let (dir2, key2) = (dir.clone(), key.clone());
    let report_revision = ctx::blocking(move || report_status(&dir, &key, false))
        .await
        .map_err(ApiError)?
        .html_revision;

    let t0 = Utc::now();
    match run_insights(&ctx, kind, offset, as_of, RunMode::Manual).await {
        Ok(Some(id)) => {
            // `run_insights` may have ATTACHED to a run another request
            // registered concurrently (S4-19d): report that run's own
            // pre-run revision and `attached: true`, not ours.
            let registered = ACTIVE_RUNS.lock().await.live(&dir2, &key2, |_| true);
            let (attached, report_revision) = match registered {
                Some(r) if r.run_id == id.as_str() && r.started_at < t0 => {
                    (true, r.report_revision)
                }
                _ => (false, report_revision),
            };
            Ok(Json(RunResp {
                started: true,
                run_id: Some(id.to_string()),
                report_key: Some(period_key(kind, start, end)),
                report_revision,
                reason: None,
                attached,
            }))
        }
        Ok(None) => Ok(Json(RunResp {
            started: false,
            run_id: None,
            report_key: None,
            report_revision: None,
            attached: false,
            reason: Some(format!(
                "the '{INSIGHTS_SKILL}' skill is not installed, or no workspace is available to host the run"
            )),
        })),
        Err(e) => Err(ApiError(e)),
    }
}

// ---------------------------------------------------------------------------
// Scheduler — the hourly-gated catch-up supervisor
// ---------------------------------------------------------------------------

/// Hourly catch-up interval; `cancel.sleep(HOURLY_GATE)` wakes immediately on shutdown.
const HOURLY_GATE: Duration = Duration::from_secs(60 * 60);
/// Scheduled attempts at one period before the scheduler leaves it alone.
const MAX_PERIOD_ATTEMPTS: u32 = 3;

/// Scheduled attempts per due period and the manual reset they belong to.
/// A run that never completes — the agent fails, the provider isn't signed
/// in, the user pressed Stop — leaves the period undone, so the hourly tick
/// used to re-spawn a full (up to 2 h) agent run every hour for the rest of
/// the period: ~24 tries for a daily report, ~720 for a monthly one, and a
/// Stop only bought an hour.
#[derive(Default)]
struct PeriodAttempts(std::collections::HashMap<String, AttemptBudget>);

impl PeriodAttempts {
    /// Count one more attempt at `key`; `false` once the cap is reached.
    fn admit(&mut self, key: &str) -> bool {
        let n = &mut self.0.entry(key.to_string()).or_default().used;
        if *n >= MAX_PERIOD_ATTEMPTS {
            return false;
        }
        *n += 1;
        true
    }

    /// Attempts counted at `key` so far.
    fn count(&self, key: &str) -> u32 {
        self.0.get(key).map_or(0, |budget| budget.used)
    }

    /// Forget periods that are no longer due (keeps the map tiny).
    fn retain_due(&mut self, due: &[String]) {
        self.0.retain(|k, _| due.contains(k));
    }
}

/// The one period the hourly tick starts, if any: the first enabled cadence
/// (cheap → expensive) whose due period on local day `today` has no report
/// and may still be retried. Nothing at all while ANY scheduled run is in
/// flight (`busy`) — checked before [`PeriodAttempts::admit`], so a busy tick
/// burns no attempt and the next free tick takes the next cadence. (The
/// in-flight set used to be keyed per cadence, so a boot catch-up — or a
/// Monday that is the 1st — started the daily, weekly and monthly agents at
/// once, each for up to [`RUN_HARD_CAP`].)
#[cfg(test)]
fn next_scheduled(
    dir: &Path,
    cfg: &InsightsConfig,
    today: NaiveDate,
    busy: bool,
    attempts: &mut PeriodAttempts,
) -> Option<(Kind, NaiveDate, NaiveDate)> {
    next_scheduled_at(dir, cfg, today, busy, attempts, None, Utc::now())
}

fn next_scheduled_at(
    dir: &Path,
    cfg: &InsightsConfig,
    today: NaiveDate,
    busy: bool,
    attempts: &mut PeriodAttempts,
    retry_after: Option<&std::collections::HashMap<String, DateTime<Utc>>>,
    now: DateTime<Utc>,
) -> Option<(Kind, NaiveDate, NaiveDate)> {
    if busy {
        return None;
    }
    Kind::ALL.into_iter().find_map(|kind| {
        if !cfg.enabled(kind) {
            return None;
        }
        let (start, end) = due_period(kind, today);
        let key = period_key(kind, start, end);
        if retry_after
            .and_then(|m| m.get(&key))
            .is_some_and(|until| *until > now)
        {
            return None;
        }
        if period_done(dir, kind, start, end) {
            return None;
        }
        let saved = catch_up_attempts(dir, &key)?;
        let local = attempts.0.entry(key.clone()).or_default();
        if saved.reset.is_some() && saved.reset != local.reset {
            *local = saved;
        } else {
            local.used = local.used.max(saved.used);
        }
        attempts.admit(&key).then_some((kind, start, end))
    })
}

fn any_cadence_pending(
    dir: &Path,
    cfg: &InsightsConfig,
    today: NaiveDate,
    attempts: &PeriodAttempts,
) -> bool {
    Kind::ALL.into_iter().any(|kind| {
        if !cfg.enabled(kind) {
            return false;
        }
        let (start, end) = due_period(kind, today);
        let key = period_key(kind, start, end);
        !period_done(dir, kind, start, end)
            && !period_no_activity(dir, kind, start, end)
            && catch_up_allowed(dir, &key)
            && attempts.count(&key) < MAX_PERIOD_ATTEMPTS
    })
}

fn failure_backoff(attempt_no: u32) -> chrono::Duration {
    let shift = attempt_no.saturating_sub(1).min(4);
    chrono::Duration::minutes(5_i64 << shift)
}

/// Handle that cancels the supervisor on drop.
pub struct InsightsSchedulerHandle {
    cancel: CancelSignal,
    _supervisor: JoinHandle<()>,
}

impl InsightsSchedulerHandle {
    pub fn shutdown(&self) {
        self.cancel.cancel();
    }
}

impl Drop for InsightsSchedulerHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// RAII guard for the insights scheduler's single-slot `in_flight` flag.
/// Clears the flag on drop — including when the spawned task panics — so a
/// crashed run can never wedge scheduled catch-up runs until a restart.
struct InFlightGuard(Arc<std::sync::atomic::AtomicBool>);

impl InFlightGuard {
    /// Atomically claim the single in-flight slot; returns `None` if busy.
    fn claim(flag: &Arc<std::sync::atomic::AtomicBool>) -> Option<Self> {
        use std::sync::atomic::Ordering;
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self(Arc::clone(flag)))
    }

    /// The disk scan may have been awaiting a result when shutdown arrived.
    /// Otherwise keep the slot until the outcome and retry deadline are
    /// persisted, then release it before waking the next tick.
    fn spawn(
        self,
        cancel: &CancelSignal,
        wake: Arc<tokio::sync::Notify>,
        work: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        if cancel.is_cancelled() {
            return;
        }
        tokio::spawn(async move {
            let _notify = NotifyOnDrop(wake);
            let _guard = self;
            work.await;
        });
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

struct NotifyOnDrop(Arc<tokio::sync::Notify>);
impl Drop for NotifyOnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

/// The opt-in, catch-up insights scheduler. Ticks ~hourly; for each ENABLED
/// cadence whose currently-due period has no report, it runs the skill (one run
/// at a time via an in-flight set).
pub struct InsightsScheduler {
    ctx: Arc<dyn InsightsCtx>,
}

impl InsightsScheduler {
    pub fn new<C: InsightsCtx>(ctx: C) -> Self {
        Self { ctx: Arc::new(ctx) }
    }

    /// Spawn the supervisor task. Returns a handle that cancels on drop.
    pub fn start(self) -> InsightsSchedulerHandle {
        let cancel = CancelSignal::new();
        let supervisor = tokio::spawn(self.supervise(cancel.clone()));
        InsightsSchedulerHandle {
            cancel,
            _supervisor: supervisor,
        }
    }

    async fn supervise(self, cancel: CancelSignal) {
        // One scheduled run at a time overall: set while a run's agent session
        // is alive, cleared by that run's task (see [`next_scheduled`]).
        let in_flight = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut attempts = PeriodAttempts::default();
        let retry_after = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<
            String,
            DateTime<Utc>,
        >::new()));
        let wake = Arc::new(tokio::sync::Notify::new());

        // Run the due-check immediately on startup (catch-up after the app was
        // closed). Whenever a run completes and more cadences are due, wake
        // immediately so short sessions don't starve weekly/monthly catch-up.
        loop {
            if cancel.is_cancelled() {
                return;
            }
            let today = local_today(Utc::now(), &chrono::Local);
            let more_due = self
                .tick(
                    today,
                    &in_flight,
                    &mut attempts,
                    &retry_after,
                    &wake,
                    &cancel,
                )
                .await;
            let wait = if more_due {
                Duration::from_secs(5 * 60)
            } else {
                HOURLY_GATE
            };
            tokio::select! {
                cancelled = cancel.sleep(wait) => {
                    if cancelled {
                        return;
                    }
                }
                _ = wake.notified() => {}
            }
        }
    }

    /// One due-check on the local calendar day `today`: start at most
    /// ONE scheduled run (offset 1), for the first enabled cadence whose
    /// most-recent period has no report and is not in backoff. Returns `true`
    /// when any enabled cadence still has pending work (in flight or in backoff).
    async fn tick(
        &self,
        today: NaiveDate,
        in_flight: &Arc<std::sync::atomic::AtomicBool>,
        attempts: &mut PeriodAttempts,
        retry_after: &Arc<std::sync::Mutex<std::collections::HashMap<String, DateTime<Utc>>>>,
        wake: &Arc<tokio::sync::Notify>,
        cancel: &CancelSignal,
    ) -> bool {
        use std::sync::atomic::Ordering;
        let dir = insights_dir(self.ctx.as_ref());
        let due: Vec<String> = Kind::ALL
            .into_iter()
            .map(|kind| {
                let (start, end) = due_period(kind, today);
                period_key(kind, start, end)
            })
            .collect();
        attempts.retain_due(&due);
        let backoff_snapshot = {
            let mut guard = retry_after.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|k, _| due.contains(k));
            guard.clone()
        };

        let busy = in_flight.load(Ordering::SeqCst);
        let now = Utc::now();
        // `tick` runs on the one supervisor task and only a finished run
        // clears the flag, so check-then-set here cannot race another start.
        let mut taken = std::mem::take(attempts);
        let (scheduled, more_due, restored) = ctx::blocking(move || {
            let cfg = read_config(&dir);
            let next = next_scheduled_at(
                &dir,
                &cfg,
                today,
                busy,
                &mut taken,
                Some(&backoff_snapshot),
                now,
            );
            let pending = any_cadence_pending(&dir, &cfg, today, &taken);
            (next, pending, taken)
        })
        .await;
        *attempts = restored;
        let Some((kind, start, end)) = scheduled else {
            return more_due;
        };
        let Some(flight_guard) = InFlightGuard::claim(in_flight) else {
            return true;
        };
        let key = period_key(kind, start, end);
        let attempt_no = attempts.count(&key);

        let ctx = Arc::clone(&self.ctx);
        let retry_after = Arc::clone(retry_after);
        let wake = Arc::clone(wake);
        let word = kind.word();
        info!(kind = word, "insights: scheduled catch-up run is due");
        flight_guard.spawn(cancel, wake, async move {
            let mut failure: Option<String> = None;
            let session_id = {
                // `today` (local) is both the due check's day and the
                // collector's `--as-of`, so the run's key is the due key.
                let session_id = match run_insights(&ctx, kind, 1, today, RunMode::Scheduled).await
                {
                    Ok(Some(id)) => Some(id),
                    Ok(None) => {
                        // Skill not installed / no host — already logged inside.
                        failure = Some(
                            "the run couldn’t start: the insights skill is missing or no workspace can host it"
                                .into(),
                        );
                        None
                    }
                    Err(e) => {
                        warn!(kind = word, "insights: scheduled run failed: {e}");
                        failure = Some(format!("the run couldn’t start: {e}"));
                        None
                    }
                };
                // The session runs headlessly; hold the in-flight flag until
                // its watcher archives it (S4-19b: liveness, not a fixed
                // window), bounded by the cap, so no other scheduled run
                // starts beside it.
                if let Some(id) = session_id.as_ref() {
                    wait_run_archived(ctx.as_ref(), id).await;
                }
                session_id
            };

            // After the grace window, check whether the period's report landed
            // (or terminated cleanly with no activity).
            let dir = insights_dir(ctx.as_ref());
            let dir_check = dir.clone();
            let (done, no_act) = ctx::blocking(move || {
                (
                    period_done(&dir_check, kind, start, end),
                    period_no_activity(&dir_check, kind, start, end),
                )
            })
            .await;
            if done {
                retry_after
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                let _ = ctx::blocking(move || write_schedule_status(&dir, word, None)).await;
                let period_label = format!("{} {}", word, start.format("%Y-%m-%d"));
                let _ = ctx.events().send(Event::InsightReady {
                    period: period_label,
                    session_id,
                });
            } else if no_act {
                retry_after
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                let status = ScheduleAttempt {
                    period: key,
                    attempts: attempt_no,
                    last_error: None,
                    gave_up: false,
                    no_activity: true,
                    at: Utc::now(),
                };
                let _ =
                    ctx::blocking(move || write_schedule_status(&dir, word, Some(status))).await;
            } else {
                retry_after
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.clone(), Utc::now() + failure_backoff(attempt_no));
                // error-handling-6-03: a scheduled run that produced no
                // report leaves a trace the Insights page reads.
                let status = ScheduleAttempt {
                    period: key,
                    attempts: attempt_no,
                    last_error: Some(failure.unwrap_or_else(|| {
                        "the run ended without writing a report (is the provider signed in?)".into()
                    })),
                    gave_up: attempt_no >= MAX_PERIOD_ATTEMPTS,
                    no_activity: false,
                    at: Utc::now(),
                };
                let _ =
                    ctx::blocking(move || write_schedule_status(&dir, word, Some(status))).await;
            }
        });
        true
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// data-integrity-6-04: concurrent saves never share a temp file, so the
    /// config always reads back as one writer's whole JSON, never a torn mix
    /// that falls back to the all-off defaults; no temp file is left behind.
    #[test]
    #[allow(clippy::disallowed_methods)] // test: synchronous dir listing
    fn concurrent_config_saves_never_tear() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let a = config_path(&dir);
        assert_ne!(unique_temp(&a), unique_temp(&a));
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let cfg = InsightsConfig {
                        daily: true,
                        provider: format!("p{i}-{}", "x".repeat(4096)),
                        ..Default::default()
                    };
                    for _ in 0..20 {
                        write_config(&dir, &cfg).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let cfg = read_config(&dir);
        assert!(cfg.daily, "a torn file reads back as all-off defaults");
        assert!(cfg.provider.starts_with('p'));
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    /// error-handling-6-03: a failed scheduled run is recorded per cadence,
    /// served with the config, and cleared once the cadence's report lands.
    #[test]
    fn scheduled_failures_are_recorded_and_cleared() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(read_schedule_status(dir).is_empty());
        let failed = ScheduleAttempt {
            period: "daily:20261022_20261022".into(),
            attempts: 3,
            last_error: Some("the run ended without writing a report".into()),
            gave_up: true,
            no_activity: false,
            at: Utc::now(),
        };
        write_schedule_status(dir, "daily", Some(failed.clone()));
        write_schedule_status(
            dir,
            "weekly",
            Some(ScheduleAttempt {
                attempts: 1,
                gave_up: false,
                ..failed.clone()
            }),
        );
        let all = read_schedule_status(dir);
        assert_eq!(all.get("daily"), Some(&failed));
        assert_eq!(all.len(), 2);
        let view = serde_json::to_value(InsightsConfigView {
            config: InsightsConfig {
                daily: true,
                ..Default::default()
            },
            schedule_status: all,
            schedule_preview: vec![],
        })
        .unwrap();
        assert_eq!(view["daily"], true, "config fields stay at the top level");
        assert_eq!(view["schedule_status"]["daily"]["gave_up"], true);
        write_schedule_status(dir, "daily", None);
        let all = read_schedule_status(dir);
        assert!(!all.contains_key("daily"));
        assert!(all.contains_key("weekly"));
    }

    #[test]
    fn the_catch_up_cap_survives_restarts_and_honours_stop() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let key = "weekly:20260610_20260616";
        let (base, stem) = artifact_stem(dir, key).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        let manifest = base.join(format!("completion-{stem}.json"));
        assert!(catch_up_allowed(dir, key), "no manifest yet");
        let write = |v: serde_json::Value| std::fs::write(&manifest, v.to_string()).unwrap();
        write(serde_json::json!({"run_id": "s1", "complete": false, "attempt": 2}));
        assert!(catch_up_allowed(dir, key));
        write(serde_json::json!({"run_id": "s1", "complete": false, "attempt": 3}));
        assert!(!catch_up_allowed(dir, key), "capped, even after a restart");
        // A person's Stop: only the run it targeted is marked.
        write(serde_json::json!({"run_id": "s1", "complete": false, "attempt": 1}));
        mark_stopped(&manifest, "other").unwrap();
        assert!(catch_up_allowed(dir, key));
        mark_stopped(&manifest, "s1").unwrap();
        assert!(!catch_up_allowed(dir, key), "stopped by a person");
        write_pending_manifest(dir, key, &manifest, "manual", true).unwrap();
        let m = completion_manifest(&manifest).unwrap();
        assert_eq!(m["attempt"], 0);
        assert_eq!(catch_up_attempts(dir, key).unwrap().used, 0);
        write_pending_manifest(dir, key, &manifest, "retry", false).unwrap();
        assert_eq!(completion_manifest(&manifest).unwrap()["attempt"], 1);
    }

    #[test]
    fn scheduler_restores_the_attempt_number_before_retrying() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let today = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let key = "daily:20261130_20261130";
        let (base, stem) = artifact_stem(dir, key).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            base.join(format!("completion-{stem}.json")),
            r#"{"attempt":2,"complete":false}"#,
        )
        .unwrap();
        let cfg = InsightsConfig {
            daily: true,
            ..Default::default()
        };
        let mut attempts = PeriodAttempts::default();
        assert!(next_scheduled(dir, &cfg, today, false, &mut attempts).is_some());
        assert_eq!(attempts.count(key), MAX_PERIOD_ATTEMPTS);
        assert!(!any_cadence_pending(dir, &cfg, today, &attempts));
        assert!(next_scheduled(dir, &cfg, today, false, &mut attempts).is_none());
    }

    #[test]
    fn a_manual_restart_resets_both_retry_counters_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let today = at(2026, 12, 1);
        let key = "daily:20261130_20261130";
        let cfg = InsightsConfig {
            daily: true,
            ..Default::default()
        };
        let mut attempts = PeriodAttempts::default();
        for _ in 0..MAX_PERIOD_ATTEMPTS {
            assert!(attempts.admit(key));
        }
        let (base, stem) = artifact_stem(dir, key).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        write_schedule_status(
            dir,
            "daily",
            Some(ScheduleAttempt {
                period: key.into(),
                attempts: MAX_PERIOD_ATTEMPTS,
                last_error: Some("failed".into()),
                gave_up: true,
                no_activity: false,
                at: Utc::now() - chrono::Duration::seconds(1),
            }),
        );
        let path = base.join(format!("completion-{stem}.json"));
        write_pending_manifest(dir, key, &path, "manual", true).unwrap();
        let tick =
            |attempts: &mut PeriodAttempts| next_scheduled(dir, &cfg, today, false, attempts);
        assert!(tick(&mut attempts).is_some());
        assert_eq!(attempts.count(key), 1);
        write_pending_manifest(dir, key, &path, "retry", false).unwrap();
        assert!(tick(&mut attempts).is_some());
        assert_eq!(attempts.count(key), 2);
    }

    #[test]
    fn startup_failures_before_manifest_publication_still_consume_the_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let today = at(2026, 12, 1);
        let key = "daily:20261130_20261130";
        let cfg = InsightsConfig {
            daily: true,
            ..Default::default()
        };
        let failed = |attempts| {
            write_schedule_status(
                dir,
                "daily",
                Some(ScheduleAttempt {
                    period: key.into(),
                    attempts,
                    last_error: Some("provider unavailable".into()),
                    gave_up: attempts == MAX_PERIOD_ATTEMPTS,
                    no_activity: false,
                    at: Utc::now(),
                }),
            );
        };
        failed(2);
        let mut after_restart = PeriodAttempts::default();
        assert!(next_scheduled(dir, &cfg, today, false, &mut after_restart).is_some());
        assert_eq!(after_restart.count(key), 3);
        failed(3);
        assert!(!catch_up_allowed(dir, key));
        let mut restarted = PeriodAttempts::default();
        assert!(next_scheduled(dir, &cfg, today, false, &mut restarted).is_none());
        assert!(
            next_scheduled(dir, &cfg, today.succ_opt().unwrap(), false, &mut restarted).is_some()
        );
    }

    #[test]
    fn a_period_is_attempted_a_bounded_number_of_times() {
        let mut a = PeriodAttempts::default();
        for _ in 0..MAX_PERIOD_ATTEMPTS {
            assert!(a.admit("daily:20261015_20261015"));
        }
        assert!(!a.admit("daily:20261015_20261015"), "capped");
        assert!(a.admit("weekly:2026-10-05_2026-10-11"), "per period");
        // The next period starts fresh once the old one is no longer due.
        a.retain_due(&["daily:2026-10-16_2026-10-16".to_string()]);
        assert!(a.admit("daily:2026-10-16_2026-10-16"));
        assert!(a.0.len() == 1);
    }

    /// S4-19b: liveness follows the session, not a 15-minute wall clock — a
    /// run still working at 40 min is alive; a stalled idle one, an exited or
    /// archived one, or one past the hard cap is not.
    #[test]
    fn run_liveness_follows_the_session_not_the_clock() {
        use otto_core::domain::SessionStatus as S;
        let now = Utc::now();
        let started = now - chrono::Duration::minutes(40);
        let recent = now - chrono::Duration::minutes(1);
        let stale = now - chrono::Duration::minutes(30);
        assert!(session_working(S::Working, false, recent, started, now));
        assert!(session_working(S::Running, false, stale, started, now));
        assert!(
            session_working(S::Idle, false, recent, started, now),
            "a short idle spell between tool calls is normal"
        );
        assert!(
            !session_working(S::Idle, false, stale, started, now),
            "stalled"
        );
        assert!(!session_working(S::Exited, false, recent, started, now));
        assert!(
            !session_working(S::Reconnectable, false, recent, started, now),
            "suspended / restart-orphaned: no live process"
        );
        assert!(
            !session_working(S::Working, true, recent, started, now),
            "archived"
        );
        let ancient = now - chrono::Duration::hours(3);
        assert!(
            !session_working(S::Working, false, recent, ancient, now),
            "hard cap"
        );
    }

    /// S4-19a: a spawn reservation is recognised (and bounded); real runs aren't.
    #[test]
    fn pending_reservations_are_recognised() {
        let mk = |id: &str| ActiveRun {
            run_id: id.into(),
            report_key: "k".into(),
            report_revision: None,
            started_at: Utc::now(),
        };
        assert!(pending_age(&mk("pending:x")).is_some_and(|a| a < pending_spawn_grace()));
        assert!(pending_age(&mk("01HSESSION")).is_none());
    }

    fn run(id: &str, key: &str) -> ActiveRun {
        ActiveRun {
            run_id: id.into(),
            report_key: key.into(),
            report_revision: Some("r0".into()),
            started_at: Utc::now(),
        }
    }

    #[test]
    fn a_second_run_for_the_same_period_attaches_to_the_live_one() {
        let (a, b) = (Path::new("/tmp/otto-a"), Path::new("/tmp/otto-b"));
        let mut reg = ActiveRuns::default();
        reg.register(a, run("s1", "daily:20261004_20261004"));
        // Same dir + key while alive: the existing run is returned (attach).
        let live = reg.live(a, "daily:20261004_20261004", |_| true).unwrap();
        assert_eq!(live.run_id, "s1");
        // Another period, or another daemon's dir, is a different slot.
        assert!(reg.live(a, "weekly:20260928_20261004", |_| true).is_none());
        assert!(reg.live(b, "daily:20261004_20261004", |_| true).is_none());
        // A finished run is pruned, so the next request starts fresh.
        assert!(reg.live(a, "daily:20261004_20261004", |_| false).is_none());
        assert!(reg.all_live(a, |_| true).is_empty());
    }

    #[test]
    fn active_runs_list_and_cancel_are_scoped_to_the_insights_dir() {
        let (a, b) = (Path::new("/tmp/otto-a"), Path::new("/tmp/otto-b"));
        let mut reg = ActiveRuns::default();
        reg.register(a, run("s1", "daily:1"));
        reg.register(a, run("s2", "weekly:1"));
        reg.register(b, run("s3", "daily:1"));
        let ids: Vec<_> = reg
            .all_live(a, |r| r.run_id != "s2")
            .into_iter()
            .map(|r| r.run_id)
            .collect();
        assert_eq!(
            ids,
            vec!["s1".to_string()],
            "dead s2 pruned, b's s3 not listed"
        );
        assert!(
            reg.remove_run(a, "s3").is_none(),
            "can't cancel another dir's run"
        );
        assert_eq!(
            reg.remove_run(a, "s1").map(|r| r.run_id).as_deref(),
            Some("s1")
        );
        assert_eq!(reg.all_live(b, |_| true).len(), 1);
    }

    #[test]
    fn status_io_is_constant_for_300_and_1000_reports_and_requires_new_html() {
        let tmp = tempfile::tempdir().unwrap();
        let daily = tmp.path().join("daily");
        std::fs::create_dir(&daily).unwrap();
        let first = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
        for i in 0..1000 {
            let day = first
                .checked_add_days(Days::new(i))
                .unwrap()
                .format("%Y%m%d")
                .to_string();
            for (prefix, ext) in [("report", "html"), ("summary", "md"), ("metrics", "json")] {
                std::fs::write(
                    daily.join(format!("{prefix}-daily-{day}_{day}.{ext}")),
                    "one",
                )
                .unwrap();
            }
            if i == 299 || i == 999 {
                REPORT_IO.with(|c| c.set((0, 0)));
                for _ in 0..10 {
                    report_status(tmp.path(), "daily:20200101_20200101", false).unwrap();
                }
                assert_eq!(REPORT_IO.with(|c| c.get()), (30, 0));
            }
        }
        let key = "daily:20200101_20200101";
        let before = report_status(tmp.path(), key, false).unwrap().html_revision;
        std::fs::write(
            daily.join("summary-daily-20200101_20200101.md"),
            "new summary first",
        )
        .unwrap();
        assert_eq!(
            report_status(tmp.path(), key, true).unwrap().html_revision,
            before
        );
        std::fs::write(
            daily.join("report-daily-20200101_20200101.html"),
            "new html completed",
        )
        .unwrap();
        assert_ne!(
            report_status(tmp.path(), key, false).unwrap().html_revision,
            before
        );
        REPORT_IO.with(|c| c.set((0, 0)));
        let page = report_page(
            tmp.path(),
            &ReportsQuery {
                limit: Some(20),
                ..Default::default()
            },
        );
        assert_eq!(page.len(), 20);
        assert!(page.iter().all(|r| r.summary.is_empty()));
        assert_eq!(REPORT_IO.with(|c| c.get()), (60, 0));
        REPORT_IO.with(|c| c.set((0, 0)));
        assert_eq!(
            report_page(
                tmp.path(),
                &ReportsQuery {
                    latest: true,
                    summaries: true,
                    ..Default::default()
                }
            )
            .len(),
            1
        );
        assert_eq!(REPORT_IO.with(|c| c.get()).0, 3);
        // M21: a second latest=true or cursor page read hits the reconciled
        // period index without re-enumerating unchanged archive directories.
        ARCHIVE_DIR_SCANS.with(|c| c.set(0));
        let latest = report_page(
            tmp.path(),
            &ReportsQuery {
                latest: true,
                summaries: false,
                ..Default::default()
            },
        );
        assert_eq!(latest.len(), 1);
        assert_eq!(ARCHIVE_DIR_SCANS.with(|c| c.get()), 0);
        let page2 = report_page(
            tmp.path(),
            &ReportsQuery {
                offset: Some(20),
                limit: Some(10),
                ..Default::default()
            },
        );
        assert_eq!(page2.len(), 10);
        assert_eq!(ARCHIVE_DIR_SCANS.with(|c| c.get()), 0);
    }

    #[test]
    fn previews_are_bounded_cached_and_refresh_after_external_edit() {
        let tmp = tempfile::tempdir().unwrap();
        let daily = tmp.path().join("daily");
        std::fs::create_dir(&daily).unwrap();
        let path = daily.join("summary-daily-20200101_20200101.md");
        std::fs::write(&path, "x".repeat(1024 * 1024)).unwrap();
        let key = "daily:20200101_20200101";
        REPORT_IO.with(|c| c.set((0, 0)));
        assert!(
            report_status(tmp.path(), key, true)
                .unwrap()
                .report
                .unwrap()
                .summary
                .len()
                <= 65536
        );
        report_status(tmp.path(), key, true).unwrap();
        assert_eq!(REPORT_IO.with(|c| c.get()), (6, 1));
        std::fs::write(path, "external change").unwrap();
        assert_eq!(
            report_status(tmp.path(), key, true)
                .unwrap()
                .report
                .unwrap()
                .summary,
            "external change"
        );
        assert!(report_status(tmp.path(), "daily:../../outside", false).is_err());
    }

    #[test]
    fn perf_guard_insights_page_cache_and_512_lru_avoid_belady_thrashing() {
        let tmp = tempfile::tempdir().unwrap();
        let daily = tmp.path().join("daily");
        std::fs::create_dir(&daily).unwrap();
        let first = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        for i in 0..132u64 {
            let day = first
                .checked_add_days(Days::new(i))
                .unwrap()
                .format("%Y%m%d")
                .to_string();
            std::fs::write(
                daily.join(format!("report-daily-{day}_{day}.html")),
                "<html/>",
            )
            .unwrap();
            std::fs::write(
                daily.join(format!("summary-daily-{day}_{day}.md")),
                format!("# Day {i}\nsummary"),
            )
            .unwrap();
        }
        let q = ReportsQuery {
            summaries: true,
            limit: Some(200),
            ..Default::default()
        };
        REPORT_IO.with(|c| c.set((0, 0)));
        let page1 = report_page(tmp.path(), &q);
        assert_eq!(page1.len(), 132);
        assert_eq!(REPORT_IO.with(|c| c.get()).1, 132);

        // Warm poll with unchanged dir signatures: 0 per-report stats, 0 reads, 0 dir scans.
        REPORT_IO.with(|c| c.set((0, 0)));
        ARCHIVE_DIR_SCANS.with(|c| c.set(0));
        let page2 = report_page(tmp.path(), &q);
        assert_eq!(page2.len(), 132);
        assert_eq!(REPORT_IO.with(|c| c.get()), (0, 0));
        assert_eq!(ARCHIVE_DIR_SCANS.with(|c| c.get()), 0);

        // A 133rd period lands: page cache invalidates, but all 132 older summaries hit the
        // 512-entry LRU instead of thrashing at 64 (only 1 summary read from disk!).
        let day132 = first
            .checked_add_days(Days::new(132))
            .unwrap()
            .format("%Y%m%d")
            .to_string();
        std::fs::write(
            daily.join(format!("report-daily-{day132}_{day132}.html")),
            "<html/>",
        )
        .unwrap();
        std::fs::write(
            daily.join(format!("summary-daily-{day132}_{day132}.md")),
            "# Day 132\nnew",
        )
        .unwrap();
        REPORT_IO.with(|c| c.set((0, 0)));
        let page3 = report_page(tmp.path(), &q);
        assert_eq!(page3.len(), 133);
        assert_eq!(
            REPORT_IO.with(|c| c.get()).1,
            1,
            "132 existing summaries must hit the 512-entry LRU; only the 1 new summary is read"
        );
    }
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    /// The scheduler's day is the host-LOCAL date: at UTC−5 the 00:00 UTC
    /// tick is still the previous evening, so "yesterday" is the day before
    /// THAT (already over), not the local today the UTC date used to give.
    #[test]
    fn the_scheduler_day_is_the_local_calendar_day() {
        let west = chrono::FixedOffset::west_opt(5 * 3600).unwrap();
        let east = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
        let utc_midnight = Utc.with_ymd_and_hms(2026, 11, 13, 0, 0, 0).unwrap();
        assert_eq!(local_today(utc_midnight, &west), at(2026, 11, 12));
        assert_eq!(
            due_period(Kind::Day, local_today(utc_midnight, &west)),
            (at(2026, 11, 11), at(2026, 11, 11)),
            "the local day 11-12 is not over at 19:00 local"
        );
        // Just after LOCAL midnight the finished day becomes due at once.
        let after_local_midnight = Utc.with_ymd_and_hms(2026, 11, 13, 5, 1, 0).unwrap();
        assert_eq!(
            due_period(Kind::Day, local_today(after_local_midnight, &west)),
            (at(2026, 11, 12), at(2026, 11, 12))
        );
        // East of UTC the local day starts before the UTC one.
        let utc_evening = Utc.with_ymd_and_hms(2026, 11, 30, 16, 0, 0).unwrap();
        assert_eq!(local_today(utc_evening, &east), at(2026, 12, 1));
        assert_eq!(
            due_period(Kind::Month, local_today(utc_evening, &east)),
            (at(2026, 11, 1), at(2026, 11, 30))
        );
    }

    /// The scheduled key is exactly the key a manual Run (and the run's own
    /// `--as-of`) resolves for offset 1 on the same local day — every day of
    /// two years, including both DST switch days, leap day and year ends.
    #[test]
    fn the_scheduled_key_equals_the_offset_1_requested_key() {
        let mut day = at(2027, 1, 1);
        while day >= at(2025, 1, 1) {
            for kind in Kind::ALL {
                let (s, e) = due_period(kind, day);
                let (rs, re) = requested_period(kind, 1, day).unwrap();
                assert_eq!(period_key(kind, s, e), period_key(kind, rs, re), "{day}");
            }
            day = day.pred_opt().unwrap();
        }
        for dst in [at(2026, 3, 8), at(2026, 3, 29), at(2026, 11, 1)] {
            let next = dst.succ_opt().unwrap();
            assert_eq!(due_period(Kind::Day, next), (dst, dst));
        }
    }

    fn write_done_report(dir: &Path, kind: Kind, start: NaiveDate, end: NaiveDate) {
        let key = period_key(kind, start, end);
        let (base, stem) = artifact_stem(dir, &key).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join(format!("report-{stem}.html")), "<html>").unwrap();
        let mut index: serde_json::Value = std::fs::read_to_string(dir.join("index.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| serde_json::json!({"series": []}));
        index["series"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "period_key": key }));
        std::fs::write(dir.join("index.json"), index.to_string()).unwrap();
    }

    /// One scheduled run at a time overall: a Monday that is the 1st has all
    /// three cadences due, but a busy tick starts nothing and counts no
    /// attempt; free ticks take the cadences one after another.
    #[test]
    fn the_scheduler_starts_one_run_at_a_time_across_cadences() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let cfg = InsightsConfig {
            daily: true,
            weekly: true,
            monthly: true,
            ..Default::default()
        };
        let today = at(2026, 6, 1);
        assert_eq!(today.weekday(), chrono::Weekday::Mon);
        let mut attempts = PeriodAttempts::default();
        let key = |kind| {
            let (s, e) = due_period(kind, today);
            period_key(kind, s, e)
        };

        assert_eq!(next_scheduled(dir, &cfg, today, true, &mut attempts), None);
        for kind in Kind::ALL {
            assert_eq!(
                attempts.count(&key(kind)),
                0,
                "a busy tick burns no attempt"
            );
        }

        let (kind, s, e) = next_scheduled(dir, &cfg, today, false, &mut attempts).unwrap();
        assert_eq!(kind, Kind::Day);
        assert_eq!(attempts.count(&key(Kind::Day)), 1);
        assert_eq!(attempts.count(&key(Kind::Week)), 0, "only one run admitted");
        assert_eq!(next_scheduled(dir, &cfg, today, true, &mut attempts), None);

        // The daily report landed: the next free tick takes the weekly.
        write_done_report(dir, kind, s, e);
        let (kind, s, e) = next_scheduled(dir, &cfg, today, false, &mut attempts).unwrap();
        assert_eq!(kind, Kind::Week);
        write_done_report(dir, kind, s, e);
        let (kind, s, e) = next_scheduled(dir, &cfg, today, false, &mut attempts).unwrap();
        assert_eq!(kind, Kind::Month);
        write_done_report(dir, kind, s, e);
        assert_eq!(next_scheduled(dir, &cfg, today, false, &mut attempts), None);
        assert_eq!(attempts.count(&key(Kind::Month)), 1);
    }

    /// A cadence that keeps failing is retried a bounded number of times,
    /// then the next cadence gets its turn; a disabled cadence never runs.
    #[test]
    fn a_failing_cadence_is_capped_then_the_next_one_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = InsightsConfig {
            daily: true,
            monthly: true,
            ..Default::default()
        };
        let today = at(2026, 6, 1);
        let mut attempts = PeriodAttempts::default();
        for _ in 0..MAX_PERIOD_ATTEMPTS {
            let got = next_scheduled(tmp.path(), &cfg, today, false, &mut attempts);
            assert_eq!(got.map(|g| g.0), Some(Kind::Day));
        }
        let got = next_scheduled(tmp.path(), &cfg, today, false, &mut attempts);
        assert_eq!(got.map(|g| g.0), Some(Kind::Month), "weekly is off");
    }

    #[test]
    fn pinned_collector_preserves_legacy_skill_and_concurrent_materialization() {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("library/skills/insights");
        std::fs::create_dir_all(installed.join("scripts")).unwrap();
        std::fs::write(installed.join("SKILL.md"), "version: 2\nCustom narrative").unwrap();
        std::fs::write(
            installed.join("scripts/collect_insights.py"),
            "# legacy custom collector",
        )
        .unwrap();
        let dir = root.path().join("insights");
        let paths = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| materialize_collector(&dir).unwrap()))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert!(paths.iter().all(|p| p == &paths[0]));
        assert!(std::fs::read_to_string(&paths[0])
            .unwrap()
            .contains("--as-of"));
        assert_eq!(
            std::fs::read_to_string(installed.join("scripts/collect_insights.py")).unwrap(),
            "# legacy custom collector"
        );
        assert_eq!(
            std::fs::read_to_string(installed.join("SKILL.md")).unwrap(),
            "version: 2\nCustom narrative"
        );
        let prompt = build_run_prompt(
            Kind::Month,
            1,
            NaiveDate::from_ymd_opt(2026, 9, 30).unwrap(),
            &paths[0],
            RunMode::Scheduled,
        );
        assert!(prompt.contains("--period month --offset 1 --as-of 2026-09-30"));
        assert!(prompt.contains(paths[0].to_str().unwrap()));
        std::fs::write(&paths[0], "modified").unwrap();
        assert!(materialize_collector(&dir).is_err());
        assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), "modified");
    }

    #[test]
    fn manual_regeneration_overrides_existing_report_while_scheduler_keeps_idempotency() {
        let date = NaiveDate::from_ymd_opt(2026, 9, 30).unwrap();
        let path = Path::new("/tmp/synthetic/collector.py");
        let manual = build_run_prompt(Kind::Day, 1, date, path, RunMode::Manual);
        let scheduled = build_run_prompt(Kind::Day, 1, date, path, RunMode::Scheduled);
        assert!(manual.contains("--as-of 2026-09-30 --force"));
        assert!(manual.contains("replace this period's report even if it already exists"));
        assert!(!manual.contains("note that and stop"));
        assert!(!scheduled.contains("--force"));
        assert!(scheduled.contains("If the period was already generated, note that and stop"));
    }

    #[test]
    fn requested_period_matches_collector_calendar_and_offset() {
        let today = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let key = |kind, offset| {
            let (start, end) = requested_period(kind, offset, today).unwrap();
            period_key(kind, start, end)
        };
        assert_eq!(key(Kind::Day, 2), "daily:20251230_20251230");
        assert_eq!(key(Kind::Week, 1), "weekly:20251222_20251228");
        assert_eq!(key(Kind::Month, 2), "monthly:20251101_20251130");
        assert_eq!(key(Kind::Day, 0), "daily:20260101_20260101");
        let leap = NaiveDate::from_ymd_opt(2024, 3, 31).unwrap();
        let (start, end) = requested_period(Kind::Month, 1, leap).unwrap();
        assert_eq!(
            period_key(Kind::Month, start, end),
            "monthly:20240201_20240229"
        );
        assert!(requested_period(Kind::Week, i64::MAX, today).is_none());
        assert!(requested_period(Kind::Day, -1, today).is_none());
    }

    #[test]
    fn kind_period_and_word() {
        assert_eq!(Kind::Day.period(), "day");
        assert_eq!(Kind::Day.word(), "daily");
        assert_eq!(Kind::Week.period(), "week");
        assert_eq!(Kind::Week.word(), "weekly");
        assert_eq!(Kind::Month.period(), "month");
        assert_eq!(Kind::Month.word(), "monthly");
        assert_eq!(Kind::from_period("Week"), Some(Kind::Week));
        assert_eq!(Kind::from_period("monthly"), Some(Kind::Month));
        assert_eq!(Kind::from_period("year"), None);
    }

    #[test]
    fn due_day_is_yesterday() {
        let (s, e) = due_period(Kind::Day, at(2026, 6, 18));
        assert_eq!(s, NaiveDate::from_ymd_opt(2026, 6, 17).unwrap());
        assert_eq!(e, NaiveDate::from_ymd_opt(2026, 6, 17).unwrap());
    }

    #[test]
    fn due_week_is_previous_iso_week_mon_sun() {
        // 2026-06-18 is a Thursday. This ISO week = Mon 15 .. Sun 21.
        // Previous week = Mon 8 .. Sun 14.
        let (s, e) = due_period(Kind::Week, at(2026, 6, 18));
        assert_eq!(s, NaiveDate::from_ymd_opt(2026, 6, 8).unwrap());
        assert_eq!(e, NaiveDate::from_ymd_opt(2026, 6, 14).unwrap());
        assert_eq!(s.weekday(), chrono::Weekday::Mon);
        assert_eq!(e.weekday(), chrono::Weekday::Sun);
    }

    #[test]
    fn due_week_on_a_monday_uses_the_full_prior_week() {
        // 2026-06-15 is a Monday → previous week is Mon 8 .. Sun 14.
        let (s, e) = due_period(Kind::Week, at(2026, 6, 15));
        assert_eq!(s, NaiveDate::from_ymd_opt(2026, 6, 8).unwrap());
        assert_eq!(e, NaiveDate::from_ymd_opt(2026, 6, 14).unwrap());
    }

    #[test]
    fn due_month_is_previous_calendar_month() {
        let (s, e) = due_period(Kind::Month, at(2026, 6, 18));
        assert_eq!(s, NaiveDate::from_ymd_opt(2026, 5, 1).unwrap());
        assert_eq!(e, NaiveDate::from_ymd_opt(2026, 5, 31).unwrap());
    }

    #[test]
    fn due_month_january_rolls_to_previous_december() {
        let (s, e) = due_period(Kind::Month, at(2026, 1, 10));
        assert_eq!(s, NaiveDate::from_ymd_opt(2025, 12, 1).unwrap());
        assert_eq!(e, NaiveDate::from_ymd_opt(2025, 12, 31).unwrap());
    }

    #[test]
    fn period_key_format() {
        let s = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let e = NaiveDate::from_ymd_opt(2026, 6, 16).unwrap();
        assert_eq!(period_key(Kind::Week, s, e), "weekly:20260610_20260616");
    }

    #[test]
    fn config_round_trips_and_defaults_off() {
        let dir = tempfile::tempdir().unwrap();
        // Absent file → all off.
        let cfg = read_config(dir.path());
        assert!(!cfg.daily && !cfg.weekly && !cfg.monthly);

        let on = InsightsConfig {
            daily: true,
            weekly: false,
            monthly: true,
            ..Default::default()
        };
        write_config(dir.path(), &on).unwrap();
        let read = read_config(dir.path());
        assert_eq!(read, on);
        assert!(read.enabled(Kind::Day));
        assert!(!read.enabled(Kind::Week));
        assert!(read.enabled(Kind::Month));
    }

    #[test]
    fn recovery_period_done_requires_index_and_html_not_collection_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let s = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let e = NaiveDate::from_ymd_opt(2026, 6, 16).unwrap();
        let weekly = root.join("weekly");
        std::fs::create_dir_all(&weekly).unwrap();
        std::fs::write(weekly.join("metrics-weekly-20260610_20260616.json"), "{}").unwrap();
        assert!(
            !period_done(root, Kind::Week, s, e),
            "metrics alone are unfinished"
        );
        std::fs::write(
            root.join("index.json"),
            r#"{"series":[{"period_key":"weekly:20260610_20260616"}]}"#,
        )
        .unwrap();
        assert!(
            !period_done(root, Kind::Week, s, e),
            "collector index plus metrics is unfinished"
        );
        std::fs::write(
            weekly.join("report-weekly-20260610_20260616.html"),
            "<html>complete</html>",
        )
        .unwrap();
        assert!(
            period_done(root, Kind::Week, s, e),
            "legacy committed reports remain complete"
        );
        std::fs::remove_file(root.join("index.json")).unwrap();
        assert!(
            !period_done(root, Kind::Week, s, e),
            "HTML without its index is unfinished"
        );
    }

    #[test]
    fn recovery_html_publication_is_not_final_agent_completion() {
        let dir = tempfile::tempdir().unwrap();
        let key = "weekly:20260610_20260616";
        let active = run("test-session", key);
        let weekly = dir.path().join("weekly");
        std::fs::create_dir_all(&weekly).unwrap();
        std::fs::write(
            weekly.join("report-weekly-20260610_20260616.html"),
            "<html>report</html>",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("index.json"),
            format!(r#"{{"series":[{{"period_key":"{key}"}}]}}"#),
        )
        .unwrap();
        assert!(
            !run_completed(dir.path(), &active),
            "the agent still owes summary/action ledger"
        );
        std::fs::write(
            weekly.join("summary-weekly-20260610_20260616.md"),
            "Actions",
        )
        .unwrap();
        std::fs::write(
            weekly.join("completion-weekly-20260610_20260616.json"),
            r#"{"run_id":"test-session","complete":true}"#,
        )
        .unwrap();
        assert!(
            !run_completed(dir.path(), &active),
            "metrics is also required"
        );
        std::fs::write(weekly.join("metrics-weekly-20260610_20260616.json"), "{}").unwrap();
        assert!(run_completed(dir.path(), &active));
        assert!(
            !run_completed(dir.path(), &run("replacement-session", key)),
            "a prior run cannot complete a replacement"
        );
    }

    #[test]
    fn recovery_pending_manifest_keeps_interrupted_period_due() {
        let dir = tempfile::tempdir().unwrap();
        let s = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let e = NaiveDate::from_ymd_opt(2026, 6, 16).unwrap();
        let weekly = dir.path().join("weekly");
        std::fs::create_dir_all(&weekly).unwrap();
        std::fs::write(
            weekly.join("report-weekly-20260610_20260616.html"),
            "report",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("index.json"),
            r#"{"series":[{"period_key":"weekly:20260610_20260616"}]}"#,
        )
        .unwrap();
        std::fs::write(
            weekly.join("completion-weekly-20260610_20260616.json"),
            r#"{"run_id":"interrupted","complete":false}"#,
        )
        .unwrap();
        assert!(!period_done(dir.path(), Kind::Week, s, e));
    }

    #[test]
    fn list_reports_parses_and_sorts_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let weekly = root.join("weekly");
        std::fs::create_dir_all(&weekly).unwrap();

        // Older period.
        std::fs::write(
            weekly.join("report-weekly-20260601_20260607.html"),
            "<html>",
        )
        .unwrap();
        std::fs::write(
            weekly.join("summary-weekly-20260601_20260607.md"),
            "line1\nline2",
        )
        .unwrap();
        // Newer period (metrics only — still listed).
        std::fs::write(weekly.join("metrics-weekly-20260608_20260614.json"), "{}").unwrap();

        let reports = list_reports(root);
        assert_eq!(reports.len(), 2);
        // Newest first.
        assert_eq!(reports[0].period_start, "2026-06-08");
        assert_eq!(reports[0].period_end, "2026-06-14");
        assert!(reports[0].html_path.is_none());
        assert_eq!(reports[1].period_start, "2026-06-01");
        assert_eq!(reports[1].kind, "weekly");
        assert!(reports[1].html_path.is_some());
        assert_eq!(reports[1].summary, "line1\nline2");
    }

    #[test]
    fn non_files_cannot_displace_a_report_from_latest_or_pagination() {
        let tmp = tempfile::tempdir().unwrap();
        let daily = tmp.path().join("daily");
        std::fs::create_dir_all(daily.join("report-daily-20261201_20261201.html")).unwrap();
        std::fs::write(daily.join("summary-daily-20261130_20261130.md"), "summary").unwrap();
        for latest in [true, false] {
            let page = report_page(
                tmp.path(),
                &ReportsQuery {
                    latest,
                    limit: Some(1),
                    ..Default::default()
                },
            );
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].period_start, "2026-11-30");
        }
    }

    #[test]
    fn in_place_edits_refresh_archive_pages_without_a_directory_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let daily = tmp.path().join("daily");
        std::fs::create_dir(&daily).unwrap();
        let summary = daily.join("summary-daily-20261201_20261201.md");
        std::fs::write(&summary, "old").unwrap();
        let q = ReportsQuery {
            summaries: true,
            ..Default::default()
        };
        let now = std::time::Instant::now();
        assert_eq!(report_page_at(tmp.path(), &q, now)[0].summary, "old");
        std::fs::write(&summary, "updated").unwrap();
        ARCHIVE_DIR_SCANS.with(|c| c.set(0));
        let poll = now + std::time::Duration::from_secs(3);
        assert_eq!(report_page_at(tmp.path(), &q, poll)[0].summary, "updated");
        assert_eq!(ARCHIVE_DIR_SCANS.with(|c| c.get()), 0);
    }

    #[test]
    fn status_checks_the_canonical_index_key_for_accepted_period_aliases() {
        let tmp = tempfile::tempdir().unwrap();
        let daily = tmp.path().join("daily");
        std::fs::create_dir(&daily).unwrap();
        std::fs::write(daily.join("report-daily-20261201_20261201.html"), "report").unwrap();
        std::fs::write(
            tmp.path().join("index.json"),
            r#"{"series":[{"period_key":"daily:20261201_20261201"}]}"#,
        )
        .unwrap();
        for key in [
            "daily:20261201_20261201",
            "day:20261201_20261201",
            "DAILY:20261201_20261201",
        ] {
            let status = report_status_checked(tmp.path(), key, false, true).unwrap();
            assert!(status.report.is_some());
            assert!(status.complete, "{key}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn replacing_an_index_with_the_same_length_and_mtime_rechecks_membership() {
        let tmp = tempfile::tempdir().unwrap();
        let index = tmp.path().join("index.json");
        let next = tmp.path().join("next");
        let write = |path: &Path, day: &str| {
            std::fs::write(
                path,
                format!(r#"{{"series":[{{"period_key":"daily:{day}_{day}"}}]}}"#),
            )
            .unwrap();
            std::fs::File::open(path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
        };
        write(&index, "20261201");
        assert!(index_has_period(tmp.path(), "daily:20261201_20261201"));
        write(&next, "20261202");
        std::fs::rename(&next, &index).unwrap();
        assert!(index_has_period(tmp.path(), "daily:20261202_20261202"));
        assert!(!index_has_period(tmp.path(), "daily:20261201_20261201"));
    }

    #[cfg(unix)]
    #[test]
    fn preview_rechecks_replacements_even_at_equal_length_and_mtime() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let key = "daily:20261201_20261201";
        let (base, stem) = artifact_stem(dir, key).unwrap();
        std::fs::create_dir(&base).unwrap();
        let summary = base.join(format!("summary-{stem}.md"));
        let next = base.join("next");
        for text in ["old", "new"] {
            std::fs::write(&next, text).unwrap();
            std::fs::File::open(&next)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            std::fs::rename(&next, &summary).unwrap();
            let report = report_status(dir, key, true).unwrap().report.unwrap();
            assert_eq!(report.summary, text);
        }
    }

    #[test]
    fn archive_keys_require_real_ordered_dates() {
        let tmp = tempfile::tempdir().unwrap();
        for bad in ["20260229_20260229", "20261231_20261230"] {
            assert!(report_status(tmp.path(), &format!("daily:{bad}"), false).is_err());
        }
        assert!(report_status(tmp.path(), "daily:20240229_20240229", false).is_ok());
    }

    #[test]
    fn no_activity_supersedes_previous_report_artifacts() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let day = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let key = period_key(Kind::Day, day, day);
        let (base, stem) = artifact_stem(dir, &key).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        for (prefix, ext) in [("report", "html"), ("metrics", "json"), ("summary", "md")] {
            std::fs::write(base.join(format!("{prefix}-{stem}.{ext}")), "previous").unwrap();
        }
        std::fs::write(
            dir.join("index.json"),
            format!(r#"{{"series":[{{"period_key":"{key}"}}]}}"#),
        )
        .unwrap();
        std::fs::write(
            base.join(format!("completion-{stem}.json")),
            r#"{"run_id":"empty","complete":true,"no_activity":true}"#,
        )
        .unwrap();
        assert!(period_no_activity(dir, Kind::Day, day, day));
        assert!(!period_done(dir, Kind::Day, day, day));
    }

    #[test]
    fn checked_status_distinguishes_legacy_and_corrupt_completion() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let key = "daily:20261201_20261201";
        let (base, stem) = artifact_stem(dir, key).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            dir.join("index.json"),
            format!(r#"{{"series":[{{"period_key":"{key}"}}]}}"#),
        )
        .unwrap();
        std::fs::write(base.join(format!("report-{stem}.html")), "report").unwrap();
        let status = || report_status_checked(dir, key, false, true).unwrap();
        assert!(status().complete, "legacy report");
        let manifest = base.join(format!("completion-{stem}.json"));
        std::fs::write(&manifest, r#"{"complete":true,"run_id":"incomplete"}"#).unwrap();
        assert!(!status().complete);
        assert!(status().completed_run_id.is_none());
        std::fs::write(base.join(format!("summary-{stem}.md")), "summary").unwrap();
        std::fs::write(base.join(format!("metrics-{stem}.json")), "{}").unwrap();
        assert!(status().complete);
        std::fs::write(&manifest, "{").unwrap();
        assert!(
            !status().complete,
            "a broken manifest is not a legacy report"
        );
    }

    #[test]
    fn backup_files_cannot_hide_the_latest_report_or_consume_page_slots() {
        let tmp = tempfile::tempdir().unwrap();
        let daily = tmp.path().join("daily");
        std::fs::create_dir_all(&daily).unwrap();
        for name in [
            "report-daily-20261130_20261130.html",
            "report-daily-20261201_20261201.bak",
            "metrics-daily-20261202_20261202.tmp",
            "summary-daily-20261203_20261203",
        ] {
            std::fs::write(daily.join(name), "data").unwrap();
        }
        for latest in [true, false] {
            let page = report_page(
                tmp.path(),
                &ReportsQuery {
                    latest,
                    limit: Some(1),
                    ..Default::default()
                },
            );
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].period_start, "2026-11-30");
        }
    }

    #[test]
    fn parse_period_from_filename_accepts_all_three_prefixes() {
        assert_eq!(
            parse_period_from_filename("report-daily-20260617_20260617.html", "daily"),
            Some(("20260617".into(), "20260617".into()))
        );
        assert_eq!(
            parse_period_from_filename("summary-monthly-20260501_20260531.md", "monthly"),
            Some(("20260501".into(), "20260531".into()))
        );
        assert_eq!(
            parse_period_from_filename("metrics-weekly-20260608_20260614.json", "weekly"),
            Some(("20260608".into(), "20260614".into()))
        );
        // Wrong word for the dir → no match.
        assert_eq!(
            parse_period_from_filename("report-daily-20260617_20260617.html", "weekly"),
            None
        );
        // Junk file.
        assert_eq!(parse_period_from_filename("index.json", "weekly"), None);
    }

    #[tokio::test]
    async fn shutdown_during_the_scan_prevents_scheduled_dispatch() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = CancelSignal::new();
        let wake = Arc::new(tokio::sync::Notify::new());
        let (started, observed) = tokio::sync::oneshot::channel();
        cancel.cancel();
        InFlightGuard::claim(&flag)
            .unwrap()
            .spawn(&cancel, wake, async move {
                let _ = started.send(());
            });
        assert!(observed.await.is_err());
        assert!(InFlightGuard::claim(&flag).is_some());
    }

    #[tokio::test]
    async fn scheduled_slot_stays_occupied_until_the_outcome_is_recorded() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = CancelSignal::new();
        let wake = Arc::new(tokio::sync::Notify::new());
        let (archived, checking) = tokio::sync::oneshot::channel();
        let (recorded, waiting) = tokio::sync::oneshot::channel();
        InFlightGuard::claim(&flag)
            .unwrap()
            .spawn(&cancel, wake.clone(), async move {
                archived.send(()).unwrap();
                waiting.await.unwrap();
            });
        checking.await.unwrap();
        assert!(InFlightGuard::claim(&flag).is_none());
        recorded.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), wake.notified())
            .await
            .unwrap();
        assert!(InFlightGuard::claim(&flag).is_some());
    }

    #[tokio::test]
    async fn in_flight_guard_releases_flag_on_drop_and_panic() {
        use std::sync::atomic::Ordering;
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard = InFlightGuard::claim(&flag).expect("initial claim succeeds");
        assert!(flag.load(Ordering::SeqCst));
        assert!(
            InFlightGuard::claim(&flag).is_none(),
            "second claim must fail while held"
        );
        drop(guard);
        assert!(
            !flag.load(Ordering::SeqCst),
            "normal drop must clear in_flight"
        );

        let guard = InFlightGuard::claim(&flag).expect("re-claim after drop succeeds");
        let handle = tokio::spawn(async move {
            let _guard = guard;
            panic!("simulated insights scheduled run panic");
        });
        assert!(handle.await.is_err());
        assert!(
            !flag.load(Ordering::SeqCst),
            "panic in spawned task must clear in_flight via Drop"
        );
        assert!(InFlightGuard::claim(&flag).is_some());
    }

    /// The owner's real archive layout (file NAMES only, from a 0.5.0 data
    /// dir): rendered reports with their summary + metrics siblings, a report
    /// whose summary never landed, collector-only periods (metrics, no HTML),
    /// completion markers, index.json + its dated backups, config, .mcp.json
    /// and collector scripts. Every artifact the UI reads for a LISTED report
    /// (its HTML, its `summary-*.md`, the shared `index.json`) must resolve.
    #[test]
    fn every_listed_report_opens_its_html_summary_and_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for d in ["daily", "weekly", "monthly", "collectors"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let files = [
            "daily/report-daily-20261113_20261113.html",
            "daily/summary-daily-20261113_20261113.md",
            "daily/metrics-daily-20261113_20261113.json",
            "daily/completion-daily-20261113_20261113.json",
            "daily/report-daily-20260618_20260618.html",
            "daily/summary-daily-20260618_20260618.md",
            "daily/metrics-daily-20260618_20260618.json",
            "daily/report-daily-20260622_20260622.html",
            "daily/metrics-daily-20260622_20260622.json",
            "daily/metrics-daily-20260709_20260709.json",
            "weekly/report-weekly-20261102_20261108.html",
            "weekly/summary-weekly-20261102_20261108.md",
            "monthly/report-monthly-20261001_20261031.html",
            "monthly/summary-monthly-20261001_20261031.md",
            "index.json",
            "index.json.bak-20261031-daily-20261030",
            "config.json",
            "schedule-state.json",
            ".mcp.json",
            "collectors/collect.py",
        ];
        for f in files {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let reports = list_reports(dir);
        assert_eq!(reports.len(), 6);
        for r in &reports {
            let Some(html) = r.html_path.as_deref() else {
                continue;
            };
            resolve_report_artifact_path(dir, html).unwrap();
            let summary = html
                .replace("/report-", "/summary-")
                .replace(".html", ".md");
            match resolve_report_artifact_path(dir, &summary) {
                Ok(_) => assert!(Path::new(&summary).is_file()),
                // A summary that never landed is missing (404), not refused.
                Err(e) => assert!(
                    matches!(e, otto_core::Error::NotFound(_)),
                    "{summary}: {e:?}"
                ),
            }
        }
        let index = dir.join("index.json");
        resolve_report_artifact_path(dir, &index.to_string_lossy()).unwrap();
        for bad in [
            "config.json",
            "schedule-state.json",
            ".mcp.json",
            "collectors/collect.py",
            "index.json.bak-20261031-daily-20261030",
            "daily/completion-daily-20261113_20261113.json",
        ] {
            let err =
                resolve_report_artifact_path(dir, &dir.join(bad).to_string_lossy()).unwrap_err();
            assert!(
                matches!(err, otto_core::Error::Forbidden(_)),
                "{bad}: {err:?}"
            );
        }
    }

    #[test]
    fn resolve_report_artifact_path_refuses_everything_but_report_artifacts() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let daily = dir.join("daily");
        std::fs::create_dir_all(&daily).unwrap();
        let ok = [
            daily.join("report-daily-20260617_20260617.html"),
            daily.join("metrics-daily-20260617_20260617.json"),
            daily.join("summary-daily-20260617_20260617.md"),
            dir.join("index.json"),
        ];
        let bad = [
            daily.join("evil.html"),
            daily.join("summary-daily-20260617_20260617.html"),
            daily.join("report-daily-20260617_20260617.md"),
            dir.join("config.json"),
        ];
        for p in ok.iter().chain(&bad) {
            std::fs::write(p, "x").unwrap();
        }
        // A report-named symlink to config.json resolves to config.json: refused.
        let link = daily.join("report-daily-20260618_20260618.html");
        std::os::unix::fs::symlink(dir.join("config.json"), &link).unwrap();

        for p in &ok {
            let resolved = resolve_report_artifact_path(dir, &p.to_string_lossy()).unwrap();
            assert_eq!(resolved, std::fs::canonicalize(p).unwrap());
        }
        for p in bad.iter().chain([&link]) {
            let err = resolve_report_artifact_path(dir, &p.to_string_lossy()).unwrap_err();
            assert!(
                matches!(err, otto_core::Error::Forbidden(_)),
                "expected Forbidden for {}, got {err:?}",
                p.display()
            );
        }
        let gone = daily.join("summary-daily-20260619_20260619.md");
        let err = resolve_report_artifact_path(dir, &gone.to_string_lossy()).unwrap_err();
        assert!(matches!(err, otto_core::Error::NotFound(_)));

        // Outside file is rejected with Forbidden.
        let outside = tempfile::NamedTempFile::new().unwrap();
        let err = resolve_report_artifact_path(dir, &outside.path().to_string_lossy()).unwrap_err();
        assert!(matches!(err, otto_core::Error::Forbidden(_)));

        // Before the first run the insights dir does not exist: 404, not 500.
        let fresh = dir.join("no-insights-yet");
        let err = resolve_report_artifact_path(&fresh, &fresh.join("index.json").to_string_lossy())
            .unwrap_err();
        assert!(matches!(err, otto_core::Error::NotFound(_)), "{err:?}");
    }

    #[test]
    fn require_root_rejects_non_root_and_accepts_root() {
        let now = Utc::now();
        let non_root = otto_core::domain::User {
            id: "u1".into(),
            username: "user1".into(),
            display_name: "U".into(),
            is_root: false,
            disabled: false,
            created_at: now,
        };
        let root = otto_core::domain::User {
            is_root: true,
            ..non_root.clone()
        };
        assert!(require_root(&non_root).is_err());
        assert!(require_root(&root).is_ok());
    }
}
