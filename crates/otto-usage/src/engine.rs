//! [`UsageEngine`] — the façade the daemon talks to. Owns the ClickHouse
//! handle, a background batch-writer for usage events, the live config, and all
//! the aggregate queries the dashboard reads.
//!
//! The ClickHouse handle + writer live behind an `RwLock` ([`Inner`]) so the
//! engine can be (re)initialized at runtime — e.g. right after the wizard
//! installs or updates the `clickhouse` binary — without a daemon restart.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock, Weak};
use std::time::Duration;

use otto_core::Result;
use tokio::sync::mpsc;

use crate::clickhouse::ClickHouse;
use crate::metrics::{Metric, MetricsSampler};
use crate::schema;
use crate::types::{
    AttributionDimension, AttributionRow, DailyModelUsage, DailyUsage, FeatureUsage, ForecastReq,
    ForecastResp, MetricPoint, ModelUsage, MonthlyUsage, ProviderUsage, SessionTotals,
    SessionUsage, TokenTotals, UsageConfig, UsageEvent, UsageReport, UsageStatus, UsageSummary,
};

#[path = "engine/health.rs"]
mod health;
#[path = "engine/reattribute.rs"]
mod reattribute;
#[path = "engine/recovery.rs"]
mod recovery;
#[path = "engine/rollup.rs"]
mod rollup;
#[path = "engine/runtime_turns.rs"]
pub(crate) mod runtime_turns;

#[cfg(test)]
use rollup::event_date_from_ts;
use rollup::{
    bg_http_client, extract_dates_from_ndjson, is_valid_ymd, mark_dates_dirty, mark_dates_purged,
    mark_events_dirty, RollupDirtyState,
};

/// Flush the usage buffer at least this often. Every non-empty flush is one
/// INSERT = one new MergeTree part, and each part is later merged into the
/// month's big part — at 15 s the October partition was rewritten 1345 times
/// in three days (S9-01: ~200 rows merged per row inserted). 90 s cuts that
/// ~6×; a dashboard READ asks the writer to flush right away (`flush_req`), so
/// someone watching the Usage page still sees fresh numbers. Shutdown still
/// flushes when the channel closes.
const FLUSH_INTERVAL: Duration = Duration::from_secs(90);
/// A usage flush is BACKGROUND work (S9-02): it never wakes a parked server
/// nor resets its idle clock, or any always-on agent (workflows, bridges,
/// scheduled tasks) kept ClickHouse up 24/7. While parked, events stay
/// buffered until a foreground request wakes the server — or until the oldest
/// has waited this long (or RETAIN_MAX fills), when the writer does one
/// bounded `wake_background` (same policy as telemetry's MAX_DEFER).
const MAX_DEFER: Duration = Duration::from_secs(30 * 60);
/// How long stopping the engine waits for the writer's final flush.
const WRITER_DRAIN: Duration = Duration::from_secs(15);

/// How long a `session_totals` rollup is reused (see `totals_cache`). Shorter
/// than the writer's flush interval, so it never hides a flush for long.
const SESSION_TOTALS_TTL: Duration = Duration::from_secs(5);
const TOTALS_CACHE_CAP: usize = 8;

/// How long a `summary_scoped` rollup is reused at an unchanged `usage_gen`
/// and calendar day.
const SUMMARY_CACHE_TTL: Duration = Duration::from_secs(30);
const SUMMARY_CACHE_CAP: usize = 8;

/// `((days, otto_only), usage generation, computed at, rows)`.
type SessionTotalsMemo = (
    (u32, bool),
    u64,
    std::time::Instant,
    Arc<Vec<SessionTotals>>,
);

/// Bounded multi-slot LRU for recent `session_totals` rollups so alternating
/// windows (e.g. 7d Home widget + 30d Usage page + budgets) don't thrash a
/// single slot.
#[derive(Default)]
struct TotalsCache {
    entries: std::collections::VecDeque<SessionTotalsMemo>,
}

impl TotalsCache {
    fn get(&mut self, key: (u32, bool), gen: u64) -> Option<Arc<Vec<SessionTotals>>> {
        let pos = self.entries.iter().position(|(k, _, _, _)| *k == key)?;
        let valid =
            self.entries[pos].1 == gen && self.entries[pos].2.elapsed() < SESSION_TOTALS_TTL;
        if !valid {
            self.entries.remove(pos);
            return None;
        }
        let rows = Arc::clone(&self.entries[pos].3);
        if pos + 1 < self.entries.len() {
            if let Some(entry) = self.entries.remove(pos) {
                self.entries.push_back(entry);
            }
        }
        Some(rows)
    }

    fn put(&mut self, key: (u32, bool), gen: u64, rows: Arc<Vec<SessionTotals>>) {
        if let Some(pos) = self.entries.iter().position(|(k, _, _, _)| *k == key) {
            self.entries.remove(pos);
        }
        self.entries
            .push_back((key, gen, std::time::Instant::now(), rows));
        if self.entries.len() > TOTALS_CACHE_CAP {
            self.entries.pop_front();
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

#[derive(PartialEq, Eq, Clone)]
struct SummaryCacheKey {
    days: u32,
    otto_only: bool,
    scope: Option<Vec<String>>,
}

impl SummaryCacheKey {
    fn from_scope(days: u32, otto_only: bool, scope: UsageScope<'_>) -> Self {
        let scope = match scope {
            UsageScope::All => None,
            UsageScope::Sessions(ids) => Some(ids.to_vec()),
        };
        Self {
            days,
            otto_only,
            scope,
        }
    }
}

// Hold an Arc to the rows that produced this summary. The server can classify
// every scoped session before the top-50 cutoff, even on cache hits.
type SummarySnapshot = (UsageSummary, Arc<Vec<SessionTotals>>);

struct SummaryCacheEntry {
    key: SummaryCacheKey,
    gen: u64,
    day: (chrono::NaiveDate, chrono::NaiveDate),
    at: std::time::Instant,
    summary: SummarySnapshot,
}

#[derive(Default)]
struct SummaryCache {
    entries: std::collections::VecDeque<SummaryCacheEntry>,
}

impl SummaryCache {
    fn get(
        &mut self,
        key: &SummaryCacheKey,
        gen: u64,
        day: (chrono::NaiveDate, chrono::NaiveDate),
    ) -> Option<SummarySnapshot> {
        let pos = self.entries.iter().position(|e| &e.key == key)?;
        let valid = {
            let e = &self.entries[pos];
            e.gen == gen && e.day == day && e.at.elapsed() < SUMMARY_CACHE_TTL
        };
        if !valid {
            self.entries.remove(pos);
            return None;
        }
        let out = self.entries[pos].summary.clone();
        if pos + 1 < self.entries.len() {
            if let Some(entry) = self.entries.remove(pos) {
                self.entries.push_back(entry);
            }
        }
        Some(out)
    }

    fn put(
        &mut self,
        key: SummaryCacheKey,
        gen: u64,
        day: (chrono::NaiveDate, chrono::NaiveDate),
        summary: SummarySnapshot,
    ) {
        if let Some(pos) = self.entries.iter().position(|e| e.key == key) {
            self.entries.remove(pos);
        }
        self.entries.push_back(SummaryCacheEntry {
            key,
            gen,
            day,
            at: std::time::Instant::now(),
            summary,
        });
        if self.entries.len() > SUMMARY_CACHE_CAP {
            self.entries.pop_front();
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// `system_metrics` samples are buffered in memory and inserted together this
/// often (R1a): one part per 5 min instead of one per sample (+ its merges).
/// `metrics()` serves the unflushed tail from memory, so sparklines stay live.
/// The insert is BACKGROUND work: it never wakes an idle-stopped server nor
/// resets its idle clock — while parked the samples stay buffered (bounded by
/// METRICS_BUF_MAX) and go in right after the next foreground wake.
const METRICS_FLUSH_EVERY: Duration = Duration::from_secs(300);
/// Cap on buffered samples across failed flushes (oldest dropped first).
const METRICS_BUF_MAX: usize = 2_000;
/// The sampler runs only while something needs it (R1b): a live session, a
/// recent `/usage/metrics` reader, or usage recorded within this window.
const SAMPLER_WANTED_FOR: Duration = Duration::from_secs(600);
/// Idle-stop the ClickHouse server after this long with no request (R1d).
const IDLE_STOP_AFTER: Duration = Duration::from_secs(300);
/// How often the idle-stop check runs (a cheap lock + clock read).
const IDLE_CHECK_EVERY: Duration = Duration::from_secs(60);

/// Buffered metrics samples awaiting their batched insert.
#[derive(Default)]
struct MetricsBuf {
    rows: Vec<(chrono::DateTime<chrono::Utc>, Metric)>,
    /// When the oldest buffered sample arrived (the flush clock).
    since: Option<std::time::Instant>,
}
/// …or sooner once this many events are buffered (size-based flush: a burst
/// still becomes one part per ~2k rows, not one per 200).
const FLUSH_BATCH: usize = 2_000;
/// Default cap on the session leaderboard.
const SESSION_LIMIT: u32 = 50;
/// Self-heal signal (perf2/03 N5): an insert path that failed against a DEAD
/// server child raises it, and the watcher task wakes on the `Notify` —
/// event-driven, so an idle daemon has no periodic heal wake-up (it used to
/// poll every 5 s). `store` keeps the old `AtomicBool` call shape so raise
/// sites read the same; storing `true` also wakes the watcher (a permit is
/// kept when nobody waits, so a raise is never lost).
#[derive(Default)]
struct HealSignal {
    flag: AtomicBool,
    notify: tokio::sync::Notify,
}

impl HealSignal {
    fn store(&self, v: bool, order: Ordering) {
        self.flag.store(v, order);
        if v {
            self.notify.notify_one();
        }
    }

    fn swap(&self, v: bool, order: Ordering) -> bool {
        self.flag.swap(v, order)
    }
}
/// How long a measured on-disk size is reused by [`UsageEngine::status`].
const DISK_SIZE_TTL: Duration = Duration::from_secs(300);
/// Cap on events retained across failed flushes while the server is down —
/// beyond this the OLDEST buffered events are dropped (bounded memory beats a
/// perfect record during an outage; the tailer re-derives transcript rows).
const RETAIN_MAX: usize = 20_000;

/// Swappable runtime state: the live ClickHouse handle, the writer channel, and
/// the resolved binary path (kept even when disabled, for status reporting).
#[derive(Default)]
struct Inner {
    ch: Option<Arc<ClickHouse>>,
    tx: Option<mpsc::UnboundedSender<UsageEvent>>,
    /// The writer task fed by `tx` — awaited (bounded) after `tx` drops so
    /// its final flush lands before the server stops.
    writer: Option<tokio::task::JoinHandle<()>>,
    bin_path: Option<PathBuf>,
    /// Why the last (re)initialization left the engine unavailable, with the
    /// last lines the server printed — the record a caller waiting on
    /// [`UsageEngine::wait_ready`] can report.
    start_error: Option<String>,
}

pub struct UsageEngine {
    inner: RwLock<Inner>,
    config: RwLock<UsageConfig>,
    data_dir: PathBuf,
    /// Serializes (re)initialization so two `reinit` calls can't both try to
    /// start a server on the same (dir-locked) data dir.
    reinit_lock: tokio::sync::Mutex<()>,
    /// Set by an insert path that failed against a DEAD server child (killed /
    /// crashed out from under us). The self-heal watcher (spawned in
    /// [`Self::start`]) drains it and restarts the server via [`Self::reinit`],
    /// so usage tracking recovers without a daemon restart.
    heal: Arc<HealSignal>,
    /// Retries a failed (re)initialization with backoff (see `recovery`).
    recovery: Arc<recovery::Recovery>,
    /// Last measured ClickHouse on-disk size + when (see [`DISK_SIZE_TTL`]).
    disk_cache: std::sync::Mutex<Option<(std::time::Instant, u64)>>,
    /// ClickHouse server version cached per server start (cleared on reinit/shutdown).
    version_cache: std::sync::Mutex<Option<String>>,
    /// Multi-slot LRU of recent `session_totals(days, otto_only)` results for
    /// SESSION_TOTALS_TTL: one Usage page open runs it for the summary's top
    /// sessions + feature breakdown and again for budgets a few ms later.
    /// Kept short-locked while [`Self::totals_inflight`] deduplicates misses
    /// per `(days, otto_only)` key so a slow window never blocks unrelated hits.
    totals_cache: tokio::sync::Mutex<TotalsCache>,
    /// Per-key single-flight locks for `session_totals` misses.
    totals_inflight: otto_core::keyed_lock::KeyedLocks<(u32, bool)>,
    /// Generation-keyed 8-slot LRU for `summary_scoped` (30 s TTL, day-checked).
    summary_cache: std::sync::Mutex<SummaryCache>,
    /// `system_metrics` samples not yet inserted (see METRICS_FLUSH_EVERY).
    metrics_buf: std::sync::Mutex<MetricsBuf>,
    /// Unix seconds of the last `metrics()` read / `record()` — gates the
    /// sampler (see [`Self::sampler_wanted`]).
    last_metrics_read: AtomicU64,
    last_record: AtomicU64,
    /// Idle-stop window in seconds (0 = never stop); tests shorten it.
    idle_stop_secs: Arc<AtomicU64>,
    /// Wakes the idle-stop task when the window changes.
    idle_stop_changed: Arc<tokio::sync::Notify>,
    /// Signalled by the ClickHouse handle after a lazy restart: the wake
    /// flusher then writes the metrics held back while it was parked.
    ch_woke: Arc<tokio::sync::Notify>,
    /// Bumped after every successful usage-event insert. Spend only changes
    /// when it moves, so budget checks with an unchanged generation can be
    /// skipped (see [`Self::usage_generation`]) and the totals memo never
    /// serves a rollup computed before a flush.
    usage_gen: Arc<AtomicU64>,
    pending_legacy: Arc<AtomicU64>,
    /// Asks the usage writer to flush its buffer now (S9-01) and acks when it
    /// did (S9-303): every read flushes-and-waits ([`Self::ch_read`]), and a
    /// lazy restart pokes it, so the 90 s flush interval never shows a reader
    /// stale numbers.
    flush_sync: Arc<FlushSync>,
    /// The last rollup each `(days, otto_only)` key produced — served by
    /// [`Self::session_totals_background`] while the server is parked, so a
    /// budget gate neither wakes it nor fails open on a cap it already saw.
    last_totals: std::sync::Mutex<TotalsMemo>,
    ingestion: tokio::sync::OnceCell<Arc<crate::ingestion::IngestionJournal>>,
    ingestion_delivery: tokio::sync::Mutex<()>,
    /// Fast-path pending outbox counter: incremented whenever rows are queued
    /// into the durable journal and CAS-cleared to 0 once `flush_ingestion_with`
    /// drains the outbox, so reads skip the SQLite `SELECT count(*)` round-trip.
    ingestion_pending: AtomicU64,
    /// `false` until the first outbox check after startup drains to 0, ensuring
    /// crash-recovered rows persisted in SQLite are always discovered on boot.
    ingestion_checked: AtomicBool,
    /// When the oldest undelivered durable-journal batch began waiting (the
    /// `MAX_DEFER` clock for background timer flushes while ClickHouse is
    /// parked). Cleared once the journal drains to zero.
    ingestion_pending_since: std::sync::Mutex<Option<std::time::Instant>>,
    /// Reported by the transcript tailer ([`Self::set_tailer_status`]) and
    /// surfaced on [`UsageStatus::tailer`].
    tailer_status: std::sync::Mutex<Option<crate::types::TailerStatus>>,
    /// Per-`days` 60 s TTL + 24 h SWR memo backing `/workspaces/{wid}/sessions/usage`
    /// on this `UsageEngine` instance (avoids global `Arc::as_ptr` address reuse).
    sidebar_totals_cache: std::sync::Mutex<SidebarTotalsMemo>,
    sidebar_totals_refreshing: std::sync::Mutex<std::collections::HashSet<u32>>,
    /// Generation-keyed cache for `session_totals_for(session_id, None)`:
    /// repeated UI polls for an unchanged session return in <1ms without
    /// hitting ClickHouse. Bounded to `SESSION_USAGE_CACHE_MAX` entries.
    session_usage_cache: std::sync::Mutex<SessionUsageMemo>,
    /// Durable + sequence-tracked `YYYY-MM-DD` dirty date state for
    /// `usage_rollup_daily` (persisted atomically to `rollup_state.json`).
    dirty_rollup_dates: Arc<std::sync::Mutex<RollupDirtyState>>,
    /// `false` until the first live ClickHouse read verifies/backfills
    /// `usage_rollup_daily` (reset to `false` on `reinit`).
    rollup_backfilled: Arc<AtomicBool>,
    /// Read/write lock coordinating `usage_rollup_daily` reads and refreshes:
    /// readers share `.read()` across their ClickHouse query while incremental
    /// `DELETE` + `INSERT` refreshes hold `.write()` exclusively.
    rollup_refresh_lock: tokio::sync::RwLock<()>,
    /// No-keepalive HTTP client for background rollup refreshes over a
    /// [`crate::ClickHouseLease`] (never resets ClickHouse's idle clock).
    /// Building the client can load system roots synchronously. Only
    /// initialize it if the background worker actually needs the lease.
    bg_http: std::sync::LazyLock<reqwest::Client>,
    /// Wakes a deferred initial ClickHouse boot (`UsageEngine::start_deferred`)
    /// early when an explicit foreground Usage/ClickHouse query arrives.
    deferred_init_wake: Arc<tokio::sync::Notify>,
    /// Becomes `true` once the initial ClickHouse bring-up attempt finishes
    /// (or is cancelled on shutdown).
    initial_init_done: Arc<AtomicBool>,
    /// Broadcasts completion of the initial ClickHouse bring-up to on-demand
    /// foreground callers waiting in [`Self::ensure_initial_start`].
    initial_init_notify: Arc<tokio::sync::Notify>,
}

type SessionUsageMemo = HashMap<String, (u64, Option<SessionTotals>)>;
const SESSION_USAGE_CACHE_MAX: usize = 256;

type SidebarTotalsMemo = HashMap<
    u32,
    (
        std::time::Instant,
        u64,
        (chrono::NaiveDate, chrono::NaiveDate),
        Arc<Vec<SessionTotals>>,
    ),
>;
const SIDEBAR_TOTALS_TTL: Duration = Duration::from_secs(60);
const SIDEBAR_TOTALS_MAX_STALE: Duration = Duration::from_secs(24 * 3600);

/// `(days, otto_only)` → the last rollup that key produced (see `last_totals`).
type TotalsMemo = HashMap<(u32, bool), LastTotals>;
struct LastTotals {
    saved: std::time::Instant,
    day: (chrono::NaiveDate, chrono::NaiveDate),
    gen: u64,
    rows: Arc<Vec<SessionTotals>>,
}
const LAST_TOTAL_WINDOWS: usize = 16;
fn totals_window_day() -> (chrono::NaiveDate, chrono::NaiveDate) {
    let now = chrono::Utc::now();
    (
        now.with_timezone(&chrono::Local).date_naive(),
        now.date_naive(),
    )
}

/// How long a read waits for the writer to flush what it buffered before it
/// queries anyway (S9-303). Bounded: a writer stuck in a slow insert must not
/// hang the dashboard.
const READ_FLUSH_WAIT: Duration = Duration::from_secs(2);

/// Flush requests from readers to the usage writer, with an ack (S9-303).
/// A reader bumps `requested`, pokes `notify`, and waits until `done` reaches
/// its number; the writer reads `requested` BEFORE it drains the channel, so
/// every event recorded before the request is in the flush it acks.
/// `wake_upto` is the highest request that may wake a parked server (a
/// foreground read wakes it anyway; a background read must not).
#[derive(Default)]
struct FlushSync {
    requested: AtomicU64,
    wake_upto: AtomicU64,
    done: AtomicU64,
    /// When true, closing the writer channel (`shutdown`) must not wake an
    /// idle-stopped ClickHouse server just to flush buffered legacy rows.
    skip_wake_on_close: AtomicBool,
    notify: tokio::sync::Notify,
    acked: tokio::sync::Notify,
}

impl FlushSync {
    /// Ask for a flush without waiting (the post-wake hook).
    fn poke(&self) -> u64 {
        let n = self.requested.fetch_add(1, Ordering::SeqCst) + 1;
        self.notify.notify_one();
        n
    }

    /// Ask for a flush and wait (bounded) until the writer handled it.
    /// Returns whether the ack arrived in time.
    async fn flush_and_wait(&self, wake: bool, within: Duration) -> bool {
        let n = self.requested.fetch_add(1, Ordering::SeqCst) + 1;
        if wake {
            self.wake_upto.fetch_max(n, Ordering::SeqCst);
        }
        self.notify.notify_one();
        tokio::time::timeout(within, async {
            loop {
                let acked = self.acked.notified();
                tokio::pin!(acked);
                // Register BEFORE re-checking, so an ack between the check and
                // the await is not lost.
                acked.as_mut().enable();
                if self.done.load(Ordering::SeqCst) >= n {
                    return;
                }
                acked.await;
            }
        })
        .await
        .is_ok()
    }

    /// Writer side: the request number this flush answers, and whether any
    /// unanswered request allows waking a parked server.
    fn take(&self) -> (u64, bool) {
        let target = self.requested.load(Ordering::SeqCst);
        let wake = self.wake_upto.load(Ordering::SeqCst) > self.done.load(Ordering::SeqCst);
        (target, wake)
    }

    fn ack(&self, target: u64) {
        self.done.fetch_max(target, Ordering::SeqCst);
        self.acked.notify_waiters();
    }
}

/// Pending journal rows as a 0.0–1.0 fraction of the outbox cap.
fn journal_fill_ratio(pending: u64) -> f64 {
    (pending as f64 / crate::ingestion::OUTBOX_MAX as f64).min(1.0)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Wake the heal watcher and wake flusher so they see the engine is gone and exit.
impl Drop for UsageEngine {
    fn drop(&mut self) {
        self.heal.notify.notify_one();
        self.recovery.notify.notify_one();
        // Ends the wake flusher too (its upgrade fails).
        self.ch_woke.notify_one();
    }
}

/// Which sessions a read covers: every recorded session (root), or only the
/// listed session ids (a non-root caller's own sessions).
#[derive(Debug, Clone, Copy, Default)]
pub enum UsageScope<'a> {
    #[default]
    All,
    Sessions(&'a [String]),
}

impl UsageScope<'_> {
    fn external_ids(&self) -> Option<&[String]> {
        match self {
            Self::Sessions(ids) if ids.len() > 1024 => Some(ids),
            _ => None,
        }
    }

    /// SQL fragment narrowing an aggregation to the scope (`AND …` or empty).
    fn filter(&self) -> String {
        match self {
            Self::All => String::new(),
            Self::Sessions([]) => "AND 0".to_string(),
            Self::Sessions(_) if self.external_ids().is_some() => {
                "AND session_id IN (SELECT id FROM owned_sessions)".to_string()
            }
            Self::Sessions(ids) => {
                let list: Vec<String> = ids.iter().map(|i| format!("'{}'", ch_string(i))).collect();
                format!("AND session_id IN ({})", list.join(","))
            }
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Sessions(_) => "own",
        }
    }
}

impl UsageEngine {
    /// Build the engine and kick off ClickHouse bring-up **in the background**.
    /// Returns immediately so a slow first boot (attaching a large pre-existing
    /// dataset) never blocks daemon startup; the engine reports
    /// `available() == false` until the server is healthy + the schema is ready.
    /// Never fails — on any problem it stays a degraded (no-op) engine that can be
    /// revived later via [`Self::reinit`].
    pub async fn start(config: UsageConfig, data_dir: PathBuf) -> Arc<Self> {
        Self::start_deferred(config, data_dir, Duration::ZERO).await
    }

    /// Daemon-boot constructor: defers embedded ClickHouse bring-up by 8 s
    /// (unless `OTTO_E2E_FAST_TIMERS` or isolated E2E mode is active), waking
    /// immediately on demand on the first foreground Usage/ClickHouse query.
    pub async fn start_for_boot(config: UsageConfig, data_dir: PathBuf) -> Arc<Self> {
        let delay = if std::env::var("OTTO_E2E_FAST_TIMERS").is_ok() || otto_core::e2e::isolated() {
            Duration::ZERO
        } else {
            Duration::from_secs(8)
        };
        Self::start_deferred(config, data_dir, delay).await
    }

    /// Like [`Self::start`], but defers spawning embedded ClickHouse by
    /// `initial_delay` so daemon boot dedicates 100% of CPU and disk I/O to
    /// immediate user agent connections. Any explicit foreground ClickHouse
    /// query cancels the delay and wakes startup immediately on demand;
    /// shutting down before the delay elapses exits in ~0 ms without spawning
    /// ClickHouse.
    pub async fn start_deferred(
        config: UsageConfig,
        data_dir: PathBuf,
        initial_delay: Duration,
    ) -> Arc<Self> {
        let dirty_rollup_dates = Arc::new(std::sync::Mutex::new(RollupDirtyState::load(&data_dir)));
        let is_deferred = !initial_delay.is_zero() && config.enabled;
        let engine = Arc::new(Self {
            inner: RwLock::new(Inner::default()),
            config: RwLock::new(config.clone()),
            data_dir,
            reinit_lock: tokio::sync::Mutex::new(()),
            heal: Arc::new(HealSignal::default()),
            recovery: Arc::new(recovery::Recovery::default()),
            disk_cache: std::sync::Mutex::new(None),
            version_cache: std::sync::Mutex::new(None),
            totals_cache: tokio::sync::Mutex::new(TotalsCache::default()),
            totals_inflight: otto_core::keyed_lock::KeyedLocks::new(),
            summary_cache: std::sync::Mutex::new(SummaryCache::default()),
            metrics_buf: std::sync::Mutex::new(MetricsBuf::default()),
            last_metrics_read: AtomicU64::new(0),
            last_record: AtomicU64::new(0),
            idle_stop_secs: Arc::new(AtomicU64::new(IDLE_STOP_AFTER.as_secs())),
            idle_stop_changed: Arc::new(tokio::sync::Notify::new()),
            ch_woke: Arc::new(tokio::sync::Notify::new()),
            usage_gen: Arc::new(AtomicU64::new(0)),
            pending_legacy: Arc::new(AtomicU64::new(0)),
            flush_sync: Arc::new(FlushSync::default()),
            last_totals: std::sync::Mutex::new(HashMap::new()),
            ingestion: tokio::sync::OnceCell::new(),
            ingestion_delivery: tokio::sync::Mutex::new(()),
            ingestion_pending: AtomicU64::new(0),
            ingestion_checked: AtomicBool::new(false),
            ingestion_pending_since: std::sync::Mutex::new(None),
            tailer_status: std::sync::Mutex::new(None),
            sidebar_totals_cache: std::sync::Mutex::new(HashMap::new()),
            sidebar_totals_refreshing: std::sync::Mutex::new(std::collections::HashSet::new()),
            session_usage_cache: std::sync::Mutex::new(HashMap::new()),
            dirty_rollup_dates,
            rollup_backfilled: Arc::new(AtomicBool::new(false)),
            rollup_refresh_lock: tokio::sync::RwLock::new(()),
            bg_http: std::sync::LazyLock::new(bg_http_client),
            deferred_init_wake: Arc::new(tokio::sync::Notify::new()),
            initial_init_done: Arc::new(AtomicBool::new(!is_deferred)),
            initial_init_notify: Arc::new(tokio::sync::Notify::new()),
        });
        let bg = Arc::clone(&engine);
        tokio::spawn(async move {
            if is_deferred {
                let notified = bg.deferred_init_wake.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !bg.recovery.shut_down.load(Ordering::SeqCst) {
                    tokio::select! {
                        _ = tokio::time::sleep(initial_delay) => {}
                        _ = notified => {}
                    }
                }
            }
            if !bg.recovery.shut_down.load(Ordering::SeqCst) {
                bg.reinit(config).await;
            }
            if is_deferred {
                bg.initial_init_done.store(true, Ordering::Release);
                bg.initial_init_notify.notify_waiters();
            }
        });
        recovery::spawn(Arc::downgrade(&engine), Arc::clone(&engine.recovery));
        // Self-heal watcher: when an insert path flags the server child as dead
        // (see `heal`), restart it. Weak so the watcher never keeps a dropped
        // engine alive; exits with it.
        let weak: Weak<Self> = Arc::downgrade(&engine);
        let heal = Arc::clone(&engine.heal);
        tokio::spawn(async move {
            loop {
                // No timer: sleeps until a raise (or the engine's Drop) wakes it.
                heal.notify.notified().await;
                let Some(engine) = weak.upgrade() else { break };
                if engine.heal.swap(false, Ordering::SeqCst) {
                    tracing::warn!(
                        "usage: clickhouse server died under the engine — restarting it"
                    );
                    let cfg = engine.config();
                    engine.reinit(cfg).await;
                }
            }
        });
        // Wake flusher: metrics are background writes that never wake a parked
        // server, so they wait for a foreground request to wake it and go in
        // right after. No timer — sleeps until a wake (or exits with the engine).
        let weak: Weak<Self> = Arc::downgrade(&engine);
        let woke = Arc::clone(&engine.ch_woke);
        tokio::spawn(async move {
            loop {
                woke.notified().await;
                let Some(engine) = weak.upgrade() else { break };
                // Usage events held while parked go in too.
                engine.flush_sync.poke();
                if let Err(e) = engine.flush_ingestion_with(false).await {
                    tracing::debug!("usage: post-wake durable flush failed: {e}");
                }
                match engine.flush_metrics().await {
                    Ok(0) => {}
                    Ok(n) => tracing::debug!("usage: wrote {n} metrics held while idle-stopped"),
                    Err(e) => tracing::debug!("usage: post-wake metrics flush failed: {e}"),
                }
            }
        });
        let weak = Arc::downgrade(&engine);
        tokio::spawn(async move {
            // Every 90 s for the length of an outage: logged once, then at
            // most every 15 minutes with a count. Respects MAX_DEFER so tiny
            // durable batches never wake a parked ClickHouse every 90 s.
            let mut deferred = recovery::WarnGate::default();
            loop {
                tokio::time::sleep(FLUSH_INTERVAL).await;
                let Some(engine) = weak.upgrade() else { break };
                match engine.flush_ingestion_with(false).await {
                    Ok(()) => {
                        if deferred.clear() {
                            tracing::info!("usage: durable delivery resumed");
                        }
                    }
                    Err(e) => {
                        if let Some(n) = deferred.hit(std::time::Instant::now()) {
                            tracing::warn!("usage: durable delivery deferred ({n}x): {e}");
                        }
                    }
                }
            }
        });
        engine
    }

    /// (Re)initialize the ClickHouse handle from `config`. The persistent server
    /// locks the data dir, so this STOPS any previous server first (drop the
    /// writer channel → ends its task; shutdown the old server → releases the
    /// lock) BEFORE starting a fresh one. Serialized + safe to call repeatedly.
    ///
    /// A start that leaves an enabled engine down arms the background retry
    /// (see `recovery`), so an outage heals without a daemon restart.
    pub async fn reinit(&self, config: UsageConfig) {
        let _g = self.reinit_lock.lock().await;
        if self.reinit_locked(config).await {
            self.recovery.notify.notify_one();
        }
    }

    /// [`Self::reinit`]'s body; the caller holds `reinit_lock`. Returns
    /// whether the engine is enabled, has a binary, and still failed to come
    /// up — the case worth retrying.
    async fn reinit_locked(&self, config: UsageConfig) -> bool {
        let ch_dir = self.data_dir.join("clickhouse");
        // `locate` may run a `which` subprocess: off the async workers (S9-11).
        let configured = config.clickhouse_path.clone();
        let bin_path =
            tokio::task::spawn_blocking(move || ClickHouse::locate(configured.as_deref()))
                .await
                .unwrap_or(None);

        // Stop the previous server FIRST (outside the new-server start) so the
        // dir lock is released before we bind a new one.
        if let Some(old) = self.stop_writer(true).await {
            old.shutdown().await;
        }

        let mut start_error = None;
        let (ch, tx, writer) = if config.enabled {
            match &bin_path {
                Some(bin) => match ClickHouse::start(bin.clone(), ch_dir.clone()).await {
                    Ok(server) => {
                        let ch = Arc::new(server);
                        match ch.exec(&schema::schema_sql(config.retention_days)).await {
                            Ok(()) => {
                                // Additive migration: add work-attribution columns to
                                // tables created before B1. IF NOT EXISTS makes this
                                // idempotent; errors are warnings so a quirky build
                                // doesn't prevent the engine from starting.
                                if let Err(e) = ch.exec(&schema::add_workref_columns_sql()).await {
                                    tracing::warn!(
                                        "usage: add workref columns failed (non-fatal): {e}"
                                    );
                                }
                                if let Err(e) = ch
                                    .exec(&schema::ingestion_schema_sql(config.retention_days))
                                    .await
                                {
                                    tracing::warn!(
                                        "usage: durable ingestion schema unavailable: {e}"
                                    );
                                }
                                if let Err(e) = ch
                                    .exec(&schema::rollup_schema_sql(config.retention_days))
                                    .await
                                {
                                    tracing::warn!("usage: rollup schema unavailable: {e}");
                                }
                                // Only alter when the window changed: each MODIFY
                                // TTL used to queue a part-rewriting mutation on
                                // every boot and self-heal.
                                if let Err(e) = ensure_ttl(&ch, config.retention_days).await {
                                    tracing::warn!("usage: modify ttl failed (non-fatal): {e}");
                                }
                                // One-time: tables created before the DDL had
                                // PARTITION BY are rebuilt partitioned — BEFORE
                                // the writer starts and before `available()`, so
                                // nothing inserts mid-copy and the tailer's
                                // rebuild purge only touches affected months.
                                ensure_partitioned(&ch, config.retention_days).await;
                                if let Err(e) = ch.exec(schema::parts_lifetime_sql()).await {
                                    tracing::warn!(
                                        "usage: old_parts_lifetime setting failed (non-fatal): {e}"
                                    );
                                }
                                ch.set_wake_hook(Arc::clone(&self.ch_woke));
                                self.flush_sync
                                    .skip_wake_on_close
                                    .store(false, Ordering::Release);
                                let (tx, rx) = mpsc::unbounded_channel();
                                let writer = spawn_writer(
                                    Arc::clone(&ch),
                                    rx,
                                    Arc::clone(&self.heal),
                                    Arc::clone(&self.usage_gen),
                                    Arc::clone(&self.flush_sync),
                                    Arc::clone(&self.pending_legacy),
                                    Arc::clone(&self.dirty_rollup_dates),
                                );
                                spawn_idle_stopper(
                                    Arc::downgrade(&ch),
                                    Arc::clone(&self.idle_stop_secs),
                                    Arc::clone(&self.idle_stop_changed),
                                );
                                tracing::info!(
                                    "usage: clickhouse server ready at {} (binary {})",
                                    ch.data_dir().display(),
                                    bin.display()
                                );
                                (Some(ch), Some(tx), Some(writer))
                            }
                            Err(e) => {
                                tracing::warn!("usage: clickhouse schema init failed: {e}");
                                start_error = Some(format!("schema init failed: {e}"));
                                ch.shutdown().await;
                                (None, None, None)
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("usage: clickhouse server start failed: {e}");
                        start_error = Some(format!("server start failed ({}): {e}", bin.display()));
                        (None, None, None)
                    }
                },
                None => {
                    tracing::info!("usage: clickhouse binary not found — usage tracking disabled");
                    start_error = Some("clickhouse binary not found".into());
                    (None, None, None)
                }
            }
        } else {
            (None, None, None)
        };

        let became_available = ch.is_some();
        let wanted = config.enabled && bin_path.is_some();
        self.recovery.after_reinit(wanted, became_available);
        let retry = wanted && !became_available;
        let ch_for_compact = ch.clone();
        self.rollup_backfilled.store(false, Ordering::Release);
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = config.clone();
        *self.inner.write().unwrap_or_else(|e| e.into_inner()) = Inner {
            ch,
            tx,
            writer,
            bin_path,
            start_error,
        };
        self.clear_sidebar_totals_cache();
        self.clear_query_caches().await;

        // One-time compaction + retention enforcement of a pre-existing bloated
        // dataset (e.g. the 25k-part, 1.4 GB dir from the old per-query model).
        // Marker-guarded so it runs at most once; background so it never blocks.
        if became_available {
            if let Some(ch) = ch_for_compact {
                let retention = config.retention_days;
                tokio::spawn(async move {
                    maybe_compact(ch, ch_dir, retention).await;
                });
            }
        }
        retry
    }

    /// Test seam: raise the self-heal signal as a failed insert would.
    #[cfg(test)]
    fn raise_heal(&self) {
        self.heal.store(true, Ordering::SeqCst);
    }

    /// Stop the ClickHouse server cleanly (SIGTERM → flush). Called from the
    /// daemon's graceful-shutdown path so the dir lock is released and the next
    /// daemon start doesn't have to reclaim an orphan.
    ///
    /// If ClickHouse is already idle-stopped (no running child), skip waking it
    /// completely so daemon shutdown completes in ~0 ms: durable ingestion rows
    /// remain safely in SQLite for the next startup, and ephemeral buffered
    /// metrics / legacy events never pay a ~750 ms wake+SIGTERM penalty.
    pub async fn shutdown(&self) {
        // No background retry may start a server after this.
        self.recovery.shut_down.store(true, Ordering::SeqCst);
        self.deferred_init_wake.notify_waiters();
        let ch_opt = self.ch();
        let ch_running = ch_opt.as_ref().is_some_and(|ch| !ch.is_parked());
        if ch_running {
            // Bounded shutdown never deletes pending rows; restart will replay them.
            if let Ok(Err(e)) =
                tokio::time::timeout(WRITER_DRAIN, self.flush_ingestion_with(false)).await
            {
                tracing::warn!("usage: shutdown journal retained: {e}");
            }
            // Flush buffered metric samples to the already-running server only;
            // never wake an idle-stopped server for ephemeral metrics.
            if let Err(e) = self.flush_metrics_with(false).await {
                tracing::debug!("usage: final metrics flush failed: {e}");
            }
        } else if let Some(ch) = ch_opt {
            // Already idle-stopped: mark permanently shut down before closing
            // the writer channel so no teardown path can wake or spawn a child.
            ch.shutdown().await;
        }
        if let Some(ch) = self.stop_writer(false).await {
            ch.shutdown().await;
        }
        self.clear_sidebar_totals_cache();
        self.clear_query_caches().await;
    }

    /// Detach the live handle and end its writer: dropping the sender makes
    /// the writer do its final flush (waking a parked server only when
    /// `wake_parked` is true), and that flush is awaited — bounded — so up to
    /// FLUSH_INTERVAL of buffered usage is not lost to a running server
    /// stopping under it. Returns the handle for the caller to shut down.
    async fn stop_writer(&self, wake_parked: bool) -> Option<Arc<ClickHouse>> {
        self.flush_sync
            .skip_wake_on_close
            .store(!wake_parked, Ordering::Release);
        let (ch, writer) = {
            let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
            inner.tx = None;
            (inner.ch.take(), inner.writer.take())
        };
        if let Some(w) = writer {
            if tokio::time::timeout(WRITER_DRAIN, w).await.is_err() {
                tracing::warn!("usage: final usage flush timed out — stopping the server anyway");
            }
        }
        ch
    }

    fn inner_read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    /// True when usage tracking is live (server up + schema created).
    pub fn available(&self) -> bool {
        self.inner_read().ch.is_some()
    }

    /// Poll until the engine is available (server up + schema ready) or `timeout`
    /// elapses; returns the final availability. Useful right after [`Self::start`],
    /// whose ClickHouse bring-up runs asynchronously so the daemon never blocks.
    pub async fn wait_ready(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.available() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return self.available();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Why the engine is unavailable after its last (re)initialization, if it
    /// failed (`None` while starting, when ready, or when disabled).
    pub fn start_error(&self) -> Option<String> {
        self.inner_read().start_error.clone()
    }

    fn ch(&self) -> Option<Arc<ClickHouse>> {
        self.inner_read().ch.clone()
    }

    /// Wake a deferred initial ClickHouse startup on demand (e.g. when a user
    /// opens the Usage dashboard or runs an explicit ClickHouse query during
    /// the post-boot settle window) and wait briefly for bring-up to finish.
    pub async fn ensure_initial_start(&self) {
        if self.initial_init_done.load(Ordering::Acquire)
            || !self.recording_enabled()
            || self.recovery.shut_down.load(Ordering::SeqCst)
        {
            return;
        }
        let notified = self.initial_init_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        self.deferred_init_wake.notify_one();
        if self.initial_init_done.load(Ordering::Acquire) {
            return;
        }
        let _ = tokio::time::timeout(Duration::from_secs(15), notified).await;
    }

    /// [`Self::ch`] for a foreground READ of `usage_events`: first has the
    /// writer flush what it buffered and waits (≤ READ_FLUSH_WAIT) for that,
    /// so the read sees the rows recorded before it (S9-303 — it used to only
    /// poke, and raced the flush it asked for). The read wakes a parked server
    /// anyway, so its flush may wake it too.
    async fn ch_read(&self) -> Option<Arc<ClickHouse>> {
        self.ensure_initial_start().await;
        if let Err(e) = self.flush_ingestion().await {
            tracing::warn!("usage: pending journal rows: {e}");
        }
        let ch = self.ch()?;
        if self.pending_legacy.load(Ordering::SeqCst) > 0 {
            self.flush_sync.flush_and_wait(true, READ_FLUSH_WAIT).await;
        }
        Some(ch)
    }

    /// Dashboard totals must not acknowledge an update after a failed write.
    /// The background/best-effort readers can still use ch_read.
    async fn dashboard_read(&self) -> Result<Option<Arc<ClickHouse>>> {
        self.ensure_initial_start().await;
        let pending = || {
            otto_core::Error::Upstream("Recent usage is still pending. Retry in a moment.".into())
        };
        // Restart temporarily detaches the handle. Treating this as empty
        // would replace measured history with a list of unmetered sessions.
        let Some(ch) = self.ch() else {
            return if self.recording_enabled() {
                Err(pending())
            } else {
                Ok(None)
            };
        };
        self.flush_ingestion().await.map_err(|error| {
            tracing::warn!(%error, "usage: dashboard journal delivery pending");
            pending()
        })?;
        if self.pending_legacy.load(Ordering::SeqCst) > 0
            && (!self.flush_sync.flush_and_wait(true, READ_FLUSH_WAIT).await
                || self.pending_legacy.load(Ordering::SeqCst) > 0)
        {
            return Err(pending());
        }
        Ok(Some(ch))
    }

    fn config(&self) -> UsageConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Producers that also retain a usage label must honor the same switch.
    pub fn recording_enabled(&self) -> bool {
        self.config().enabled
    }

    // ── Recording ──────────────────────────────────────────────────────────

    /// Queue one event for buffered insertion (fire-and-forget; dropped if the
    /// engine is disabled).
    ///
    /// The event is stamped NOW when it carries no `ts` (S9-302): the column
    /// default `now64(3)` is the INSERT time, which the 90 s flush interval and
    /// up to MAX_DEFER of parked deferral would push minutes late — billing a
    /// swarm turn's rows to the next turn and shifting rows across midnight.
    pub fn record(&self, mut ev: UsageEvent) {
        stamp_ts(&mut ev);
        self.last_record.store(unix_now(), Ordering::Relaxed);
        let tx = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tx
            .clone();
        if let Some(tx) = tx {
            self.pending_legacy.fetch_add(1, Ordering::SeqCst);
            if tx.send(ev).is_err() {
                self.pending_legacy.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    pub(crate) async fn ingestion(&self) -> Result<&Arc<crate::ingestion::IngestionJournal>> {
        self.ingestion
            .get_or_try_init(|| async {
                tokio::fs::create_dir_all(&self.data_dir)
                    .await
                    .map_err(|e| {
                        otto_core::Error::Internal(format!("usage journal directory: {e}"))
                    })?;
                crate::ingestion::IngestionJournal::open(
                    &self.data_dir.join("usage-ingestion.sqlite3"),
                )
                .await
                .map(Arc::new)
                .map_err(journal_error)
            })
            .await
    }

    /// Authoritative source state. A corrupt journal is an error, never a
    /// fallback to stale legacy cursors (which would replay charged events).
    pub async fn ingestion_checkpoint(&self) -> Result<Option<serde_json::Value>> {
        self.ingestion()
            .await?
            .checkpoint()
            .await
            .map_err(journal_error)
    }

    pub(crate) fn has_pending_ingestion(&self) -> bool {
        !self.ingestion_checked.load(Ordering::Acquire)
            || self.ingestion_pending.load(Ordering::SeqCst) > 0
    }

    pub(crate) fn mark_ingestion_pending(&self) {
        self.ingestion_pending.fetch_add(1, Ordering::SeqCst);
        self.ingestion_pending_since
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert_with(std::time::Instant::now);
    }

    /// Atomically accept source progress and its owed events. IDs are generated
    /// in the journal transaction; neither source nor ClickHouse advances first.
    pub async fn commit_ingestion(
        &self,
        checkpoint: serde_json::Value,
        events: &[UsageEvent],
    ) -> Result<()> {
        self.commit_ingestion_with_edits(checkpoint, Default::default(), events)
            .await
    }

    pub(crate) async fn commit_ingestion_with_edits(
        &self,
        checkpoint: serde_json::Value,
        edits: crate::ingestion::CheckpointEdits,
        events: &[UsageEvent],
    ) -> Result<()> {
        let mut accepted = if self.config().enabled {
            events.to_vec()
        } else {
            Vec::new()
        };
        for event in &mut accepted {
            stamp_ts(event);
        }
        self.ingestion()
            .await?
            .commit_with_edits(checkpoint, edits, &accepted)
            .await
            .map_err(journal_error)?;
        if !accepted.is_empty() {
            self.mark_ingestion_pending();
        }
        if !events.is_empty() {
            self.last_record.store(unix_now(), Ordering::Relaxed);
            self.usage_gen.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Deliver bounded batches, retaining their original IDs until confirmed.
    /// INSERT success followed by an ack failure is safe: FINAL counts a replay
    /// once. No synchronous SQLite work runs on a Tokio runtime worker.
    ///
    /// Wakes a parked ClickHouse if needed (for foreground reads, budget checks,
    /// shutdown, and explicit callers). The 90 s background timer calls
    /// [`Self::flush_ingestion_with`] with `force_wake = false` so tiny batches
    /// stay deferred until `MAX_DEFER` or the high-water mark.
    pub async fn flush_ingestion(&self) -> Result<()> {
        self.flush_ingestion_with(true).await
    }

    async fn flush_ingestion_with(&self, force_wake: bool) -> Result<()> {
        if !self.config().enabled {
            return Ok(());
        }
        if !self.has_pending_ingestion() {
            return Ok(());
        }
        let _delivery = self.ingestion_delivery.lock().await;
        if !self.has_pending_ingestion() {
            return Ok(());
        }
        let observed = self.ingestion_pending.load(Ordering::SeqCst);
        let journal = self.ingestion().await?;
        let mut remaining = journal.pending_count().await.map_err(journal_error)?;
        if remaining == 0 {
            self.ingestion_checked.store(true, Ordering::Release);
            let _ = self.ingestion_pending.compare_exchange(
                observed,
                0,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            *self
                .ingestion_pending_since
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = None;
            return Ok(());
        }
        let pending_since = *self
            .ingestion_pending_since
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert_with(std::time::Instant::now);
        let ch = self.ch().ok_or_else(|| {
            otto_core::Error::Upstream("usage engine unavailable; journal retained".into())
        })?;
        // Keep ClickHouse awake for delivery without resetting its idle clock;
        // if it is parked, honor MAX_DEFER / high-water unless `force_wake`.
        let _lease = if ch.is_parked() {
            if ingestion_parked_action(remaining, Some(pending_since), force_wake, MAX_DEFER)
                == ParkedAction::Defer
            {
                return Ok(());
            }
            match ch.wake_background().await {
                Ok(lease) => lease,
                Err(e) => {
                    if !ch.server_alive() {
                        self.heal.store(true, Ordering::SeqCst);
                    }
                    return Err(e);
                }
            }
        } else if let Some(lease) = ch.try_keep_awake_background() {
            lease
        } else if ingestion_parked_action(remaining, Some(pending_since), force_wake, MAX_DEFER)
            == ParkedAction::Defer
        {
            return Ok(());
        } else {
            match ch.wake_background().await {
                Ok(lease) => lease,
                Err(e) => {
                    if !ch.server_alive() {
                        self.heal.store(true, Ordering::SeqCst);
                    }
                    return Err(e);
                }
            }
        };
        let mut dirty_dates = std::collections::BTreeSet::new();
        while remaining > 0 {
            let Some((max_seq, count, payload)) = (match journal
                .pending_raw(remaining.min(FLUSH_BATCH as u64) as u32)
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    if !dirty_dates.is_empty() {
                        mark_dates_dirty(&self.dirty_rollup_dates, dirty_dates);
                    }
                    return Err(journal_error(e));
                }
            }) else {
                break;
            };
            match ch
                .insert_ndjson_background("usage_events_durable", &payload)
                .await
            {
                Ok(true) => {
                    dirty_dates.extend(extract_dates_from_ndjson(&payload));
                }
                Ok(false) => {
                    if !dirty_dates.is_empty() {
                        mark_dates_dirty(&self.dirty_rollup_dates, dirty_dates);
                    }
                    return Err(otto_core::Error::Upstream(
                        "usage parked during delivery".into(),
                    ));
                }
                Err(e) => {
                    if !dirty_dates.is_empty() {
                        mark_dates_dirty(&self.dirty_rollup_dates, dirty_dates);
                    }
                    if !ch.server_alive() {
                        self.heal.store(true, Ordering::SeqCst);
                    }
                    return Err(e);
                }
            }
            if let Err(e) = journal.ack_upto(max_seq).await {
                if !dirty_dates.is_empty() {
                    mark_dates_dirty(&self.dirty_rollup_dates, dirty_dates);
                }
                return Err(journal_error(e));
            }
            remaining = remaining.saturating_sub(count as u64);
            self.usage_gen.fetch_add(1, Ordering::SeqCst);
        }
        if !dirty_dates.is_empty() {
            mark_dates_dirty(&self.dirty_rollup_dates, dirty_dates);
        }
        self.ingestion_checked.store(true, Ordering::Release);
        let _ = self.ingestion_pending.compare_exchange(
            observed,
            0,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        *self
            .ingestion_pending_since
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        Ok(())
    }

    /// Insert events synchronously (used by the writer and by tests). No-op
    /// when disabled.
    pub async fn insert_events(&self, events: &[UsageEvent]) -> Result<()> {
        let Some(ch) = self.ch() else { return Ok(()) };
        ch.insert_ndjson("usage_events", &ndjson(events)).await?;
        if !events.is_empty() {
            mark_events_dirty(&self.dirty_rollup_dates, events);
            self.usage_gen.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Changes whenever usage events were written (writer flush or
    /// [`Self::insert_events`]). Spend cannot move while it stays the same,
    /// so the budget sampler skips its scan (perf3 N1) — which would
    /// otherwise wake an idle-stopped server every metrics tick.
    pub fn usage_generation(&self) -> u64 {
        self.usage_gen.load(Ordering::SeqCst)
    }

    /// Delete the transcript-tailer's claude `completion` rows on or after
    /// `min_event_date` (`YYYY-MM-DD`), synchronously (`mutations_sync = 2`).
    ///
    /// Used by the daemon's one-time dedup rebuild: the pre-dedup tailer
    /// over-counted multi-line responses, so its rows are purged and re-derived
    /// from the transcripts. Tailer rows are exactly the claude completions
    /// with *no* work-graph dims (every other writer of token rows sets at
    /// least one); dim-carrying rows and other providers are untouched. Errors
    /// on a malformed date rather than interpolating it into SQL.
    pub async fn purge_claude_tailer_rows(&self, min_event_date: &str) -> Result<()> {
        if !is_valid_ymd(min_event_date) {
            return Err(otto_core::Error::Internal(format!(
                "purge: bad min_event_date {min_event_date:?}"
            )));
        }
        let Some(ch) = self.ch() else { return Ok(()) };
        ch.exec(&format!(
            "ALTER TABLE usage_events DELETE WHERE provider = 'claude' \
             AND kind = 'completion' \
             AND repo_id = '' AND branch = '' AND pr_number = '' AND story_id = '' \
             AND swarm_task_id = '' AND workflow_id = '' AND channel = '' \
             AND review_id = '' AND origin = '' \
             AND event_date >= '{min_event_date}' \
             SETTINGS mutations_sync = 2"
        ))
        .await?;
        // Mark every rollup date on/after `min_event_date` dirty so the next
        // read drops or recomputes the purged days without touching older ones.
        match ch
            .query_rows(&format!(
                "SELECT DISTINCT toString(event_date) AS d \
                 FROM usage_rollup_daily \
                 WHERE event_date >= toDate('{min_event_date}')"
            ))
            .await
        {
            Ok(rows) => {
                let dates = rows.into_iter().filter_map(|row| {
                    row.get("d")
                        .and_then(serde_json::Value::as_str)
                        .filter(|d| is_valid_ymd(d))
                        .map(str::to_string)
                });
                mark_dates_purged(&self.dirty_rollup_dates, dates);
            }
            Err(_) => {
                if let Ok(start) = chrono::NaiveDate::parse_from_str(min_event_date, "%Y-%m-%d") {
                    let end = chrono::Utc::now()
                        .date_naive()
                        .max(chrono::Local::now().date_naive());
                    let mut dates = Vec::new();
                    let mut cur = start;
                    for _ in 0..366 {
                        if cur > end {
                            break;
                        }
                        dates.push(cur.format("%Y-%m-%d").to_string());
                        cur += chrono::Duration::days(1);
                    }
                    mark_dates_purged(&self.dirty_rollup_dates, dates);
                }
            }
        }
        // Spend moved: budgets and the totals memo must not reuse old sums.
        self.usage_gen.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Record one metrics sample. Buffered in memory and inserted with the
    /// others every METRICS_FLUSH_EVERY (and on shutdown) — `metrics()` reads
    /// the unflushed tail from memory. No-op when disabled.
    pub async fn store_metric(&self, m: &Metric) -> Result<()> {
        if self.ch().is_none() {
            return Ok(());
        }
        let due = {
            let mut b = self.metrics_buf.lock().expect("metrics buf lock");
            b.rows.push((chrono::Utc::now(), m.clone()));
            if b.rows.len() > METRICS_BUF_MAX {
                let n = b.rows.len() - METRICS_BUF_MAX;
                b.rows.drain(..n);
            }
            let since = *b.since.get_or_insert_with(std::time::Instant::now);
            since.elapsed() >= METRICS_FLUSH_EVERY
        };
        if due {
            self.flush_metrics().await?;
        }
        Ok(())
    }

    /// Insert every buffered metrics sample as ONE batch. A BACKGROUND write:
    /// while the server is idle-stopped it sends nothing and keeps the rows
    /// (returns `Ok(0)`) — the wake flusher writes them after the next
    /// foreground request restarts the server — and it never resets the idle
    /// clock. A failed insert keeps them (bounded) for the next attempt.
    /// Returns the rows written.
    pub async fn flush_metrics(&self) -> Result<usize> {
        self.flush_metrics_with(false).await
    }

    /// [`Self::flush_metrics`]; `wake` also restarts a parked server first
    /// (shutdown only, so nothing buffered is lost).
    async fn flush_metrics_with(&self, wake: bool) -> Result<usize> {
        let Some(ch) = self.ch() else { return Ok(0) };
        if !wake && ch.is_parked() {
            return Ok(0);
        }
        let rows = {
            let mut b = self.metrics_buf.lock().expect("metrics buf lock");
            b.since = None;
            std::mem::take(&mut b.rows)
        };
        if rows.is_empty() {
            return Ok(0);
        }
        let host = MetricsSampler::host();
        let mut payload = String::new();
        for (ts, m) in &rows {
            let row = serde_json::json!({
                "ts": ts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "host": host,
                "cpu_pct": m.cpu_pct,
                "mem_used_mb": m.mem_used_mb,
                "mem_total_mb": m.mem_total_mb,
                "mem_pct": m.mem_pct,
                "load_avg_1": m.load_avg_1,
                "process_rss_mb": m.process_rss_mb,
                "process_cpu_pct": m.process_cpu_pct,
                "active_sessions": m.active_sessions,
            });
            payload.push_str(&row.to_string());
            payload.push('\n');
        }
        let res = if wake {
            ch.insert_ndjson("system_metrics", &payload)
                .await
                .map(|()| true)
        } else {
            ch.insert_ndjson_background("system_metrics", &payload)
                .await
        };
        match res {
            Ok(true) => Ok(rows.len()),
            // Parked between the check and the insert: hold them for the wake.
            Ok(false) => {
                self.requeue_metrics(rows);
                Ok(0)
            }
            Err(e) => {
                if !ch.server_alive() {
                    self.heal.store(true, Ordering::SeqCst);
                }
                self.requeue_metrics(rows);
                Err(e)
            }
        }
    }

    /// Put unwritten samples back IN FRONT of any that arrived meanwhile
    /// (oldest dropped past METRICS_BUF_MAX).
    fn requeue_metrics(&self, rows: Vec<(chrono::DateTime<chrono::Utc>, Metric)>) {
        let mut b = self.metrics_buf.lock().expect("metrics buf lock");
        let newer = std::mem::replace(&mut b.rows, rows);
        b.rows.extend(newer);
        if b.rows.len() > METRICS_BUF_MAX {
            let n = b.rows.len() - METRICS_BUF_MAX;
            b.rows.drain(..n);
        }
        b.since.get_or_insert_with(std::time::Instant::now);
    }

    /// Whether the metrics sampler (and its `UsageMetricsTick`, which also
    /// drives budget checks) should run this tick: something is live, a UI
    /// read `/usage/metrics` recently, or usage was recorded recently. An idle
    /// daemon nobody is watching samples nothing and wakes no WS client.
    pub fn sampler_wanted(&self, live_sessions: usize) -> bool {
        let fresh = |stamp: &AtomicU64| {
            unix_now().saturating_sub(stamp.load(Ordering::Relaxed)) < SAMPLER_WANTED_FOR.as_secs()
        };
        live_sessions > 0 || fresh(&self.last_metrics_read) || fresh(&self.last_record)
    }

    /// Override the ClickHouse idle-stop window (`None` = never stop). The
    /// running stopper task reads it each check.
    pub fn set_idle_stop(&self, after: Option<Duration>) {
        self.idle_stop_secs
            .store(after.map_or(0, |d| d.as_secs().max(1)), Ordering::Relaxed);
        self.idle_stop_changed.notify_waiters();
    }

    /// The live ClickHouse handle (perf probes / tests: pid, park state).
    pub fn clickhouse(&self) -> Option<Arc<ClickHouse>> {
        self.ch()
    }

    /// Resolve the shared engine for a local telemetry exporter. A dead child
    /// raises the existing recovery signal; the caller retries with the new
    /// handle and endpoint after the usage engine has recovered.
    pub fn telemetry_clickhouse(&self) -> Result<Arc<ClickHouse>> {
        let ch = self
            .ch()
            .ok_or_else(|| otto_core::Error::Upstream("usage engine offline".into()))?;
        if !ch.server_alive() {
            self.heal.store(true, Ordering::SeqCst);
            return Err(otto_core::Error::Upstream("usage engine recovering".into()));
        }
        Ok(ch)
    }

    // ── Raw passthroughs (sibling stores: k8s monitor) ──────────────────────

    /// Raw DDL/DML for sibling stores. Errors (instead of no-op) when the
    /// engine is degraded so callers can surface "usage engine offline".
    pub async fn exec_sql(&self, sql: &str) -> Result<()> {
        self.ensure_initial_start().await;
        let Some(ch) = self.ch() else {
            return Err(otto_core::Error::Upstream("usage engine offline".into()));
        };
        ch.exec(sql).await
    }

    /// Raw NDJSON insert into `table` (self-heal flagged like `store_metric`).
    pub async fn insert_ndjson(&self, table: &str, ndjson: &str) -> Result<()> {
        let Some(ch) = self.ch() else {
            return Err(otto_core::Error::Upstream("usage engine offline".into()));
        };
        let res = ch.insert_ndjson(table, ndjson).await;
        if res.is_err() && !ch.server_alive() {
            self.heal.store(true, Ordering::SeqCst);
        }
        res
    }

    /// Background raw NDJSON insert into `table`: never wakes an idle-stopped
    /// server and never resets ClickHouse's idle-stop clock (returns `Ok(false)`
    /// while parked).
    pub async fn insert_ndjson_background(&self, table: &str, ndjson: &str) -> Result<bool> {
        let Some(ch) = self.ch() else {
            return Err(otto_core::Error::Upstream("usage engine offline".into()));
        };
        let res = ch.insert_ndjson_background(table, ndjson).await;
        if res.is_err() && !ch.server_alive() {
            self.heal.store(true, Ordering::SeqCst);
        }
        res
    }

    /// Raw `SELECT … FORMAT JSONEachRow` passthrough.
    pub async fn query_rows(&self, sql: &str) -> Result<Vec<serde_json::Value>> {
        self.ensure_initial_start().await;
        let Some(ch) = self.ch() else {
            return Err(otto_core::Error::Upstream("usage engine offline".into()));
        };
        ch.query_rows(sql).await
    }

    /// Non-waking `SELECT … FORMAT JSONEachRow`: returns `Ok(None)` when
    /// ClickHouse has not started yet (boot deferral), is offline, or is
    /// idle-parked, without calling `ensure_initial_start()` or resetting the
    /// idle-stop clock.
    pub async fn query_rows_if_running(&self, sql: &str) -> Result<Option<Vec<serde_json::Value>>> {
        let Some(ch) = self.ch() else {
            return Ok(None);
        };
        let Some(_lease) = ch.try_keep_awake_background() else {
            return Ok(None);
        };
        ch.query_rows_background(sql, false).await
    }

    // ── Config ───────────────────────────────────────────────────────────────

    /// Apply a new retention window live (updates in-memory config + alters the
    /// table TTLs). Persisting to `settings` is the caller's job.
    pub async fn set_retention(&self, retention_days: u32) -> Result<()> {
        {
            let mut c = self.config.write().unwrap_or_else(|e| e.into_inner());
            c.retention_days = retention_days.max(1);
        }
        if let Some(ch) = self.ch() {
            ensure_ttl(&ch, retention_days).await?;
        }
        Ok(())
    }

    /// Install (or update) ClickHouse via the official one-liner
    /// (`curl https://clickhouse.com/ | sh`), dropping the binary into Otto's
    /// own `bin/` directory, symlinking it onto `PATH` (`~/.local/bin`) so it's
    /// runnable from anywhere, then re-initializing the engine against it. The
    /// download is large (~hundreds of MB) so this can take a while. Returns the
    /// absolute path to the installed binary.
    pub async fn install_clickhouse(&self) -> Result<PathBuf> {
        use otto_core::Error;

        let bin_dir = self.data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir)
            .map_err(|e| Error::Internal(format!("create bin dir: {e}")))?;

        // The official installer drops a `clickhouse` binary in the cwd.
        let out = tokio::process::Command::new("sh")
            .arg("-c")
            .arg("curl -fsSL https://clickhouse.com/ | sh")
            .current_dir(&bin_dir)
            .output()
            .await
            .map_err(|e| Error::Internal(format!("run clickhouse installer: {e}")))?;
        let bin = bin_dir.join("clickhouse");
        if !out.status.success() && !bin.is_file() {
            return Err(Error::Internal(format!(
                "clickhouse install failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        if !bin.is_file() {
            return Err(Error::Internal(
                "clickhouse installer did not produce a binary".into(),
            ));
        }

        // Make it runnable from anywhere by symlinking onto PATH. ottod augments
        // PATH with ~/.local/bin, so a link there is picked up daemon-wide.
        #[cfg(unix)]
        if let Some(home) = dirs::home_dir() {
            let local = home.join(".local/bin");
            if std::fs::create_dir_all(&local).is_ok() {
                let link = local.join("clickhouse");
                let _ = std::fs::remove_file(&link);
                if let Err(e) = std::os::unix::fs::symlink(&bin, &link) {
                    tracing::warn!("usage: could not symlink clickhouse onto PATH: {e}");
                }
            }
        }

        // Adopt the freshly installed binary and bring the engine up against it.
        let mut cfg = self.config();
        cfg.clickhouse_path = Some(bin.display().to_string());
        cfg.enabled = true;
        self.reinit(cfg).await;
        tracing::info!("usage: clickhouse installed at {}", bin.display());
        Ok(bin)
    }

    /// Update the metrics sampling interval in the in-memory config. The
    /// daemon's sampler loop reads it via [`Self::metrics_interval`].
    pub fn set_metrics_interval(&self, secs: u64) {
        let mut c = self.config.write().unwrap_or_else(|e| e.into_inner());
        c.metrics_interval_secs = secs.max(5);
    }

    pub fn metrics_interval(&self) -> Duration {
        Duration::from_secs(self.config().metrics_interval_secs.max(5))
    }

    // ── Queries ──────────────────────────────────────────────────────────────

    /// Per-provider rollup over the last `days` (inclusive of today).
    pub async fn provider_usage(&self, days: u32, otto_only: bool) -> Result<Vec<ProviderUsage>> {
        self.rollup_rows(&format!(
            "SELECT provider,
                    sum(events) AS events,
                    sum(input_tokens) AS input_tokens,
                    sum(output_tokens) AS output_tokens,
                    sum(cache_read_tokens) AS cache_read_tokens,
                    sum(cache_write_tokens) AS cache_write_tokens,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                    round(sum(cost_usd), 6) AS cost_usd
             FROM usage_rollup_daily
             WHERE event_date >= today() - {since} {ws}
             GROUP BY provider
             ORDER BY total_tokens DESC, sum(events) DESC",
            since = since(days),
            ws = ws_filter(otto_only)
        ))
        .await
    }

    /// Per-day rollup over the last `days`.
    pub async fn daily_usage(&self, days: u32, otto_only: bool) -> Result<Vec<DailyUsage>> {
        self.rollup_rows(&format!(
            "SELECT toString(event_date) AS day,
                    sum(events) AS events,
                    sum(input_tokens) AS input_tokens,
                    sum(output_tokens) AS output_tokens,
                    sum(cache_read_tokens) AS cache_read_tokens,
                    sum(cache_write_tokens) AS cache_write_tokens,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                    round(sum(cost_usd), 6) AS cost_usd
             FROM usage_rollup_daily
             WHERE event_date >= today() - {since} {ws}
             GROUP BY event_date
             ORDER BY event_date",
            since = since(days),
            ws = ws_filter(otto_only)
        ))
        .await
    }

    /// Top sessions by token volume over the last `days`.
    pub async fn session_usage(
        &self,
        days: u32,
        limit: u32,
        otto_only: bool,
    ) -> Result<Vec<SessionUsage>> {
        self.rollup_rows(&format!(
            "SELECT session_id,
                    any(workspace_id) AS workspace_id,
                    any(provider) AS provider,
                    argMax(model, events) AS model,
                    sum(events) AS events,
                    sum(input_tokens) AS input_tokens,
                    sum(output_tokens) AS output_tokens,
                    sum(cache_read_tokens) AS cache_read_tokens,
                    sum(cache_write_tokens) AS cache_write_tokens,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                    round(sum(cost_usd), 6) AS cost_usd,
                    toString(max(last_ts)) AS last_active
             FROM usage_rollup_daily
             WHERE event_date >= today() - {since} {ws}
             GROUP BY session_id
             ORDER BY total_tokens DESC, sum(events) DESC
             LIMIT {limit}",
            since = since(days),
            ws = ws_filter(otto_only),
            limit = limit.max(1)
        ))
        .await
    }

    /// Per-session raw sums over the last `days` — every session (no top-N cap),
    /// unenriched. The server classifies these into per-feature buckets for the
    /// by-kind rollup (see [`Self::feature_usage`]).
    pub async fn session_totals(&self, days: u32, otto_only: bool) -> Result<Vec<SessionTotals>> {
        Ok(self.session_totals_shared(days, otto_only).await?.to_vec())
    }

    fn clear_sidebar_totals_cache(&self) {
        self.sidebar_totals_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.sidebar_totals_refreshing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    async fn clear_query_caches(&self) {
        *self.version_cache.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.summary_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.session_usage_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.totals_cache.lock().await.clear();
    }

    fn store_sidebar_totals(
        &self,
        days: u32,
        gen: u64,
        day: (chrono::NaiveDate, chrono::NaiveDate),
        rows: Arc<Vec<SessionTotals>>,
    ) {
        let mut map = self
            .sidebar_totals_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if map.len() >= LAST_TOTAL_WINDOWS && !map.contains_key(&days) {
            map.clear();
        }
        map.insert(days, (std::time::Instant::now(), gen, day, rows));
    }

    /// Non-waking per-session totals read (`wake: false`) for background/sidebar
    /// surfaces. When ClickHouse is parked, returns the last cached rollup (if
    /// any) without spawning ClickHouse or resetting its foreground idle clock.
    async fn session_totals_non_waking(
        &self,
        days: u32,
        otto_only: bool,
    ) -> Result<Option<Arc<Vec<SessionTotals>>>> {
        let Some(ch) = self.ch() else {
            return Ok(None);
        };
        let key = (days, otto_only);
        let last = || {
            self.last_totals
                .lock()
                .expect("last totals lock")
                .get(&key)
                .filter(|value| value.day == totals_window_day())
                .map(|value| Arc::clone(&value.rows))
        };
        if ch.is_parked() {
            return Ok(last());
        }
        if let Err(e) = self.flush_ingestion_with(false).await {
            tracing::debug!("usage: non-waking sidebar journal flush skipped: {e}");
        }
        if self.pending_legacy.load(Ordering::SeqCst) > 0 {
            self.flush_sync.flush_and_wait(false, READ_FLUSH_WAIT).await;
        }
        let gen = self.usage_generation();
        if let Some(rows) = self.totals_cache.lock().await.get(key, gen) {
            return Ok(Some(rows));
        }
        let _flight = self.totals_inflight.lock(&key).await;
        let gen = self.usage_generation();
        if let Some(rows) = self.totals_cache.lock().await.get(key, gen) {
            return Ok(Some(rows));
        }
        let _rollup_guard = match self.ensure_rollup_fresh_background(&ch, false).await? {
            Some(g) => g,
            None => return Ok(last()),
        };
        let raw = match ch
            .query_rows_background(&session_totals_sql(days, otto_only), false)
            .await?
        {
            Some(raw) => raw,
            None => return Ok(last()),
        };
        drop(_rollup_guard);
        let rows = Arc::new(decode_rows::<SessionTotals>(raw)?);
        let mut memo = self.totals_cache.lock().await;
        self.remember_totals(&mut memo, key, gen, &rows);
        Ok(Some(rows))
    }

    /// Pre-warm the default 30-day sidebar rollup once ClickHouse comes up so
    /// the first Agents sidebar query returns from memory without waking a
    /// parked server or resetting its foreground idle clock.
    pub async fn warm_sidebar_session_totals(self: &Arc<Self>) {
        if !self.available() {
            return;
        }
        let gen = self.usage_generation();
        let day = totals_window_day();
        if let Ok(Some(rows)) = self.session_totals_non_waking(30, false).await {
            self.store_sidebar_totals(30, gen, day, rows);
        }
    }

    /// Daemon-wide `session_totals(days, false)` rollup owned by this engine,
    /// cached for 60 s and served stale-while-revalidate up to 24 h without
    /// ever waking a parked ClickHouse server. When `usage_gen` has not moved
    /// or ClickHouse is parked, serves cached totals directly. Explicit Usage
    /// dashboard reads still wake ClickHouse via [`Self::session_totals_shared`].
    pub async fn sidebar_session_totals(
        self: &Arc<Self>,
        days: u32,
    ) -> Result<Arc<Vec<SessionTotals>>> {
        let gen = self.usage_generation();
        let today = totals_window_day();
        let cached = self
            .sidebar_totals_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&days)
            .map(|(at, cgen, cday, rows)| (at.elapsed(), *cgen, *cday, Arc::clone(rows)));
        if let Some((age, cached_gen, cached_day, rows)) = cached {
            if age < SIDEBAR_TOTALS_TTL || (cached_gen == gen && cached_day == today) {
                return Ok(rows);
            }
            if self.ch().is_none_or(|ch| ch.is_parked()) {
                return Ok(rows);
            }
            if age < SIDEBAR_TOTALS_MAX_STALE {
                let should_spawn = self
                    .sidebar_totals_refreshing
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(days);
                if should_spawn {
                    let engine = Arc::clone(self);
                    tokio::spawn(async move {
                        let refresh_gen = engine.usage_generation();
                        let refresh_day = totals_window_day();
                        if let Ok(Some(fresh)) = engine.session_totals_non_waking(days, false).await
                        {
                            engine.store_sidebar_totals(days, refresh_gen, refresh_day, fresh);
                        }
                        engine
                            .sidebar_totals_refreshing
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .remove(&days);
                    });
                }
                return Ok(rows);
            }
        }
        match self.session_totals_non_waking(days, false).await? {
            Some(rows) => {
                self.store_sidebar_totals(days, gen, today, Arc::clone(&rows));
                Ok(rows)
            }
            None => Ok(Arc::new(Vec::new())),
        }
    }

    /// [`Self::session_totals`] without the copy: memoised for
    /// SESSION_TOTALS_TTL and single-flight — `ch_read()` runs outside the
    /// cache lock so flushes don't stall other readers, and callers that
    /// already flushed via `ch_read()` can reuse that handle through
    /// [`Self::session_totals_shared_on`].
    pub async fn session_totals_shared(
        &self,
        days: u32,
        otto_only: bool,
    ) -> Result<Arc<Vec<SessionTotals>>> {
        let Some(ch) = self.ch_read().await else {
            return Ok(Arc::new(Vec::new()));
        };
        self.session_totals_shared_on(&ch, days, otto_only).await
    }

    /// [`Self::session_totals_shared`] against an already-flushed ClickHouse
    /// handle (avoids a duplicate `ch_read()` flush round-trip when called from
    /// [`Self::summary_scoped`]).
    pub async fn session_totals_shared_on(
        &self,
        ch: &ClickHouse,
        days: u32,
        otto_only: bool,
    ) -> Result<Arc<Vec<SessionTotals>>> {
        let key = (days, otto_only);
        let gen = self.usage_generation();
        if let Some(rows) = self.totals_cache.lock().await.get(key, gen) {
            return Ok(rows);
        }
        let _flight = self.totals_inflight.lock(&key).await;
        // Read BEFORE the scan: a flush landing mid-scan leaves the memo on
        // the older generation, so the next caller re-scans.
        let gen = self.usage_generation();
        if let Some(rows) = self.totals_cache.lock().await.get(key, gen) {
            return Ok(rows);
        }
        let _rollup_guard = self.ensure_rollup_fresh(ch).await?;
        let rows = Arc::new(
            ch.query_typed::<SessionTotals>(&session_totals_sql(days, otto_only))
                .await?,
        );
        drop(_rollup_guard);
        let mut memo = self.totals_cache.lock().await;
        self.remember_totals(&mut memo, key, gen, &rows);
        Ok(rows)
    }

    /// Store a fresh rollup in the TTL memo AND the last-known map.
    fn remember_totals(
        &self,
        memo: &mut TotalsCache,
        key: (u32, bool),
        gen: u64,
        rows: &Arc<Vec<SessionTotals>>,
    ) {
        memo.put(key, gen, Arc::clone(rows));
        let mut last = self.last_totals.lock().expect("last totals lock");
        last.insert(
            key,
            LastTotals {
                saved: std::time::Instant::now(),
                day: totals_window_day(),
                gen,
                rows: Arc::clone(rows),
            },
        );
        if last.len() > LAST_TOTAL_WINDOWS {
            if let Some(oldest) = last
                .iter()
                .min_by_key(|(_, value)| value.saved)
                .map(|(key, _)| *key)
            {
                last.remove(&oldest);
            }
        }
    }

    /// Strict error-preserving per-session totals for budget admission checks.
    ///
    /// Retains background idle semantics (never resets ClickHouse's foreground
    /// idle clock), flushes accepted pending spend from both the durable
    /// ingestion journal and the legacy writer before reading, and fails closed
    /// with `Err` whenever the engine is unavailable, pending spend cannot be
    /// flushed, or the underlying scan fails — never returning an empty `Ok` or
    /// a stale cached rollup after a failed flush.
    pub async fn session_totals_for_budget(
        &self,
        days: u32,
        otto_only: bool,
    ) -> Result<Arc<Vec<SessionTotals>>> {
        self.flush_ingestion().await?;
        if let Some(journal) = self.ingestion.get() {
            if journal.pending_count().await.map_err(journal_error)? > 0 {
                return Err(otto_core::Error::Upstream(
                    "usage journal has undelivered rows".into(),
                ));
            }
        }
        let ch = self
            .ch()
            .ok_or_else(|| otto_core::Error::Upstream("usage engine unavailable".into()))?;
        if self.pending_legacy.load(Ordering::SeqCst) > 0 {
            let acked = self
                .flush_sync
                .flush_and_wait(true, Duration::from_secs(125))
                .await;
            if !acked || self.pending_legacy.load(Ordering::SeqCst) > 0 {
                return Err(otto_core::Error::Upstream(
                    "usage writer failed to flush pending events".into(),
                ));
            }
        }
        let key = (days, otto_only);
        let parked_last = |gen: u64| {
            self.last_totals
                .lock()
                .expect("last totals lock")
                .get(&key)
                .filter(|value| value.day == totals_window_day() && value.gen == gen)
                .map(|value| Arc::clone(&value.rows))
        };
        if ch.is_parked() {
            if let Some(rows) = parked_last(self.usage_generation()) {
                return Ok(rows);
            }
        }
        let gen = self.usage_generation();
        if let Some(rows) = self.totals_cache.lock().await.get(key, gen) {
            return Ok(rows);
        }
        let _flight = self.totals_inflight.lock(&key).await;
        let gen = self.usage_generation();
        if let Some(rows) = self.totals_cache.lock().await.get(key, gen) {
            return Ok(rows);
        }
        if ch.is_parked() {
            if let Some(rows) = parked_last(gen) {
                return Ok(rows);
            }
        }
        let _rollup_guard = match self.ensure_rollup_fresh_background(&ch, true).await {
            Ok(Some(g)) => g,
            Ok(None) => {
                return Err(otto_core::Error::Upstream(
                    "usage engine parked during budget rollup refresh".into(),
                ));
            }
            Err(e) => {
                if !ch.server_alive() {
                    self.heal.store(true, Ordering::SeqCst);
                }
                return Err(e);
            }
        };
        let raw = match ch
            .query_rows_background(&session_totals_sql(days, otto_only), true)
            .await
        {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                return Err(otto_core::Error::Upstream(
                    "usage engine parked during budget scan".into(),
                ));
            }
            Err(e) => {
                if !ch.server_alive() {
                    self.heal.store(true, Ordering::SeqCst);
                }
                return Err(e);
            }
        };
        drop(_rollup_guard);
        let rows = Arc::new(decode_rows::<SessionTotals>(raw)?);
        let mut memo = self.totals_cache.lock().await;
        self.remember_totals(&mut memo, key, gen, &rows);
        Ok(rows)
    }

    /// [`Self::session_totals_shared`] for BACKGROUND callers — the budget
    /// sampler and budget gates (S9-303). Never resets ClickHouse's idle
    /// clock, so an always-on agent no longer keeps the server up through the
    /// budget path. Accepted pending spend wakes the sink for delivery before
    /// reading. With no pending spend, a parked server serves its last rollup,
    /// or `None` when there is none (the caller decides whether to fall back).
    /// `None` also on a failed scan.
    pub async fn session_totals_background(
        &self,
        days: u32,
        otto_only: bool,
    ) -> Option<Arc<Vec<SessionTotals>>> {
        // Admission checks must include accepted journal spend even while the
        // server was parked. Delivery wakes without resetting its idle clock.
        if let Err(e) = self.flush_ingestion().await {
            tracing::warn!("usage: budget delivery failed (pending rows retained): {e}");
            return None;
        }
        let ch = self.ch()?;
        if self.pending_legacy.load(Ordering::SeqCst) > 0 {
            // User-enabled admission cannot use a parked stale cache while
            // already accepted hook events are waiting in the legacy writer.
            self.flush_sync
                .flush_and_wait(true, Duration::from_secs(125))
                .await;
            if self.pending_legacy.load(Ordering::SeqCst) > 0 {
                return None;
            }
        }
        let key = (days, otto_only);
        let last = || {
            self.last_totals
                .lock()
                .expect("last totals lock")
                .get(&key)
                .filter(|value| value.day == totals_window_day())
                .map(|value| Arc::clone(&value.rows))
        };
        if ch.is_parked() {
            return last();
        }
        self.flush_sync.flush_and_wait(false, READ_FLUSH_WAIT).await;
        if self.pending_legacy.load(Ordering::SeqCst) > 0 {
            return None;
        }
        let gen = self.usage_generation();
        if let Some(rows) = self.totals_cache.lock().await.get(key, gen) {
            return Some(rows);
        }
        let _flight = self.totals_inflight.lock(&key).await;
        let gen = self.usage_generation();
        if let Some(rows) = self.totals_cache.lock().await.get(key, gen) {
            return Some(rows);
        }
        let _rollup_guard = match self.ensure_rollup_fresh_background(&ch, false).await {
            Ok(Some(g)) => g,
            Ok(None) => return last(),
            Err(e) => {
                tracing::debug!("usage: background rollup refresh failed: {e}");
                return None;
            }
        };
        let raw = match ch
            .query_rows_background(&session_totals_sql(days, otto_only), false)
            .await
        {
            Ok(Some(raw)) => raw,
            // Parked between the check and the query.
            Ok(None) => return last(),
            Err(e) => {
                tracing::debug!("usage: background totals scan failed: {e}");
                return None;
            }
        };
        drop(_rollup_guard);
        match decode_rows::<SessionTotals>(raw) {
            Ok(rows) => {
                let rows = Arc::new(rows);
                let mut memo = self.totals_cache.lock().await;
                self.remember_totals(&mut memo, key, gen, &rows);
                Some(rows)
            }
            Err(e) => {
                tracing::debug!("usage: background totals decode failed: {e}");
                None
            }
        }
    }
}

/// Per-session raw sums over the last `days` (see
/// [`UsageEngine::session_totals`]).
fn session_totals_sql(days: u32, otto_only: bool) -> String {
    format!(
            "SELECT session_id,
                    any(workspace_id) AS workspace_id,
                    any(provider) AS provider,
                    sum(events) AS events,
                    sum(input_tokens) AS input_tokens,
                    sum(output_tokens) AS output_tokens,
                    sum(cache_read_tokens) AS cache_read_tokens,
                    sum(cache_write_tokens) AS cache_write_tokens,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                    round(sum(cost_usd), 6) AS cost_usd,
                    argMax(model, events) AS model,
                    toString(max(last_ts)) AS last_active
             FROM usage_rollup_daily
             WHERE event_date >= today() - {since} {ws}
             GROUP BY session_id",
            since = since(days),
            ws = ws_filter(otto_only)
        )
}

impl UsageEngine {
    /// Fold per-session sums into per-feature buckets using a caller-supplied
    /// `session_id → feature label` classifier. The engine has no view of the
    /// SQLite session metadata that defines a "feature", so the server passes a
    /// closure (mirroring its session-row enrichment). Buckets are returned
    /// sorted by total tokens, then cost. Pricing is untouched — each session's
    /// `cost_usd` is already the per-row sum.
    pub async fn feature_usage(
        &self,
        days: u32,
        otto_only: bool,
        classify: impl Fn(&SessionTotals) -> String,
    ) -> Result<Vec<FeatureUsage>> {
        let totals = self.session_totals_shared(days, otto_only).await?;
        Ok(Self::classify_features(&totals, classify))
    }

    /// Classify exactly the rows from a previously loaded summary.
    pub fn classify_features(
        totals: &[SessionTotals],
        classify: impl Fn(&SessionTotals) -> String,
    ) -> Vec<FeatureUsage> {
        let mut buckets: std::collections::HashMap<String, FeatureUsage> =
            std::collections::HashMap::new();
        for t in totals.iter() {
            let feature = classify(t);
            let b = buckets
                .entry(feature.clone())
                .or_insert_with(|| FeatureUsage {
                    feature,
                    ..Default::default()
                });
            b.events += t.events;
            b.input_tokens += t.input_tokens;
            b.output_tokens += t.output_tokens;
            b.cache_read_tokens += t.cache_read_tokens;
            b.cache_write_tokens += t.cache_write_tokens;
            b.total_tokens += t.total_tokens;
            b.cost_usd += t.cost_usd;
            b.sessions += 1;
        }
        let mut out: Vec<FeatureUsage> = buckets.into_values().collect();
        // Round cost to the same 6 dp the SQL rollups use (sums of rounded
        // per-session values can drift a few ulps).
        for b in &mut out {
            b.cost_usd = (b.cost_usd * 1_000_000.0).round() / 1_000_000.0;
        }
        out.sort_by(|a, b| {
            b.total_tokens
                .cmp(&a.total_tokens)
                .then(b.cost_usd.total_cmp(&a.cost_usd))
        });
        out
    }

    // ── Work-graph attribution + forecast (B1) ───────────────────────────────

    /// `GET /usage/attribution?by=<dim>` — GROUP BY one work-graph dimension over
    /// the last `days`. Returns rows sorted by cost descending, filtering out the
    /// empty-string "not set" key so callers only see attributed work. Returns an
    /// empty vec when the engine is disabled or the column doesn't exist yet
    /// (pre-migration installs that haven't restarted will get empty rows for the
    /// new columns until the migration runs — that's correct and safe).
    pub async fn attribution(
        &self,
        dim: &AttributionDimension,
        days: u32,
    ) -> otto_core::Result<Vec<AttributionRow>> {
        self.attribution_scoped(dim, days, false).await
    }

    /// Match an Otto-only summary when attributing work items.
    pub async fn attribution_scoped(
        &self,
        dim: &AttributionDimension,
        days: u32,
        otto_only: bool,
    ) -> otto_core::Result<Vec<AttributionRow>> {
        let workspace = ws_filter(otto_only);
        let col = dim.column();
        // Guard: the column must be a safe identifier (no injection via the
        // dimension enum — all arms are string literals above).
        let since = since(days);
        // Note: alias `cost_usd` would shadow the column name and trigger
        // NOT_AN_AGGREGATE in ClickHouse's strict alias-resolution mode.
        // Use a distinct alias `cost` and rename client-side via the
        // `AttributionRow.cost_usd` field mapping.
        self.rows(&format!(
            "SELECT {col} AS key,
                    round(sum(cost_usd), 6) AS cost,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS tokens,
                    uniqExact(session_id) AS sessions
             FROM usage_accounted
             WHERE event_date >= today() - {since} {workspace}
               AND {col} != ''
             GROUP BY {col}
             ORDER BY cost DESC, tokens DESC"
        ))
        .await
    }

    /// The model with the most events for `provider` over the last 30 days —
    /// `None` when the engine is down or has no history for it.
    async fn dominant_model(&self, provider: &str) -> Option<String> {
        let ch = self.ch_read().await?;
        let _rollup_guard = self.ensure_rollup_fresh(&ch).await.ok()?;
        let provider = ch_string(provider);
        let rows = ch
            .query_rows(&format!(
                "SELECT model, sum(events) AS n
                 FROM usage_rollup_daily
                 WHERE event_date >= today() - 29
                   AND provider = '{provider}'
                   AND model != ''
                 GROUP BY model
                 ORDER BY n DESC
                 LIMIT 1"
            ))
            .await
            .ok()?;
        rows.first()
            .and_then(|r| r["model"].as_str())
            .filter(|m| !m.is_empty())
            .map(str::to_string)
    }

    /// `POST /usage/forecast` — estimate the cost of a future run from recent
    /// per-run averages. `req.feature` is the usage-kind label ("review",
    /// "product", "agent", …). When `req.est_tokens` is given the projected cost
    /// is priced directly; otherwise it is derived from the average tokens per
    /// session over the last 30 days for the feature + provider pair.
    ///
    /// Returns a [`ForecastResp`] that is always `Ok` — if the engine is down or
    /// has no history the resp carries a "$0 (no data)" basis string.
    pub async fn forecast(&self, req: &ForecastReq) -> ForecastResp {
        // Price a caller-supplied token estimate directly (most actionable path).
        if let Some(est) = req.est_tokens.filter(|&t| t > 0) {
            // Split evenly between input / output for pricing (conservative).
            let half = est / 2;
            // Price by the provider's dominant recent MODEL: the rate card is
            // keyed by model id, and a bare provider name ("claude") matched
            // nothing, so every forecast used the flagship fallback rate.
            let model = self
                .dominant_model(&req.provider)
                .await
                .unwrap_or_else(|| req.provider.clone());
            let cost = crate::pricing::estimate_cost(&model, half, half, 0, 0);
            return ForecastResp {
                projected_cost_usd: cost,
                basis: format!(
                    "priced {est} estimated tokens ({half} in / {half} out) at {model} rates"
                ),
            };
        }

        // No explicit token count — derive from recent-run averages for this
        // feature + provider pair over the last 30 days. We query the per-session
        // totals and compute the average cost per session for matching sessions.
        let Some(ch) = self.ch_read().await else {
            return ForecastResp {
                projected_cost_usd: 0.0,
                basis: "usage engine not available".into(),
            };
        };

        // We need to join with the SQLite session metadata to know a session's
        // feature label — but the engine has no SQLite access. Instead we use
        // the `origin` dimension (stamped by the runner) as a proxy. "review" →
        // origin="review"; "product" → "product"; plain sessions → "manual".
        // This is best-effort: un-attributed sessions return the "no data" path.
        let feature = ch_string(&req.feature);
        let provider = ch_string(&req.provider);

        // Per-session totals subquery — one row per session_id, all within the
        // last 30 days, matching origin + provider. The outer query averages them.
        // Uses explicit column aliases that don't collide with column names.
        let inner_sql = format!(
            "SELECT session_id,
                    round(sum(cost_usd), 6) AS sess_cost,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS sess_tokens
             FROM usage_accounted
             WHERE event_date >= today() - 29
               AND origin = '{feature}'
               AND provider = '{provider}'
             GROUP BY session_id
             HAVING count() > 0"
        );
        let agg_sql = format!(
            "SELECT count() AS n,
                    avg(sess_cost) AS mean_cost,
                    avg(sess_tokens) AS mean_tokens
             FROM ({inner_sql}) AS s"
        );

        let rows: Vec<serde_json::Value> = match ch.query_rows(&agg_sql).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("usage: forecast query failed: {e}");
                return ForecastResp {
                    projected_cost_usd: 0.0,
                    basis: "forecast query failed".into(),
                };
            }
        };

        let row = rows.first();
        let n = row.and_then(|r| r["n"].as_u64()).unwrap_or(0);
        let mean_cost = row.and_then(|r| r["mean_cost"].as_f64()).unwrap_or(0.0);
        let mean_tokens = row.and_then(|r| r["mean_tokens"].as_f64()).unwrap_or(0.0);

        if n == 0 || mean_cost == 0.0 {
            return ForecastResp {
                projected_cost_usd: 0.0,
                basis: format!(
                    "no recent {feature}/{provider} runs in the last 30 days to base a forecast on"
                ),
            };
        }

        let cost = (mean_cost * 1_000_000.0).round() / 1_000_000.0;
        ForecastResp {
            projected_cost_usd: cost,
            basis: format!(
                "average of {n} {feature}/{provider} sessions over last 30d \
                 (mean {:.0} tokens, mean ${:.4} each)",
                mean_tokens, mean_cost
            ),
        }
    }

    /// Token/cost totals for a single `session_id`, optionally bounded to events
    /// at or after `since`. Returns `None` when usage tracking is off or the
    /// session has no recorded events in the window yet, so callers can leave the
    /// fields null without crashing. Used to backfill per-run token columns once
    /// an agent turn finishes (see swarm runs).
    ///
    /// `since` matters because swarm sessions are REUSED across turns: without a
    /// lower bound this sums the session's LIFETIME usage, so a later run's
    /// backfill would (wrongly) be run1+run2+…. Passing the current turn's start
    /// bounds it to just this turn (one turn per agent at a time + sequential
    /// reuse means `ts >= since` cleanly isolates the turn).
    pub async fn session_totals_for(
        &self,
        session_id: &str,
        since: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Option<SessionTotals> {
        self.session_totals_for_with(session_id, since, false).await
    }

    /// [`Self::session_totals_for`] for BACKGROUND work — a swarm turn's cost
    /// at turn end (S9-303). Exact: the writer flushes this turn's buffered
    /// rows first and the read waits for that (it used to race the flush it
    /// requested, so turns shorter than the interval recorded `None`). It may
    /// restart a parked server for the flush + query, but never resets the
    /// idle clock, so autonomous turns no longer keep ClickHouse up.
    pub async fn session_totals_for_background(
        &self,
        session_id: &str,
        since: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Option<SessionTotals> {
        self.session_totals_for_with(session_id, since, true).await
    }

    async fn session_totals_for_with(
        &self,
        session_id: &str,
        since: Option<chrono::DateTime<chrono::Utc>>,
        background: bool,
    ) -> Option<SessionTotals> {
        let cacheable = !background && since.is_none();
        if cacheable
            && self.available()
            && !self.has_pending_outbox()
            && self.pending_legacy.load(Ordering::SeqCst) == 0
        {
            let gen = self.usage_generation();
            if let Some((cached_gen, cached)) = self
                .session_usage_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(session_id)
                .cloned()
            {
                if cached_gen == gen {
                    return cached;
                }
            }
        }
        // session ids are ULIDs, but escape defensively for the embedded query.
        let sid = ch_string(session_id);
        let sql = if let Some(t) = since {
            // `ts` is a DateTime64(3); a `'YYYY-MM-DD HH:MM:SS.mmm'` literal compares
            // correctly against it. Also emit a conservative `event_date` lower bound
            // (-1 day for UTC/local offset) so ClickHouse prunes older monthly partitions.
            // Sub-day `since` precision requires raw `usage_accounted`.
            let date = (t - chrono::Duration::days(1)).format("%Y-%m-%d");
            let since_clause = format!(
                " AND event_date >= toDate('{date}') AND ts >= toDateTime64('{}', 3, 'UTC')",
                t.format("%Y-%m-%d %H:%M:%S%.3f")
            );
            format!(
                "SELECT '{sid}' AS session_id,
                        any(workspace_id) AS workspace_id,
                        any(provider) AS provider,
                        count() AS events,
                        sum(input_tokens) AS input_tokens,
                        sum(output_tokens) AS output_tokens,
                        sum(cache_read_tokens) AS cache_read_tokens,
                        sum(cache_write_tokens) AS cache_write_tokens,
                        sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                        round(sum(cost_usd), 6) AS cost_usd
                 FROM usage_accounted
                 WHERE session_id = '{sid}'{since_clause}"
            )
        } else {
            format!(
                "SELECT '{sid}' AS session_id,
                        any(workspace_id) AS workspace_id,
                        any(provider) AS provider,
                        sum(events) AS events,
                        sum(input_tokens) AS input_tokens,
                        sum(output_tokens) AS output_tokens,
                        sum(cache_read_tokens) AS cache_read_tokens,
                        sum(cache_write_tokens) AS cache_write_tokens,
                        sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                        round(sum(cost_usd), 6) AS cost_usd
                 FROM usage_rollup_daily
                 WHERE session_id = '{sid}'"
            )
        };
        if cacheable {
            let ch = self.ch_read().await?;
            let gen = self.usage_generation();
            if let Some((cached_gen, cached)) = self
                .session_usage_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(session_id)
                .cloned()
            {
                if cached_gen == gen {
                    return cached;
                }
            }
            let _rollup_guard = self.ensure_rollup_fresh(&ch).await.ok()?;
            let rows: Vec<SessionTotals> = ch.query_typed(&sql).await.ok()?;
            drop(_rollup_guard);
            let result = rows.into_iter().find(|t| t.events > 0);
            let mut cache = self
                .session_usage_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if cache.len() >= SESSION_USAGE_CACHE_MAX && !cache.contains_key(session_id) {
                cache.clear();
            }
            cache.insert(session_id.to_string(), (gen, result.clone()));
            return result;
        }
        let rows: Vec<SessionTotals> = if background {
            let ch = self.ch()?;
            if self.pending_legacy.load(Ordering::SeqCst) > 0 {
                self.flush_sync.flush_and_wait(true, READ_FLUSH_WAIT).await;
            }
            let _rollup_guard = if since.is_none() {
                Some(
                    self.ensure_rollup_fresh_background(&ch, true)
                        .await
                        .ok()??,
                )
            } else {
                None
            };
            decode_rows(ch.query_rows_background(&sql, true).await.ok()??).ok()?
        } else {
            self.rows(&sql).await.ok()?
        };
        // The aggregate always yields exactly one row; treat zero events as
        // "no usage yet" so the caller writes null rather than a misleading 0.
        rows.into_iter().find(|t| t.events > 0)
    }

    /// Lifetime totals for a caller-scoped set of sessions. Missing IDs stay
    /// absent (rather than manufacturing a zero), and no dashboard date/row
    /// limit changes the meaning of a work item's accumulated cost.
    pub async fn session_totals_for_ids(
        &self,
        session_ids: &[String],
    ) -> Option<Vec<SessionTotals>> {
        if session_ids.is_empty() {
            return Some(Vec::new());
        }
        if session_ids.len() > 500 {
            return None;
        }
        let ids = session_ids
            .iter()
            .map(|id| format!("'{}'", ch_string(id)))
            .collect::<Vec<_>>()
            .join(",");
        self.rollup_rows(&format!(
            "SELECT session_id, any(workspace_id) AS workspace_id, any(provider) AS provider,
                sum(events) AS events, sum(input_tokens) AS input_tokens,
                sum(output_tokens) AS output_tokens, sum(cache_read_tokens) AS cache_read_tokens,
                sum(cache_write_tokens) AS cache_write_tokens,
                sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                round(sum(cost_usd), 6) AS cost_usd
             FROM usage_rollup_daily WHERE session_id IN ({ids}) GROUP BY session_id"
        ))
        .await
        .ok()
    }

    /// Full dashboard payload for the window. `otto_only` excludes externally
    /// recorded (non-Otto) sessions.
    ///
    /// The five rollups (provider, daily, session, model, day×model) run as one
    /// all-or-nothing [`ClickHouse::query_batch`] against the persistent
    /// server; any failure is returned as an error.
    pub async fn summary(&self, days: u32, otto_only: bool) -> Result<UsageSummary> {
        self.summary_scoped(days, otto_only, UsageScope::All).await
    }

    /// Zero-IO check for whether either the legacy event writer or the durable
    /// ingestion outbox currently holds undelivered usage events.
    pub(crate) fn has_pending_outbox(&self) -> bool {
        self.pending_legacy.load(Ordering::SeqCst) > 0 || self.has_pending_ingestion()
    }

    /// [`Self::summary`] narrowed to `scope`. A ClickHouse failure is an
    /// retryable error. Only explicitly disabled recording yields an empty
    /// summary when no engine is available.
    pub async fn summary_scoped(
        &self,
        days: u32,
        otto_only: bool,
        scope: UsageScope<'_>,
    ) -> Result<UsageSummary> {
        self.summary_with_totals(days, otto_only, scope)
            .await
            .map(|(summary, _)| summary)
    }

    /// Return the complete scoped set with the summary for feature attribution.
    pub async fn summary_with_totals(
        &self,
        days: u32,
        otto_only: bool,
        scope: UsageScope<'_>,
    ) -> Result<(UsageSummary, Arc<Vec<SessionTotals>>)> {
        let cache_key = SummaryCacheKey::from_scope(days, otto_only, scope);
        let day = totals_window_day();
        // Fast-path cache check BEFORE `ch_read()`: when no new events are
        // pending in either outbox, a cache hit avoids flushing SQLite/writer
        // and avoids waking an idle-stopped ClickHouse (<1 ms vs 50-2000 ms).
        if self.available() && !self.has_pending_outbox() {
            let gen = self.usage_generation();
            if let Some(cached) = self
                .summary_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&cache_key, gen, day)
            {
                return Ok(cached);
            }
        }

        let Some(ch) = self.dashboard_read().await? else {
            return Ok((
                UsageSummary {
                    days,
                    by_kind: Vec::new(),
                    scope: scope.label().to_string(),
                    ..Default::default()
                },
                Arc::new(Vec::new()),
            ));
        };

        let gen = self.usage_generation();
        if let Some(cached) = self
            .summary_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&cache_key, gen, day)
        {
            return Ok(cached);
        }

        let ws = format!("{} {}", ws_filter(otto_only), scope.filter());
        let since = since(days);

        // Every session of a scoped (non-root) read: its own sessions only, so
        // the list is bounded; the count and the top sessions come from it.
        let q_sessions = format!(
            "SELECT session_id,
                    any(workspace_id) AS workspace_id,
                    any(provider) AS provider,
                    argMax(model, events) AS model,
                    sum(events) AS events,
                    sum(input_tokens) AS input_tokens,
                    sum(output_tokens) AS output_tokens,
                    sum(cache_read_tokens) AS cache_read_tokens,
                    sum(cache_write_tokens) AS cache_write_tokens,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                    round(sum(cost_usd), 6) AS cost_usd,
                    toString(max(last_ts)) AS last_active
             FROM usage_rollup_daily
             WHERE event_date >= today() - {since} {ws}
             GROUP BY session_id"
        );

        // ONE grouped scan (day × provider × model, with event counts) feeds
        // the provider, daily, model and day×model rollups — they are pure
        // re-aggregations of it, done in Rust (`summary_rollups`). With the
        // per-session totals that is 2 scans per summary instead of 5.
        let q_daily_models = grouped_sql(&format!("event_date >= today() - {since} {ws}"));

        // All-or-nothing: a failed read is an error, never zero totals (U1).
        // Root scope (R4): the per-session totals are the memoised,
        // single-flight `session_totals` rollup — the same scan the by-kind
        // breakdown and budgets reuse — so a summary is 2 scans in total.
        // Each branch holds its own shared rollup read guard (no re-entrant
        // RwLock read across `session_totals_shared_on`).
        let (totals, grouped): (Arc<Vec<SessionTotals>>, Vec<DayModelRow>) =
            if matches!(scope, UsageScope::All) {
                tokio::try_join!(self.session_totals_shared_on(&ch, days, otto_only), async {
                    let _g = self.ensure_rollup_fresh(&ch).await?;
                    ch.query_scoped::<DayModelRow>(&q_daily_models, scope.external_ids())
                        .await
                })
            } else {
                let _g = self.ensure_rollup_fresh(&ch).await?;
                tokio::try_join!(
                    ch.query_scoped::<SessionTotals>(&q_sessions, scope.external_ids()),
                    ch.query_scoped::<DayModelRow>(&q_daily_models, scope.external_ids())
                )
                .map(|(sessions, grouped)| (Arc::new(sessions), grouped))
            }
            .map_err(|e| {
                tracing::warn!("usage: summary batch failed: {e}");
                e
            })?;

        let sessions = top_sessions(&totals, SESSION_LIMIT as usize);
        let session_count = totals
            .iter()
            .filter(|t| has_usage(t.total_tokens, t.cost_usd))
            .count() as u64;
        let (providers, daily, models, daily_models) = summary_rollups(grouped);

        let total_events: u64 = providers.iter().map(|p| p.events).sum();
        let total_input_tokens: u64 = providers.iter().map(|p| p.input_tokens).sum();
        let total_output_tokens: u64 = providers.iter().map(|p| p.output_tokens).sum();
        let total_cache_read_tokens: u64 = providers.iter().map(|p| p.cache_read_tokens).sum();
        let total_cache_write_tokens: u64 = providers.iter().map(|p| p.cache_write_tokens).sum();
        let total_tokens: u64 = providers.iter().map(|p| p.total_tokens).sum();
        let total_cost_usd = round6(providers.iter().map(|p| p.cost_usd).sum());

        let summary = UsageSummary {
            days,
            total_events,
            total_input_tokens,
            total_output_tokens,
            total_cache_read_tokens,
            total_cache_write_tokens,
            total_tokens,
            total_cost_usd,
            providers,
            daily,
            sessions,
            session_count,
            unmetered_session_count: 0,
            // Per-feature rollup needs SQLite session metadata to classify, so
            // the server fills this in from the same scoped totals.
            by_kind: Vec::new(),
            models,
            daily_models,
            scope: scope.label().to_string(),
        };
        self.summary_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .put(cache_key, gen, day, (summary.clone(), Arc::clone(&totals)));
        Ok((summary, totals))
    }

    /// The ccusage-style report over the window: daily, monthly, per-model,
    /// per-(day, model) and per-session tables. Errors propagate (no zeros).
    /// Sessions are raw; the server enriches titles/kinds like the summary's.
    /// Full shape (the export's): every table, up to REPORT_SESSION_LIMIT
    /// sessions — see [`Self::report_with`] for the page's slimmer read.
    pub async fn report(
        &self,
        days: u32,
        otto_only: bool,
        scope: UsageScope<'_>,
    ) -> Result<UsageReport> {
        self.report_with(days, otto_only, scope, ReportOptions::default())
            .await
    }

    /// [`Self::report`] with the session cap / `daily_models` opt-in (R3).
    /// TWO scans: the summary's single `(day, provider, model)` grouped scan
    /// (daily, monthly, models and day×model are re-aggregations of it, done
    /// in Rust) plus the capped per-session leaderboard.
    pub async fn report_with(
        &self,
        days: u32,
        otto_only: bool,
        scope: UsageScope<'_>,
        opts: ReportOptions,
    ) -> Result<UsageReport> {
        self.report_snapshot(days, otto_only, scope, opts, false, 0)
            .await
            .map(|(report, _)| report)
    }

    /// Fetch all session IDs only for the opt-in activity history. The set of
    /// measured sessions and the leaderboard must come from the same query.
    pub async fn report_snapshot(
        &self,
        days: u32,
        otto_only: bool,
        scope: UsageScope<'_>,
        opts: ReportOptions,
        history: bool,
        offset: u32,
    ) -> Result<(UsageReport, Vec<SessionTotals>)> {
        let generated_at = chrono::Utc::now().to_rfc3339();
        let mut report = UsageReport {
            days,
            generated_at,
            priced_as_of: crate::PRICED_AS_OF.to_string(),
            scope: scope.label().to_string(),
            otto_only,
            ..Default::default()
        };
        let Some(ch) = self.dashboard_read().await? else {
            return Ok((report, vec![]));
        };
        let _rollup_guard = self.ensure_rollup_fresh(&ch).await?;
        let since = since(days);
        let cond = format!(
            "event_date >= today() - {since} {} {}",
            ws_filter(otto_only),
            scope.filter()
        );
        let limit = opts.sessions_limit.clamp(1, crate::REPORT_SESSION_LIMIT);
        let cap = if history {
            String::new()
        } else {
            format!("HAVING total_tokens > 0 OR round(sum(cost_usd), 6) > 0
                     ORDER BY total_tokens DESC, sum(events) DESC, session_id ASC LIMIT {limit} OFFSET {offset}")
        };
        let q_sessions = format!(
            "SELECT session_id,
                    any(workspace_id) AS workspace_id,
                    any(provider) AS provider,
                    argMax(model, events) AS model,
                    sum(events) AS events,
                    sum(input_tokens) AS input_tokens,
                    sum(output_tokens) AS output_tokens,
                    sum(cache_read_tokens) AS cache_read_tokens,
                    sum(cache_write_tokens) AS cache_write_tokens,
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                    round(sum(cost_usd), 6) AS cost_usd,
                    toString(max(last_ts)) AS last_active
             FROM usage_rollup_daily WHERE {cond}
             GROUP BY session_id
             {cap}"
        );
        let q_grouped = grouped_sql(&cond);
        let (grouped, sessions) = tokio::try_join!(
            ch.query_scoped::<DayModelRow>(&q_grouped, scope.external_ids()),
            ch.query_scoped::<SessionTotals>(&q_sessions, scope.external_ids())
        )?;
        report.sessions = session_page(
            &sessions,
            limit as usize,
            if history { offset as usize } else { 0 },
        );
        report.monthly = monthly_rollup(&grouped);
        let (_, daily, models, daily_models) = summary_rollups(grouped);
        report.daily = daily;
        report.models = models;
        if opts.daily_models {
            report.daily_models = daily_models;
        }
        for d in &report.daily {
            report.totals.add(&TokenTotals {
                input_tokens: d.input_tokens,
                output_tokens: d.output_tokens,
                cache_read_tokens: d.cache_read_tokens,
                cache_write_tokens: d.cache_write_tokens,
                total_tokens: d.total_tokens,
                cost_usd: d.cost_usd,
            });
        }
        report.totals.cost_usd = round6(report.totals.cost_usd);
        Ok((report, sessions))
    }

    /// `POST /usage/ccusage-check`: run ccusage over the last `days` (local
    /// dates, today inclusive) and compare it with our rows for the same days.
    /// Never fails — problems come back as `ran=false` + `error`.
    pub async fn ccusage_check(&self, days: u32) -> crate::types::CcusageCheck {
        use crate::ccusage;
        let days = days.clamp(1, 90);
        let today = chrono::Local::now().date_naive();
        let since = (today - chrono::Duration::days(i64::from(days) - 1)).to_string();
        let until = today.to_string();
        let args = ccusage::args(&since, &until);
        let mut out = crate::types::CcusageCheck {
            command: format!("npx {}", args.join(" ")),
            since: since.clone(),
            until: until.clone(),
            ..Default::default()
        };
        let ours = match self.daily_model_range(&since, &until).await {
            Ok(rows) => rows,
            Err(e) => {
                out.error = Some(format!("could not read Otto's usage: {e}"));
                return out;
            }
        };
        let Some(npx) = ccusage::find_npx() else {
            out.error = Some("npx was not found (install Node.js to run ccusage)".into());
            return out;
        };
        let started = std::time::Instant::now();
        let result = ccusage::run(&npx, &args).await;
        out.duration_ms = started.elapsed().as_millis() as u64;
        let theirs = match result {
            Ok(v) => ccusage::parse_daily(&v),
            Err(e) => {
                out.error = Some(e);
                return out;
            }
        };
        let d = ccusage::diff(&ours, &theirs);
        out.ran = true;
        out.rows = d.rows;
        out.daily = d.daily;
        out.totals_ours = d.totals_ours;
        out.totals_theirs = d.totals_theirs;
        out
    }

    /// Token totals per (day, provider, model) between two inclusive
    /// `YYYY-MM-DD` dates, every session included (external too) — the
    /// "ours" side of the ccusage cross-check.
    pub async fn daily_model_range(
        &self,
        since: &str,
        until: &str,
    ) -> Result<Vec<DailyModelUsage>> {
        let Some(ch) = self.ch_read().await else {
            return Err(otto_core::Error::Upstream("usage engine offline".into()));
        };
        let _rollup_guard = self.ensure_rollup_fresh(&ch).await?;
        let cond = format!(
            "event_date BETWEEN toDate('{}') AND toDate('{}')",
            ch_string(since),
            ch_string(until)
        );
        ch.query_typed(&daily_models_sql(&cond)).await
    }

    /// System-metrics time series for the last `minutes`: the stored rows
    /// plus the not-yet-flushed tail from memory (same `ts` text shape as
    /// ClickHouse's `toString(DateTime64(3))` in local time). Reading also
    /// keeps the sampler awake (see [`Self::sampler_wanted`]).
    pub async fn metrics(&self, minutes: u32) -> Result<Vec<MetricPoint>> {
        self.last_metrics_read.store(unix_now(), Ordering::Relaxed);
        let minutes = minutes.max(1);
        // Partition + primary-key pruning on `(metric_date, ts)`; +1 day covers
        // UTC/local timezone boundaries.
        let days_back = minutes.div_ceil(1440) + 1;
        let mut out: Vec<MetricPoint> = self
            .rows(&format!(
                "SELECT toString(ts) AS ts, cpu_pct, mem_used_mb, mem_total_mb, mem_pct,
                    load_avg_1, process_rss_mb, process_cpu_pct, active_sessions
             FROM system_metrics
             WHERE metric_date >= today() - {days_back}
               AND ts >= now() - INTERVAL {minutes} MINUTE
             ORDER BY ts"
            ))
            .await?;
        let cutoff = chrono::Utc::now() - chrono::Duration::minutes(i64::from(minutes));
        let b = self.metrics_buf.lock().expect("metrics buf lock");
        out.extend(
            b.rows
                .iter()
                .filter(|(ts, _)| *ts >= cutoff)
                .map(|(ts, m)| MetricPoint {
                    ts: ts
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S%.3f")
                        .to_string(),
                    cpu_pct: m.cpu_pct,
                    mem_used_mb: m.mem_used_mb,
                    mem_total_mb: m.mem_total_mb,
                    mem_pct: m.mem_pct,
                    load_avg_1: m.load_avg_1,
                    process_rss_mb: m.process_rss_mb,
                    process_cpu_pct: m.process_cpu_pct,
                    active_sessions: m.active_sessions,
                }),
        );
        Ok(out)
    }

    /// The transcript tailer reports whether it is ingesting, retrying an
    /// unavailable journal, or stopped on a corrupt checkpoint.
    pub fn set_tailer_status(&self, status: crate::types::TailerStatus) {
        *self.tailer_status.lock().unwrap_or_else(|e| e.into_inner()) = Some(status);
    }

    fn tailer_status(&self) -> Option<crate::types::TailerStatus> {
        self.tailer_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Engine + ClickHouse status for the settings/wizard panel.
    pub async fn status(&self) -> UsageStatus {
        let cfg = self.config();
        let (ch, bin_path) = {
            let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
            (inner.ch.clone(), inner.bin_path.clone())
        };
        let binary = bin_path.map(|p| p.display().to_string());
        let data_dir = self.data_dir.join("clickhouse").display().to_string();
        let outage_since = self.recovery.outage_since();
        let journal_fill = self.journal_fill().await;

        if let Some(ch) = ch {
            let version = {
                let cached = self
                    .version_cache
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                match cached {
                    Some(v) => Some(v),
                    None => {
                        let v = ch.version().await.ok().filter(|s| !s.is_empty());
                        if let Some(ref v) = v {
                            *self.version_cache.lock().unwrap_or_else(|p| p.into_inner()) =
                                Some(v.clone());
                        }
                        v
                    }
                }
            };
            // Instant metadata read from active parts instead of scanning
            // `usage_accounted FINAL` and `system_metrics`.
            let counts = ch
                .query_rows(
                    "SELECT sumIf(rows, table IN ('usage_events', 'usage_events_durable')) AS u, \
                            sumIf(rows, table = 'system_metrics') AS m \
                     FROM system.parts \
                     WHERE active AND database = currentDatabase()",
                )
                .await
                .ok()
                .and_then(|r| r.into_iter().next());
            let count_of = |k: &str| {
                counts
                    .as_ref()
                    .and_then(|v| v.get(k))
                    .and_then(json_u64)
                    .unwrap_or(0)
            };
            let usage_rows = count_of("u");
            let buffered = self
                .metrics_buf
                .lock()
                .expect("metrics buf lock")
                .rows
                .len() as u64;
            let metric_rows = count_of("m") + buffered;
            let disk_bytes = self.disk_bytes(&ch).await;
            UsageStatus {
                available: true,
                enabled: cfg.enabled,
                binary,
                version,
                data_dir,
                retention_days: cfg.retention_days,
                retain_session_titles: cfg.retain_session_titles,
                metrics_interval_secs: cfg.metrics_interval_secs,
                usage_rows,
                metric_rows,
                disk_bytes,
                priced_as_of: crate::PRICED_AS_OF.to_string(),
                tailer: self.tailer_status(),
                outage_since,
                journal_fill,
            }
        } else {
            UsageStatus {
                available: false,
                enabled: cfg.enabled,
                binary,
                version: None,
                data_dir,
                retention_days: cfg.retention_days,
                retain_session_titles: cfg.retain_session_titles,
                metrics_interval_secs: cfg.metrics_interval_secs,
                usage_rows: 0,
                metric_rows: 0,
                disk_bytes: 0,
                priced_as_of: crate::PRICED_AS_OF.to_string(),
                tailer: self.tailer_status(),
                outage_since,
                journal_fill,
            }
        }
    }

    // ── Internal helpers ──────────────────────────────────────────────────────

    /// [`UsageStatus::journal_fill`]: pending outbox rows over the cap, when
    /// the journal is open (status never opens it).
    async fn journal_fill(&self) -> Option<f64> {
        let pending = self.ingestion.get()?.pending_count().await.ok()?;
        Some(journal_fill_ratio(pending))
    }

    /// On-disk size of the store, cached for [`DISK_SIZE_TTL`] (U2). Read from
    /// `system.parts` (active + outdated parts); the recursive directory walk
    /// is only the fallback and runs on a blocking thread, never on a tokio
    /// worker (the dir once held tens of thousands of parts).
    async fn disk_bytes(&self, ch: &ClickHouse) -> u64 {
        if let Some((at, bytes)) = *self.disk_cache.lock().expect("disk cache lock") {
            if at.elapsed() < DISK_SIZE_TTL {
                return bytes;
            }
        }
        let from_parts = ch
            .query_rows("SELECT sum(bytes_on_disk) AS n FROM system.parts")
            .await
            .ok()
            .and_then(|r| r.into_iter().next())
            .and_then(|v| v.get("n").and_then(json_u64))
            .filter(|n| *n > 0);
        let bytes = match from_parts {
            Some(n) => n,
            None => {
                let dir = ch.data_dir().to_path_buf();
                tokio::task::spawn_blocking(move || dir_size(&dir))
                    .await
                    .unwrap_or(0)
            }
        };
        *self.disk_cache.lock().expect("disk cache lock") =
            Some((std::time::Instant::now(), bytes));
        bytes
    }

    /// Run a query and deserialize each row directly into `T`.
    async fn rows<T: serde::de::DeserializeOwned>(&self, sql: &str) -> Result<Vec<T>> {
        let Some(ch) = self.ch_read().await else {
            return Ok(Vec::new());
        };
        ch.query_typed(sql).await
    }
}

/// Background task: drains the event channel, batching inserts on a timer or
/// when the buffer fills. Exits when the channel closes (engine reinit/drop).
/// `heal` is raised when a flush fails against a dead server child, so the
/// engine's watcher restarts it. Failed flushes RETAIN their events (bounded)
/// for the next tick; what's still unflushed when the reinit ends this writer
/// is lost — a bounded, logged loss instead of the old drop-every-batch.
/// Repartition any usage table whose live definition has no `PARTITION BY`
/// (schema drift: `CREATE TABLE IF NOT EXISTS` never upgrades a table). Copy
/// → verify row counts → atomic `EXCHANGE` → drop the old data. Idempotent
/// (detected from `system.tables`, so it runs once) and non-fatal: on any
/// error the original table stays as it was and the next start retries.
async fn ensure_partitioned(ch: &ClickHouse, retention_days: u32) {
    for (table, date_col, order_by) in schema::PARTITIONED_TABLES {
        let key = match ch.query_rows(&schema::partition_key_sql(table)).await {
            Ok(rows) => rows
                .first()
                .and_then(|r| r.get("partition_key"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            Err(e) => {
                tracing::warn!("usage: partition check of {table} failed (non-fatal): {e}");
                continue;
            }
        };
        if key.as_deref().is_none_or(|k| !k.is_empty()) {
            continue; // partitioned already (or no such table)
        }
        tracing::info!("usage: repartitioning {table} by month (one-time)");
        let copy = schema::repartition_sql(table, date_col, order_by, retention_days);
        if let Err(e) = ch.exec(&copy).await {
            tracing::warn!("usage: repartition copy of {table} failed (non-fatal): {e}");
            let _ = ch
                .exec(&format!("DROP TABLE IF EXISTS {table}_repart SYNC"))
                .await;
            continue;
        }
        let count = |t: String| async move {
            ch.query_rows(&format!("SELECT count() AS n FROM {t}"))
                .await
                .ok()
                .and_then(|r| r.first().and_then(|v| v.get("n")).map(|n| n.to_string()))
        };
        let (old_n, new_n) = (
            count(table.to_string()).await,
            count(format!("{table}_repart")).await,
        );
        if old_n.is_none() || old_n != new_n {
            tracing::warn!(
                "usage: repartition of {table} aborted — row counts differ ({old_n:?} vs {new_n:?})"
            );
            let _ = ch
                .exec(&format!("DROP TABLE IF EXISTS {table}_repart SYNC"))
                .await;
            continue;
        }
        match ch.exec(&schema::swap_sql(table)).await {
            Ok(()) => tracing::info!(
                "usage: {table} repartitioned ({} rows)",
                old_n.unwrap_or_default()
            ),
            Err(e) => tracing::warn!("usage: repartition swap of {table} failed (non-fatal): {e}"),
        }
    }
}

/// Idle-stop loop (R1d): every IDLE_CHECK_EVERY, park the server if it served
/// nothing for the configured window. Weak, so a replaced/dropped handle ends
/// the task; the handle restarts itself on the next request.
fn spawn_idle_stopper(
    ch: Weak<ClickHouse>,
    idle_secs: Arc<AtomicU64>,
    changed: Arc<tokio::sync::Notify>,
) {
    tokio::spawn(async move {
        loop {
            let secs = idle_secs.load(Ordering::Relaxed);
            let every = if secs == 0 {
                IDLE_CHECK_EVERY
            } else {
                IDLE_CHECK_EVERY.min(Duration::from_secs(secs))
            };
            tokio::select! {
                _ = tokio::time::sleep(every) => {}
                // A new window applies now, not after the old sleep.
                _ = changed.notified() => continue,
            }
            let Some(ch) = ch.upgrade() else { break };
            // The same tick bounds the server's console log (a runaway error
            // loop once wrote gigabytes into it during one run).
            let rot = ch.clone();
            let _ = tokio::task::spawn_blocking(move || rot.rotate_console_log()).await;
            let secs = idle_secs.load(Ordering::Relaxed);
            if secs > 0 {
                ch.maybe_park(Duration::from_secs(secs)).await;
            }
        }
    });
}

fn spawn_writer(
    ch: Arc<ClickHouse>,
    mut rx: mpsc::UnboundedReceiver<UsageEvent>,
    heal: Arc<HealSignal>,
    usage_gen: Arc<AtomicU64>,
    sync: Arc<FlushSync>,
    pending: Arc<AtomicU64>,
    dirty_rollup_dates: Arc<std::sync::Mutex<RollupDirtyState>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut w = WriterBuf::default();
        // The flush timer is armed only while events are buffered (from the
        // first one): an idle daemon has no periodic wake-up at all.
        let mut deadline: Option<tokio::time::Instant> = None;
        // Buffer size that triggers the next size-based flush. After a flush
        // that deferred (parked) or failed it moves FLUSH_BATCH past the
        // current size (S9-301): a held buffer is retried on the timer, a read
        // or the wake hook — never once per received event.
        let mut size_trigger = FLUSH_BATCH;
        loop {
            let tick = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending().await,
                }
            };
            let outcome = tokio::select! {
                maybe = rx.recv() => match maybe {
                    Some(ev) => {
                        w.push(ev);
                        if w.buf.len() < size_trigger {
                            deadline.get_or_insert_with(|| {
                                tokio::time::Instant::now() + FLUSH_INTERVAL
                            });
                            continue;
                        }
                        flush_tracked(&ch, &mut w, &heal, &usage_gen, false, &pending, &dirty_rollup_dates).await
                    }
                    None => {
                        let wake = !sync.skip_wake_on_close.load(Ordering::Acquire);
                        // Final flush (reinit / shutdown): never wake an
                        // idle-stopped server during daemon shutdown just to
                        // flush buffered legacy rows.
                        if wake || (!ch.is_parked() && ch.server_alive()) {
                            flush_tracked(
                                &ch,
                                &mut w,
                                &heal,
                                &usage_gen,
                                wake,
                                &pending,
                                &dirty_rollup_dates,
                            )
                            .await;
                        }
                        break;
                    }
                },
                // A read (or a lazy restart) wants fresh rows now.
                _ = sync.notify.notified() => {
                    let (target, wake) = sync.take();
                    // Events recorded before the request are already queued:
                    // take them too, so the ack covers them.
                    while let Ok(ev) = rx.try_recv() {
                        w.push(ev);
                    }
                    let outcome = flush_tracked(&ch, &mut w, &heal, &usage_gen, wake, &pending, &dirty_rollup_dates).await;
                    sync.ack(target);
                    outcome
                }
                _ = tick => flush_tracked(&ch, &mut w, &heal, &usage_gen, false, &pending, &dirty_rollup_dates).await,
            };
            size_trigger = match outcome {
                FlushOutcome::Written => FLUSH_BATCH,
                FlushOutcome::Held => w.buf.len() + FLUSH_BATCH,
            };
            deadline = match (w.buf.is_empty(), deadline) {
                (true, _) => None,
                // A failed / deferred flush keeps its events: retry a full
                // interval later.
                (false, Some(d)) if d > tokio::time::Instant::now() => Some(d),
                (false, _) => Some(tokio::time::Instant::now() + FLUSH_INTERVAL),
            };
        }
    })
}

async fn flush_tracked(
    ch: &Arc<ClickHouse>,
    w: &mut WriterBuf,
    heal: &HealSignal,
    generation: &AtomicU64,
    wake: bool,
    pending: &AtomicU64,
    dirty_rollup_dates: &std::sync::Mutex<RollupDirtyState>,
) -> FlushOutcome {
    let before = w.buf.len();
    let outcome = flush(ch, w, heal, generation, wake, dirty_rollup_dates).await;
    let removed = before.saturating_sub(w.buf.len()) as u64;
    let _ = pending.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
        Some(n.saturating_sub(removed))
    });
    outcome
}

/// Whether one writer flush emptied the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlushOutcome {
    /// Written (or nothing to write).
    Written,
    /// Kept buffered: deferred for a parked server, or the insert failed.
    Held,
}

/// The writer's buffered events plus when the oldest arrived (the MAX_DEFER
/// clock while the server is parked).
#[derive(Default)]
struct WriterBuf {
    buf: Vec<UsageEvent>,
    since: Option<std::time::Instant>,
}

impl WriterBuf {
    fn push(&mut self, ev: UsageEvent) {
        self.since.get_or_insert_with(std::time::Instant::now);
        self.buf.push(ev);
    }

    /// Whether a parked server must be woken for these events: the oldest has
    /// waited MAX_DEFER, or the retained buffer is full.
    fn overdue(&self, max_defer: Duration) -> bool {
        self.buf.len() >= RETAIN_MAX || self.since.is_some_and(|t| t.elapsed() >= max_defer)
    }
}

/// What one writer flush should do with a parked server.
#[derive(Debug, PartialEq, Eq)]
enum ParkedAction {
    /// Keep the events buffered for the next foreground wake.
    Defer,
    /// Wake the server (background: idle clock untouched) and insert.
    Wake,
}

fn parked_action(w: &WriterBuf, final_flush: bool, max_defer: Duration) -> ParkedAction {
    if final_flush || w.overdue(max_defer) {
        ParkedAction::Wake
    } else {
        ParkedAction::Defer
    }
}

/// Pending durable-journal row count at which a background timer flush wakes a
/// parked ClickHouse early (mirrors `RETAIN_MAX` for the legacy writer while
/// leaving ample headroom under `OUTBOX_MAX`).
const INGESTION_WAKE_HIGH_WATER: u64 = RETAIN_MAX as u64;

/// Whether a durable-ingestion flush should wake a parked ClickHouse or defer.
fn ingestion_parked_action(
    pending: u64,
    pending_since: Option<std::time::Instant>,
    force_wake: bool,
    max_defer: Duration,
) -> ParkedAction {
    if force_wake
        || pending >= INGESTION_WAKE_HIGH_WATER
        || pending_since.is_some_and(|t| t.elapsed() >= max_defer)
    {
        ParkedAction::Wake
    } else {
        ParkedAction::Defer
    }
}

/// Write the buffered events as ONE background insert (S9-02). A parked
/// server is left parked unless [`parked_action`] says the events have waited
/// long enough (or `wake`: the final flush, or a foreground read that wakes
/// it anyway). Failures keep the events.
///
/// The parked check runs BEFORE the payload is serialized (S9-301): a
/// deferral is a lock + a clock read, not a `to_string` of up to RETAIN_MAX
/// events thrown away.
async fn flush(
    ch: &Arc<ClickHouse>,
    w: &mut WriterBuf,
    heal: &HealSignal,
    usage_gen: &AtomicU64,
    wake: bool,
    dirty_rollup_dates: &std::sync::Mutex<RollupDirtyState>,
) -> FlushOutcome {
    if w.buf.is_empty() {
        return FlushOutcome::Written;
    }
    if ch.is_parked() && parked_action(w, wake, MAX_DEFER) == ParkedAction::Defer {
        return FlushOutcome::Held;
    }
    let payload = ndjson(&w.buf);
    let res = match ch.insert_ndjson_background("usage_events", &payload).await {
        Ok(true) => Ok(()),
        // Parked between the check above and the insert.
        Ok(false) => match parked_action(w, wake, MAX_DEFER) {
            ParkedAction::Defer => return FlushOutcome::Held,
            ParkedAction::Wake => match ch.wake_background().await {
                // The lease holds parking off for the insert; dropping it
                // does not reset the idle clock.
                Ok(_lease) => ch
                    .insert_ndjson_background("usage_events", &payload)
                    .await
                    .and_then(|sent| {
                        if sent {
                            Ok(())
                        } else {
                            Err(otto_core::Error::Upstream(
                                "usage: clickhouse parked again mid-flush".into(),
                            ))
                        }
                    }),
                Err(e) => Err(e),
            },
        },
        Err(e) => Err(e),
    };
    if let Err(e) = res {
        tracing::warn!("usage: flush failed: {e}");
        // Keep the events for the next attempt (bounded) instead of dropping
        // them — a transient failure or a self-heal restart then loses nothing.
        if w.buf.len() > RETAIN_MAX {
            let drop_n = w.buf.len() - RETAIN_MAX;
            w.buf.drain(..drop_n);
            tracing::warn!("usage: retained buffer full — dropped {drop_n} oldest events");
        }
        if !ch.server_alive() {
            heal.store(true, Ordering::SeqCst);
        }
        return FlushOutcome::Held;
    }
    mark_events_dirty(dirty_rollup_dates, &w.buf);
    w.buf.clear();
    w.since = None;
    usage_gen.fetch_add(1, Ordering::SeqCst);
    FlushOutcome::Written
}

/// Stamp an unstamped event with the current time (S9-302), in the RFC3339
/// millisecond form `date_time_input_format=best_effort` parses into the
/// `DateTime64(3)` column.
fn stamp_ts(ev: &mut UsageEvent) {
    if ev.ts.as_deref().is_none_or(str::is_empty) {
        ev.ts = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
}

#[cfg(test)]
thread_local! {
    /// `ndjson` calls on this thread — the writer tests count serializations.
    static NDJSON_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Serialize events to newline-delimited JSON for `JSONEachRow` insertion.
fn ndjson(events: &[UsageEvent]) -> String {
    #[cfg(test)]
    NDJSON_CALLS.with(|c| c.set(c.get() + 1));
    let mut s = String::new();
    for ev in events {
        if let Ok(line) = serde_json::to_string(ev) {
            s.push_str(&line);
            s.push('\n');
        }
    }
    s
}

/// ClickHouse's JSON output quotes 64-bit integers by default
/// (`output_format_json_quote_64bit_integers`); accept both shapes.
fn json_u64(v: &serde_json::Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// Decode a row set; a malformed row is an error (same as [`UsageEngine::rows`]).
fn decode_rows<T: serde::de::DeserializeOwned>(raw: Vec<serde_json::Value>) -> Result<Vec<T>> {
    raw.into_iter()
        .map(|v| {
            serde_json::from_value(v)
                .map_err(|e| otto_core::Error::Internal(format!("decode usage row: {e}")))
        })
        .collect()
}

/// The single `(day, provider, model)` grouped scan behind the summary AND the
/// report (unrounded cost: the Rust rollups round once, like the old SQL).
fn grouped_sql(cond: &str) -> String {
    format!(
        "SELECT toString(event_date) AS day, provider, model,
                sum(events) AS events,
                sum(input_tokens) AS input_tokens,
                sum(output_tokens) AS output_tokens,
                sum(cache_read_tokens) AS cache_read_tokens,
                sum(cache_write_tokens) AS cache_write_tokens,
                sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                sum(cost_usd) AS cost_usd
         FROM usage_rollup_daily
         WHERE {cond}
         GROUP BY event_date, provider, model
         ORDER BY event_date, total_tokens DESC"
    )
}

/// What a report includes beyond the always-present tables (R3).
#[derive(Debug, Clone, Copy)]
pub struct ReportOptions {
    /// Session leaderboard cap (clamped to REPORT_SESSION_LIMIT).
    pub sessions_limit: u32,
    /// Ship the per-(day, model) table — only the export renders it.
    pub daily_models: bool,
}

impl Default for ReportOptions {
    /// The full export shape (back-compatible with the old report).
    fn default() -> Self {
        Self {
            sessions_limit: crate::REPORT_SESSION_LIMIT,
            daily_models: true,
        }
    }
}

/// Per-month rollup of the grouped scan, ordered by month (`YYYY-MM`).
fn monthly_rollup(rows: &[DayModelRow]) -> Vec<MonthlyUsage> {
    let mut months: std::collections::BTreeMap<&str, MonthlyUsage> = Default::default();
    for r in rows {
        let key = r.day.get(..7).unwrap_or(&r.day);
        let m = months.entry(key).or_insert_with(|| MonthlyUsage {
            month: key.to_string(),
            ..Default::default()
        });
        m.events += r.events;
        m.input_tokens += r.input_tokens;
        m.output_tokens += r.output_tokens;
        m.cache_read_tokens += r.cache_read_tokens;
        m.cache_write_tokens += r.cache_write_tokens;
        m.total_tokens += r.total_tokens;
        m.cost_usd += r.cost_usd;
    }
    let mut out: Vec<MonthlyUsage> = months.into_values().collect();
    for m in &mut out {
        m.cost_usd = round6(m.cost_usd);
    }
    out
}

/// The summary's top-`limit` session rows from the full per-session rollup,
/// ordered like the old `ORDER BY total_tokens DESC, events DESC LIMIT n`.
fn top_sessions(totals: &[SessionTotals], limit: usize) -> Vec<SessionUsage> {
    session_page(totals, limit, 0)
}

fn session_page(totals: &[SessionTotals], limit: usize, offset: usize) -> Vec<SessionUsage> {
    let mut idx: Vec<&SessionTotals> = totals
        .iter()
        .filter(|t| has_usage(t.total_tokens, t.cost_usd))
        .collect();
    idx.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then(b.events.cmp(&a.events))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    idx.into_iter()
        .skip(offset)
        .take(limit)
        .map(|t| SessionUsage {
            session_id: t.session_id.clone(),
            workspace_id: t.workspace_id.clone(),
            provider: t.provider.clone(),
            model: t.model.clone(),
            events: t.events,
            input_tokens: t.input_tokens,
            output_tokens: t.output_tokens,
            cache_read_tokens: t.cache_read_tokens,
            cache_write_tokens: t.cache_write_tokens,
            total_tokens: t.total_tokens,
            cost_usd: t.cost_usd,
            last_active: t.last_active.clone(),
            ..Default::default()
        })
        .collect()
}

/// One `(day, provider, model)` group of the summary's single scan.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct DayModelRow {
    day: String,
    provider: String,
    model: String,
    events: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    total_tokens: u64,
    cost_usd: f64,
}

/// Round a summed cost like the SQL `round(sum(cost_usd), 6)` did.
pub(crate) fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// Whether a rollup row carries any usage (see [`summary_rollups`]).
fn has_usage(total_tokens: u64, cost_usd: f64) -> bool {
    total_tokens > 0 || cost_usd > 0.0
}

/// Derive the summary's provider / daily / model / day×model rollups from the
/// `(day, provider, model)` groups, with the orderings the old per-rollup
/// queries had (providers & models: total tokens desc, events desc; daily by
/// day; day×model as scanned).
fn summary_rollups(
    rows: Vec<DayModelRow>,
) -> (
    Vec<ProviderUsage>,
    Vec<DailyUsage>,
    Vec<ModelUsage>,
    Vec<DailyModelUsage>,
) {
    use std::collections::BTreeMap;
    let mut providers: BTreeMap<String, ProviderUsage> = BTreeMap::new();
    let mut daily: BTreeMap<String, DailyUsage> = BTreeMap::new();
    let mut models: BTreeMap<(String, String), ModelUsage> = BTreeMap::new();
    let mut daily_models = Vec::with_capacity(rows.len());
    for r in rows {
        let p = providers
            .entry(r.provider.clone())
            .or_insert_with(|| ProviderUsage {
                provider: r.provider.clone(),
                ..Default::default()
            });
        p.events += r.events;
        p.input_tokens += r.input_tokens;
        p.output_tokens += r.output_tokens;
        p.cache_read_tokens += r.cache_read_tokens;
        p.cache_write_tokens += r.cache_write_tokens;
        p.total_tokens += r.total_tokens;
        p.cost_usd += r.cost_usd;
        let d = daily.entry(r.day.clone()).or_insert_with(|| DailyUsage {
            day: r.day.clone(),
            ..Default::default()
        });
        d.events += r.events;
        d.input_tokens += r.input_tokens;
        d.output_tokens += r.output_tokens;
        d.cache_read_tokens += r.cache_read_tokens;
        d.cache_write_tokens += r.cache_write_tokens;
        d.total_tokens += r.total_tokens;
        d.cost_usd += r.cost_usd;
        let m = models
            .entry((r.provider.clone(), r.model.clone()))
            .or_insert_with(|| ModelUsage {
                provider: r.provider.clone(),
                model: r.model.clone(),
                ..Default::default()
            });
        m.events += r.events;
        m.input_tokens += r.input_tokens;
        m.output_tokens += r.output_tokens;
        m.cache_read_tokens += r.cache_read_tokens;
        m.cache_write_tokens += r.cache_write_tokens;
        m.total_tokens += r.total_tokens;
        m.cost_usd += r.cost_usd;
        // A $0 row charts nothing (and may be a provider not listed above).
        if !has_usage(r.total_tokens, r.cost_usd) {
            continue;
        }
        daily_models.push(DailyModelUsage {
            day: r.day,
            provider: r.provider,
            model: r.model,
            input_tokens: r.input_tokens,
            output_tokens: r.output_tokens,
            cache_read_tokens: r.cache_read_tokens,
            cache_write_tokens: r.cache_write_tokens,
            total_tokens: r.total_tokens,
            cost_usd: round6(r.cost_usd),
        });
    }
    let by_total = |a: (u64, u64), b: (u64, u64)| b.0.cmp(&a.0).then(b.1.cmp(&a.1));
    // The one $0 rule: a provider or model with no tokens and no cost in the
    // window is neither listed nor counted (the totals are their sums).
    let mut providers: Vec<ProviderUsage> = providers
        .into_values()
        .filter(|p| has_usage(p.total_tokens, p.cost_usd))
        .collect();
    for p in &mut providers {
        p.cost_usd = round6(p.cost_usd);
    }
    providers.sort_by(|a, b| by_total((a.total_tokens, a.events), (b.total_tokens, b.events)));
    let mut daily: Vec<DailyUsage> = daily.into_values().collect();
    for d in &mut daily {
        d.cost_usd = round6(d.cost_usd);
    }
    let mut models: Vec<ModelUsage> = models
        .into_values()
        .filter(|m| has_usage(m.total_tokens, m.cost_usd))
        .collect();
    for m in &mut models {
        m.cost_usd = round6(m.cost_usd);
    }
    models.sort_by(|a, b| by_total((a.total_tokens, a.events), (b.total_tokens, b.events)));
    (providers, daily, models, daily_models)
}

/// Per-(day, provider, model) token rollup under `cond` (a WHERE body).
fn daily_models_sql(cond: &str) -> String {
    format!(
        "SELECT toString(event_date) AS day, provider, model,
                sum(input_tokens) AS input_tokens,
                sum(output_tokens) AS output_tokens,
                sum(cache_read_tokens) AS cache_read_tokens,
                sum(cache_write_tokens) AS cache_write_tokens,
                sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS total_tokens,
                round(sum(cost_usd), 6) AS cost_usd
         FROM usage_rollup_daily
         WHERE {cond}
         GROUP BY event_date, provider, model
         ORDER BY event_date, total_tokens DESC"
    )
}

/// Apply the retention window to all usage, metrics, and rollup tables, only
/// where it differs from the TTL each table already has (P5): an unchanged
/// window issues no ALTER. `usage_rollup_daily` retains at least 6 months
/// (`MIN_ROLLUP_RETENTION_DAYS`) even when raw retention is shorter.
async fn ensure_ttl(ch: &ClickHouse, retention_days: u32) -> Result<()> {
    let want_raw = retention_days.max(1);
    let want_rollup = schema::rollup_retention_days(retention_days);
    let current = ch
        .query_rows(schema::TABLE_TTLS_SQL)
        .await
        .unwrap_or_default();
    let all_match = current.len() == 4
        && current.iter().all(|row| {
            let name = row.get("name").and_then(serde_json::Value::as_str);
            let want = if name == Some("usage_rollup_daily") {
                want_rollup
            } else {
                want_raw
            };
            row.get("engine_full")
                .and_then(serde_json::Value::as_str)
                .and_then(schema::parse_ttl_days)
                == Some(want)
        });
    if all_match {
        return Ok(());
    }
    ch.exec(&schema::alter_ttl_sql(retention_days)).await
}

/// Convert "last N days" into the ClickHouse `today() - X` offset (inclusive of
/// today): N days → offset N-1.
fn since(days: u32) -> u32 {
    days.max(1) - 1
}

/// SQL fragment that, when `otto_only`, excludes externally-recorded (non-Otto)
/// sessions from a usage aggregation. Empty otherwise (count everything).
fn ws_filter(otto_only: bool) -> String {
    if otto_only {
        format!("AND workspace_id != '{}'", crate::EXTERNAL_WORKSPACE)
    } else {
        String::new()
    }
}

/// [`dir_size`] off the async workers (S9-305: the walk is a syscall per
/// part file).
async fn dir_size_async(dir: &Path) -> u64 {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || dir_size(&dir))
        .await
        .unwrap_or(0)
}

/// Recursive on-disk size of `dir` in bytes (best-effort). Blocking: async
/// callers go through [`dir_size_async`].
#[allow(clippy::disallowed_methods)] // sync by contract; async callers use dir_size_async (spawn_blocking)
fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            total += dir_size(&entry.path());
        } else {
            total += meta.len();
        }
    }
    total
}

/// One-time compaction + retention enforcement of a pre-existing dataset. The old
/// per-query model left `usage_events` with tens of thousands of never-merged tiny
/// parts (1.4 GB of metadata for ~12 MB of data). With a persistent server,
/// `OPTIMIZE … FINAL` collapses them and the row-TTL drops expired rows during the
/// merge — reclaiming the disk and removing irrelevant (out-of-window) data.
///
/// Marker-guarded (`<dir>/.usage_compacted_v2`) so it runs at most once; spawned
/// (never blocks); bounded by a 30-minute timeout (ordinary background merges
/// converge regardless if it can't finish). The marker is written only on success
/// so a failure retries on the next boot.
async fn maybe_compact(ch: Arc<ClickHouse>, ch_dir: PathBuf, retention_days: u32) {
    let marker = ch_dir.join(".usage_compacted_v2");
    if marker.exists() {
        return;
    }
    let before_rows = scalar_count(&ch).await;
    let before_mb = dir_size_async(&ch_dir).await / 1_048_576;
    tracing::info!("usage: one-time compaction starting (rows={before_rows}, dir={before_mb} MB)");

    // Ensure the retention window is applied so expired rows get dropped in the merge.
    let _ = ch.exec(&schema::alter_ttl_sql(retention_days)).await;

    let opt = tokio::time::timeout(
        Duration::from_secs(30 * 60),
        ch.exec("OPTIMIZE TABLE usage_events FINAL"),
    )
    .await;
    match opt {
        Ok(Ok(())) => {
            // Also compact the metrics table (cheap).
            let _ = ch.exec("OPTIMIZE TABLE system_metrics FINAL").await;
            let after_rows = scalar_count(&ch).await;
            let after_mb = dir_size_async(&ch_dir).await / 1_048_576;
            tracing::info!(
                "usage: compaction done (rows {before_rows}->{after_rows}, {before_mb} MB -> {after_mb} MB)"
            );
            if let Err(e) = std::fs::write(&marker, "ok") {
                tracing::warn!("usage: could not write compaction marker: {e}");
            }
        }
        Ok(Err(e)) => tracing::warn!(
            "usage: compaction OPTIMIZE failed (non-fatal; background merges continue): {e}"
        ),
        Err(_) => tracing::warn!(
            "usage: compaction OPTIMIZE timed out after 30m (background merges continue)"
        ),
    }
}

/// `SELECT count() FROM usage_accounted`, 0 on any error.
async fn scalar_count(ch: &ClickHouse) -> u64 {
    ch.query_rows("SELECT count() AS n FROM usage_accounted")
        .await
        .ok()
        .and_then(|r| r.into_iter().next())
        .and_then(|v| v.get("n").and_then(serde_json::Value::as_u64))
        .unwrap_or(0)
}

/// Escape `s` for a single-quoted ClickHouse string literal. ClickHouse treats
/// a backslash as an escape character inside literals, so doubling only `'`
/// let a trailing `\` swallow the closing quote and break out of the string.
fn ch_string(s: &str) -> String {
    let bytes = s.as_bytes();
    let Some(first) = bytes.iter().position(|&b| b == b'\\' || b == b'\'') else {
        return s.to_string();
    };
    let mut out = String::with_capacity(s.len() + 8);
    let mut last = 0usize;
    let mut i = first;
    while i < bytes.len() {
        let rep = match bytes[i] {
            b'\\' => "\\\\",
            b'\'' => "\\'",
            _ => {
                i += 1;
                continue;
            }
        };
        out.push_str(&s[last..i]);
        out.push_str(rep);
        i += 1;
        last = i;
    }
    out.push_str(&s[last..]);
    out
}

#[cfg(test)]
mod ch_string_tests {
    use super::ch_string;

    #[test]
    fn escapes_backslash_and_quote() {
        assert_eq!(ch_string("review"), "review");
        assert_eq!(ch_string("o'brien"), "o\\'brien");
        // A trailing backslash can no longer escape the closing quote.
        assert_eq!(ch_string("x\\"), "x\\\\");
        assert_eq!(ch_string("a\\' OR 1=1 --"), "a\\\\\\' OR 1=1 --");
    }

    #[test]
    fn perf_guard_totals_cache_vecdeque_mru_and_eviction() {
        let mut cache = super::TotalsCache::default();
        for i in 0..=(super::TOTALS_CACHE_CAP as u32 + 2) {
            cache.put((i, false), 1, std::sync::Arc::new(Vec::new()));
        }
        assert_eq!(cache.entries.len(), super::TOTALS_CACHE_CAP);
        assert!(cache.get((0, false), 1).is_none());
        assert!(cache
            .get((super::TOTALS_CACHE_CAP as u32 + 2, false), 1)
            .is_some());
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn scope_filter_narrows_to_listed_sessions() {
        assert_eq!(UsageScope::All.filter(), "");
        assert_eq!(
            UsageScope::Sessions(&[]).filter(),
            "AND 0",
            "no sessions → no rows"
        );
        let ids = vec!["s1".to_string(), "o'x".to_string()];
        assert_eq!(
            UsageScope::Sessions(&ids).filter(),
            "AND session_id IN ('s1','o\\'x')"
        );
        assert_eq!(UsageScope::All.label(), "all");
        assert_eq!(UsageScope::Sessions(&ids).label(), "own");
    }

    #[test]
    fn model_rollups_group_by_model() {
        let sql = grouped_sql("event_date >= today() - 6");
        assert!(sql.contains("FROM usage_rollup_daily"));
        assert!(!sql.contains("FINAL"));
        assert!(sql.contains("GROUP BY event_date, provider, model"));
        assert!(sql.contains("sum(events) AS events"));
        let sql = daily_models_sql("1");
        assert!(sql.contains("FROM usage_rollup_daily"));
        assert!(!sql.contains("FINAL"));
        assert!(sql.contains("GROUP BY event_date, provider, model"));
        let totals_sql = session_totals_sql(30, false);
        assert!(totals_sql.contains("FROM usage_rollup_daily"));
        assert!(totals_sql.contains("sum(events) AS events"));
        assert!(totals_sql.contains("toString(max(last_ts)) AS last_active"));
        assert!(!totals_sql.contains("FINAL"));
    }

    #[test]
    fn rollup_dirty_date_extractors_validate_and_scan_ndjson() {
        assert!(is_valid_ymd("2026-12-03"));
        assert!(!is_valid_ymd("2026-13-01"));
        assert!(!is_valid_ymd("2026-12-03'; DROP TABLE x;--"));
        assert_eq!(
            event_date_from_ts(Some("2026-11-15T10:20:30.000Z")),
            "2026-11-15"
        );
        assert_eq!(
            event_date_from_ts(Some("2026-11-16 09:00:00.000")),
            "2026-11-16"
        );
        assert!(is_valid_ymd(&event_date_from_ts(None)));

        let payload = concat!(
            r#"{"event_id":"e1","ts":"2026-11-10T12:00:00.000Z","session_id":"s1"}"#,
            "\n",
            r#"{"event_id":"e2","event_date":"2026-11-11","last_ts":"2025-01-01T00:00:00Z"}"#,
            "\n",
            r#"{"event_id":"e3","ts": "2026-11-12T12:00:00.000Z"}"#,
            "\n"
        );
        let dates = extract_dates_from_ndjson(payload);
        assert!(dates.contains(&"2026-11-10".to_string()), "{dates:?}");
        assert!(dates.contains(&"2026-11-11".to_string()), "{dates:?}");
        assert!(dates.contains(&"2026-11-12".to_string()), "{dates:?}");
        assert!(
            !dates.contains(&"2025-01-01".to_string()),
            "last_ts must not match ts key: {dates:?}"
        );
    }

    fn dm(day: &str, model: &str, tokens: u64, cost: f64) -> DayModelRow {
        DayModelRow {
            day: day.into(),
            provider: "claude".into(),
            model: model.into(),
            events: 1,
            input_tokens: tokens,
            total_tokens: tokens,
            cost_usd: cost,
            ..Default::default()
        }
    }

    /// R3: the report's monthly table is a re-aggregation of the grouped
    /// scan (what the old `GROUP BY month` query returned), months ordered.
    #[test]
    fn monthly_rollup_groups_days_by_month() {
        let rows = vec![
            dm("2026-09-30", "a", 5, 0.1000004),
            dm("2026-10-01", "a", 7, 0.2),
            dm("2026-10-01", "b", 3, 0.3),
            dm("2026-09-02", "b", 1, 0.0000004),
        ];
        let m = monthly_rollup(&rows);
        assert_eq!(m.len(), 2);
        assert_eq!(
            (m[0].month.as_str(), m[0].total_tokens, m[0].events),
            ("2026-09", 6, 2)
        );
        assert_eq!(
            (m[1].month.as_str(), m[1].total_tokens, m[1].events),
            ("2026-10", 10, 2)
        );
        assert_eq!(m[0].cost_usd, 0.100001, "rounded once, after summing");
        assert_eq!(m[1].cost_usd, 0.5);
    }

    /// R4: the summary's top sessions come from the per-session totals,
    /// ordered like `ORDER BY total_tokens DESC, events DESC LIMIT n`.
    #[test]
    fn top_sessions_orders_and_caps_the_totals() {
        let t = |id: &str, tokens: u64, events: u64| SessionTotals {
            session_id: id.into(),
            total_tokens: tokens,
            events,
            model: format!("m-{id}"),
            last_active: "2026-10-03 10:00:00.000".into(),
            ..Default::default()
        };
        let rows = vec![
            t("z", 0, 9),
            t("a", 10, 1),
            t("b", 30, 1),
            t("c", 10, 5),
            t("d", 1, 1),
        ];
        let top = top_sessions(&rows, 3);
        let ids: Vec<&str> = top.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, ["b", "c", "a"]);
        assert_eq!(top[0].model, "m-b");
        assert_eq!(top[0].last_active, "2026-10-03 10:00:00.000");
    }

    #[test]
    fn json_u64_accepts_quoted_integers() {
        assert_eq!(json_u64(&serde_json::json!(7)), Some(7));
        assert_eq!(json_u64(&serde_json::json!("12")), Some(12));
        assert_eq!(json_u64(&serde_json::json!(null)), None);
    }

    #[test]
    fn journal_fill_is_a_capped_fraction_of_the_outbox_limit() {
        assert_eq!(journal_fill_ratio(0), 0.0);
        assert_eq!(journal_fill_ratio(50_000), 0.5);
        assert_eq!(journal_fill_ratio(250_000), 1.0);
    }

    /// The Usage page reads the outage start and journal fill from status;
    /// status itself never opens the journal.
    #[tokio::test]
    async fn status_reports_journal_fill_once_the_journal_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let engine = UsageEngine::start(
            UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().to_path_buf(),
        )
        .await;
        let st = engine.status().await;
        assert_eq!(st.journal_fill, None);
        assert_eq!(st.outage_since, None, "disabled is not an outage");
        engine
            .commit_ingestion(serde_json::json!({"offset": 1}), &[])
            .await
            .unwrap();
        assert_eq!(engine.status().await.journal_fill, Some(0.0));
        engine.shutdown().await;
    }

    /// A binary that is not ClickHouse: the engine stays unavailable and says
    /// why, so a caller's readiness timeout can report the cause.
    #[tokio::test]
    async fn failed_start_records_why_the_engine_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let engine = UsageEngine::start(
            UsageConfig {
                enabled: true,
                clickhouse_path: Some("/usr/bin/false".into()),
                ..Default::default()
            },
            dir.path().to_path_buf(),
        )
        .await;
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while engine.start_error().is_none() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!engine.available());
        let why = engine.start_error().expect("start error recorded");
        assert!(why.contains("server start failed"), "{why}");
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn last_known_rollups_do_not_retain_every_requested_window() {
        let dir = tempfile::tempdir().unwrap();
        let engine = UsageEngine::start(
            UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().to_path_buf(),
        )
        .await;
        let rows = Arc::new(vec![SessionTotals {
            session_id: "fixture".into(),
            ..Default::default()
        }]);
        let mut memo = TotalsCache::default();
        for days in 1..=100 {
            engine.remember_totals(&mut memo, (days, true), 1, &rows);
        }
        assert!(
            engine.last_totals.lock().unwrap().len() <= 16,
            "requested windows must not retain unbounded copies of session history"
        );
        assert!(engine
            .last_totals
            .lock()
            .unwrap()
            .contains_key(&(100, true)));
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn parked_rollups_expire_when_the_calendar_window_moves() {
        let dir = tempfile::tempdir().unwrap();
        let engine = UsageEngine::start(
            UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().to_path_buf(),
        )
        .await;
        engine.inner.write().unwrap().ch =
            Some(Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", true)));
        let rows = Arc::new(vec![SessionTotals {
            session_id: "fixture".into(),
            ..Default::default()
        }]);
        engine.remember_totals(&mut TotalsCache::default(), (1, true), 1, &rows);
        assert!(engine.session_totals_background(1, true).await.is_some());
        engine
            .last_totals
            .lock()
            .unwrap()
            .get_mut(&(1, true))
            .unwrap()
            .day
            .0 = chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap();
        assert!(
            engine.session_totals_background(1, true).await.is_none(),
            "yesterday's capped spend must not survive a rolling-window boundary"
        );
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn recovering_dashboard_never_reclassifies_measured_sessions_as_unmetered() {
        let dir = tempfile::tempdir().unwrap();
        let engine = UsageEngine::start(
            UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().to_path_buf(),
        )
        .await;
        // Identical to the window between removing a handle and installing the replacement.
        engine.config.write().unwrap().enabled = true;
        assert!(matches!(
            engine.summary(7, true).await,
            Err(otto_core::Error::Upstream(_))
        ));
        assert!(matches!(
            engine.report(7, true, UsageScope::All).await,
            Err(otto_core::Error::Upstream(_))
        ));
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn summary_without_engine_is_empty_not_error() {
        // Explicitly disabled recording may return an empty dashboard.
        let dir = tempfile::tempdir().unwrap();
        let cfg = UsageConfig {
            enabled: false,
            ..Default::default()
        };
        let engine = UsageEngine::start(cfg, dir.path().to_path_buf()).await;
        let s = engine.summary(7, true).await.unwrap();
        assert_eq!(s.total_tokens, 0);
        assert_eq!(s.scope, "all");
        let ids = vec!["x".to_string()];
        let r = engine
            .report(7, true, UsageScope::Sessions(&ids))
            .await
            .unwrap();
        assert_eq!(r.scope, "own");
        assert!(engine
            .daily_model_range("2026-01-01", "2026-01-02")
            .await
            .is_err());
        assert!(engine.session_totals_for_budget(30, true).await.is_err());
    }

    #[tokio::test]
    async fn session_totals_for_budget_fails_closed_when_unavailable_or_flush_fails() {
        let dir = tempfile::tempdir().unwrap();
        let engine = UsageEngine::start(
            UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().to_path_buf(),
        )
        .await;
        assert!(
            engine.session_totals_for_budget(30, true).await.is_err(),
            "unavailable engine must Err, never manufacture zero spend"
        );

        let ch = Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", true));
        let (tx, rx) = mpsc::unbounded_channel();
        let writer = spawn_writer(
            Arc::clone(&ch),
            rx,
            Arc::clone(&engine.heal),
            Arc::clone(&engine.usage_gen),
            Arc::clone(&engine.flush_sync),
            Arc::clone(&engine.pending_legacy),
            Arc::clone(&engine.dirty_rollup_dates),
        );
        {
            let mut inner = engine.inner.write().unwrap();
            inner.ch = Some(Arc::clone(&ch));
            inner.tx = Some(tx);
            inner.writer = Some(writer);
        }
        let cached = Arc::new(vec![SessionTotals {
            session_id: "cached".into(),
            cost_usd: 1.25,
            ..Default::default()
        }]);
        {
            let mut memo = engine.totals_cache.lock().await;
            engine.remember_totals(&mut memo, (30, true), engine.usage_generation(), &cached);
        }
        assert_eq!(
            engine.session_totals_for_budget(30, true).await.unwrap()[0].cost_usd,
            1.25,
            "parked engine with matching generation and no pending spend serves last rollup without waking"
        );
        assert!(ch.is_parked());

        engine.record(UsageEvent {
            session_id: "pending".into(),
            cost_usd: 9.0,
            ..Default::default()
        });
        assert!(
            engine.session_totals_for_budget(30, true).await.is_err(),
            "failed legacy flush must Err, never return cached rollup"
        );
        engine.shutdown().await;
    }

    /// perf2/03 N5: the heal watcher has no poll — a raise is acted on at
    /// once (it used to wait for the next 5 s tick), and a raise made while
    /// nobody waits is not lost.
    #[tokio::test]
    async fn heal_watcher_reacts_to_a_raise_without_polling() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = UsageConfig {
            enabled: false,
            ..Default::default()
        };
        let engine = UsageEngine::start(cfg, dir.path().to_path_buf()).await;
        for _ in 0..2 {
            engine.raise_heal();
            let t = std::time::Instant::now();
            while engine.heal.flag.load(Ordering::SeqCst) {
                assert!(
                    t.elapsed() < Duration::from_secs(1),
                    "watcher did not drain the raise"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(t.elapsed() < Duration::from_secs(1));
        }
    }
}

#[cfg(test)]
mod rollup_tests {
    use super::*;

    #[test]
    fn summary_rollups_reaggregate_the_single_scan() {
        let row = |day: &str, p: &str, m: &str, ev: u64, tot: u64, cost: f64| DayModelRow {
            day: day.into(),
            provider: p.into(),
            model: m.into(),
            events: ev,
            input_tokens: tot,
            total_tokens: tot,
            cost_usd: cost,
            ..Default::default()
        };
        let (providers, daily, models, dm) = summary_rollups(vec![
            row("2026-10-01", "claude", "opus", 2, 100, 0.1),
            row("2026-10-01", "codex", "gpt", 1, 500, 0.0000004),
            row("2026-10-02", "claude", "opus", 3, 50, 0.2),
            row("2026-10-02", "claude", "sonnet", 1, 50, 0.05),
            // No tokens and no cost: not a provider or model of the window.
            row("2026-10-02", "shell", "", 4, 0, 0.0),
        ]);
        let p: Vec<_> = providers
            .iter()
            .map(|p| (p.provider.as_str(), p.events, p.total_tokens))
            .collect();
        assert_eq!(p, vec![("codex", 1, 500), ("claude", 6, 200)]);
        assert!((providers[1].cost_usd - 0.35).abs() < 1e-9);
        assert_eq!(providers[0].cost_usd, 0.0, "rounded to 6 places like SQL");
        let d: Vec<_> = daily
            .iter()
            .map(|d| (d.day.as_str(), d.events, d.total_tokens))
            .collect();
        assert_eq!(d, vec![("2026-10-01", 3, 600), ("2026-10-02", 8, 100)]);
        let m: Vec<_> = models
            .iter()
            .map(|m| (m.model.as_str(), m.events, m.total_tokens))
            .collect();
        assert_eq!(
            m,
            vec![("gpt", 1, 500), ("opus", 5, 150), ("sonnet", 1, 50)]
        );
        assert_eq!(dm.len(), 4, "the $0 shell row charts nothing: not listed");
        assert!(dm.iter().all(|d| d.provider != "shell"));
    }
}

#[cfg(test)]
mod writer_policy_tests {
    use super::*;

    /// S9-02: a parked server is NOT woken for fresh usage events (they wait
    /// for the next foreground wake) — only once the oldest has waited
    /// MAX_DEFER, the retained buffer is full, or this is the final flush.
    #[test]
    fn parked_server_defers_until_overdue_or_final() {
        let mut w = WriterBuf::default();
        w.push(UsageEvent::default());
        assert_eq!(
            parked_action(&w, false, MAX_DEFER),
            ParkedAction::Defer,
            "fresh events must not wake an idle-stopped server"
        );
        assert_eq!(parked_action(&w, true, MAX_DEFER), ParkedAction::Wake);
        // Oldest buffered event older than the defer window → wake.
        w.since = Some(std::time::Instant::now() - Duration::from_millis(20));
        assert_eq!(
            parked_action(&w, false, Duration::from_millis(10)),
            ParkedAction::Wake
        );
        // A full retained buffer wakes regardless of age.
        let mut full = WriterBuf::default();
        for _ in 0..RETAIN_MAX {
            full.push(UsageEvent::default());
        }
        assert_eq!(parked_action(&full, false, MAX_DEFER), ParkedAction::Wake);
    }

    fn ndjson_calls() -> usize {
        NDJSON_CALLS.with(|c| c.get())
    }

    /// Drive a writer over `ch` with `n` events, then a background read's
    /// flush-and-wait; returns the serializations it did.
    async fn writer_serializations(ch: Arc<ClickHouse>, n: usize) -> (usize, bool) {
        let before = ndjson_calls();
        let (tx, rx) = mpsc::unbounded_channel();
        let sync = Arc::new(FlushSync::default());
        let heal = Arc::new(HealSignal::default());
        let dir = tempfile::tempdir().unwrap();
        let writer = spawn_writer(
            Arc::clone(&ch),
            rx,
            heal,
            Arc::new(AtomicU64::new(0)),
            Arc::clone(&sync),
            Arc::new(AtomicU64::new(0)),
            Arc::new(std::sync::Mutex::new(RollupDirtyState::load(dir.path()))),
        );
        for _ in 0..n {
            tx.send(UsageEvent::default()).unwrap();
        }
        // A BACKGROUND read's flush: must not wake a parked server; the ack
        // still arrives (the writer answered, it just kept the rows).
        let acked = sync.flush_and_wait(false, Duration::from_secs(5)).await;
        let seen = ndjson_calls() - before;
        writer.abort();
        (seen, acked)
    }

    /// S9-301: 3k events while the server is parked cause ZERO
    /// serializations (and so zero inserts) — the parked check runs before
    /// the payload is built, and a deferred buffer is not re-flushed per event.
    #[tokio::test(flavor = "current_thread")]
    async fn parked_writer_never_serializes_until_overdue() {
        let ch = Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", true));
        let (seen, acked) = writer_serializations(Arc::clone(&ch), 3 * FLUSH_BATCH / 2).await;
        assert!(acked, "a deferred flush is still acked");
        assert_eq!(seen, 0, "parked: no payload may be built before overdue");
        assert!(
            ch.is_parked(),
            "a background flush must not wake the server"
        );
    }

    /// S9-301: after an insert FAILS, the held buffer is not retried on
    /// every following event (each retry used to re-serialize up to
    /// RETAIN_MAX events and make an HTTP attempt): one attempt at
    /// FLUSH_BATCH, the next only FLUSH_BATCH events later (or on the timer /
    /// a read).
    #[tokio::test(flavor = "current_thread")]
    async fn failed_flush_is_not_retried_per_event() {
        // Nothing listens on port 9 (discard) on loopback: connection refused.
        let ch = Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", false));
        let before = ndjson_calls();
        let (tx, rx) = mpsc::unbounded_channel();
        let sync = Arc::new(FlushSync::default());
        let dir = tempfile::tempdir().unwrap();
        let writer = spawn_writer(
            Arc::clone(&ch),
            rx,
            Arc::new(HealSignal::default()),
            Arc::new(AtomicU64::new(0)),
            Arc::clone(&sync),
            Arc::new(AtomicU64::new(0)),
            Arc::new(std::sync::Mutex::new(RollupDirtyState::load(dir.path()))),
        );
        for _ in 0..(FLUSH_BATCH + FLUSH_BATCH / 2) {
            tx.send(UsageEvent::default()).unwrap();
        }
        // Let the writer drain the channel (it yields at each insert attempt).
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let seen = ndjson_calls() - before;
        writer.abort();
        assert_eq!(
            seen, 1,
            "one failed attempt at FLUSH_BATCH, none per event after"
        );
    }

    /// S9-303: a read's flush-and-wait is acked even when nothing is
    /// buffered, so an idle reader never sits out the whole wait.
    #[tokio::test(flavor = "current_thread")]
    async fn flush_and_wait_acks_an_empty_writer() {
        let ch = Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", true));
        let (seen, acked) = writer_serializations(ch, 0).await;
        assert!(acked);
        assert_eq!(seen, 0);
    }

    /// S9-302: `record` stamps the event time, so a row deferred for minutes
    /// is not dated by its INSERT (`DEFAULT now64(3)`); a caller's own `ts`
    /// is kept.
    #[test]
    fn unstamped_events_get_the_record_time() {
        let before = chrono::Utc::now() - chrono::Duration::milliseconds(1);
        let mut ev = UsageEvent::default();
        stamp_ts(&mut ev);
        let ts = chrono::DateTime::parse_from_rfc3339(ev.ts.as_deref().unwrap()).unwrap();
        assert!(ts >= before && ts <= chrono::Utc::now());
        let mut own = UsageEvent {
            ts: Some("2026-01-02T03:04:05.006Z".into()),
            ..Default::default()
        };
        stamp_ts(&mut own);
        assert_eq!(own.ts.as_deref(), Some("2026-01-02T03:04:05.006Z"));
    }

    // S9-01: the writer flushes at most every 90 s (or per 2k rows), not every
    // 15 s / 200 rows — each flush is a part that gets merged into the month.
    // Checked at compile time.
    const _: () = {
        assert!(FLUSH_INTERVAL.as_secs() >= 60);
        assert!(FLUSH_BATCH >= 1_000);
        assert!(MAX_DEFER.as_secs() <= 30 * 60);
    };

    fn test_engine_with_ch(data_dir: PathBuf, ch: Arc<ClickHouse>) -> UsageEngine {
        let config = UsageConfig {
            enabled: true,
            ..UsageConfig::default()
        };
        let dirty_rollup_dates = Arc::new(std::sync::Mutex::new(RollupDirtyState::load(&data_dir)));
        UsageEngine {
            inner: RwLock::new(Inner {
                ch: Some(ch),
                ..Inner::default()
            }),
            config: RwLock::new(config),
            data_dir,
            reinit_lock: tokio::sync::Mutex::new(()),
            heal: Arc::new(HealSignal::default()),
            recovery: Arc::new(recovery::Recovery::default()),
            disk_cache: std::sync::Mutex::new(None),
            version_cache: std::sync::Mutex::new(None),
            totals_cache: tokio::sync::Mutex::new(TotalsCache::default()),
            totals_inflight: otto_core::keyed_lock::KeyedLocks::new(),
            summary_cache: std::sync::Mutex::new(SummaryCache::default()),
            metrics_buf: std::sync::Mutex::new(MetricsBuf::default()),
            last_metrics_read: AtomicU64::new(0),
            last_record: AtomicU64::new(0),
            idle_stop_secs: Arc::new(AtomicU64::new(IDLE_STOP_AFTER.as_secs())),
            idle_stop_changed: Arc::new(tokio::sync::Notify::new()),
            ch_woke: Arc::new(tokio::sync::Notify::new()),
            usage_gen: Arc::new(AtomicU64::new(0)),
            pending_legacy: Arc::new(AtomicU64::new(0)),
            flush_sync: Arc::new(FlushSync::default()),
            last_totals: std::sync::Mutex::new(HashMap::new()),
            ingestion: tokio::sync::OnceCell::new(),
            ingestion_delivery: tokio::sync::Mutex::new(()),
            ingestion_pending: AtomicU64::new(0),
            ingestion_checked: AtomicBool::new(false),
            ingestion_pending_since: std::sync::Mutex::new(None),
            tailer_status: std::sync::Mutex::new(None),
            sidebar_totals_cache: std::sync::Mutex::new(HashMap::new()),
            sidebar_totals_refreshing: std::sync::Mutex::new(std::collections::HashSet::new()),
            session_usage_cache: std::sync::Mutex::new(HashMap::new()),
            dirty_rollup_dates,
            rollup_backfilled: Arc::new(AtomicBool::new(false)),
            rollup_refresh_lock: tokio::sync::RwLock::new(()),
            bg_http: std::sync::LazyLock::new(bg_http_client),
            deferred_init_wake: Arc::new(tokio::sync::Notify::new()),
            initial_init_done: Arc::new(AtomicBool::new(true)),
            initial_init_notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    #[tokio::test]
    async fn dashboard_does_not_acknowledge_a_warm_cache_when_delivery_fails() {
        let dir = tempfile::tempdir().unwrap();
        let ch = Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", true));
        let engine = test_engine_with_ch(dir.path().to_path_buf(), ch);
        engine.ingestion_checked.store(true, Ordering::Release);
        let totals = Arc::new(vec![
            SessionTotals {
                total_tokens: 1,
                ..Default::default()
            };
            51
        ]);
        engine.summary_cache.lock().unwrap().put(
            SummaryCacheKey::from_scope(30, true, UsageScope::All),
            engine.usage_generation(),
            totals_window_day(),
            (
                UsageSummary {
                    total_tokens: 51,
                    ..Default::default()
                },
                totals,
            ),
        );
        let (summary, rows) = engine
            .summary_with_totals(30, true, UsageScope::All)
            .await
            .unwrap();
        let features = UsageEngine::classify_features(&rows, |_| "agent".into());
        assert_eq!(features[0].total_tokens, summary.total_tokens);
        assert_eq!(features[0].sessions, 51);

        // No writer acknowledges the request. A warm entry cannot mask the timeout.
        engine.pending_legacy.store(1, Ordering::SeqCst);
        assert!(engine
            .summary(30, true)
            .await
            .unwrap_err()
            .to_string()
            .contains("pending"));
        engine.pending_legacy.store(0, Ordering::SeqCst);
        assert_eq!(engine.summary(30, true).await.unwrap().total_tokens, 51);

        engine
            .commit_ingestion(serde_json::json!({"offset": 1}), &[UsageEvent::default()])
            .await
            .unwrap();
        assert!(engine
            .summary(30, true)
            .await
            .unwrap_err()
            .to_string()
            .contains("pending"));
        assert!(engine.has_pending_ingestion());
    }

    #[test]
    fn durable_ingestion_parked_action_respects_max_defer_and_high_water() {
        let now = std::time::Instant::now();
        // Small fresh batch defers while parked.
        assert_eq!(
            ingestion_parked_action(1, Some(now), false, MAX_DEFER),
            ParkedAction::Defer
        );
        // Explicit wake (foreground read / budget / shutdown) always wakes.
        assert_eq!(
            ingestion_parked_action(1, Some(now), true, MAX_DEFER),
            ParkedAction::Wake
        );
        // Oldest pending batch past MAX_DEFER wakes even on background timer.
        assert_eq!(
            ingestion_parked_action(
                1,
                Some(now - Duration::from_millis(20)),
                false,
                Duration::from_millis(10)
            ),
            ParkedAction::Wake
        );
        // Reaching the high-water mark wakes regardless of age.
        assert_eq!(
            ingestion_parked_action(INGESTION_WAKE_HIGH_WATER, Some(now), false, MAX_DEFER),
            ParkedAction::Wake
        );
    }

    #[tokio::test]
    async fn flush_ingestion_background_defers_while_parked_until_max_defer() {
        let tmp = tempfile::tempdir().unwrap();
        let ch = Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", true));
        let engine = test_engine_with_ch(tmp.path().to_path_buf(), Arc::clone(&ch));

        engine
            .commit_ingestion(serde_json::json!({"offset": 1}), &[UsageEvent::default()])
            .await
            .unwrap();

        // Background timer tick (`force_wake = false`) must NOT wake a parked
        // ClickHouse for a fresh small durable batch.
        engine.flush_ingestion_with(false).await.unwrap();
        assert!(
            ch.is_parked(),
            "small fresh batch must leave ClickHouse parked"
        );
        assert_eq!(
            engine
                .ingestion()
                .await
                .unwrap()
                .pending_count()
                .await
                .unwrap(),
            1
        );

        // Once the pending age exceeds MAX_DEFER, even the background tick
        // attempts to wake ClickHouse (which fails against the dummy test
        // binary path and raises heal since the failed wake leaves CH dead).
        *engine.ingestion_pending_since.lock().unwrap() =
            Some(std::time::Instant::now() - MAX_DEFER - Duration::from_secs(1));
        assert!(engine.flush_ingestion_with(false).await.is_err());
        assert!(!ch.is_parked());
        assert!(engine.heal.flag.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn flush_ingestion_raises_heal_when_clickhouse_is_dead() {
        let tmp = tempfile::tempdir().unwrap();
        // `parked = false` + `child = None` simulates a dead ClickHouse child
        // (`server_alive() == false`), with port 9 refusing HTTP inserts.
        let ch = Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", false));
        assert!(!ch.server_alive());
        let engine = test_engine_with_ch(tmp.path().to_path_buf(), ch);

        engine
            .commit_ingestion(serde_json::json!({"offset": 2}), &[UsageEvent::default()])
            .await
            .unwrap();

        assert!(!engine.heal.flag.load(Ordering::SeqCst));
        let err = engine.flush_ingestion().await;
        assert!(err.is_err());
        assert!(
            engine.heal.flag.load(Ordering::SeqCst),
            "dead ClickHouse insert failure must raise the self-heal signal"
        );
        // Row stays retained in the durable journal for replay after restart.
        assert_eq!(
            engine
                .ingestion()
                .await
                .unwrap()
                .pending_count()
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn shutdown_does_not_wake_idle_stopped_clickhouse() {
        let tmp = tempfile::tempdir().unwrap();
        let sentinel = tmp.path().join("clickhouse-was-spawned");
        let fake_bin = tmp.path().join("fake-clickhouse.sh");
        std::fs::write(
            &fake_bin,
            format!("#!/bin/sh\ntouch \"{}\"\nexit 1\n", sentinel.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).unwrap();
        }

        let ch = Arc::new(ClickHouse::for_tests_with_bin(
            fake_bin,
            "http://127.0.0.1:9",
            true,
        ));
        let engine = test_engine_with_ch(tmp.path().to_path_buf(), Arc::clone(&ch));
        let (tx, rx) = mpsc::unbounded_channel();
        let writer = spawn_writer(
            Arc::clone(&ch),
            rx,
            Arc::clone(&engine.heal),
            Arc::clone(&engine.usage_gen),
            Arc::clone(&engine.flush_sync),
            Arc::clone(&engine.pending_legacy),
            Arc::clone(&engine.dirty_rollup_dates),
        );
        {
            let mut inner = engine.inner.write().unwrap();
            inner.tx = Some(tx);
            inner.writer = Some(writer);
        }

        // Queue pending durable ingestion, buffered system metrics, and a
        // legacy buffered event while ClickHouse is idle-stopped.
        engine
            .commit_ingestion(serde_json::json!({"offset": 9}), &[UsageEvent::default()])
            .await
            .unwrap();
        engine
            .store_metric(&Metric {
                cpu_pct: 37.5,
                ..Default::default()
            })
            .await
            .unwrap();
        engine.record(UsageEvent {
            session_id: "legacy-s1".into(),
            ..Default::default()
        });

        let started = std::time::Instant::now();
        engine.shutdown().await;
        let elapsed = started.elapsed();

        assert!(
            !sentinel.exists(),
            "shutdown must never spawn/wake an idle-stopped ClickHouse binary"
        );
        assert_eq!(
            ch.park_stats().1,
            0,
            "shutdown must record zero ClickHouse lazy restarts"
        );
        assert!(
            elapsed < Duration::from_millis(250),
            "shutdown on idle-stopped ClickHouse should complete in ~0 ms, took {elapsed:?}"
        );
        // Durable ingestion row remains safely in SQLite for replay on next boot.
        let journal =
            crate::ingestion::IngestionJournal::open(&tmp.path().join("usage-ingestion.sqlite3"))
                .await
                .unwrap();
        assert_eq!(journal.pending_count().await.unwrap(), 1);
        journal.close().await;
    }

    #[tokio::test]
    async fn totals_cache_hit_is_not_blocked_by_other_window_flight() {
        let tmp = tempfile::tempdir().unwrap();
        let ch = Arc::new(ClickHouse::for_tests("http://127.0.0.1:9", true));
        let engine = test_engine_with_ch(tmp.path().to_path_buf(), Arc::clone(&ch));
        let cached = Arc::new(vec![SessionTotals {
            session_id: "s-cached".into(),
            cost_usd: 4.2,
            ..Default::default()
        }]);
        {
            let mut memo = engine.totals_cache.lock().await;
            engine.remember_totals(&mut memo, (7, true), engine.usage_generation(), &cached);
        }
        // Hold the per-key flight lock for an unrelated 180-day window.
        let _held_flight = engine.totals_inflight.lock(&(180, false)).await;

        let hit = tokio::time::timeout(
            Duration::from_millis(200),
            engine.session_totals_shared_on(&ch, 7, true),
        )
        .await
        .expect("cached 7-day read must not queue behind 180-day miss")
        .unwrap();
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].session_id, "s-cached");
    }

    #[tokio::test]
    async fn deferred_start_stays_idle_until_woken_or_shut_down() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = UsageConfig {
            enabled: true,
            retention_days: 30,
            clickhouse_path: Some("/nonexistent/clickhouse-deferred-test".into()),
            ..UsageConfig::default()
        };
        let engine = UsageEngine::start_deferred(
            cfg.clone(),
            tmp.path().to_path_buf(),
            Duration::from_secs(60),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            !engine.initial_init_done.load(Ordering::Acquire),
            "deferred ClickHouse init must stay parked during settle window"
        );
        let t0 = std::time::Instant::now();
        engine.ensure_initial_start().await;
        assert!(
            engine.initial_init_done.load(Ordering::Acquire),
            "ensure_initial_start must wake deferred init immediately"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "on-demand wake must not wait for the 60 s defer timer"
        );
        engine.shutdown().await;

        let engine2 =
            UsageEngine::start_deferred(cfg, tmp.path().to_path_buf(), Duration::from_secs(60))
                .await;
        let t1 = std::time::Instant::now();
        engine2.shutdown().await;
        assert!(
            t1.elapsed() < Duration::from_millis(200),
            "shutdown during deferred ClickHouse window must return immediately"
        );
    }

    #[tokio::test]
    async fn perf_guard_query_rows_if_running_zero_clickhouse_boot_wakes() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = UsageConfig {
            enabled: true,
            retention_days: 30,
            clickhouse_path: Some("/nonexistent/clickhouse-perf-guard".into()),
            ..UsageConfig::default()
        };
        let engine =
            UsageEngine::start_deferred(cfg, tmp.path().to_path_buf(), Duration::from_secs(60))
                .await;
        let res = engine.query_rows_if_running("SELECT 1").await.unwrap();
        assert!(
            res.is_none(),
            "query_rows_if_running must return None while ClickHouse is deferred/parked"
        );
        assert!(
            !engine.initial_init_done.load(Ordering::Acquire),
            "query_rows_if_running must trigger 0 ClickHouse boot wakes"
        );
        engine.shutdown().await;
    }
}

fn journal_error(e: sqlx::Error) -> otto_core::Error {
    otto_core::Error::Internal(format!("usage ingestion journal: {e}"))
}
