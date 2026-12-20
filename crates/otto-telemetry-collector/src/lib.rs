//! Local, explicitly opted-in application telemetry. All exports use OTLP through
//! a managed loopback collector, and all persisted signals use owned CH tables.
//!
//! The ClickHouse-backed half of telemetry: [`TelemetryService`] (buffering,
//! the managed collector, schema, analysis). Only the daemon composition root
//! (otto-server, ottod) depends on it; library crates instrument through the
//! leaf `otto-telemetry` (`context::measure*`), which knows nothing of
//! otto-usage. Re-exports the leaf so `otto_telemetry_collector::context` /
//! `SpanRecord` keep resolving here.
mod analysis;
mod collector;
mod otlp;
mod resource;
mod schema;
#[cfg(test)]
mod tests;
use anyhow::{bail, Context, Result};
pub use otto_telemetry::*;
use otto_usage::{ClickHouse, UsageEngine};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;
const QUEUE_LIMIT: usize = 4096;
const BATCH_LIMIT: usize = 512;
/// Per-minute resource maxima held between flushes (3 processes × ~22 h).
const POINT_LIMIT: usize = 4096;
/// Spike / profile log records held between flushes.
const LOG_LIMIT: usize = 256;
/// Buffered signals are handed to a short-lived collector this often, under a
/// BACKGROUND ClickHouse lease (no wake, no idle-clock reset), so telemetry
/// never keeps the idle-stopped engine resident on its own.
const FLUSH_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// While ClickHouse is idle-stopped, data waits at most this long (or until
/// the span queue is under pressure) before one flush wakes the engine.
const MAX_DEFER: Duration = Duration::from_secs(30 * 60);
/// Retry a failed flush after this long instead of hot-looping.
/// Minimum age of the last flush before a telemetry read requests another.
/// Every flush spawns a collector (a 363 MB Go binary living ≥ DRAIN_WAIT),
/// so a Telemetry page polling every 15 s must not pull one per ~45 s
/// (S9-04): two minutes keeps the view reasonably fresh at a fraction of it.
const READ_REFRESH_AFTER: Duration = Duration::from_secs(120);
/// TTL for in-memory navigation rollups before lazily re-querying an already-awake ClickHouse.
const NAV_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const FLUSH_BACKOFF: Duration = Duration::from_secs(60);
/// A failed scheduled analysis is retried after this long.
const ANALYSIS_BACKOFF: Duration = Duration::from_secs(15 * 60);
/// The first analysis runs this soon after telemetry is enabled (then on the
/// configured interval), so a new user sees results the same session.
const FIRST_ANALYSIS_AFTER: i64 = 3600;
/// Attempts per OTLP POST before the flush gives up and re-queues its data.
const SEND_ATTEMPTS: u32 = 3;
/// Fallback wait when a flush exported no countable records (batch
/// `flush_timeout` is 1 s); flushes that accepted spans/logs/metrics exit
/// `drain()` as soon as all exporter counters settle.
const DRAIN_WAIT: Duration = Duration::from_secs(2);
const DRAIN_DEADLINE: Duration = Duration::from_secs(25);
/// Canceled futures still account for drained records. An unacknowledged
/// request may have reached the collector, so this is not a claim of
/// end-to-end loss.
#[cfg(test)]
struct PendingExport<'a> {
    discarded: &'a AtomicU64,
    count: u64,
    accepted: bool,
}
#[cfg(test)]
impl Drop for PendingExport<'_> {
    fn drop(&mut self) {
        if !self.accepted {
            self.discarded.fetch_add(self.count, Ordering::Relaxed);
        }
    }
}
/// Log payloads drained from `pending_logs` for one batched OTLP POST. On drop
/// (send error or config-change cancellation), unsent entries are requeued if
/// still enabled, or dropped + counted on opt-out/shutdown.
struct PendingLogs<'a> {
    service: &'a TelemetryService,
    logs: Vec<Value>,
}
impl Drop for PendingLogs<'_> {
    fn drop(&mut self) {
        if !self.logs.is_empty() {
            self.service.requeue_logs(std::mem::take(&mut self.logs));
        }
    }
}
/// Spans drained from the queue for one OTLP export. On drop — whether from a
/// send error or a config-change cancellation in `run()` — unacknowledged spans
/// are requeued via [`TelemetryService::requeue`] (which preserves them while
/// enabled, and discards + counts them on opt-out/shutdown).
struct PendingSpans<'a> {
    service: &'a TelemetryService,
    spans: Vec<SpanRecord>,
}
impl Drop for PendingSpans<'_> {
    fn drop(&mut self) {
        if !self.spans.is_empty() {
            self.service.requeue(std::mem::take(&mut self.spans));
        }
    }
}
/// Resource points taken out of the buffer for one export. Whatever was not
/// acknowledged (`points[sent..]`) is merged back on drop — failure or
/// cancellation alike (S9-08).
struct PendingPoints<'a> {
    buffer: &'a Mutex<BTreeMap<(i64, String), ResourcePoint>>,
    dropped: &'a AtomicU64,
    points: Vec<ResourcePoint>,
    sent: usize,
}
impl Drop for PendingPoints<'_> {
    fn drop(&mut self) {
        if self.sent >= self.points.len() {
            return;
        }
        if let Ok(mut buffer) = self.buffer.lock() {
            for point in &self.points[self.sent..] {
                merge_point(&mut buffer, point, self.dropped);
            }
        }
    }
}
/// How one flush's records ended up, judged from the collector's exporter
/// counters at the end of the drain (S9-03).
#[derive(Debug, PartialEq)]
struct Settlement {
    /// Accepted spans confirmed written.
    exported: u64,
    /// Records the collector gave up on or still held when it was stopped.
    failed: u64,
    error: Option<String>,
}
/// A drain is only CONFIRMED when the exporter counters were readable and
/// every sending queue was empty: records still queued at the deadline die
/// with the collector's SIGKILL and never reach `send_failed`, and missing
/// counters prove nothing. Either way nothing accepted counts as exported.
fn settle(stats: Option<collector::ExporterStats>, accepted: u64) -> Settlement {
    match stats {
        None => Settlement {
            exported: 0,
            failed: accepted,
            error: Some(
                "Telemetry collector stopped before confirming its export; buffered records may be lost. See telemetry/collector.log.".into(),
            ),
        },
        Some(s) if s.queue_size > 0 => Settlement {
            exported: 0,
            failed: s.send_failed + s.queue_size,
            error: Some(format!(
                "Collector stopped with {} telemetry records still queued for ClickHouse (slow or waking engine); see telemetry/collector.log.",
                s.queue_size
            )),
        },
        // Queues empty but not every accepted span was written or given up
        // on (S9-307): a batch was still mid-retry when the collector stopped.
        Some(s) if s.sent_spans + s.failed_spans < accepted => {
            let unsettled = accepted - s.sent_spans - s.failed_spans;
            Settlement {
                exported: s.sent_spans.min(accepted),
                failed: accepted - s.sent_spans.min(accepted),
                error: Some(format!(
                    "Collector stopped with {unsettled} telemetry records still being retried against ClickHouse; see telemetry/collector.log."
                )),
            }
        }
        Some(s) if s.send_failed > 0 => Settlement {
            exported: accepted.saturating_sub(s.send_failed),
            failed: s.send_failed,
            error: Some(format!(
                "Collector could not write {} telemetry records to ClickHouse; see telemetry/collector.log.",
                s.send_failed
            )),
        },
        Some(_) => Settlement {
            exported: accepted,
            failed: 0,
            error: None,
        },
    }
}
/// Counts of records accepted by the collector during a single flush across
/// all three OTLP signals, used to exit `drain()` as soon as they settle.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ExportedCounts {
    spans: u64,
    logs: u64,
    metric_points: u64,
}
impl ExportedCounts {
    fn total(self) -> u64 {
        self.spans + self.logs + self.metric_points
    }
}
/// Whether a drain may stop: nothing queued and every accepted span, log
/// record, and metric point has either been sent or failed.
fn all_drained(stats: &collector::ExporterStats, exported: ExportedCounts) -> bool {
    stats.queue_size == 0
        && stats.sent_spans + stats.failed_spans >= exported.spans
        && stats.sent_logs + stats.failed_logs >= exported.logs
        && stats.sent_metrics + stats.failed_metrics >= exported.metric_points
}
#[cfg(test)]
fn drained(stats: &collector::ExporterStats, accepted: u64) -> bool {
    all_drained(
        stats,
        ExportedCounts {
            spans: accepted,
            ..Default::default()
        },
    )
}
#[derive(Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    schedule_started_at: Option<i64>,
    #[serde(default)]
    latest_profile: Option<NativeProfile>,
    #[serde(default)]
    dismissed_ids: std::collections::BTreeSet<String>,
    last_analysis_at: Option<i64>,
    suggestions: Vec<Suggestion>,
}
/// The collector and the ClickHouse lease live only inside one flush (see
/// [`FLUSH_INTERVAL`]); between flushes nothing telemetry-owned is resident.
#[derive(Default)]
struct Runtime {
    /// Engine + config revision the owned rollup schema was last ensured for.
    schema: Option<(Arc<ClickHouse>, u64)>,
    next_start: Option<Instant>,
    analysis_retry: Option<Instant>,
}
impl Runtime {
    async fn stop(&mut self) {
        self.schema = None;
        self.next_start = None;
    }
}
#[derive(Clone)]
struct NavCacheEntry {
    counts: Vec<NavigationCount>,
    refreshed_at: Option<Instant>,
}
#[derive(Default)]
struct NavCacheState {
    loaded_from_store: bool,
    entries: BTreeMap<u32, NavCacheEntry>,
}
#[derive(Default, Serialize, Deserialize)]
struct PersistedNavCache {
    #[serde(default)]
    days: BTreeMap<u32, Vec<NavigationCount>>,
}
pub struct TelemetryService {
    usage: Arc<UsageEngine>,
    dir: PathBuf,
    config: RwLock<TelemetryConfig>,
    enabled: AtomicBool,
    revision: AtomicU64,
    queue: Mutex<VecDeque<SpanRecord>>,
    /// Per-minute, per-process resource maxima awaiting the next flush (the
    /// rollup keeps per-minute maxima, so nothing it reads is lost).
    points: Mutex<BTreeMap<(i64, String), ResourcePoint>>,
    /// Pre-encoded OTLP log bodies (resource spikes, profile markers).
    pending_logs: Mutex<VecDeque<Value>>,
    last_flush: Mutex<Option<Instant>>,
    last_flush_at: Mutex<Option<i64>>,
    has_flushed: AtomicBool,
    flush_requested: AtomicBool,
    flush_notify: Notify,
    collector_failed: AtomicU64,
    collector_queue: AtomicU64,
    /// Set once an orphan recovery succeeded (at start, or by the first
    /// collector start after a failed one) — later starts skip the scans.
    orphans_recovered: AtomicBool,
    dropped: AtomicU64,
    exported: AtomicU64,
    ready: AtomicBool,
    nav_table_ready: AtomicBool,
    nav_cache: RwLock<NavCacheState>,
    op_table_ready: AtomicBool,
    error: RwLock<Option<String>>,
    persisted: RwLock<Persisted>,
    /// True once `analysis.json` has been hydrated (or confirmed absent) so
    /// disabled boots skip reading/parsing up to 2 MiB on the critical path.
    persisted_loaded: AtomicBool,
    persisted_load_lock: Mutex<()>,
    runtime: tokio::sync::Mutex<Runtime>,
    analysis_lock: tokio::sync::Mutex<()>,
    changed: Notify,
    sampling_changed: Notify,
    stopped: AtomicBool,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    sampling_worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    collector_process: resource::CollectorProcess,
    sampler: Arc<Mutex<resource::Sampler>>,
    spikes: Mutex<resource::SpikeDetector>,
    last_sample: Mutex<Option<Instant>>,
    last_profile: AtomicU64,
    profile_lock: tokio::sync::Mutex<()>,
    /// Serializes consent changes with profiler launch and resource publication.
    profile_launch: Mutex<()>,
    profile_cancel: Notify,
    #[cfg(test)]
    profile_setup_hook: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    #[cfg(test)]
    sample_publish_hook: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    /// Pause after a failed export ([`FLUSH_BACKOFF`]); tests shorten it so a
    /// recovery path is not a fixed minute of waiting.
    flush_backoff: Mutex<Duration>,
    // Skip system certificate setup at boot, especially when telemetry is off.
    http: std::sync::LazyLock<reqwest::Client>,
}
impl TelemetryService {
    pub async fn start(
        usage: Arc<UsageEngine>,
        dir: PathBuf,
        config: TelemetryConfig,
    ) -> Arc<Self> {
        let dir = dir.join("telemetry");
        let config = if config.validate().is_ok() {
            config
        } else {
            TelemetryConfig::default()
        };
        let (persisted, persisted_loaded, schedule_changed) = if config.enabled {
            let mut persisted: Persisted =
                match read_bounded(&dir.join("analysis.json"), 2 * 1024 * 1024).await {
                    Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
                    Err(_) => Persisted::default(),
                };
            let mut changed = false;
            if persisted.schedule_started_at.is_none() {
                persisted.schedule_started_at = Some(now_seconds());
                changed = true;
            }
            (persisted, true, changed)
        } else {
            // Disabled by default: defer reading up to 2 MiB of `analysis.json`
            // until a telemetry reader or opt-in actually accesses it.
            (Persisted::default(), false, false)
        };
        let service = Arc::new(Self {
            usage,
            dir,
            enabled: AtomicBool::new(config.enabled),
            config: RwLock::new(config),
            revision: AtomicU64::new(1),
            queue: Mutex::new(VecDeque::new()),
            points: Mutex::new(BTreeMap::new()),
            pending_logs: Mutex::new(VecDeque::new()),
            last_flush: Mutex::new(None),
            last_flush_at: Mutex::new(None),
            has_flushed: AtomicBool::new(false),
            flush_requested: AtomicBool::new(false),
            flush_notify: Notify::new(),
            collector_failed: AtomicU64::new(0),
            collector_queue: AtomicU64::new(0),
            orphans_recovered: AtomicBool::new(false),
            dropped: AtomicU64::new(0),
            exported: AtomicU64::new(0),
            ready: AtomicBool::new(false),
            nav_table_ready: AtomicBool::new(false),
            nav_cache: RwLock::new(NavCacheState::default()),
            op_table_ready: AtomicBool::new(false),
            error: RwLock::new(None),
            persisted: RwLock::new(persisted),
            persisted_loaded: AtomicBool::new(persisted_loaded),
            persisted_load_lock: Mutex::new(()),
            runtime: tokio::sync::Mutex::new(Runtime::default()),
            analysis_lock: tokio::sync::Mutex::new(()),
            changed: Notify::new(),
            sampling_changed: Notify::new(),
            stopped: AtomicBool::new(false),
            worker: Mutex::new(None),
            sampling_worker: Mutex::new(None),
            collector_process: Arc::new(Mutex::new(None)),
            sampler: Arc::new(Mutex::new(resource::Sampler::new())),
            spikes: Mutex::new(resource::SpikeDetector::default()),
            last_sample: Mutex::new(None),
            last_profile: AtomicU64::new(0),
            profile_lock: tokio::sync::Mutex::new(()),
            profile_launch: Mutex::new(()),
            profile_cancel: Notify::new(),
            #[cfg(test)]
            profile_setup_hook: Mutex::new(None),
            #[cfg(test)]
            sample_publish_hook: Mutex::new(None),
            flush_backoff: Mutex::new(FLUSH_BACKOFF),
            http: std::sync::LazyLock::new(|| {
                reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .expect("local telemetry HTTP client")
            }),
        });
        if schedule_changed {
            let _lock = service.analysis_lock.lock().await;
            if service.save().await.is_err() {
                *service.error.write().unwrap_or_else(|e| e.into_inner()) =
                    Some("Could not persist telemetry analysis schedule".into());
            }
        }
        let worker = service.clone();
        *service.worker.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(tokio::spawn(async move {
                worker.run().await;
            }));
        let sampling = service.clone();
        *service
            .sampling_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(tokio::spawn(async move {
            sampling.run_sampling().await;
        }));
        service
    }
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
    pub fn config(&self) -> TelemetryConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    fn ensure_persisted_loaded(&self) {
        if self.persisted_loaded.load(Ordering::Acquire) {
            return;
        }
        let _guard = self
            .persisted_load_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.persisted_loaded.load(Ordering::Acquire) {
            return;
        }
        if let Ok(bytes) = read_bounded_sync(&self.dir.join("analysis.json"), 2 * 1024 * 1024) {
            if let Ok(loaded) = serde_json::from_slice::<Persisted>(&bytes) {
                let mut state = self.persisted.write().unwrap_or_else(|e| e.into_inner());
                let is_empty = state.schedule_started_at.is_none()
                    && state.latest_profile.is_none()
                    && state.dismissed_ids.is_empty()
                    && state.last_analysis_at.is_none()
                    && state.suggestions.is_empty();
                if is_empty {
                    *state = loaded;
                }
            }
        }
        self.persisted_loaded.store(true, Ordering::Release);
    }
    pub fn status(&self) -> TelemetryStatus {
        self.ensure_persisted_loaded();
        let c = self.config();
        let last = self
            .persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .last_analysis_at;
        TelemetryStatus {
            enabled: self.enabled(),
            collector_ready: self.ready.load(Ordering::Relaxed),
            collector_version: collector::VERSION.into(),
            queued: self.queue.lock().unwrap_or_else(|e| e.into_inner()).len(),
            buffered_samples: self.points.lock().unwrap_or_else(|e| e.into_inner()).len()
                + self
                    .pending_logs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .len(),
            dropped: self.dropped.load(Ordering::Relaxed),
            exported: self.exported.load(Ordering::Relaxed),
            collector_send_failed: self.collector_failed.load(Ordering::Relaxed),
            collector_queue_size: self.collector_queue.load(Ordering::Relaxed),
            last_flush_at: *self.last_flush_at.lock().unwrap_or_else(|e| e.into_inner()),
            last_error: self.error.read().unwrap_or_else(|e| e.into_inner()).clone(),
            last_analysis_at: last,
            next_analysis_at: c.enabled.then(|| self.next_analysis_at(&c)),
            native_profiling_supported: cfg!(target_os = "macos"),
        }
    }
    /// The first pass runs [`FIRST_ANALYSIS_AFTER`] after enabling (capped by
    /// the interval); every later pass follows the configured interval.
    fn next_analysis_at(&self, c: &TelemetryConfig) -> i64 {
        let state = self.persisted.read().unwrap_or_else(|e| e.into_inner());
        let interval = i64::from(c.analysis_interval_hours) * 3600;
        match state.last_analysis_at {
            Some(last) => last + interval,
            None => {
                state.schedule_started_at.unwrap_or_else(now_seconds)
                    + FIRST_ANALYSIS_AFTER.min(interval)
            }
        }
    }
    pub async fn configure(&self, config: TelemetryConfig) -> Result<()> {
        config.validate()?;
        if config.enabled {
            let _lock = self.analysis_lock.lock().await;
            self.ensure_persisted_loaded();
            if self
                .persisted
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .schedule_started_at
                .is_none()
            {
                self.persisted
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .schedule_started_at = Some(now_seconds());
                self.save().await?;
            }
        }
        {
            let _launch = self
                .profile_launch
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.enabled.store(config.enabled, Ordering::SeqCst);
            *self.config.write().unwrap_or_else(|e| e.into_inner()) = config.clone();
            self.revision.fetch_add(1, Ordering::SeqCst);
        }
        if !config.enabled {
            self.clear_buffers();
        }
        self.changed.notify_one();
        self.sampling_changed.notify_one();
        if !config.enabled || !config.native_profiling {
            self.profile_cancel.notify_waiters();
        }
        if !config.enabled {
            self.runtime.lock().await.stop().await;
            self.ready.store(false, Ordering::Relaxed);
            *self.last_sample.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *self.sampler.lock().unwrap_or_else(|e| e.into_inner()) = resource::Sampler::new();
            *self.spikes.lock().unwrap_or_else(|e| e.into_inner()) =
                resource::SpikeDetector::default();
        }
        Ok(())
    }
    fn clear_buffers(&self) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        self.dropped.fetch_add(q.len() as u64, Ordering::Relaxed);
        q.clear();
        self.points
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.pending_logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    /// Ask the worker to flush promptly, waking ClickHouse if needed.
    pub fn request_flush(&self) {
        self.flush_requested.store(true, Ordering::SeqCst);
        self.flush_notify.notify_one();
    }
    /// A telemetry READ (which queries, so wakes ClickHouse anyway) pulls the
    /// buffered data forward, so the view catches up within seconds instead
    /// of the next scheduled flush. Rate-limited so a polling page cannot
    /// spawn a collector per poll.
    fn refresh_on_read(&self) {
        if self.enabled()
            && self
                .last_flush
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none_or(|t| t.elapsed() >= READ_REFRESH_AFTER)
        {
            self.request_flush();
        }
    }
    fn push_log(&self, body: Value) {
        {
            let mut logs = self.pending_logs.lock().unwrap_or_else(|e| e.into_inner());
            if logs.len() >= LOG_LIMIT {
                logs.pop_front();
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            logs.push_back(body);
        }
        if !self.has_flushed.load(Ordering::Relaxed) {
            self.flush_notify.notify_one();
        }
    }
    /// Put unsent log payloads back at the front on a failed/canceled flush.
    fn requeue_logs(&self, logs: Vec<Value>) {
        let mut pending = self.pending_logs.lock().unwrap_or_else(|e| e.into_inner());
        if !self.enabled() {
            self.dropped.fetch_add(logs.len() as u64, Ordering::Relaxed);
            return;
        }
        for body in logs.into_iter().rev() {
            if pending.len() >= LOG_LIMIT {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            pending.push_front(body);
        }
    }
    /// Keep the per-minute maximum of each resource gauge (what the
    /// `resource_minutes` rollup stores), bounded by [`POINT_LIMIT`].
    fn buffer_point(&self, point: &ResourcePoint) {
        merge_point(
            &mut self.points.lock().unwrap_or_else(|e| e.into_inner()),
            point,
            &self.dropped,
        );
        if !self.has_flushed.load(Ordering::Relaxed) {
            self.flush_notify.notify_one();
        }
    }
    /// Put spans that a failed flush could not deliver back at the front.
    fn requeue(&self, spans: Vec<SpanRecord>) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if !self.enabled() {
            self.dropped
                .fetch_add(spans.len() as u64, Ordering::Relaxed);
            return;
        }
        for span in spans.into_iter().rev() {
            if queue.len() >= QUEUE_LIMIT {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            queue.push_front(span);
        }
    }
    pub fn record(&self, span: SpanRecord) -> bool {
        if !self.enabled() {
            return false;
        }
        if span.validate().is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let notify = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if !self.enabled() {
                return false;
            }
            if queue.len() == QUEUE_LIMIT {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            queue.push_back(span);
            queue.len() >= QUEUE_LIMIT / 2 || !self.has_flushed.load(Ordering::Relaxed)
        };
        if notify {
            self.flush_notify.notify_one();
        }
        true
    }
    /// Enqueue spans already validated by the caller (e.g. `validate_ui_batch`),
    /// acquiring the queue lock once for the whole batch.
    pub fn record_validated_batch(&self, spans: Vec<SpanRecord>) -> usize {
        if !self.enabled() || spans.is_empty() {
            return 0;
        }
        let (accepted, notify) = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if !self.enabled() {
                return 0;
            }
            let room = QUEUE_LIMIT.saturating_sub(queue.len());
            let take = spans.len().min(room);
            let dropped = spans.len() - take;
            if dropped > 0 {
                self.dropped.fetch_add(dropped as u64, Ordering::Relaxed);
            }
            queue.extend(spans.into_iter().take(take));
            let notify = take > 0
                && (queue.len() >= QUEUE_LIMIT / 2 || !self.has_flushed.load(Ordering::Relaxed));
            (take, notify)
        };
        if notify {
            self.flush_notify.notify_one();
        }
        accepted
    }
    /// Open the ingestion gate without starting a collector (tests in
    /// dependent crates; never downloads or spawns anything).
    #[doc(hidden)]
    pub fn enable_ingestion_for_tests(&self) {
        self.enabled.store(true, Ordering::SeqCst);
    }
    #[doc(hidden)]
    pub fn queued_spans_for_tests(&self) -> Vec<SpanRecord> {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }
    pub fn suggestions(&self) -> Vec<Suggestion> {
        self.ensure_persisted_loaded();
        self.persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .suggestions
            .iter()
            .filter(|s| !s.dismissed)
            .cloned()
            .collect()
    }
    async fn save(&self) -> Result<()> {
        self.persisted_loaded.store(true, Ordering::Release);
        self.ensure_private_dir().await?;
        let bytes = serde_json::to_vec(&*self.persisted.read().unwrap_or_else(|e| e.into_inner()))?;
        collector::write_atomic_async(&self.dir.join("analysis.json"), &bytes).await?;
        Ok(())
    }
    pub async fn dismiss(&self, id: &str) -> Result<()> {
        let _lock = self.analysis_lock.lock().await;
        self.ensure_persisted_loaded();
        {
            let mut state = self.persisted.write().unwrap_or_else(|e| e.into_inner());
            if state.dismissed_ids.len() >= 4096 && !state.dismissed_ids.contains(id) {
                bail!("telemetry dismissal history is full");
            }
            let Some(s) = state.suggestions.iter_mut().find(|s| s.id == id) else {
                bail!("recommendation not found")
            };
            s.dismissed = true;
            state.dismissed_ids.insert(id.to_owned());
        }
        self.save().await
    }
    async fn ensure_private_dir(&self) -> Result<()> {
        tokio::fs::create_dir_all(&self.dir).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700)).await?;
        }
        Ok(())
    }
    pub fn latest_profile(&self) -> Option<NativeProfile> {
        self.ensure_persisted_loaded();
        self.persisted
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .latest_profile
            .clone()
    }
    pub async fn overview(&self, hours: u32) -> Result<TelemetryOverview> {
        let hours = hours.clamp(1, self.config().metrics_days * 24);
        self.refresh_on_read();
        if !self.enabled() && !self.op_table_ready.load(Ordering::Relaxed) {
            let exists=self.usage.query_rows("SELECT count() n FROM system.tables WHERE database='otto_telemetry' AND name='operation_minutes'").await;
            if !exists.is_ok_and(|rows| rows.first().is_some_and(|row| number(row, "n") > 0.0)) {
                return Ok(TelemetryOverview {
                    hours,
                    operations: Vec::new(),
                    resources: Vec::new(),
                    status: self.status(),
                });
            }
            self.op_table_ready.store(true, Ordering::Relaxed);
        }
        let op_hours = hours.min(self.config().traces_days * 24);
        let resources_sql = schema::resources(hours);
        let (operations, rows) = tokio::try_join!(self.operation_rows(op_hours), async {
            self.usage
                .query_rows(&resources_sql)
                .await
                .map_err(anyhow::Error::from)
        })?;
        let mut points: BTreeMap<(i64, String), ResourcePoint> = BTreeMap::new();
        for row in rows {
            let time = number(&row, "timestamp") as i64;
            let process = string(&row, "process");
            let point = points
                .entry((time, process.clone()))
                .or_insert(ResourcePoint {
                    timestamp: time,
                    process,
                    cpu_percent: None,
                    rss_mb: None,
                    host_load: None,
                });
            match string(&row, "metric").as_str() {
                "otto.process.cpu" => point.cpu_percent = Some(number(&row, "value")),
                "otto.process.rss" => point.rss_mb = Some(number(&row, "value")),
                "otto.host.load" => point.host_load = Some(number(&row, "value")),
                _ => {}
            }
        }
        Ok(TelemetryOverview {
            hours,
            operations,
            resources: points.into_values().collect(),
            status: self.status(),
        })
    }
    /// Whether the navigation cache has already been hydrated from persisted
    /// `settings` (`telemetry_nav_cache`) during this daemon lifetime.
    pub fn nav_cache_loaded(&self) -> bool {
        self.nav_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .loaded_from_store
    }
    /// Navigations per module and device class over the last `days` (1–30),
    /// served from RAM / `telemetry_nav_cache` without waking a deferred or
    /// parked ClickHouse. Lazily refreshes only when ClickHouse is already
    /// running and the cached entry is absent or past [`NAV_CACHE_TTL`].
    pub async fn navigation(&self, days: u32) -> Result<Vec<NavigationCount>> {
        self.navigation_inner(days, None, false)
            .await
            .map(|(v, _)| v)
    }
    /// Same as [`Self::navigation`], accepting a persisted `telemetry_nav_cache`
    /// JSON value on cold start and returning an updated JSON value when a live
    /// ClickHouse refresh changed the cached entries.
    pub async fn navigation_cached(
        &self,
        days: u32,
        persisted: Option<Value>,
    ) -> Result<(Vec<NavigationCount>, Option<Value>)> {
        self.navigation_inner(days, persisted, true).await
    }
    async fn navigation_inner(
        &self,
        days: u32,
        persisted: Option<Value>,
        mark_store_loaded: bool,
    ) -> Result<(Vec<NavigationCount>, Option<Value>)> {
        let days = days.clamp(1, 30);
        let (cached_counts, fresh) = {
            let mut state = self.nav_cache.write().unwrap_or_else(|e| e.into_inner());
            if !state.loaded_from_store && (mark_store_loaded || persisted.is_some()) {
                if let Some(raw) = persisted {
                    if let Ok(disk) = serde_json::from_value::<PersistedNavCache>(raw) {
                        for (d, counts) in disk.days {
                            state
                                .entries
                                .entry(d.clamp(1, 30))
                                .or_insert(NavCacheEntry {
                                    counts,
                                    refreshed_at: None,
                                });
                        }
                    }
                }
                state.loaded_from_store = true;
            }
            match state.entries.get(&days) {
                Some(entry) => (
                    Some(entry.counts.clone()),
                    entry
                        .refreshed_at
                        .is_some_and(|at| at.elapsed() < NAV_CACHE_TTL),
                ),
                None => (None, false),
            }
        };
        if fresh {
            return Ok((cached_counts.unwrap_or_default(), None));
        }
        // Non-waking probe: never wake a deferred or idle-parked ClickHouse.
        if !self.nav_table_ready.load(Ordering::Relaxed) {
            let exists = self
                .usage
                .query_rows_if_running("SELECT count() n FROM system.tables WHERE database='otto_telemetry' AND name='navigation_days'")
                .await;
            match exists {
                Ok(None) => return Ok((cached_counts.unwrap_or_default(), None)),
                Ok(Some(rows)) if rows.first().is_some_and(|row| number(row, "n") > 0.0) => {
                    self.nav_table_ready.store(true, Ordering::Relaxed);
                }
                Ok(Some(_)) | Err(_) => {
                    return Ok((cached_counts.unwrap_or_default(), None));
                }
            }
        }
        let rows = match self
            .usage
            .query_rows_if_running(&schema::navigation(days))
            .await
        {
            Ok(Some(rows)) => rows,
            Ok(None) => return Ok((cached_counts.unwrap_or_default(), None)),
            Err(err) => {
                self.nav_table_ready.store(false, Ordering::Relaxed);
                if let Some(counts) = cached_counts {
                    return Ok((counts, None));
                }
                return Err(err.into());
            }
        };
        let counts: Vec<NavigationCount> = rows
            .into_iter()
            .map(|r| NavigationCount {
                module: string(&r, "module"),
                device: string(&r, "device"),
                count: number(&r, "count") as u64,
            })
            .collect();
        let dirty = {
            let mut state = self.nav_cache.write().unwrap_or_else(|e| e.into_inner());
            let changed = state
                .entries
                .get(&days)
                .is_none_or(|prev| prev.counts != counts);
            state.entries.insert(
                days,
                NavCacheEntry {
                    counts: counts.clone(),
                    refreshed_at: Some(Instant::now()),
                },
            );
            state.loaded_from_store = true;
            if changed {
                let snapshot = PersistedNavCache {
                    days: state
                        .entries
                        .iter()
                        .map(|(&d, e)| (d, e.counts.clone()))
                        .collect(),
                };
                serde_json::to_value(snapshot).ok()
            } else {
                None
            }
        };
        Ok((counts, dirty))
    }
    async fn operation_rows(&self, hours: u32) -> Result<Vec<OperationSummary>> {
        self.operation_query(&schema::operations(hours)).await
    }
    async fn operation_query(&self, sql: &str) -> Result<Vec<OperationSummary>> {
        Ok(self
            .usage
            .query_rows(sql)
            .await?
            .into_iter()
            .map(|r| OperationSummary {
                component: string(&r, "component"),
                name: string(&r, "name"),
                count: number(&r, "count") as u64,
                errors: number(&r, "errors") as u64,
                p50_ms: number(&r, "p50_ms"),
                p95_ms: number(&r, "p95_ms"),
                p99_ms: None,
                max_ms: number(&r, "max_ms"),
                total_ms: number(&r, "total_ms"),
                trace_id: string(&r, "trace_id"),
            })
            .collect())
    }
    pub async fn analyze(&self) -> Result<Vec<Suggestion>> {
        if !self.enabled() {
            bail!("enable telemetry before analyzing");
        }
        let _lock = self.analysis_lock.lock().await;
        let c = self.config();
        let now = now_seconds();
        let spike_sql = format!(
            "SELECT process,countMerge(calls) count,maxMerge(cpu) cpu,maxMerge(rss) rss FROM otto_telemetry.spike_minutes WHERE minute>=now()-INTERVAL {} HOUR GROUP BY process LIMIT 8 SETTINGS max_execution_time=5,max_memory_usage=67108864",
            c.analysis_window_hours.min(c.logs_days * 24)
        );
        let ops_and_self = async {
            let mut operations = self.operation_query(&schema::slow_operations(&c)).await?;
            // Self time & p99 are best effort: without them ranking falls back to
            // the inclusive total (still collapsing candidates that share a trace).
            let mut self_ms: std::collections::HashMap<(String, String), f64> = Default::default();
            if !operations.is_empty() {
                let names: Vec<&str> = operations.iter().map(|op| op.name.as_str()).collect();
                if let Some(sql) = schema::self_times(&c, &names) {
                    if let Ok(rows) = self.usage.query_rows(&sql).await {
                        let mut p99_map: std::collections::HashMap<(String, String), f64> =
                            std::collections::HashMap::with_capacity(rows.len());
                        for r in &rows {
                            let key = (string(r, "component"), string(r, "name"));
                            self_ms.insert(key.clone(), number(r, "self_ms"));
                            let p99 = number(r, "p99_ms");
                            if p99 > 0.0 {
                                p99_map.insert(key, p99);
                            }
                        }
                        for op in &mut operations {
                            op.p99_ms = p99_map
                                .get(&(op.component.clone(), op.name.clone()))
                                .copied();
                        }
                    }
                }
            }
            Ok::<_, anyhow::Error>((operations, self_ms))
        };
        let ((operations, self_ms), spike_rows) = tokio::try_join!(ops_and_self, async {
            self.usage
                .query_rows(&spike_sql)
                .await
                .map_err(anyhow::Error::from)
        })?;
        let mut suggestions = analysis::rank(&operations, &self_ms, &c, now);
        for row in spike_rows {
            let component = string(&row, "process");
            suggestions.push(Suggestion{id:analysis::id("resource",&component,"resource.spike"),kind:"resource".into(),component,name:"resource.spike".into(),count:number(&row,"count")as u64,p50_ms:0.0,p95_ms:0.0,p99_ms:None,max_ms:0.0,total_ms:0.0,self_ms:None,threshold_ms:0.0,window_hours:c.analysis_window_hours.min(c.logs_days*24),observed_at:now,action:"Compare measured process CPU and RSS around this spike. If it recurs in the daemon, capture a native profile and inspect the sampled functions.".into(),trace_id:String::new(),dismissed:false,peak_cpu_percent:Some(number(&row,"cpu")),peak_rss_mb:Some(number(&row,"rss"))});
        }
        {
            let mut state = self.persisted.write().unwrap_or_else(|e| e.into_inner());
            for suggestion in &mut suggestions {
                suggestion.dismissed = state.dismissed_ids.contains(&suggestion.id)
                    || state
                        .suggestions
                        .iter()
                        .any(|old| old.id == suggestion.id && old.dismissed);
            }
            state.suggestions = suggestions;
            state.last_analysis_at = Some(now);
        }
        self.save().await?;
        Ok(self.suggestions())
    }
    pub async fn trace(&self, id: &str) -> Result<Vec<SpanRecord>> {
        if !valid_id(id, 32) {
            bail!("invalid trace ID");
        }
        self.refresh_on_read();
        let rows = self
            .usage
            .query_rows(&schema::trace(id, self.config().traces_days))
            .await?;
        Ok(rows
            .into_iter()
            .map(|mut r| {
                let mut attrs = r
                    .as_object_mut()
                    .and_then(|o| o.remove("SpanAttributes"))
                    .and_then(|v| match v {
                        Value::Object(m) => Some(m),
                        _ => None,
                    });
                let component = attrs
                    .as_mut()
                    .and_then(|a| a.remove("otto.component"))
                    .and_then(|v| match v {
                        Value::String(s) => Some(s),
                        _ => None,
                    })
                    .unwrap_or_default();
                let otto_status = attrs
                    .as_mut()
                    .and_then(|a| a.remove("otto.status"))
                    .and_then(|v| match v {
                        Value::String(s) => Some(s),
                        _ => None,
                    });
                let parent_span_id = r["ParentSpanId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let name = r["SpanName"]
                    .as_str()
                    .unwrap_or_default()
                    .trim_end_matches(otlp::CANCELLED_SUFFIX)
                    .to_owned();
                let kind = r["SpanKind"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let status = span_status(
                    r["StatusCode"].as_str().unwrap_or_default(),
                    otto_status.as_deref(),
                )
                .into();
                SpanRecord {
                    trace_id: string(&r, "TraceId"),
                    span_id: string(&r, "SpanId"),
                    parent_span_id,
                    name,
                    component,
                    kind,
                    start_unix_nano: r["started"]
                        .as_u64()
                        .or_else(|| r["started"].as_str().and_then(|s| s.parse().ok()))
                        .unwrap_or_default(),
                    duration_ms: number(&r, "Duration") / 1e6,
                    status,
                    attributes: attrs.map(|m| m.into_iter().collect()).unwrap_or_default(),
                }
            })
            .collect())
    }
    pub async fn profile(&self) -> Result<NativeProfile> {
        let _lock = self
            .profile_lock
            .try_lock()
            .context("a native profile is already running")?;
        if !self.enabled() || !self.config().native_profiling {
            bail!("enable telemetry and native profiling first");
        }
        if !cfg!(target_os = "macos") {
            bail!("native profiles are supported on macOS only");
        }
        let now = now_seconds() as u64;
        let last = self.last_profile.load(Ordering::Relaxed);
        if last > 0 && now.saturating_sub(last) < 60 {
            bail!("wait 60 seconds between profiles");
        }
        let revision = self.revision.load(Ordering::SeqCst);
        let cancelled = self.profile_cancel.notified();
        tokio::pin!(cancelled);
        cancelled.as_mut().enable();
        self.last_profile.store(now, Ordering::Relaxed);
        #[cfg(test)]
        {
            let hook = self
                .profile_setup_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some((arrived, resume)) = hook {
                arrived.notify_one();
                resume.notified().await;
            }
        }
        self.ensure_private_dir().await?;
        // NamedTempFile creates mode 0600 and unlinks on every error/cancellation path.
        let raw = tempfile::NamedTempFile::new_in(&self.dir)?;
        let mut child = {
            let _launch = self
                .profile_launch
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.enabled()
                || !self.config().native_profiling
                || self.revision.load(Ordering::SeqCst) != revision
            {
                bail!("profiling was disabled during setup");
            }
            tokio::process::Command::new("/usr/bin/sample")
                .args([
                    std::process::id().to_string(),
                    "3".into(),
                    "10".into(),
                    "-file".into(),
                ])
                .arg(raw.path())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()?
        };
        let result = tokio::select! {
            biased;
            _=&mut cancelled=>None,
            result=tokio::time::timeout(Duration::from_secs(10),child.wait())=>Some(result),
        };
        if !matches!(result,Some(Ok(Ok(status)))if status.success()) {
            let _ = child.kill().await;
            bail!("native sampling failed or timed out");
        }
        let contents = if tokio::fs::metadata(raw.path()).await?.len() <= 2 * 1024 * 1024 {
            tokio::fs::read_to_string(raw.path()).await?
        } else {
            String::new()
        };
        drop(raw);
        if !self.enabled()
            || !self.config().native_profiling
            || self.revision.load(Ordering::SeqCst) != revision
        {
            bail!("profiling was disabled during capture");
        }
        let profile = NativeProfile {
            captured_at: now as i64,
            duration_seconds: 3,
            format: "macos-sampled-stacks".into(),
            frames: resource::sanitize_profile(&contents),
        };
        if profile.frames.is_empty() {
            bail!("native sampler returned no usable function frames");
        }
        {
            let _lock = self.analysis_lock.lock().await;
            if !self.enabled() || self.revision.load(Ordering::SeqCst) != revision {
                bail!("profiling was disabled before saving");
            }
            self.persisted
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .latest_profile = Some(profile.clone());
            self.save().await?;
        }
        // A safe metadata span links the local sampled-stack artifact to telemetry.
        self.record(SpanRecord::new("native.profile", "daemon", 3000.0));
        self.push_log(otlp::profile(&profile));
        Ok(profile)
    }
    pub async fn shutdown(&self) {
        {
            let _launch = self
                .profile_launch
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.enabled.store(false, Ordering::SeqCst);
            self.stopped.store(true, Ordering::SeqCst);
            self.revision.fetch_add(1, Ordering::SeqCst);
        }
        self.profile_cancel.notify_waiters();
        self.changed.notify_one();
        self.sampling_changed.notify_one();
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(worker) = worker {
            let _ = worker.await;
        }
        let sampling = self
            .sampling_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(sampling) = sampling {
            let _ = sampling.await;
        }
        self.runtime.lock().await.stop().await;
        self.clear_buffers();
        self.ready.store(false, Ordering::Relaxed);
    }
    async fn run(self: Arc<Self>) {
        // Recover any collector orphaned by an unclean daemon exit on the
        // background worker (even when consent is off) so daemon cold boot
        // never blocks on process-table scans, while staying serialized ahead
        // of the first `flush()` -> `Collector::start()`.
        if !self.stopped.load(Ordering::Relaxed) {
            match collector::recover_orphans(&self.dir).await {
                Ok(()) => self.orphans_recovered.store(true, Ordering::Relaxed),
                Err(_) => {
                    *self.error.write().unwrap_or_else(|e| e.into_inner()) = Some(
                        "Could not recover managed telemetry collector: another owner is active or ownership could not be verified"
                            .to_owned(),
                    );
                }
            }
        }
        loop {
            if self.stopped.load(Ordering::Relaxed) {
                break;
            }
            if !self.enabled() {
                self.changed.notified().await;
                continue;
            }
            // A config change cancels an in-flight flush: its collector is
            // killed on drop and the lease released with it.
            tokio::select! {
                // A flush request may have woken us alongside a config change.
                // Consume the change before tick can claim the request, then
                // re-evaluate immediately instead of sleeping a full interval.
                biased;
                _ = self.changed.notified() => continue,
                result=self.tick()=>{
                    if let Err(error) = result {
                        if self.enabled() {
                            #[cfg(test)] eprintln!("telemetry tick error: {error:?}");
                            #[cfg(not(test))] let _ = error;
                            *self.error.write().unwrap_or_else(|e| e.into_inner())=Some("Local telemetry export failed; buffered data is kept and retried automatically. Check the embedded ClickHouse engine and telemetry/collector.log.".into());
                            self.ready.store(false,Ordering::Relaxed);
                            let backoff=*self.flush_backoff.lock().unwrap_or_else(|e| e.into_inner());
                            self.runtime.lock().await.next_start=Some(Instant::now()+backoff);
                        }
                    }
                }
            }
            let sleep_for = self.next_wakeup().await;
            tokio::select! {
                _ = self.changed.notified() => {},
                _ = self.flush_notify.notified() => {},
                _ = tokio::time::sleep(sleep_for) => {},
            }
        }
        self.runtime.lock().await.stop().await;
    }
    /// Compute the next deadline `run()` needs to wake for (scheduled flush,
    /// backoff expiry, defer limit, or scheduled analysis), avoiding a 1 s poll.
    async fn next_wakeup(&self) -> Duration {
        let now = Instant::now();
        let mut wait = FLUSH_INTERVAL;
        let (next_start, analysis_retry) = {
            let rt = self.runtime.lock().await;
            (rt.next_start, rt.analysis_retry)
        };
        if let Some(when) = next_start {
            if when > now {
                wait = wait.min(when.saturating_duration_since(now));
            }
        }
        if let Some(last) = *self.last_flush.lock().unwrap_or_else(|e| e.into_inner()) {
            let flush_at = last + FLUSH_INTERVAL;
            if flush_at > now {
                wait = wait.min(flush_at.saturating_duration_since(now));
            } else {
                let defer_at = last + MAX_DEFER;
                if defer_at > now {
                    wait = wait.min(defer_at.saturating_duration_since(now));
                }
            }
        }
        let c = self.config();
        let analysis_secs = (self.next_analysis_at(&c) - now_seconds()).max(0) as u64;
        let analysis_wait = match analysis_retry {
            Some(when) if when > now => when.saturating_duration_since(now),
            _ => Duration::from_secs(analysis_secs),
        };
        if !analysis_wait.is_zero() {
            wait = wait.min(analysis_wait);
        }
        wait.max(Duration::from_millis(100))
    }
    #[cfg(test)]
    pub(crate) fn set_flush_backoff(&self, backoff: Duration) {
        *self.flush_backoff.lock().unwrap_or_else(|e| e.into_inner()) = backoff;
    }
    async fn tick(&self) -> Result<()> {
        let c = self.config();
        if !c.enabled {
            return Ok(());
        }
        if !self.enabled() {
            return Ok(());
        }
        let (due, must_wake) = self.flush_due();
        let backoff = self
            .runtime
            .lock()
            .await
            .next_start
            .is_some_and(|when| when > Instant::now());
        if due && !backoff {
            self.flush(&c, must_wake).await?;
        }
        let retry = self.runtime.lock().await.analysis_retry;
        if now_seconds() >= self.next_analysis_at(&c)
            && retry.is_none_or(|when| when <= Instant::now())
        {
            // A failed analysis is not an export failure: never restart the
            // pipeline for it, retry later and surface it in status.
            if self.analyze().await.is_err() && self.enabled() {
                self.runtime.lock().await.analysis_retry = Some(Instant::now() + ANALYSIS_BACKOFF);
                *self.error.write().unwrap_or_else(|e| e.into_inner()) =
                    Some("Scheduled telemetry analysis failed; retrying later.".into());
            }
        }
        Ok(())
    }
    /// Sampling is independent of collector startup, export and analysis I/O.
    /// Only one blocking sample runs at a time, even across config changes.
    async fn run_sampling(self: Arc<Self>) {
        loop {
            if self.stopped.load(Ordering::Relaxed) {
                break;
            }
            if !self.enabled() {
                self.sampling_changed.notified().await;
                continue;
            }
            let _ = self.sample().await;
            let sleep_for = self.next_sample_delay();
            tokio::select! {
                _ = self.sampling_changed.notified() => {},
                _ = tokio::time::sleep(sleep_for) => {},
            }
        }
    }
    fn sample_gap(c: &TelemetryConfig) -> Duration {
        #[cfg(not(test))]
        {
            Duration::from_secs(c.sample_interval_secs.into())
        }
        #[cfg(test)]
        {
            Duration::from_millis(u64::from(c.sample_interval_secs) * 100)
        }
    }
    fn next_sample_delay(&self) -> Duration {
        let gap = Self::sample_gap(&self.config());
        let remaining = self
            .last_sample
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|last| gap.saturating_sub(last.elapsed()))
            .unwrap_or(gap);
        #[cfg(not(test))]
        let floor = Duration::from_millis(100);
        #[cfg(test)]
        let floor = Duration::from_millis(20);
        remaining.max(floor)
    }
    /// Sample process resources into the per-minute buffer. Never touches
    /// ClickHouse: a parked engine has no pid and is simply not sampled.
    async fn sample(&self) -> Result<()> {
        let (c, revision) = {
            let _launch = self
                .profile_launch
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let c = self.config();
            if !self.enabled() || !c.enabled {
                return Ok(());
            }
            let mut last = self.last_sample.lock().unwrap_or_else(|e| e.into_inner());
            let min_gap = Self::sample_gap(&c);
            if last.is_some_and(|last| last.elapsed() < min_gap) {
                return Ok(());
            }
            *last = Some(Instant::now());
            (c, self.revision.load(Ordering::SeqCst))
        };
        let mut processes = vec![("daemon".into(), std::process::id())];
        if let Some(pid) = self.usage.clickhouse().and_then(|ch| ch.server_pid()) {
            processes.push(("clickhouse".into(), pid));
        }
        let collector = *self
            .collector_process
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let sampler = self.sampler.clone();
        let points = tokio::task::spawn_blocking(move || {
            sampler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sample(&processes, collector)
        })
        .await?;
        #[cfg(test)]
        {
            let hook = self
                .sample_publish_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some((entered, release)) = hook {
                entered.notify_one();
                release.notified().await;
            }
        }
        // Serialize publication with consent/config updates. A sample already
        // running when consent is revoked cannot refill the cleared buffers,
        // even if collection has since been enabled again.
        let _launch = self
            .profile_launch
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !self.enabled() || revision != self.revision.load(Ordering::SeqCst) {
            return Ok(());
        }
        let current_collector = self
            .collector_process
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for point in &points {
            if point.process == "collector" && *current_collector != collector {
                continue;
            }
            self.buffer_point(point);
            if self
                .spikes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .observe(point, &c)
            {
                self.push_log(otlp::spike(point));
            }
        }
        Ok(())
    }
    /// `(due, must_wake)`: flush every [`FLUSH_INTERVAL`] when anything is
    /// buffered; wake a parked engine only on request, on the first flush
    /// after enabling, after [`MAX_DEFER`], or under span-queue pressure.
    fn flush_due(&self) -> (bool, bool) {
        let queued = self.queue.lock().unwrap_or_else(|e| e.into_inner()).len();
        let has_data = queued > 0
            || !self
                .points
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
            || !self
                .pending_logs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty();
        let requested = self.flush_requested.load(Ordering::SeqCst);
        let since = self
            .last_flush
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|t| t.elapsed());
        flush_decision(has_data, requested, since, queued)
    }
    async fn flush(&self, c: &TelemetryConfig, must_wake: bool) -> Result<()> {
        let ch = self.usage.telemetry_clickhouse()?;
        let lease = match ch.try_keep_awake_background() {
            Some(lease) => lease,
            None if must_wake => ch.wake_background().await?,
            // Parked and nothing urgent: keep buffering, let it stay stopped.
            None => return Ok(()),
        };
        self.flush_requested.store(false, Ordering::SeqCst);
        let revision = self.revision.load(Ordering::SeqCst);
        self.ensure_private_dir().await?;
        let fresh = self
            .runtime
            .lock()
            .await
            .schema
            .as_ref()
            .is_some_and(|(old, rev)| Arc::ptr_eq(old, &ch) && *rev == revision);
        let recover = !self.orphans_recovered.load(Ordering::Relaxed);
        let mut collector = collector::Collector::start(
            &self.dir,
            &lease.endpoint,
            c,
            recover,
            !fresh,
            self.collector_process.clone(),
        )
        .await?;
        self.orphans_recovered.store(true, Ordering::Relaxed);
        // Records the collector ACCEPTED this run. Spans count as exported only
        // once the drain confirms the collector wrote them (S9-03).
        let mut exported = ExportedCounts::default();
        let result = async {
            if !fresh {
                schema::ensure(&ch, c).await?;
                self.nav_table_ready.store(true, Ordering::Relaxed);
                self.op_table_ready.store(true, Ordering::Relaxed);
                self.runtime.lock().await.schema = Some((ch.clone(), revision));
            }
            self.export(&collector.endpoint, &mut exported).await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let stats = self.drain(&mut collector, exported).await;
        collector.stop().await;
        drop(lease);
        let settled = settle(stats, exported.spans);
        self.exported.fetch_add(settled.exported, Ordering::Relaxed);
        self.collector_failed
            .fetch_add(settled.failed, Ordering::Relaxed);
        result?;
        *self.last_flush.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        *self.last_flush_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(now_seconds());
        self.has_flushed.store(true, Ordering::Relaxed);
        self.ready.store(settled.error.is_none(), Ordering::Relaxed);
        match settled.error {
            // A clean, confirmed run clears an earlier error; a partial one
            // never does (it replaces it with its own).
            None => *self.error.write().unwrap_or_else(|e| e.into_inner()) = None,
            Some(error) => *self.error.write().unwrap_or_else(|e| e.into_inner()) = Some(error),
        }
        Ok(())
    }
    /// Hand every buffered signal to the collector. Undelivered data is put
    /// back so the next flush retries it.
    async fn export(&self, endpoint: &str, exported: &mut ExportedCounts) -> Result<()> {
        loop {
            let spans: Vec<_> = {
                let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                let count = queue.len().min(BATCH_LIMIT);
                queue.drain(..count).collect()
            };
            if spans.is_empty() {
                break;
            }
            let mut pending = PendingSpans {
                service: self,
                spans,
            };
            self.send_retry_bytes(endpoint, "traces", otlp::traces_bytes(&pending.spans))
                .await?;
            let delivered = std::mem::take(&mut pending.spans);
            exported.spans += delivered.len() as u64;
            let error_count = delivered.iter().filter(|s| s.status == "error").count() as u64;
            if error_count > 0 {
                // The spans are delivered; a lost error-log copy is not retried.
                if self
                    .send_retry_bytes(endpoint, "logs", otlp::errors_bytes(&delivered))
                    .await
                    .is_ok()
                {
                    exported.logs += error_count;
                }
            }
        }
        // Points not yet acknowledged go back on failure AND on cancellation
        // (a config change drops this future mid-send, S9-08). Re-sending a
        // chunk is harmless: the rollup keeps per-minute maxima.
        let mut points = PendingPoints {
            buffer: &self.points,
            dropped: &self.dropped,
            points: std::mem::take(&mut *self.points.lock().unwrap_or_else(|e| e.into_inner()))
                .into_values()
                .collect(),
            sent: 0,
        };
        while points.sent < points.points.len() {
            let end = (points.sent + 1024).min(points.points.len());
            let slice = &points.points[points.sent..end];
            let data_points: u64 = slice
                .iter()
                .map(|p| {
                    u64::from(p.cpu_percent.is_some())
                        + u64::from(p.rss_mb.is_some())
                        + u64::from(p.host_load.is_some())
                })
                .sum();
            if data_points > 0 {
                let body = otlp::metrics_bytes(slice);
                self.send_retry_bytes(endpoint, "metrics", body).await?;
                exported.metric_points += data_points;
            }
            points.sent = end;
        }
        let logs: Vec<_> = self
            .pending_logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        if !logs.is_empty() {
            let mut pending = PendingLogs {
                service: self,
                logs,
            };
            let (body, log_count) = otlp::batch_logs(&pending.logs);
            if log_count > 0 {
                self.send_retry(endpoint, "logs", body).await?;
                exported.logs += log_count;
            }
            pending.logs.clear();
        }
        Ok(())
    }
    /// Wait for the exporter queues to empty and every accepted span, log
    /// record, and metric point to settle (sent or failed — S9-307), exiting
    /// immediately once settled instead of waiting a fixed timer.
    async fn drain(
        &self,
        collector: &mut collector::Collector,
        exported: ExportedCounts,
    ) -> Option<collector::ExporterStats> {
        let started = Instant::now();
        let mut last = None;
        let has_exported = exported.total() > 0;
        while started.elapsed() < DRAIN_DEADLINE && collector.alive() {
            last = collector.exporter_stats(&self.http).await.or(last);
            if let Some(stats) = last {
                self.collector_queue
                    .store(stats.queue_size, Ordering::Relaxed);
                if all_drained(&stats, exported)
                    && (has_exported || started.elapsed() >= DRAIN_WAIT)
                {
                    break;
                }
            } else if !has_exported && started.elapsed() >= DRAIN_WAIT {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        last
    }
    /// One OTLP POST with bounded retries; a single transient failure no
    /// longer tears the pipeline down.
    async fn send_retry(&self, endpoint: &str, signal: &str, body: Value) -> Result<()> {
        let bytes = serde_json::to_vec(&body)?;
        self.send_retry_bytes(endpoint, signal, bytes).await
    }
    async fn send_retry_bytes(&self, endpoint: &str, signal: &str, body: Vec<u8>) -> Result<()> {
        let mut delay = Duration::from_millis(250);
        let mut attempt = 1;
        loop {
            match self.send_bytes(endpoint, signal, body.clone()).await {
                Ok(()) => return Ok(()),
                Err(error) if attempt >= SEND_ATTEMPTS || !self.enabled() => return Err(error),
                Err(_) => {
                    tokio::time::sleep(delay).await;
                    delay *= 4;
                    attempt += 1;
                }
            }
        }
    }
    async fn send_bytes(&self, endpoint: &str, signal: &str, body: Vec<u8>) -> Result<()> {
        if !self.enabled() {
            bail!("telemetry export canceled by opt-out");
        }
        const MAX_OTLP_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
        let mut response = self
            .http
            .post(format!("{endpoint}/v1/{signal}"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await?
            .error_for_status()?;
        if response
            .content_length()
            .is_some_and(|n| n > MAX_OTLP_RESPONSE_BYTES as u64)
        {
            bail!("collector OTLP response exceeded {MAX_OTLP_RESPONSE_BYTES}-byte limit");
        }
        let mut bytes = Vec::with_capacity(
            response
                .content_length()
                .map(|n| n.min(64 * 1024) as usize)
                .unwrap_or(0),
        );
        while let Some(chunk) = response.chunk().await? {
            if bytes.len().saturating_add(chunk.len()) > MAX_OTLP_RESPONSE_BYTES {
                bail!("collector OTLP response exceeded {MAX_OTLP_RESPONSE_BYTES}-byte limit");
            }
            bytes.extend_from_slice(&chunk);
        }
        if !bytes.is_empty() {
            let value: Value = serde_json::from_slice(&bytes)?;
            if let Some(partial) = value.get("partialSuccess") {
                if partial.as_object().is_some_and(|p| {
                    p.values().any(|v| {
                        v.as_u64().is_some_and(|n| n > 0)
                            || v.as_str().is_some_and(|s| !s.is_empty() && s != "0")
                    })
                }) {
                    bail!("collector rejected telemetry records");
                }
            }
        }
        Ok(())
    }
}
/// See [`TelemetryService::flush_due`].
fn flush_decision(
    has_data: bool,
    requested: bool,
    since_last: Option<Duration>,
    queued: usize,
) -> (bool, bool) {
    let pressure = queued >= QUEUE_LIMIT * 3 / 4;
    let must_wake = requested || pressure || since_last.is_none_or(|e| e >= MAX_DEFER);
    let due = has_data
        && (requested
            || queued >= QUEUE_LIMIT / 2
            || since_last.is_none_or(|e| e >= FLUSH_INTERVAL));
    (due, must_wake)
}
fn merge_point(
    buffer: &mut BTreeMap<(i64, String), ResourcePoint>,
    point: &ResourcePoint,
    dropped: &AtomicU64,
) {
    let minute = point.timestamp - point.timestamp.rem_euclid(60);
    let entry = buffer
        .entry((minute, point.process.clone()))
        .or_insert_with(|| ResourcePoint {
            timestamp: minute,
            process: point.process.clone(),
            cpu_percent: None,
            rss_mb: None,
            host_load: None,
        });
    let max = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    entry.cpu_percent = max(entry.cpu_percent, point.cpu_percent);
    entry.rss_mb = max(entry.rss_mb, point.rss_mb);
    entry.host_load = max(entry.host_load, point.host_load);
    while buffer.len() > POINT_LIMIT {
        buffer.pop_first();
        dropped.fetch_add(1, Ordering::Relaxed);
    }
}
/// Otto status of a stored span: the exported `otto.status` attribute when
/// present, else the OTLP code (`Unset` is not "ok" — S9-05).
fn span_status(code: &str, otto: Option<&str>) -> &'static str {
    match otto {
        Some("ok") => "ok",
        Some("error") => "error",
        Some("cancelled") => "cancelled",
        Some("unset") => "unset",
        _ => match code {
            "Error" | "STATUS_CODE_ERROR" => "error",
            "Ok" | "STATUS_CODE_OK" => "ok",
            _ => "unset",
        },
    }
}
fn number(row: &Value, key: &str) -> f64 {
    row[key]
        .as_f64()
        .or_else(|| row[key].as_str().and_then(|s| s.parse().ok()))
        .filter(|n| n.is_finite())
        .unwrap_or_default()
}
fn string(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or_default().to_owned()
}

async fn read_bounded(path: &std::path::Path, limit: usize) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path).await?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).await?;
    if bytes.len() > limit {
        bail!("local telemetry file exceeds size limit");
    }
    Ok(bytes)
}

fn read_bounded_sync(path: &std::path::Path, limit: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        bail!("local telemetry file exceeds size limit");
    }
    Ok(bytes)
}

/// Spans recorded inside a [`context::scope`] land in this service's buffer.
impl SpanSink for TelemetryService {
    fn enabled(&self) -> bool {
        TelemetryService::enabled(self)
    }
    fn record(&self, span: SpanRecord) {
        TelemetryService::record(self, span);
    }
}

#[cfg(test)]
mod s17_tests {
    use super::*;

    #[tokio::test]
    async fn pending_spans_requeue_on_config_change_cancel_and_drop_on_opt_out() {
        let dir = tempfile::tempdir().unwrap();
        let usage = UsageEngine::start(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().join("usage"),
        )
        .await;
        let svc =
            TelemetryService::start(usage, dir.path().to_path_buf(), TelemetryConfig::default())
                .await;
        svc.enable_ingestion_for_tests();

        let s1 = SpanRecord::new("op.one", "daemon", 10.0);
        let s2 = SpanRecord::new("op.two", "daemon", 20.0);
        assert!(svc.record(s1.clone()));
        assert!(svc.record(s2.clone()));

        // Drain like `export()` does, then drop `PendingSpans` without
        // acknowledging (simulating `tokio::select!` config-change cancel).
        {
            let drained: Vec<_> = svc.queue.lock().unwrap().drain(..).collect();
            assert_eq!(drained.len(), 2);
            let _pending = PendingSpans {
                service: &svc,
                spans: drained,
            };
        }
        let requeued = svc.queued_spans_for_tests();
        assert_eq!(
            requeued.len(),
            2,
            "in-flight spans must be preserved on cancel"
        );
        assert_eq!(requeued[0].name, "op.one");
        assert_eq!(requeued[1].name, "op.two");
        assert_eq!(svc.status().dropped, 0);

        // When telemetry is disabled (opt-out), dropping `PendingSpans` drops
        // and accounts for them instead of refilling the queue.
        let drained: Vec<_> = svc.queue.lock().unwrap().drain(..).collect();
        svc.enabled.store(false, Ordering::SeqCst);
        {
            let _pending = PendingSpans {
                service: &svc,
                spans: drained,
            };
        }
        assert!(svc.queued_spans_for_tests().is_empty());
        assert_eq!(svc.status().dropped, 2);

        svc.shutdown().await;
    }

    #[tokio::test]
    async fn disabled_start_defers_analysis_read_and_enabled_start_skips_noop_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let usage = UsageEngine::start(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().join("usage"),
        )
        .await;
        let analysis_dir = dir.path().join("telemetry");
        std::fs::create_dir_all(&analysis_dir).unwrap();
        let analysis_path = analysis_dir.join("analysis.json");
        std::fs::write(
            &analysis_path,
            r#"{"schedule_started_at":12345,"last_analysis_at":99,"suggestions":[]}"#,
        )
        .unwrap();

        // Disabled start must not eagerly read analysis.json on boot.
        let disabled = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        assert!(!disabled.persisted_loaded.load(Ordering::Acquire));
        assert_eq!(disabled.status().last_analysis_at, Some(99));
        assert!(disabled.persisted_loaded.load(Ordering::Acquire));
        disabled.shutdown().await;

        // Enabled start with existing schedule_started_at must not rewrite analysis.json.
        let raw_before = std::fs::read(&analysis_path).unwrap();
        let enabled = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig {
                enabled: true,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(std::fs::read(&analysis_path).unwrap(), raw_before);
        enabled.shutdown().await;
        usage.shutdown().await;
    }

    #[tokio::test]
    async fn navigation_cached_never_wakes_deferred_clickhouse_and_serves_cached_counts() {
        let dir = tempfile::tempdir().unwrap();
        let usage = UsageEngine::start_for_boot(
            otto_usage::UsageConfig {
                enabled: true,
                ..Default::default()
            },
            dir.path().join("usage"),
        )
        .await;
        // Deferred boot starts with no ClickHouse child spawned yet.
        assert!(usage.clickhouse().is_none());
        let svc = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        let persisted = serde_json::json!({
            "days": {
                "30": [
                    { "module": "agents", "device": "desktop", "count": 42 },
                    { "module": "git", "device": "desktop", "count": 17 }
                ]
            }
        });
        assert!(!svc.nav_cache_loaded());
        let t0 = Instant::now();
        let (counts, dirty) = svc.navigation_cached(30, Some(persisted)).await.unwrap();
        let elapsed = t0.elapsed();
        assert!(dirty.is_none());
        assert!(svc.nav_cache_loaded());
        assert_eq!(counts.len(), 2);
        assert_eq!(counts[0].module, "agents");
        assert_eq!(counts[0].count, 42);
        // Must NOT have triggered `ensure_initial_start()` or spawned ClickHouse!
        assert!(usage.clickhouse().is_none());
        assert!(
            elapsed < Duration::from_millis(50),
            "cached navigation must be instant, got {elapsed:?}"
        );

        // Subsequent call serves from RAM cache without touching persisted store.
        let (again, dirty2) = svc.navigation_cached(30, None).await.unwrap();
        assert!(dirty2.is_none());
        assert_eq!(again, counts);
        assert!(usage.clickhouse().is_none());

        svc.shutdown().await;
        usage.shutdown().await;
    }

    #[tokio::test]
    async fn status_and_record_survive_poisoned_queue_mutex() {
        let dir = tempfile::tempdir().unwrap();
        let usage = UsageEngine::start(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().to_path_buf(),
        )
        .await;
        let svc = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = svc.queue.lock().unwrap();
            panic!("intentional poison");
        }));
        assert!(svc.queue.is_poisoned());
        let st = svc.status();
        assert_eq!(st.queued, 0);
        svc.shutdown().await;
        usage.shutdown().await;
    }
}
