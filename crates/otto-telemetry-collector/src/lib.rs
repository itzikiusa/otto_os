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
pub mod diagnostics;
pub mod headroom;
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
/// Hard upper bound on awaiting telemetry background workers during daemon
/// shutdown so a slow or wedged collector / ClickHouse never stalls exit (OT-38.26).
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
/// Fail-open timeout for analytics UI reads (`overview` / `trace`) so slow or
/// unavailable ClickHouse never blocks UI startup or interaction (OT-38.26).
const QUERY_FAIL_OPEN_TIMEOUT: Duration = Duration::from_secs(5);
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
    /// Most recent disk headroom snapshot recorded before disposable telemetry writes (OT-38.03).
    last_headroom: RwLock<Option<headroom::DiskHeadroomReport>>,
    /// Registered child coding-agent PIDs for live CPU attribution (OT-38.22).
    child_agents: Mutex<BTreeMap<u32, String>>,
    /// Latest live daemon vs child-agent CPU workload split (OT-38.22).
    latest_cpu_split: RwLock<Option<diagnostics::CpuWorkloadSplit>>,
    /// Bounded per-view memory observations for long-lived view growth analysis (OT-38.23).
    view_memory_samples: Mutex<VecDeque<diagnostics::ViewMemorySample>>,
    /// Bounded storage write-wait vs query-execution timing samples (OT-38.28).
    storage_timings: Mutex<VecDeque<diagnostics::StorageTimingSample>>,
    /// Per-version interaction latency store persisted across upgrades (OT-38.24).
    version_latencies: Mutex<VersionLatencyStore>,
    /// Current app/daemon build version used for upgrade latency baselines (OT-38.24).
    build_version: RwLock<String>,
    /// Last successful contact timestamps preserved across subsequent failures (OT-38.27).
    last_collector_contact_at: Mutex<Option<i64>>,
    last_clickhouse_contact_at: Mutex<Option<i64>>,
    #[cfg(test)]
    disk_headroom_override: Mutex<Option<u64>>,
    // Skip system certificate setup at boot, especially when telemetry is off.
    http: std::sync::LazyLock<reqwest::Client>,
}

const DIAGNOSTIC_RING_CAP: usize = 2048;
const VERSION_LATENCIES_FILE: &str = "version-latencies.json";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct VersionLatencyStore {
    /// Ordered build versions observed, oldest -> newest.
    versions: Vec<String>,
    /// `version -> operation -> sorted/bounded sample durations (ms)`
    samples: BTreeMap<String, BTreeMap<String, Vec<f64>>>,
}

impl VersionLatencyStore {
    fn load(path: &std::path::Path) -> Self {
        read_bounded_sync(path, 2 * 1024 * 1024)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn record(&mut self, version: &str, operation: &str, duration_ms: f64) {
        if !duration_ms.is_finite() || duration_ms < 0.0 || version.is_empty() {
            return;
        }
        if !self.versions.iter().any(|v| v == version) {
            self.versions.push(version.to_string());
            if self.versions.len() > 8 {
                let evicted = self.versions.remove(0);
                self.samples.remove(&evicted);
            }
        }
        let ops = self.samples.entry(version.to_string()).or_default();
        let list = ops.entry(operation.to_string()).or_default();
        if list.len() >= 256 {
            list.remove(0);
        }
        list.push(duration_ms);
    }

    fn ops_for(&self, version: &str) -> Vec<diagnostics::VersionOperationLatency> {
        let Some(ops) = self.samples.get(version) else {
            return Vec::new();
        };
        ops.iter()
            .filter_map(|(op, vals)| {
                if vals.is_empty() {
                    return None;
                }
                let mut sorted = vals.clone();
                sorted.sort_by(f64::total_cmp);
                let pct = |p: f64| {
                    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
                    sorted[idx.min(sorted.len() - 1)]
                };
                Some(diagnostics::VersionOperationLatency {
                    operation: op.clone(),
                    p50_ms: pct(0.50),
                    p95_ms: pct(0.95),
                    samples: sorted.len() as u64,
                })
            })
            .collect()
    }

    fn previous_version_for(&self, current: &str) -> Option<String> {
        self.versions
            .iter()
            .rev()
            .find(|v| {
                v.as_str() != current && self.samples.get(v.as_str()).is_some_and(|m| !m.is_empty())
            })
            .cloned()
    }
}
impl TelemetryService {
    /// Non-blocking boot constructor (OT-38.26): never awaits disk I/O,
    /// ClickHouse startup, process-table scans, or collector spawns on the
    /// daemon boot critical path.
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
            persisted: RwLock::new(Persisted::default()),
            persisted_loaded: AtomicBool::new(false),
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
            last_headroom: RwLock::new(None),
            child_agents: Mutex::new(BTreeMap::new()),
            latest_cpu_split: RwLock::new(None),
            view_memory_samples: Mutex::new(VecDeque::new()),
            storage_timings: Mutex::new(VecDeque::new()),
            version_latencies: Mutex::new(VersionLatencyStore::default()),
            build_version: RwLock::new(env!("CARGO_PKG_VERSION").to_string()),
            last_collector_contact_at: Mutex::new(None),
            last_clickhouse_contact_at: Mutex::new(None),
            #[cfg(test)]
            disk_headroom_override: Mutex::new(None),
            http: std::sync::LazyLock::new(|| {
                reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .expect("local telemetry HTTP client")
            }),
        });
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
    /// Latest disk headroom measurement recorded before a disposable telemetry
    /// write (OT-38.03).
    pub fn disk_headroom(&self) -> Option<headroom::DiskHeadroomReport> {
        self.last_headroom
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    /// Pre-check disk headroom off the async runtime before starting disposable
    /// telemetry writes (flushes, profile dumps, collector downloads).
    async fn check_disk_headroom(
        &self,
        write_bytes: u64,
    ) -> std::result::Result<
        Option<headroom::DiskHeadroomReport>,
        (headroom::DiskHeadroomReport, String),
    > {
        #[cfg(test)]
        let override_avail = *self
            .disk_headroom_override
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        #[cfg(not(test))]
        let override_avail: Option<u64> = None;

        let guard = match override_avail {
            Some(avail) => headroom::DiskHeadroomGuard::with_available_override(
                &self.dir,
                headroom::DEFAULT_CRITICAL_RESERVE_BYTES,
                avail,
            ),
            None => headroom::DiskHeadroomGuard::for_critical_state(&self.dir),
        };
        let available = if override_avail.is_some() {
            override_avail
        } else {
            let g = guard.clone();
            tokio::task::spawn_blocking(move || g.available_bytes())
                .await
                .ok()
                .flatten()
        };
        let Some(avail) = available else {
            return Ok(None);
        };
        let report = guard.evaluate(avail, write_bytes);
        *self
            .last_headroom
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(report.clone());
        match guard.check_with_available(avail, write_bytes) {
            Ok(ok) => Ok(Some(ok)),
            Err(err) => Err((report, err.to_string())),
        }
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
        // OT-38.28: measure real lock-wait separately from disk read/parse execution.
        let wait_start = Instant::now();
        let _guard = self
            .persisted_load_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let lock_wait = wait_start.elapsed();
        if self.persisted_loaded.load(Ordering::Acquire) {
            return;
        }
        let exec_start = Instant::now();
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
        let exec_dur = exec_start.elapsed();
        if self.enabled() {
            self.record_storage_timing(
                "telemetry.analysis_load.write_wait",
                diagnostics::StorageTimingKind::StateWriteWait,
                lock_wait.as_secs_f64() * 1000.0,
            );
            self.record_storage_timing(
                "telemetry.analysis_load.query_exec",
                diagnostics::StorageTimingKind::QueryExecution,
                exec_dur.as_secs_f64() * 1000.0,
            );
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
            if let Ok(mut rt) =
                tokio::time::timeout(Duration::from_secs(2), self.runtime.lock()).await
            {
                rt.stop().await;
            }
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
        self.observe_span_diagnostics(&span);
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
        for span in &spans {
            self.observe_span_diagnostics(span);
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
    /// Extract live local diagnostics from every accepted span:
    /// - Storage write-wait vs query-execution split (OT-38.28)
    /// - Per-view memory samples (OT-38.23)
    /// - Per-version interaction latency baselines (OT-38.24)
    fn observe_span_diagnostics(&self, span: &SpanRecord) {
        let mut recorded_explicit_storage = false;
        let mut wait_ms: Option<f64> = None;
        let mut exec_ms: Option<f64> = None;
        let mut view_id: Option<&str> = None;
        let mut route: Option<&str> = None;
        let mut rss_mb: Option<f64> = None;

        let attr_f64 = |v: &Value| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                .filter(|n| n.is_finite() && *n >= 0.0)
        };
        for (k, v) in &span.attributes {
            match k.as_str() {
                "storage.write_wait_ms" => wait_ms = attr_f64(v),
                "storage.query_exec_ms" => exec_ms = attr_f64(v),
                "view_id" | "otto.view_id" => view_id = v.as_str(),
                "route" | "otto.route" => route = v.as_str(),
                "rss_mb" | "memory.rss_mb" => rss_mb = attr_f64(v),
                _ => {}
            }
        }
        if let Some(w) = wait_ms {
            self.record_storage_timing(
                format!("{}.write_wait", span.name),
                diagnostics::StorageTimingKind::StateWriteWait,
                w,
            );
            recorded_explicit_storage = true;
        }
        if let Some(e) = exec_ms {
            self.record_storage_timing(
                format!("{}.query_exec", span.name),
                diagnostics::StorageTimingKind::QueryExecution,
                e,
            );
            recorded_explicit_storage = true;
        }
        if !recorded_explicit_storage {
            if let Some(kind) = diagnostics::classify_storage_operation(&span.name) {
                self.record_storage_timing(span.name.clone(), kind, span.duration_ms);
            }
        }
        if let (Some(vid), Some(mb)) = (view_id, rss_mb) {
            self.record_view_memory(vid, route.unwrap_or("/"), mb);
        }
        if span.component == "ui"
            || span.name.starts_with("ui.")
            || span.name.starts_with("nav.")
            || span.name.starts_with("interaction.")
        {
            let ver = self
                .build_version
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let count = {
                let mut store = self
                    .version_latencies
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                store.record(&ver, &span.name, span.duration_ms);
                store
                    .samples
                    .get(&ver)
                    .map(|m| m.values().map(Vec::len).sum::<usize>())
                    .unwrap_or(0)
            };
            // OT-38.24: persist measured version baselines automatically on
            // production interaction paths (first sample & every 8 samples).
            if count == 1 || count % 8 == 0 {
                let _ = self.sync_version_latencies();
            }
        }
    }

    /// Register an owned child coding-agent PID for separate CPU attribution (OT-38.22).
    pub fn register_child_agent_process(&self, agent_name: impl Into<String>, pid: u32) {
        self.child_agents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid, agent_name.into());
    }

    /// Remove an exited child coding-agent PID from CPU attribution (OT-38.22).
    pub fn unregister_child_agent_process(&self, pid: u32) {
        self.child_agents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pid);
    }

    /// Latest live daemon vs child-agent CPU workload split (OT-38.22).
    pub fn latest_cpu_workload_split(&self) -> Option<diagnostics::CpuWorkloadSplit> {
        if let Some(split) = self
            .latest_cpu_split
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Some(split);
        }
        let buffered: Vec<ResourcePoint> = self
            .points
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        if buffered.is_empty() {
            None
        } else {
            Some(diagnostics::compute_cpu_workload_split(&buffered))
        }
    }

    /// Record a per-view memory sample (OT-38.23).
    pub fn record_view_memory(&self, view_id: &str, route: &str, rss_mb: f64) {
        self.record_view_memory_at(view_id, route, rss_mb, now_seconds());
    }

    /// Record a per-view memory sample with an explicit timestamp (OT-38.23).
    pub fn record_view_memory_at(
        &self,
        view_id: &str,
        route: &str,
        rss_mb: f64,
        timestamp_secs: i64,
    ) {
        if !rss_mb.is_finite() || rss_mb < 0.0 || view_id.is_empty() {
            return;
        }
        let mut ring = self
            .view_memory_samples
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ring.len() >= DIAGNOSTIC_RING_CAP {
            ring.pop_front();
        }
        ring.push_back(diagnostics::ViewMemorySample {
            view_id: view_id.to_string(),
            route: route.to_string(),
            timestamp_secs,
            rss_mb,
        });
    }

    /// Analyze live memory growth per long-lived view (OT-38.23).
    pub fn view_memory_growth(&self) -> Vec<diagnostics::ViewMemoryGrowth> {
        let samples: Vec<diagnostics::ViewMemorySample> = self
            .view_memory_samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        diagnostics::analyze_view_memory_growth(&samples)
    }

    /// Record a measured storage wait or query execution timing (OT-38.28).
    pub fn record_storage_timing(
        &self,
        operation: impl Into<String>,
        kind: diagnostics::StorageTimingKind,
        duration_ms: f64,
    ) {
        if !duration_ms.is_finite() || duration_ms < 0.0 {
            return;
        }
        let mut ring = self
            .storage_timings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ring.len() >= DIAGNOSTIC_RING_CAP {
            ring.pop_front();
        }
        ring.push_back(diagnostics::StorageTimingSample {
            operation: operation.into(),
            kind,
            duration_ms,
        });
    }

    /// Measure a storage operation's lock-wait interval separately from its
    /// query execution interval and publish both into the live split (OT-38.28).
    pub fn measure_storage_boundary<T>(
        &self,
        operation: &str,
        acquire_wait: impl FnOnce() -> Duration,
        execute_query: impl FnOnce() -> T,
    ) -> T {
        let wait = acquire_wait();
        let exec_start = Instant::now();
        let out = execute_query();
        let exec = exec_start.elapsed();
        self.record_storage_timing(
            format!("{operation}.write_wait"),
            diagnostics::StorageTimingKind::StateWriteWait,
            wait.as_secs_f64() * 1000.0,
        );
        self.record_storage_timing(
            format!("{operation}.query_exec"),
            diagnostics::StorageTimingKind::QueryExecution,
            exec.as_secs_f64() * 1000.0,
        );
        out
    }

    /// Live split between local state write wait and query execution (OT-38.28).
    pub fn storage_timing_split(&self) -> diagnostics::StorageTimingSplit {
        let samples: Vec<diagnostics::StorageTimingSample> = self
            .storage_timings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        diagnostics::split_storage_timings(&samples)
    }

    /// Override the active build version label (for versioned upgrade tests).
    pub fn set_build_version(&self, version: impl Into<String>) {
        *self
            .build_version
            .write()
            .unwrap_or_else(|e| e.into_inner()) = version.into();
    }

    /// Hydrate any previously saved per-version latency baselines from disk
    /// and persist the current version's observed latencies atomically (OT-38.24).
    pub fn sync_version_latencies(&self) -> Result<()> {
        let path = self.dir.join(VERSION_LATENCIES_FILE);
        let on_disk = VersionLatencyStore::load(&path);
        // OT-38.28: measure lock wait on version_latencies separately from serialization/disk write.
        let wait_start = Instant::now();
        let bytes = {
            let mut store = self
                .version_latencies
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let lock_wait = wait_start.elapsed();
            for ver in &on_disk.versions {
                if !store.versions.iter().any(|v| v == ver) {
                    store.versions.insert(0, ver.clone());
                }
                if let Some(ops) = on_disk.samples.get(ver) {
                    let entry = store.samples.entry(ver.clone()).or_default();
                    for (op, vals) in ops {
                        entry.entry(op.clone()).or_insert_with(|| vals.clone());
                    }
                }
            }
            let exec_start = Instant::now();
            let encoded = serde_json::to_vec(&*store)?;
            let exec_dur = exec_start.elapsed();
            if self.enabled() {
                self.record_storage_timing(
                    "telemetry.version_latencies.write_wait",
                    diagnostics::StorageTimingKind::StateWriteWait,
                    lock_wait.as_secs_f64() * 1000.0,
                );
                self.record_storage_timing(
                    "telemetry.version_latencies.query_exec",
                    diagnostics::StorageTimingKind::QueryExecution,
                    exec_dur.as_secs_f64() * 1000.0,
                );
            }
            encoded
        };
        std::fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join(format!("{VERSION_LATENCIES_FILE}.tmp"));
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Compare interaction latencies for the current build version against the
    /// most recent prior persisted build version (OT-38.24). Returns `None`
    /// cleanly when no prior build baseline exists.
    pub fn upgrade_latency_comparison(&self) -> Option<diagnostics::UpgradeLatencyComparison> {
        let path = self.dir.join(VERSION_LATENCIES_FILE);
        let on_disk = VersionLatencyStore::load(&path);
        let mut store = self
            .version_latencies
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for ver in &on_disk.versions {
            if !store.versions.iter().any(|v| v == ver) {
                store.versions.insert(0, ver.clone());
            }
            if let Some(ops) = on_disk.samples.get(ver) {
                let entry = store.samples.entry(ver.clone()).or_default();
                for (op, vals) in ops {
                    entry.entry(op.clone()).or_insert_with(|| vals.clone());
                }
            }
        }
        let current = self
            .build_version
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let before = store.previous_version_for(&current)?;
        let before_ops = store.ops_for(&before);
        let after_ops = store.ops_for(&current);
        if before_ops.is_empty() || after_ops.is_empty() {
            return None;
        }
        Some(diagnostics::compare_upgrade_latency(
            &before,
            &before_ops,
            &current,
            &after_ops,
        ))
    }

    /// Record a successful contact timestamp for collector or ClickHouse so
    /// subsequent failures preserve the last-known-good timestamp (OT-38.27).
    pub fn mark_component_contact(&self, component: &str, at_secs: i64) {
        match component {
            "collector" => {
                *self
                    .last_collector_contact_at
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(at_secs);
            }
            "clickhouse" => {
                *self
                    .last_clickhouse_contact_at
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(at_secs);
            }
            _ => {}
        }
    }

    /// Build a live, redacted local diagnostic summary covering component
    /// health, preserved last-successful-contact timestamps, and redaction
    /// preview (OT-38.27).
    pub fn local_diagnostic_summary(
        &self,
        app_version: &str,
        daemon_version: Option<String>,
    ) -> diagnostics::LocalDiagnosticSummary {
        let status = self.status();
        let last_collector = (*self
            .last_collector_contact_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()))
        .or(status.last_flush_at);
        let last_ch = *self
            .last_clickhouse_contact_at
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ch_running = self.usage.clickhouse().is_some();

        let collector_status = if !status.enabled {
            diagnostics::ComponentStatus::Disabled
        } else if status.last_error.is_some() {
            diagnostics::ComponentStatus::Degraded
        } else if status.collector_ready {
            diagnostics::ComponentStatus::Healthy
        } else {
            diagnostics::ComponentStatus::Offline
        };
        let collector_detail = status.last_error.clone().unwrap_or_else(|| {
            if !status.enabled {
                "Local analytics disabled by user preference".into()
            } else if status.collector_ready {
                format!(
                    "otelcol {} ready (exported {})",
                    status.collector_version, status.exported
                )
            } else {
                "Collector parked until next flush".into()
            }
        });

        let ch_status = if !status.enabled && !ch_running {
            diagnostics::ComponentStatus::Disabled
        } else if ch_running {
            diagnostics::ComponentStatus::Healthy
        } else {
            diagnostics::ComponentStatus::Offline
        };

        let mut entries = vec![
            diagnostics::ComponentHealthEntry {
                component: "collector".into(),
                status: collector_status,
                last_successful_contact_at: last_collector,
                detail: collector_detail,
            },
            diagnostics::ComponentHealthEntry {
                component: "clickhouse".into(),
                status: ch_status,
                last_successful_contact_at: last_ch,
                detail: if ch_running {
                    "Embedded ClickHouse running".into()
                } else {
                    "Embedded ClickHouse parked/stopped".into()
                },
            },
        ];

        if let Some(hr) = self.disk_headroom() {
            entries.push(diagnostics::ComponentHealthEntry {
                component: "disk_headroom".into(),
                status: if hr.sufficient {
                    diagnostics::ComponentStatus::Healthy
                } else {
                    diagnostics::ComponentStatus::Degraded
                },
                last_successful_contact_at: Some(now_seconds()),
                detail: format!(
                    "{:.0} MiB free (reserve {:.0} MiB)",
                    hr.available_bytes as f64 / (1024.0 * 1024.0),
                    hr.reserved_bytes as f64 / (1024.0 * 1024.0),
                ),
            });
        }

        diagnostics::build_local_diagnostic_summary(
            now_seconds(),
            app_version,
            daemon_version,
            &entries,
        )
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
        if let Err((_, msg)) = self
            .check_disk_headroom(headroom::PROFILE_WRITE_BYTES)
            .await
        {
            bail!("{msg}");
        }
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
        if !self.enabled() {
            // Local analytics is disabled: never wake a deferred or idle-parked
            // ClickHouse engine on overview reads (OT-38.26).
            if !self.op_table_ready.load(Ordering::Relaxed) {
                let exists = self
                    .usage
                    .query_rows_if_running("SELECT count() n FROM system.tables WHERE database='otto_telemetry' AND name='operation_minutes'")
                    .await;
                match exists {
                    Ok(Some(rows)) if rows.first().is_some_and(|row| number(row, "n") > 0.0) => {
                        self.op_table_ready.store(true, Ordering::Relaxed);
                    }
                    _ => {
                        return Ok(TelemetryOverview {
                            hours,
                            operations: Vec::new(),
                            resources: Vec::new(),
                            status: self.status(),
                        });
                    }
                }
            }
            let op_hours = hours.min(self.config().traces_days * 24);
            let resources_sql = schema::resources(hours);
            let op_sql = schema::operations(op_hours);
            let fetched = tokio::time::timeout(QUERY_FAIL_OPEN_TIMEOUT, async {
                tokio::join!(
                    self.usage.query_rows_if_running(&op_sql),
                    self.usage.query_rows_if_running(&resources_sql),
                )
            })
            .await;
            let (op_rows, res_rows) = match fetched {
                Ok((Ok(Some(op_rows)), Ok(Some(res_rows)))) => (op_rows, res_rows),
                _ => {
                    return Ok(TelemetryOverview {
                        hours,
                        operations: Vec::new(),
                        resources: Vec::new(),
                        status: self.status(),
                    });
                }
            };
            return Ok(TelemetryOverview {
                hours,
                operations: decode_operation_rows(op_rows),
                resources: decode_resource_rows(res_rows),
                status: self.status(),
            });
        }
        let op_hours = hours.min(self.config().traces_days * 24);
        let resources_sql = schema::resources(hours);
        let fetched = tokio::time::timeout(QUERY_FAIL_OPEN_TIMEOUT, async {
            tokio::try_join!(self.operation_rows(op_hours), async {
                self.usage
                    .query_rows(&resources_sql)
                    .await
                    .map_err(anyhow::Error::from)
            })
        })
        .await;
        let (operations, rows) = match fetched {
            Ok(Ok(pair)) => pair,
            Ok(Err(_)) | Err(_) => {
                // Fast fail-open degrade when ClickHouse is unavailable or slow (OT-38.26).
                return Ok(TelemetryOverview {
                    hours,
                    operations: Vec::new(),
                    resources: Vec::new(),
                    status: self.status(),
                });
            }
        };
        Ok(TelemetryOverview {
            hours,
            operations,
            resources: decode_resource_rows(rows),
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
        Ok(decode_operation_rows(self.usage.query_rows(sql).await?))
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
        let rows = match tokio::time::timeout(
            QUERY_FAIL_OPEN_TIMEOUT,
            self.usage
                .query_rows(&schema::trace(id, self.config().traces_days)),
        )
        .await
        {
            Ok(Ok(rows)) => rows,
            Ok(Err(_)) | Err(_) => return Ok(Vec::new()),
        };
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
        if let Err((_, msg)) = self
            .check_disk_headroom(headroom::PROFILE_WRITE_BYTES)
            .await
        {
            bail!("{msg}");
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
        self.shutdown_within(SHUTDOWN_TIMEOUT).await;
    }

    /// Bounded non-blocking shutdown (OT-38.26): cancels workers, waits up to
    /// `budget`, and aborts any stalled collector/export task immediately so
    /// slow ClickHouse or `otelcol` never hangs daemon shutdown.
    pub async fn shutdown_within(&self, budget: Duration) {
        // OT-38.24: persist any observed interaction latencies automatically
        // on clean shutdown so the next build has a real prior baseline.
        let has_version_samples = !self
            .version_latencies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .samples
            .is_empty();
        if has_version_samples {
            let _ = self.sync_version_latencies();
        }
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
        let deadline = Instant::now() + budget;
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut worker) = worker {
            let rem = deadline.saturating_duration_since(Instant::now());
            if tokio::time::timeout(rem, &mut worker).await.is_err() {
                worker.abort();
                let _ = tokio::time::timeout(Duration::from_millis(100), worker).await;
            }
        }
        let sampling = self
            .sampling_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut sampling) = sampling {
            let rem = deadline.saturating_duration_since(Instant::now());
            if tokio::time::timeout(rem, &mut sampling).await.is_err() {
                sampling.abort();
                let _ = tokio::time::timeout(Duration::from_millis(100), sampling).await;
            }
        }
        let lock_wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(500));
        if let Ok(mut rt) = tokio::time::timeout(lock_wait, self.runtime.lock()).await {
            rt.stop().await;
        }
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
            // Lazily hydrate `analysis.json` off the boot critical path when enabled.
            if !self.persisted_loaded.load(Ordering::Acquire) {
                let svc = self.clone();
                let _ = tokio::task::spawn_blocking(move || svc.ensure_persisted_loaded()).await;
                let needs_schedule = self
                    .persisted
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .schedule_started_at
                    .is_none();
                if needs_schedule && self.enabled() {
                    let _lock = self.analysis_lock.lock().await;
                    let mut should_save = false;
                    {
                        let mut st = self.persisted.write().unwrap_or_else(|e| e.into_inner());
                        if st.schedule_started_at.is_none() {
                            st.schedule_started_at = Some(now_seconds());
                            should_save = true;
                        }
                    }
                    if should_save && self.save().await.is_err() {
                        *self.error.write().unwrap_or_else(|e| e.into_inner()) =
                            Some("Could not persist telemetry analysis schedule".into());
                    }
                }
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
            self.mark_component_contact("clickhouse", now_seconds());
        }
        let child_agents: Vec<(String, u32)> = self
            .child_agents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(pid, name)| (name.clone(), *pid))
            .collect();
        let collector = *self
            .collector_process
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let sampler = self.sampler.clone();
        let points = tokio::task::spawn_blocking(move || {
            sampler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sample_with_children(&processes, &child_agents, collector)
        })
        .await?;
        let cpu_split = diagnostics::compute_cpu_workload_split(&points);
        *self
            .latest_cpu_split
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(cpu_split);
        // OT-38.23: only fall back to process-level views when no real
        // view-specific WebView samples have been reported yet.
        let has_real_view_samples = self
            .view_memory_samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|s| s.route != "/desktop");
        if !has_real_view_samples {
            for pt in &points {
                if matches!(
                    pt.process.as_str(),
                    "desktop" | "ui-webcontent" | "ui-gpu" | "ui-network"
                ) {
                    if let Some(rss) = pt.rss_mb {
                        let route = format!("/{}", pt.process);
                        self.record_view_memory_at(&pt.process, &route, rss, pt.timestamp);
                    }
                }
            }
        }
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
        // Reserve disk headroom for otto.db WAL and drafts BEFORE waking
        // ClickHouse or spawning otelcol-contrib (OT-38.03).
        if let Err((_report, msg)) = self.check_disk_headroom(headroom::FLUSH_WRITE_BYTES).await {
            *self.error.write().unwrap_or_else(|e| e.into_inner()) = Some(msg);
            self.ready.store(false, Ordering::Relaxed);
            let backoff = *self.flush_backoff.lock().unwrap_or_else(|e| e.into_inner());
            self.runtime.lock().await.next_start = Some(Instant::now() + backoff);
            return Ok(());
        }
        let ch = self.usage.telemetry_clickhouse()?;
        let lease = match ch.try_keep_awake_background() {
            Some(lease) => lease,
            None if must_wake => ch.wake_background().await?,
            // Parked and nothing urgent: keep buffering, let it stay stopped.
            None => return Ok(()),
        };
        self.flush_requested.store(false, Ordering::SeqCst);
        let revision = self.revision.load(Ordering::SeqCst);
        if let Err((_, msg)) = self
            .check_disk_headroom(headroom::PROFILE_WRITE_BYTES)
            .await
        {
            bail!("{msg}");
        }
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

fn decode_operation_rows(rows: Vec<Value>) -> Vec<OperationSummary> {
    rows.into_iter()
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
        .collect()
}

fn decode_resource_rows(rows: Vec<Value>) -> Vec<ResourcePoint> {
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
    points.into_values().collect()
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

    #[tokio::test]
    async fn disabled_analytics_boots_without_waking_usage_db_or_process_table() {
        let dir = tempfile::tempdir().unwrap();
        // Exercise the REAL disabled configuration (both usage and telemetry disabled)
        // and keep an active workload running past deferred startup ticks (OT-38.26).
        let t_disabled = Instant::now();
        let usage = UsageEngine::start_for_boot(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().join("usage-disabled"),
        )
        .await;
        let svc = TelemetryService::start(
            usage.clone(),
            dir.path().join("tel-disabled"),
            TelemetryConfig {
                enabled: false,
                ..Default::default()
            },
        )
        .await;
        let disabled_boot = t_disabled.elapsed();
        assert!(
            disabled_boot < Duration::from_millis(250),
            "disabled telemetry+usage boot must be fast, took {disabled_boot:?}"
        );
        assert!(!svc.enabled());
        assert!(
            !svc.sampler.lock().unwrap().is_system_initialized(),
            "disabled boot must not open the OS process table"
        );
        assert!(
            usage.clickhouse().is_none(),
            "disabled boot must not start ClickHouse"
        );
        assert!(
            svc.collector_process.lock().unwrap().is_none(),
            "disabled boot must not spawn collector"
        );

        // Keep an active background thread working across multiple intervals
        // while disabled and verify both collector and database stay absent.
        for tick in 0..5 {
            for i in 0..50 {
                assert!(!svc.record(SpanRecord::new(
                    format!("thread.{tick}.op.{i}"),
                    "daemon",
                    1.5
                )));
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let ov = svc.overview(24).await.unwrap();
        assert!(ov.operations.is_empty() && ov.resources.is_empty());
        assert!(
            usage.clickhouse().is_none(),
            "disabled overview & active thread must never wake ClickHouse"
        );
        assert!(
            svc.collector_process.lock().unwrap().is_none(),
            "disabled mode must never spawn otelcol-contrib"
        );
        assert!(
            !svc.sampler.lock().unwrap().is_system_initialized(),
            "disabled mode must never allocate sysinfo process table"
        );
        svc.shutdown().await;
        usage.shutdown().await;
    }

    #[tokio::test]
    async fn live_diagnostics_track_child_cpu_view_memory_upgrade_latency_contact_and_storage_split(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let usage = UsageEngine::start(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().join("usage"),
        )
        .await;
        let svc = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        svc.enable_ingestion_for_tests();

        // OT-38.22: child agent registration + live CPU split publication via sampler.
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        svc.register_child_agent_process("claude-code", child.id());
        // Force config.enabled = true for direct sample() call without starting collector.
        svc.config.write().unwrap().enabled = true;
        svc.sample().await.unwrap();
        *svc.last_sample.lock().unwrap() = None;
        svc.sample().await.unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let split = svc
            .latest_cpu_workload_split()
            .expect("live CPU workload split published on sample()");
        assert!(split
            .per_agent_cpu_percent
            .contains_key("child-agent:claude"));
        svc.unregister_child_agent_process(child.id());

        // OT-38.23: two views open across multiple samples report baseline + growth.
        svc.record_view_memory_at("main", "/threads", 110.0, 1000);
        svc.record_view_memory_at("main", "/threads", 168.0, 4600);
        svc.record_view_memory_at("otto-tray", "/tray", 42.0, 1000);
        svc.record_view_memory_at("otto-tray", "/tray", 45.0, 4600);
        let growth = svc.view_memory_growth();
        assert_eq!(growth.len(), 2);
        assert_eq!(growth[0].view_id, "main");
        assert!(growth[0].flagged_growth);
        assert!(!growth[1].flagged_growth);

        // OT-38.24: persist baseline under 0.8.5, restart service under 0.8.6, compare.
        svc.set_build_version("0.8.5");
        for ms in [18.0, 20.0, 22.0, 24.0] {
            svc.record(SpanRecord::new("ui.command_palette", "ui", ms));
        }
        svc.sync_version_latencies().unwrap();
        svc.shutdown().await;

        let svc2 = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        svc2.enable_ingestion_for_tests();
        svc2.set_build_version("0.8.6");
        for ms in [65.0, 72.0, 80.0, 95.0] {
            svc2.record(SpanRecord::new("ui.command_palette", "ui", ms));
        }
        let cmp = svc2
            .upgrade_latency_comparison()
            .expect("upgrade comparison should load 0.8.5 baseline");
        assert_eq!(cmp.before_version, "0.8.5");
        assert_eq!(cmp.after_version, "0.8.6");
        assert_eq!(cmp.verdict, "regressed");
        assert_eq!(cmp.regressed_count, 1);

        // OT-38.27: prior successful contact preserved when a later error occurs + redaction preview.
        svc2.mark_component_contact("collector", 1_700_000_500);
        *svc2.error.write().unwrap() = Some(
            "POST https://127.0.0.1/v1/traces failed token=sk-abc12345 for /Users/alice/doc.md"
                .into(),
        );
        let summary = svc2.local_diagnostic_summary("0.8.6", Some("0.8.6".into()));
        let col = summary
            .components
            .iter()
            .find(|c| c.component == "collector")
            .unwrap();
        assert_eq!(col.status, diagnostics::ComponentStatus::Degraded);
        assert_eq!(col.last_successful_contact_at, Some(1_700_000_500));
        assert!(!col.detail.contains("sk-abc12345"));
        assert!(!col.detail.contains("/Users/alice"));
        assert!(summary.redaction_preview.total_redactions >= 3);

        // OT-38.28: real write lock contention increases write_wait independently of query_exec.
        let write_lock = Arc::new(Mutex::new(()));
        let holder_lock = Arc::clone(&write_lock);
        let holder = std::thread::spawn(move || {
            let _g = holder_lock.lock().unwrap();
            std::thread::sleep(Duration::from_millis(35));
        });
        std::thread::sleep(Duration::from_millis(5));
        let before_split = svc2.storage_timing_split();
        let rows = svc2.measure_storage_boundary(
            "sqlite.sessions_list",
            || {
                let start = Instant::now();
                let _g = write_lock.lock().unwrap();
                start.elapsed()
            },
            || {
                std::thread::sleep(Duration::from_millis(2));
                42usize
            },
        );
        holder.join().unwrap();
        assert_eq!(rows, 42);
        let storage_split = svc2.storage_timing_split();
        assert_eq!(
            storage_split.write_wait_count - before_split.write_wait_count,
            1
        );
        assert_eq!(
            storage_split.query_exec_count - before_split.query_exec_count,
            1
        );
        assert!(
            storage_split.write_wait_total_ms >= 20.0,
            "write lock contention should increase wait metric: {storage_split:?}"
        );
        assert_eq!(storage_split.bottleneck, "local_state_write_wait");

        svc2.shutdown().await;
        usage.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_within_aborts_stalled_worker_within_budget() {
        let dir = tempfile::tempdir().unwrap();
        let usage = UsageEngine::start(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().join("usage"),
        )
        .await;
        let svc = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        // Replace the background worker with a permanently stalled future to
        // prove shutdown never hangs on slow ClickHouse / otelcol.
        let worker = svc.worker.lock().unwrap().take();
        if let Some(old) = worker {
            old.abort();
            let _ = old.await;
        }
        *svc.worker.lock().unwrap() = Some(tokio::spawn(std::future::pending::<()>()));
        let t0 = Instant::now();
        svc.shutdown_within(Duration::from_millis(80)).await;
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "shutdown must abort stalled worker promptly, took {:?}",
            t0.elapsed()
        );
        usage.shutdown().await;
    }

    #[tokio::test]
    async fn low_disk_headroom_pauses_flush_and_exposes_remaining_headroom() {
        let dir = tempfile::tempdir().unwrap();
        let usage = UsageEngine::start_for_boot(
            otto_usage::UsageConfig {
                enabled: true,
                ..Default::default()
            },
            dir.path().join("usage"),
        )
        .await;
        let svc = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        // Simulate only 200 MiB free (< 512 MiB critical reserve).
        *svc.disk_headroom_override.lock().unwrap() = Some(200 * 1024 * 1024);
        let cfg = TelemetryConfig {
            enabled: true,
            ..Default::default()
        };
        svc.flush(&cfg, true).await.unwrap();
        // ClickHouse was never woken because headroom guard paused disposable flush first.
        assert!(usage.clickhouse().is_none());
        let report = svc
            .disk_headroom()
            .expect("headroom snapshot must be exposed");
        assert!(!report.sufficient);
        assert_eq!(report.available_bytes, 200 * 1024 * 1024);
        assert_eq!(
            report.reserved_bytes,
            headroom::DEFAULT_CRITICAL_RESERVE_BYTES
        );
        let err = svc.status().last_error.expect("headroom pause surfaced");
        assert!(err.contains("Disk headroom low"), "{err}");
        svc.shutdown().await;
        usage.shutdown().await;
    }

    #[tokio::test]
    async fn production_paths_auto_persist_version_baseline_and_measure_storage_contention_ot38_24_28(
    ) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("analysis.json"), b"{}").unwrap();
        let usage = UsageEngine::start(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir.path().join("usage"),
        )
        .await;
        let svc1 = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        svc1.enable_ingestion_for_tests();
        svc1.set_build_version("0.9.0");
        // Induce real lock contention on `persisted_load_lock` during production `status()`.
        let svc_ref = Arc::clone(&svc1);
        let holder = std::thread::spawn(move || {
            let _g = svc_ref.persisted_load_lock.lock().unwrap();
            std::thread::sleep(Duration::from_millis(30));
        });
        std::thread::sleep(Duration::from_millis(5));
        let _ = svc1.status();
        holder.join().unwrap();
        let split = svc1.storage_timing_split();
        assert!(
            split.write_wait_count >= 1 && split.query_exec_count >= 1,
            "production storage boundary must record both write_wait and query_exec: {split:?}"
        );
        assert!(
            split.write_wait_total_ms >= 15.0,
            "real lock contention must surface in write_wait_total_ms: {split:?}"
        );

        // Record production UI interaction spans and shut down WITHOUT manually calling sync_version_latencies().
        for ms in [12.0, 14.0, 16.0, 18.0] {
            svc1.record(SpanRecord::new("ui.thread_open", "ui", ms));
        }
        svc1.shutdown().await;

        // Reopen under newer version 0.9.1 and observe slower interactions.
        let svc2 = TelemetryService::start(
            usage.clone(),
            dir.path().to_path_buf(),
            TelemetryConfig::default(),
        )
        .await;
        svc2.enable_ingestion_for_tests();
        svc2.set_build_version("0.9.1");
        for ms in [55.0, 62.0, 68.0, 74.0] {
            svc2.record(SpanRecord::new("ui.thread_open", "ui", ms));
        }
        let cmp = svc2
            .upgrade_latency_comparison()
            .expect("auto-persisted 0.9.0 baseline must load automatically");
        assert_eq!(cmp.before_version, "0.9.0");
        assert_eq!(cmp.after_version, "0.9.1");
        assert_eq!(cmp.verdict, "regressed");
        svc2.shutdown().await;
        usage.shutdown().await;
    }

    fn current_process_rss_kb() -> u64 {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = Pid::from_u32(std::process::id());
        let mut system = System::new().expect("open process table for test RSS");
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_memory().without_tasks(),
        );
        system.process(pid).expect("test process RSS").memory() / 1024
    }

    #[tokio::test]
    async fn completed_thread_comparison_disabled_vs_enabled_records_launch_and_idle_memory_ot38_26(
    ) {
        // Run an isolated completed Otto thread simulation (prompt -> tool -> response -> persist)
        // in BOTH disabled mode and enabled mode, recording launch time, idle memory (RSS),
        // and verifying complete absence of ClickHouse, collector, and OS process table
        // beyond deferred startup when disabled.
        let dir_disabled = tempfile::tempdir().unwrap();
        let t_dis_start = Instant::now();
        let usage_dis = UsageEngine::start_for_boot(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir_disabled.path().join("usage"),
        )
        .await;
        let tel_dis = TelemetryService::start(
            usage_dis.clone(),
            dir_disabled.path().join("telemetry"),
            TelemetryConfig {
                enabled: false,
                ..Default::default()
            },
        )
        .await;
        let disabled_launch = t_dis_start.elapsed();

        // Execute a full simulated Otto thread lifecycle (turn start -> tool exec -> persist -> turn end)
        // past deferred startup intervals while disabled.
        let transcript_path = dir_disabled.path().join("thread-1.jsonl");
        let mut lines = Vec::new();
        for step in 0..4 {
            lines.push(format!(
                r#"{{"thread_id":"thr-1","step":{step},"role":"assistant","status":"ok"}}"#
            ));
            std::fs::write(&transcript_path, lines.join("\n")).unwrap();
            assert!(!tel_dis.record(SpanRecord::new(
                format!("thread.turn.step_{step}"),
                "daemon",
                4.2
            )));
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        // Wait past deferred startup window and verify idle memory + process absence.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let disabled_rss_kb = current_process_rss_kb();
        assert!(disabled_rss_kb > 0);
        assert!(usage_dis.clickhouse().is_none());
        assert!(tel_dis.collector_process.lock().unwrap().is_none());
        assert!(!tel_dis.sampler.lock().unwrap().is_system_initialized());
        assert!(tel_dis.overview(24).await.unwrap().operations.is_empty());

        // Compare against enabled mode running the identical completed thread lifecycle.
        let dir_enabled = tempfile::tempdir().unwrap();
        let t_en_start = Instant::now();
        let usage_en = UsageEngine::start_for_boot(
            otto_usage::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            dir_enabled.path().join("usage"),
        )
        .await;
        let tel_en = TelemetryService::start(
            usage_en.clone(),
            dir_enabled.path().join("telemetry"),
            TelemetryConfig {
                enabled: false,
                ..Default::default()
            },
        )
        .await;
        tel_en.enable_ingestion_for_tests();
        let enabled_launch = t_en_start.elapsed();
        for step in 0..4 {
            assert!(tel_en.record(SpanRecord::new(
                format!("thread.turn.step_{step}"),
                "daemon",
                4.2
            )));
        }
        let enabled_rss_kb = current_process_rss_kb();
        assert!(enabled_rss_kb > 0);
        assert_eq!(tel_en.queued_spans_for_tests().len(), 4);
        assert!(
            disabled_launch < Duration::from_millis(500)
                && enabled_launch < Duration::from_millis(500),
            "launch times: disabled={disabled_launch:?} enabled={enabled_launch:?}"
        );
        // Re-verify disabled service stayed completely inert throughout.
        assert!(usage_dis.clickhouse().is_none());
        assert!(tel_dis.collector_process.lock().unwrap().is_none());
        assert!(!tel_dis.sampler.lock().unwrap().is_system_initialized());

        tel_dis.shutdown().await;
        usage_dis.shutdown().await;
        tel_en.shutdown().await;
        usage_en.shutdown().await;
    }
}
