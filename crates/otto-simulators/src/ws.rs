//! WebSocket protocols and socket loops for:
//! - `WS /ws/simulators/{id}/stream` (live screencast binary frames + bidirectional input/control)
//! - `WS /ws/simulators/{id}/logs` (live device log stream: `simctl log stream` / `adb logcat`)
//!
//! Both screenshot capture and the 5s grant recheck run on dedicated background
//! tasks off the socket `select!` loop so slow captures never stall token
//! revocation or client control messages.

use std::collections::{hash_map::DefaultHasher, HashMap, VecDeque};
use std::hash::Hasher;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, watch, Notify, RwLock};

use crate::service::{BootedTarget, SimulatorsService};
use crate::types::{
    encode_frame_bytes, Appearance, InputAction, Orientation, ScreenshotData, ScreenshotFormat,
    SimDevice, SimFrameHeader, MAX_CLIENT_FRAME_BYTES, MAX_LOG_LINE_BYTES,
};

/// Maximum unacknowledged screencast frames allowed in flight before capture
/// pauses to avoid hammering `simctl`/`adb` for a stalled viewer.
const MAX_IN_FLIGHT_FRAMES: u64 = 4;

/// Maximum unacknowledged screencast bytes allowed in flight per viewer.
const MAX_IN_FLIGHT_BYTES: usize = 8 * 1024 * 1024;

/// Maximum backoff interval (ms) when the simulated screen is static.
const IDLE_BACKOFF_MAX_MS: u64 = 2000;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamControlMsg {
    Ack {
        seq: u64,
    },
    SetFps {
        fps: u8,
    },
    Pause,
    Resume,
    Snapshot,
    OpenUrl {
        url: String,
        #[serde(default)]
        auto_forward_localhost: Option<bool>,
    },
    Orientation {
        orientation: Orientation,
    },
    Appearance {
        appearance: Appearance,
    },
}

/// Wire-compatible client message reusing [`InputAction`] directly.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ClientStreamMsg {
    Control(StreamControlMsg),
    Input(InputAction),
}

impl ClientStreamMsg {
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.len() > MAX_CLIENT_FRAME_BYTES {
            return Err("client frame exceeds size limit".into());
        }
        serde_json::from_str(raw).map_err(|e| format!("invalid client frame: {e}"))
    }

    pub fn is_drive(&self) -> bool {
        !matches!(
            self,
            ClientStreamMsg::Control(
                StreamControlMsg::Ack { .. }
                    | StreamControlMsg::SetFps { .. }
                    | StreamControlMsg::Pause
                    | StreamControlMsg::Resume
                    | StreamControlMsg::Snapshot
            )
        )
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerStreamMsg {
    Hello {
        device: SimDevice,
        fps: u8,
        can_drive: bool,
    },
    State {
        device: SimDevice,
    },
    Error {
        code: String,
        message: String,
    },
    Warning {
        code: String,
        message: String,
    },
    Closed {
        reason: String,
    },
}

impl ServerStreamMsg {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| {
            r#"{"type":"error","code":"internal","message":"serialization failed"}"#.into()
        })
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Error {
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Verbose,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
    Unknown,
}

impl LogLevel {
    pub fn rank(self) -> u8 {
        match self {
            LogLevel::Verbose => 0,
            LogLevel::Debug => 1,
            LogLevel::Info => 2,
            LogLevel::Warn => 3,
            LogLevel::Error => 4,
            LogLevel::Fatal => 5,
            LogLevel::Unknown => 2,
        }
    }

    pub fn parse_filter(raw: &str) -> Option<Self> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("v") || t.eq_ignore_ascii_case("verbose") {
            Some(LogLevel::Verbose)
        } else if t.eq_ignore_ascii_case("d") || t.eq_ignore_ascii_case("debug") {
            Some(LogLevel::Debug)
        } else if t.eq_ignore_ascii_case("i") || t.eq_ignore_ascii_case("info") {
            Some(LogLevel::Info)
        } else if t.eq_ignore_ascii_case("w")
            || t.eq_ignore_ascii_case("warn")
            || t.eq_ignore_ascii_case("warning")
        {
            Some(LogLevel::Warn)
        } else if t.eq_ignore_ascii_case("e") || t.eq_ignore_ascii_case("error") {
            Some(LogLevel::Error)
        } else if t.eq_ignore_ascii_case("f")
            || t.eq_ignore_ascii_case("fatal")
            || t.eq_ignore_ascii_case("fault")
        {
            Some(LogLevel::Fatal)
        } else {
            None
        }
    }
}

/// Longest `?filter=` the logs socket accepts.
pub const MAX_LOG_FILTER_CHARS: usize = 256;

/// `?fps=&format=` of `WS /ws/simulators/{id}/stream`.
#[derive(Debug, Default, Deserialize)]
pub struct StreamQuery {
    #[serde(default)]
    pub fps: Option<u8>,
    #[serde(default)]
    pub format: ScreenshotFormat,
}

/// `?filter=&level=` of `WS /ws/simulators/{id}/logs`.
#[derive(Debug, Default, Deserialize)]
pub struct LogsQuery {
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub level: Option<String>,
}

impl LogsQuery {
    /// The filter and minimum level; `Invalid` (400) for an unknown non-empty
    /// level or a filter over [`MAX_LOG_FILTER_CHARS`].
    pub fn validate(self) -> otto_core::Result<(Option<String>, Option<LogLevel>)> {
        let min_level = match self.level.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(raw) => Some(LogLevel::parse_filter(raw).ok_or_else(|| {
                otto_core::Error::Invalid(format!(
                    "unknown log level {raw:?}; expected verbose, debug, info, warn, error, or fatal"
                ))
            })?),
        };
        if let Some(ref f) = self.filter {
            if f.len() > MAX_LOG_FILTER_CHARS && f.chars().nth(MAX_LOG_FILTER_CHARS).is_some() {
                return Err(otto_core::Error::Invalid(format!(
                    "log filter exceeds {MAX_LOG_FILTER_CHARS} characters"
                )));
            }
        }
        Ok((self.filter, min_level))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecentLogEntry {
    pub ts: String,
    pub level: LogLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecentLogsResp {
    pub device_id: String,
    pub lines: Vec<RecentLogEntry>,
    pub truncated: bool,
}

fn truncate_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Bounded ring collecting the newest log entries matching optional filters.
pub struct LogRing {
    filter_lc: Option<String>,
    min_level: Option<LogLevel>,
    max_lines: usize,
    buf: VecDeque<RecentLogEntry>,
    truncated: bool,
}

impl LogRing {
    pub fn new(filter: Option<&str>, min_level: Option<LogLevel>, max_lines: usize) -> Self {
        Self {
            filter_lc: filter
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty()),
            min_level,
            max_lines,
            buf: VecDeque::with_capacity(max_lines.min(1024)),
            truncated: false,
        }
    }

    pub fn push_line(&mut self, raw: &str) {
        let line = truncate_str(raw, MAX_LOG_LINE_BYTES);
        // Blank lines, logcat's `--------- beginning of main`, log show's column header.
        if line.trim().is_empty() || line.starts_with("---------") || line.starts_with("Timestamp ")
        {
            return;
        }
        let entry = parse_log_line(line);
        if !keep_log(&entry, self.min_level, self.filter_lc.as_deref()) {
            return;
        }
        if let LogServerMsg::Log {
            ts,
            level,
            tag,
            pid,
            message,
        } = entry
        {
            if self.max_lines == 0 {
                self.truncated = true;
                return;
            }
            if self.buf.len() >= self.max_lines {
                self.buf.pop_front();
                self.truncated = true;
            }
            self.buf.push_back(RecentLogEntry {
                ts,
                level,
                tag,
                pid,
                message,
            });
        }
    }

    pub fn finish(self) -> (Vec<RecentLogEntry>, bool) {
        (self.buf.into_iter().collect(), self.truncated)
    }
}

/// Parse raw stdout from `adb logcat -d -v time` or `simctl spawn log show`,
/// apply optional level/substring filters, and keep the newest `max_lines`.
pub fn parse_and_filter_logs(
    raw: &str,
    filter: Option<&str>,
    min_level: Option<LogLevel>,
    max_lines: usize,
) -> (Vec<RecentLogEntry>, bool) {
    let mut ring = LogRing::new(filter, min_level, max_lines);
    for line in raw.lines() {
        ring.push_line(line);
    }
    ring.finish()
}

/// Zero-allocation case-insensitive ASCII substring check (`needle_lc` is already
/// ASCII-lowercased). Falls back to `to_ascii_lowercase` only for non-ASCII needles.
fn contains_ignore_ascii_case(haystack: &str, needle_lc: &str) -> bool {
    let nb = needle_lc.as_bytes();
    if nb.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    if hb.len() < nb.len() {
        return false;
    }
    if !needle_lc.is_ascii() {
        return haystack.to_ascii_lowercase().contains(needle_lc);
    }
    let first = nb[0];
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        if hb[i].to_ascii_lowercase() == first
            && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(&nb[1..])
        {
            return true;
        }
        i += 1;
    }
    false
}

/// The level floor and case-insensitive tag/message match shared by the logs
/// socket and recent logs (`filter_lc` already trimmed and lowercased).
fn keep_log(entry: &LogServerMsg, min_level: Option<LogLevel>, filter_lc: Option<&str>) -> bool {
    let LogServerMsg::Log {
        level,
        tag,
        message,
        ..
    } = entry
    else {
        return true;
    };
    min_level.is_none_or(|min| level.rank() >= min.rank())
        && filter_lc.is_none_or(|f| {
            tag.as_deref()
                .is_some_and(|t| contains_ignore_ascii_case(t, f))
                || contains_ignore_ascii_case(message, f)
        })
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LogServerMsg {
    Log {
        ts: String,
        level: LogLevel,
        #[serde(skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
        message: String,
    },
    Status {
        state: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
}

impl LogServerMsg {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| {
            r#"{"type":"error","code":"internal","message":"serialization failed"}"#.into()
        })
    }
}

/// Optional periodic grant re-check callback provided by the server host.
/// Returning `None` revokes the socket; `Some(can_drive)` updates drive rights.
pub type GrantRecheckFn =
    Box<dyn Fn() -> otto_core::auth::BoxFuture<'static, Option<bool>> + Send + Sync>;

#[derive(Debug, Clone, Copy)]
struct CaptureConfig {
    fps: u8,
    paused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameFingerprint {
    hash: u64,
    len: usize,
    width: u32,
    height: u32,
}

fn frame_fingerprint(shot: &ScreenshotData) -> FrameFingerprint {
    let mut hasher = DefaultHasher::new();
    hasher.write(&shot.bytes);
    FrameFingerprint {
        hash: hasher.finish(),
        len: shot.bytes.len(),
        width: shot.width,
        height: shot.height,
    }
}

fn effective_interval_ms(fps: u8, unchanged_streak: u32) -> u64 {
    let base_ms = 1000 / u64::from(fps.max(1));
    if unchanged_streak < 2 {
        return base_ms;
    }
    let shift = (unchanged_streak - 1).min(4);
    base_ms
        .saturating_mul(1u64 << shift)
        .min(IDLE_BACKOFF_MAX_MS)
        .max(base_ms)
}

fn encode_screenshot_bytes(
    seq: u64,
    shot: &ScreenshotData,
    last_orientation: &mut Orientation,
) -> Bytes {
    if shot.width > 0 && shot.height > 0 {
        *last_orientation = if shot.width > shot.height {
            Orientation::Landscape
        } else {
            Orientation::Portrait
        };
    }
    let hdr = SimFrameHeader {
        seq,
        mime: shot.mime.clone(),
        width: shot.width,
        height: shot.height,
        orientation: *last_orientation,
        timestamp_ms: chrono::Utc::now().timestamp_millis(),
    };
    encode_frame_bytes(&hdr, &shot.bytes)
}

#[derive(Clone)]
struct ProducedFrame {
    seq: u64,
    snapshot_request: u64,
    encoded: Bytes,
    byte_len: usize,
}

#[derive(Clone, Copy)]
struct ViewerDemand {
    fps: u8,
    paused: bool,
    credits_available: bool,
}

pub(crate) struct SharedProducer {
    viewers: StdMutex<HashMap<u64, ViewerDemand>>,
    next_viewer_id: AtomicU64,
    frame_tx: watch::Sender<Option<Arc<ProducedFrame>>>,
    error_tx: broadcast::Sender<String>,
    wake: Arc<Notify>,
    snapshot_request: AtomicU64,
    task: StdMutex<Option<tokio::task::AbortHandle>>,
}

impl Drop for SharedProducer {
    fn drop(&mut self) {
        if let Some(abort) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            abort.abort();
        }
    }
}

impl SharedProducer {
    fn effective_demand(&self) -> (u8, bool) {
        let guard = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        Self::aggregate_demand(&guard)
    }

    fn aggregate_demand(viewers: &HashMap<u64, ViewerDemand>) -> (u8, bool) {
        let mut max_fps = 0u8;
        let mut any_ready = false;
        for v in viewers.values() {
            if !v.paused && v.credits_available {
                any_ready = true;
                max_fps = max_fps.max(v.fps);
            }
        }
        (max_fps.max(1), any_ready)
    }

    fn register_viewer(&self, fps: u8) -> u64 {
        let id = self.next_viewer_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.set_viewer(
            id,
            Some(ViewerDemand {
                fps: fps.clamp(1, 10),
                paused: false,
                credits_available: true,
            }),
        );
        id
    }

    fn update_viewer(&self, id: u64, fps: u8, paused: bool, credits_available: bool) {
        self.set_viewer(
            id,
            Some(ViewerDemand {
                fps: fps.clamp(1, 10),
                paused,
                credits_available,
            }),
        );
    }

    fn unregister_viewer(&self, id: u64) {
        self.set_viewer(id, None);
    }

    fn set_viewer(&self, id: u64, demand: Option<ViewerDemand>) {
        let changed = {
            let mut viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
            let before = Self::aggregate_demand(&viewers);
            if let Some(demand) = demand {
                viewers.insert(id, demand);
            } else {
                viewers.remove(&id);
            }
            before != Self::aggregate_demand(&viewers)
        };
        if changed {
            self.wake.notify_one();
        }
    }

    fn request_snapshot(&self) -> u64 {
        let request = self.snapshot_request.fetch_add(1, Ordering::AcqRel) + 1;
        self.wake.notify_one();
        request
    }
}

pub(crate) struct ViewerTicket {
    viewer_id: u64,
    producer: Arc<SharedProducer>,
    frame_rx: watch::Receiver<Option<Arc<ProducedFrame>>>,
    error_rx: broadcast::Receiver<String>,
}

impl ViewerTicket {
    fn update(&self, fps: u8, paused: bool, credits_available: bool) {
        self.producer
            .update_viewer(self.viewer_id, fps, paused, credits_available);
    }
}

impl Drop for ViewerTicket {
    fn drop(&mut self) {
        self.producer.unregister_viewer(self.viewer_id);
    }
}

/// Coordinates one shared capture producer per `(device_id, format)` across
/// all connected stream sockets so Browser and IDE views never contend on
/// duplicate screenshot subprocesses.
#[derive(Default)]
pub(crate) struct StreamHub {
    producers: tokio::sync::Mutex<HashMap<(String, ScreenshotFormat), Weak<SharedProducer>>>,
}

impl StreamHub {
    pub(crate) async fn subscribe(
        &self,
        service: Arc<SimulatorsService>,
        device_id: String,
        cached_target: Arc<RwLock<Option<BootedTarget>>>,
        format: ScreenshotFormat,
        initial_orientation: Orientation,
        fps: u8,
    ) -> ViewerTicket {
        let mut map = self.producers.lock().await;
        map.retain(|_, weak| weak.strong_count() > 0);
        let key = (device_id.clone(), format);
        let producer = if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            existing
        } else {
            let (frame_tx, _) = watch::channel(None);
            let (error_tx, _) = broadcast::channel(8);
            let prod = Arc::new(SharedProducer {
                viewers: StdMutex::new(HashMap::new()),
                next_viewer_id: AtomicU64::new(0),
                frame_tx,
                error_tx,
                wake: Arc::new(Notify::new()),
                snapshot_request: AtomicU64::new(0),
                task: StdMutex::new(None),
            });
            let abort = spawn_shared_producer(
                Arc::downgrade(&prod),
                service,
                device_id,
                cached_target,
                format,
                initial_orientation,
            );
            *prod.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(abort);
            map.insert(key, Arc::downgrade(&prod));
            prod
        };
        let viewer_id = producer.register_viewer(fps);
        let frame_rx = producer.frame_tx.subscribe();
        let error_rx = producer.error_tx.subscribe();
        ViewerTicket {
            viewer_id,
            producer,
            frame_rx,
            error_rx,
        }
    }
}

fn spawn_shared_producer(
    weak_prod: Weak<SharedProducer>,
    service: Arc<SimulatorsService>,
    device_id: String,
    cached_target: Arc<RwLock<Option<BootedTarget>>>,
    format: ScreenshotFormat,
    initial_orientation: Orientation,
) -> tokio::task::AbortHandle {
    let task = tokio::spawn(async move {
        let mut seq = 0u64;
        let mut attempted_snapshot = 0u64;
        let mut completed_snapshot = 0u64;
        let mut last_orientation = initial_orientation;
        let mut last_fp: Option<FrameFingerprint> = None;
        let mut unchanged_streak = 0u32;
        let activity = service.activity_notifier(&device_id).await;
        let Some(wake) = weak_prod.upgrade().map(|p| p.wake.clone()) else {
            return;
        };
        let mut next_tick = tokio::time::Instant::now();

        loop {
            let Some(prod) = weak_prod.upgrade() else {
                break;
            };
            let snap_due = prod.snapshot_request.load(Ordering::Acquire) > attempted_snapshot;
            let (_eff_fps, any_ready) = prod.effective_demand();

            if !snap_due && !any_ready {
                drop(prod);
                tokio::select! {
                    _ = wake.notified() => {
                        unchanged_streak = 0;
                        next_tick = tokio::time::Instant::now();
                    }
                    _ = activity.notified() => {
                        unchanged_streak = 0;
                        next_tick = tokio::time::Instant::now();
                    }
                }
                continue;
            }

            if !snap_due {
                let now = tokio::time::Instant::now();
                if now < next_tick {
                    drop(prod);
                    tokio::select! {
                        _ = tokio::time::sleep_until(next_tick) => {}
                        _ = wake.notified() => continue,
                        _ = activity.notified() => {
                            unchanged_streak = 0;
                            next_tick = tokio::time::Instant::now();
                            continue;
                        }
                    }
                }
            }

            let Some(prod) = weak_prod.upgrade() else {
                break;
            };
            let requested = prod.snapshot_request.load(Ordering::Acquire);
            let force_emit = requested > attempted_snapshot;
            attempted_snapshot = requested;
            let (eff_fps, any_ready) = prod.effective_demand();
            if !force_emit && !any_ready {
                continue;
            }
            drop(prod);

            match capture_with_cached_target(&service, &device_id, &cached_target, format).await {
                Ok(shot) => {
                    let Some(prod) = weak_prod.upgrade() else {
                        break;
                    };
                    if force_emit {
                        completed_snapshot = attempted_snapshot;
                    }
                    let fp = frame_fingerprint(&shot);
                    if !force_emit && last_fp == Some(fp) {
                        unchanged_streak = unchanged_streak.saturating_add(1);
                    } else {
                        unchanged_streak = 0;
                        last_fp = Some(fp);
                        seq += 1;
                        let encoded = encode_screenshot_bytes(seq, &shot, &mut last_orientation);
                        let byte_len = encoded.len();
                        let _ = prod.frame_tx.send(Some(Arc::new(ProducedFrame {
                            seq,
                            snapshot_request: completed_snapshot,
                            encoded,
                            byte_len,
                        })));
                    }
                }
                Err(e) => {
                    unchanged_streak = unchanged_streak.saturating_add(1);
                    if matches!(e, otto_core::Error::Internal(_)) {
                        tracing::error!(error = %e, "simulator screencast capture internal error");
                    }
                    if let Some(prod) = weak_prod.upgrade() {
                        let _ = prod.error_tx.send(e.public_message());
                    }
                }
            }
            let wait_ms = effective_interval_ms(eff_fps, unchanged_streak);
            next_tick = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        }
    });
    task.abort_handle()
}

fn spawn_recheck_task(
    recheck: Option<GrantRecheckFn>,
) -> (mpsc::Receiver<Option<bool>>, tokio::task::AbortHandle) {
    let (tx, rx) = mpsc::channel::<Option<bool>>(4);
    let task = tokio::spawn(async move {
        let Some(check) = recheck else {
            std::future::pending::<()>().await;
            return;
        };
        let now = tokio::time::Instant::now();
        let mut tick =
            tokio::time::interval_at(now + Duration::from_secs(5), Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let verdict = check().await;
            if tx.send(verdict).await.is_err() || verdict.is_none() {
                break;
            }
        }
    });
    (rx, task.abort_handle())
}

async fn resolve_cached_target(
    service: &SimulatorsService,
    device_id: &str,
    cached_target: &RwLock<Option<BootedTarget>>,
) -> otto_core::Result<BootedTarget> {
    if let Some(target) = cached_target.read().await.clone() {
        return Ok(target);
    }
    let resolved = service.resolve_booted_target(device_id).await?;
    *cached_target.write().await = Some(resolved.clone());
    Ok(resolved)
}

async fn capture_with_cached_target(
    service: &SimulatorsService,
    device_id: &str,
    cached_target: &RwLock<Option<BootedTarget>>,
    format: ScreenshotFormat,
) -> otto_core::Result<ScreenshotData> {
    let target = resolve_cached_target(service, device_id, cached_target).await?;
    match service.screenshot_target(&target, format).await {
        Ok(shot) => Ok(shot),
        Err(_) => {
            *cached_target.write().await = None;
            let refreshed = resolve_cached_target(service, device_id, cached_target).await?;
            service.screenshot_target(&refreshed, format).await
        }
    }
}

async fn send_input_with_cached_target(
    service: &SimulatorsService,
    device_id: &str,
    cached_target: &RwLock<Option<BootedTarget>>,
    action: &InputAction,
) -> otto_core::Result<()> {
    let target = resolve_cached_target(service, device_id, cached_target).await?;
    match service.send_input_target(&target, action).await {
        Ok(_) => Ok(()),
        Err(_) => {
            *cached_target.write().await = None;
            let refreshed = resolve_cached_target(service, device_id, cached_target).await?;
            service
                .send_input_target(&refreshed, action)
                .await
                .map(|_| ())
        }
    }
}

#[cfg(test)]
struct CaptureTaskArgs {
    service: Arc<SimulatorsService>,
    device_id: String,
    cached_target: Arc<RwLock<Option<BootedTarget>>>,
    format: ScreenshotFormat,
    initial_orientation: Orientation,
    cfg_rx: watch::Receiver<CaptureConfig>,
    snap_rx: mpsc::Receiver<()>,
    acked_seq: Arc<AtomicU64>,
    out_tx: mpsc::Sender<Message>,
}

#[cfg(test)]
fn spawn_capture_task(args: CaptureTaskArgs) -> tokio::task::AbortHandle {
    let CaptureTaskArgs {
        service,
        device_id,
        cached_target,
        format,
        initial_orientation,
        mut cfg_rx,
        mut snap_rx,
        acked_seq,
        out_tx,
    } = args;
    let task = tokio::spawn(async move {
        let frame_seq = AtomicU64::new(0);
        let mut last_orientation = initial_orientation;
        let mut last_fp: Option<FrameFingerprint> = None;
        let mut unchanged_streak = 0u32;
        let mut in_flight: VecDeque<(u64, usize)> = VecDeque::new();
        let mut in_flight_bytes = 0usize;
        let activity = service.activity_notifier(&device_id).await;
        let mut cfg = *cfg_rx.borrow();
        let mut next_tick = tokio::time::Instant::now();

        loop {
            let sleep_fut = tokio::time::sleep_until(next_tick);
            tokio::select! {
                changed = cfg_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let next = *cfg_rx.borrow();
                    if !next.paused && (cfg.paused || next.fps > cfg.fps) {
                        unchanged_streak = 0;
                        next_tick = tokio::time::Instant::now();
                    }
                    cfg = next;
                }
                _ = activity.notified() => {
                    unchanged_streak = 0;
                    next_tick = tokio::time::Instant::now();
                }
                snap = snap_rx.recv() => {
                    if snap.is_none() {
                        break;
                    }
                    unchanged_streak = 0;
                    if let Ok(shot) = capture_with_cached_target(&service, &device_id, &cached_target, format).await {
                        let Ok(permit) = out_tx.reserve().await else {
                            break;
                        };
                        let seq = frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
                        last_fp = Some(frame_fingerprint(&shot));
                        let encoded = encode_screenshot_bytes(seq, &shot, &mut last_orientation);
                        let byte_len = encoded.len();
                        in_flight.push_back((seq, byte_len));
                        in_flight_bytes = in_flight_bytes.saturating_add(byte_len);
                        permit.send(Message::Binary(encoded));
                    }
                    next_tick = tokio::time::Instant::now() + Duration::from_millis(effective_interval_ms(cfg.fps, 0));
                }
                _ = sleep_fut => {
                    let interval_ms = effective_interval_ms(cfg.fps, unchanged_streak);
                    next_tick = tokio::time::Instant::now() + Duration::from_millis(interval_ms);
                    if cfg.paused {
                        continue;
                    }
                    let acked = acked_seq.load(Ordering::Acquire);
                    while let Some(&(s, sz)) = in_flight.front() {
                        if s <= acked {
                            in_flight.pop_front();
                            in_flight_bytes = in_flight_bytes.saturating_sub(sz);
                        } else {
                            break;
                        }
                    }
                    // Gate periodic capture on both ACK frame count and byte budget.
                    let sent = frame_seq.load(Ordering::Relaxed);
                    if sent.saturating_sub(acked) >= MAX_IN_FLIGHT_FRAMES
                        || in_flight_bytes >= MAX_IN_FLIGHT_BYTES
                    {
                        continue;
                    }
                    if out_tx.capacity() == 0 {
                        continue;
                    }
                    match capture_with_cached_target(&service, &device_id, &cached_target, format).await {
                        Ok(shot) => {
                            let fp = frame_fingerprint(&shot);
                            if last_fp == Some(fp) {
                                unchanged_streak = unchanged_streak.saturating_add(1);
                                let wait_ms = effective_interval_ms(cfg.fps, unchanged_streak);
                                next_tick = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
                                continue;
                            }
                            unchanged_streak = 0;
                            let Ok(permit) = out_tx.try_reserve() else {
                                continue;
                            };
                            let seq = frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
                            last_fp = Some(fp);
                            let encoded = encode_screenshot_bytes(seq, &shot, &mut last_orientation);
                            let byte_len = encoded.len();
                            in_flight.push_back((seq, byte_len));
                            in_flight_bytes = in_flight_bytes.saturating_add(byte_len);
                            permit.send(Message::Binary(encoded));
                            let wait_ms = effective_interval_ms(cfg.fps, 0);
                            next_tick = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
                        }
                        Err(e) => {
                            let _ = out_tx.try_send(Message::Text(
                                ServerStreamMsg::error("capture_failed", e.to_string()).to_json().into()
                            ));
                        }
                    }
                }
            }
        }
    });
    task.abort_handle()
}

fn spawn_viewer_delivery_task(
    mut ticket: ViewerTicket,
    mut cfg_rx: watch::Receiver<CaptureConfig>,
    acked_seq: Arc<AtomicU64>,
    ack_notify: Arc<Notify>,
    mut snap_rx: watch::Receiver<u64>,
    out_tx: mpsc::Sender<Message>,
) -> tokio::task::AbortHandle {
    let task = tokio::spawn(async move {
        let mut cfg = *cfg_rx.borrow();
        let mut last_sent_seq = 0u64;
        let mut last_sent_at: Option<tokio::time::Instant> = None;
        let mut in_flight: VecDeque<(u64, usize)> = VecDeque::new();
        let mut in_flight_bytes = 0usize;
        let mut last_snapshot = 0u64;

        loop {
            // Reap acked frames from the viewer's credit window.
            let acked = acked_seq.load(Ordering::Acquire);
            while let Some(&(s, sz)) = in_flight.front() {
                if s <= acked {
                    in_flight.pop_front();
                    in_flight_bytes = in_flight_bytes.saturating_sub(sz);
                } else {
                    break;
                }
            }
            let has_credits = (in_flight.len() as u64) < MAX_IN_FLIGHT_FRAMES
                && in_flight_bytes < MAX_IN_FLIGHT_BYTES;
            ticket.update(cfg.fps, cfg.paused, has_credits);

            let requested = *snap_rx.borrow_and_update();
            let waiting_for_snapshot = requested > last_snapshot;
            let pending_frame = ticket.frame_rx.borrow_and_update().clone();
            let force_snapshot = waiting_for_snapshot
                && pending_frame
                    .as_ref()
                    .is_some_and(|frame| frame.snapshot_request >= requested);
            let pacing_wait = if force_snapshot {
                None
            } else if let Some(at) = last_sent_at {
                let min_gap = Duration::from_millis(1000 / u64::from(cfg.fps.max(1)));
                let elapsed = at.elapsed();
                if elapsed < min_gap {
                    Some(tokio::time::Instant::now() + (min_gap - elapsed))
                } else {
                    None
                }
            } else {
                None
            };

            let mut waiting_for_writer = false;
            if let Some(frame) = pending_frame {
                let is_fresh = frame.seq > last_sent_seq;
                if is_fresh
                    && (!cfg.paused || force_snapshot)
                    && has_credits
                    && pacing_wait.is_none()
                {
                    if let Ok(permit) = out_tx.try_reserve() {
                        last_sent_seq = frame.seq;
                        last_sent_at = Some(tokio::time::Instant::now());
                        if force_snapshot {
                            last_snapshot = requested;
                        }
                        in_flight.push_back((frame.seq, frame.byte_len));
                        in_flight_bytes = in_flight_bytes.saturating_add(frame.byte_len);
                        permit.send(Message::Binary(frame.encoded.clone()));
                        continue;
                    }
                    waiting_for_writer = true;
                }
            }

            tokio::select! {
                changed = cfg_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let next = *cfg_rx.borrow();
                    if next.paused != cfg.paused || next.fps != cfg.fps {
                        cfg = next;
                    }
                }
                _ = ack_notify.notified() => {}
                changed = snap_rx.changed() => {
                    if changed.is_err() { break; }
                }
                ready = async { out_tx.reserve().await.is_ok() }, if waiting_for_writer => {
                    if !ready { break; }
                }
                res = ticket.frame_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
                err_res = ticket.error_rx.recv() => {
                    match err_res {
                        Ok(msg) => {
                            let _ = out_tx.try_send(Message::Text(
                                ServerStreamMsg::error("capture_failed", msg).to_json().into()
                            ));
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = async {
                    match pacing_wait {
                        Some(until) => tokio::time::sleep_until(until).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {}
            }
        }
    });
    task.abort_handle()
}

fn spawn_input_task(
    service: Arc<SimulatorsService>,
    device_id: String,
    cached_target: Arc<RwLock<Option<BootedTarget>>>,
    can_drive_flag: Arc<AtomicBool>,
    out_tx: mpsc::Sender<Message>,
) -> (mpsc::Sender<ClientStreamMsg>, tokio::task::AbortHandle) {
    let (in_tx, mut in_rx) = mpsc::channel::<ClientStreamMsg>(64);
    let task = tokio::spawn(async move {
        while let Some(msg) = in_rx.recv().await {
            // Re-check drive permission before dispatching each queued action so a
            // grant downgrade immediately drops buffered commands.
            if !can_drive_flag.load(Ordering::Acquire) {
                continue;
            }
            let res: otto_core::Result<()> = match msg {
                ClientStreamMsg::Input(action) => {
                    send_input_with_cached_target(&service, &device_id, &cached_target, &action)
                        .await
                }
                ClientStreamMsg::Control(StreamControlMsg::OpenUrl {
                    url,
                    auto_forward_localhost,
                }) => service
                    .open_url(&device_id, &url, auto_forward_localhost.unwrap_or(true))
                    .await
                    .map(|_| ()),
                ClientStreamMsg::Control(StreamControlMsg::Orientation { orientation }) => {
                    let r = service
                        .set_orientation(&device_id, orientation)
                        .await
                        .map(|_| ());
                    // Refresh cached target so Android orientation changes take effect on next input.
                    *cached_target.write().await = None;
                    r
                }
                ClientStreamMsg::Control(StreamControlMsg::Appearance { appearance }) => service
                    .set_appearance(&device_id, appearance)
                    .await
                    .map(|_| ()),
                _ => Ok(()),
            };
            if let Err(e) = res {
                let _ = out_tx
                    .send(Message::Text(
                        ServerStreamMsg::error("action_failed", e.to_string())
                            .to_json()
                            .into(),
                    ))
                    .await;
            }
        }
    });
    (in_tx, task.abort_handle())
}

/// Serve a live simulator screencast + bidirectional input WebSocket.
pub async fn serve_stream_socket(
    socket: WebSocket,
    service: Arc<SimulatorsService>,
    device_id: String,
    initial_fps: u8,
    format: ScreenshotFormat,
    mut can_drive: bool,
    recheck: Option<GrantRecheckFn>,
) {
    let (mut sink, mut stream) = socket.split();
    let fps = initial_fps.clamp(1, 10);

    let initial_dev = match service.get_device(&device_id).await {
        Ok(d) => d,
        Err(e) => {
            let _ = sink
                .send(Message::Text(
                    ServerStreamMsg::error("not_found", e.to_string())
                        .to_json()
                        .into(),
                ))
                .await;
            let _ = sink.send(Message::Close(None)).await;
            return;
        }
    };

    if sink
        .send(Message::Text(
            ServerStreamMsg::Hello {
                device: initial_dev.clone(),
                fps,
                can_drive,
            }
            .to_json()
            .into(),
        ))
        .await
        .is_err()
    {
        return;
    }

    let (out_tx, mut out_rx) = mpsc::channel::<Message>(8);
    let mut writer = tokio::spawn(async move {
        const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
        while let Some(msg) = out_rx.recv().await {
            match tokio::time::timeout(WS_WRITE_TIMEOUT, sink.send(msg)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => break,
            }
        }
    });

    let initial_target = service.resolve_booted_target(&device_id).await.ok();
    let cached_target = Arc::new(RwLock::new(initial_target));
    let can_drive_flag = Arc::new(AtomicBool::new(can_drive));
    let acked_seq = Arc::new(AtomicU64::new(0));
    let ack_notify = Arc::new(Notify::new());
    let (snap_tx, snap_rx) = watch::channel(0);

    let (in_tx, input_abort) = spawn_input_task(
        service.clone(),
        device_id.clone(),
        cached_target.clone(),
        can_drive_flag.clone(),
        out_tx.clone(),
    );
    let (cfg_tx, cfg_rx) = watch::channel(CaptureConfig { fps, paused: false });
    let ticket = service
        .stream_hub()
        .subscribe(
            service.clone(),
            device_id,
            cached_target,
            format,
            initial_dev.orientation,
            fps,
        )
        .await;
    let snap_prod = ticket.producer.clone();
    let capture_abort = spawn_viewer_delivery_task(
        ticket,
        cfg_rx,
        acked_seq.clone(),
        ack_notify.clone(),
        snap_rx,
        out_tx.clone(),
    );
    let (mut recheck_rx, recheck_abort) = spawn_recheck_task(recheck);

    let now = tokio::time::Instant::now();
    let mut ping_tick =
        tokio::time::interval_at(now + Duration::from_secs(30), Duration::from_secs(30));
    ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = ping_tick.tick() => {
                match out_tx.try_send(Message::Ping(Vec::new().into())) {
                    Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                }
            }
            verdict = recheck_rx.recv() => {
                match verdict {
                    None | Some(None) => {
                        can_drive_flag.store(false, Ordering::Release);
                        let _ = out_tx.try_send(Message::Text(
                            ServerStreamMsg::Closed { reason: "revoked".into() }.to_json().into()
                        ));
                        break;
                    }
                    Some(Some(still_drive)) => {
                        can_drive = can_drive && still_drive;
                        can_drive_flag.store(can_drive, Ordering::Release);
                    }
                }
            }
            maybe = stream.next() => {
                let Some(Ok(msg)) = maybe else {
                    break;
                };
                match msg {
                    Message::Text(txt) => {
                        handle_client_text(
                            &txt,
                            can_drive,
                            &acked_seq,
                            &ack_notify,
                            &snap_tx,
                            &cfg_tx,
                            &snap_prod,
                            &in_tx,
                            &out_tx,
                        )
                        .await;
                    }
                    Message::Close(_) => break,
                    Message::Pong(_) | Message::Ping(_) | Message::Binary(_) => {}
                }
            }
        }
    }

    capture_abort.abort();
    recheck_abort.abort();
    drop(in_tx);
    input_abort.abort();
    drop(out_tx);
    if tokio::time::timeout(Duration::from_secs(2), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_client_text(
    txt: &str,
    can_drive: bool,
    acked_seq: &AtomicU64,
    ack_notify: &Notify,
    snap_tx: &watch::Sender<u64>,
    cfg_tx: &watch::Sender<CaptureConfig>,
    snap_prod: &SharedProducer,
    in_tx: &mpsc::Sender<ClientStreamMsg>,
    out_tx: &mpsc::Sender<Message>,
) {
    match ClientStreamMsg::parse(txt) {
        Ok(ClientStreamMsg::Control(StreamControlMsg::Ack { seq })) => {
            acked_seq.fetch_max(seq, Ordering::Release);
            ack_notify.notify_one();
        }
        Ok(ClientStreamMsg::Control(StreamControlMsg::Pause)) => {
            cfg_tx.send_modify(|c| c.paused = true);
        }
        Ok(ClientStreamMsg::Control(StreamControlMsg::Resume)) => {
            cfg_tx.send_modify(|c| c.paused = false);
        }
        Ok(ClientStreamMsg::Control(StreamControlMsg::SetFps { fps })) => {
            let clamped = fps.clamp(1, 10);
            cfg_tx.send_modify(|c| c.fps = clamped);
        }
        Ok(ClientStreamMsg::Control(StreamControlMsg::Snapshot)) => {
            snap_tx.send_replace(snap_prod.request_snapshot());
        }
        Ok(drive_msg) if drive_msg.is_drive() => {
            if !can_drive {
                let _ = out_tx.try_send(Message::Text(
                    ServerStreamMsg::error("forbidden", "drive requires Browser:Edit")
                        .to_json()
                        .into(),
                ));
            } else if let Err(mpsc::error::TrySendError::Full(_)) = in_tx.try_send(drive_msg) {
                let _ = out_tx.try_send(Message::Text(
                    ServerStreamMsg::Warning {
                        code: "busy".into(),
                        message: "Input queue is full. Try the action again.".into(),
                    }
                    .to_json()
                    .into(),
                ));
            }
        }
        Ok(_) => {}
        Err(e) => {
            let _ = out_tx.try_send(Message::Text(
                ServerStreamMsg::error("invalid", e).to_json().into(),
            ));
        }
    }
}

/// Serve a live device log WebSocket (`simctl spawn log stream` or `adb logcat`).
pub async fn serve_logs_socket(
    socket: WebSocket,
    service: Arc<SimulatorsService>,
    device_id: String,
    filter: Option<String>,
    min_level: Option<LogLevel>,
    recheck: Option<GrantRecheckFn>,
) {
    let (mut sink, mut stream) = socket.split();
    let filter_lc = filter
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut handle = match service.spawn_logs(&device_id).await {
        Ok(h) => h,
        Err(e) => {
            if matches!(e, otto_core::Error::Internal(_)) {
                tracing::error!(device_id = %device_id, error = %e, "simulator logs spawn internal error");
            }
            let _ = sink
                .send(Message::Text(
                    LogServerMsg::Error {
                        code: "unavailable".into(),
                        message: e.public_message(),
                    }
                    .to_json()
                    .into(),
                ))
                .await;
            let _ = sink.send(Message::Close(None)).await;
            return;
        }
    };

    if sink
        .send(Message::Text(
            LogServerMsg::Status {
                state: "streaming".into(),
                detail: Some(device_id.clone()),
            }
            .to_json()
            .into(),
        ))
        .await
        .is_err()
    {
        return;
    }

    let (mut recheck_rx, recheck_abort) = spawn_recheck_task(recheck);
    let now = tokio::time::Instant::now();
    let mut ping_tick =
        tokio::time::interval_at(now + Duration::from_secs(30), Duration::from_secs(30));
    ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    const WS_LOG_SEND_TIMEOUT: Duration = Duration::from_secs(10);
    loop {
        tokio::select! {
            line = handle.rx.recv() => {
                let Some(raw) = line else {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        sink.send(Message::Text(
                            LogServerMsg::Status {
                                state: "ended".into(),
                                detail: None,
                            }
                            .to_json()
                            .into(),
                        )),
                    ).await;
                    break;
                };
                let entry = parse_log_line(&raw);
                if !keep_log(&entry, min_level, filter_lc.as_deref()) {
                    continue;
                }
                if !matches!(
                    tokio::time::timeout(
                        WS_LOG_SEND_TIMEOUT,
                        sink.send(Message::Text(entry.to_json().into())),
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            _ = ping_tick.tick() => {
                if !matches!(
                    tokio::time::timeout(
                        WS_LOG_SEND_TIMEOUT,
                        sink.send(Message::Ping(Vec::new().into())),
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            verdict = recheck_rx.recv() => {
                if matches!(verdict, None | Some(None)) {
                    break;
                }
            }
            maybe = stream.next() => {
                match maybe {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    _ => {}
                }
            }
        }
    }
    recheck_abort.abort();
    let _ = tokio::time::timeout(Duration::from_secs(2), sink.send(Message::Close(None))).await;
}

/// Parse an Android `logcat -v time` or iOS `log stream --style compact` line
/// into a structured [`LogServerMsg::Log`].
pub fn parse_log_line(raw: &str) -> LogServerMsg {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    // Android logcat `-v time`: `11-19 17:30:01.123 D/MyTag( 1234): hello world`
    // Guard UTF-8 boundary + ASCII timestamp prefix before slicing at byte 18.
    if trimmed.len() > 22
        && trimmed.is_char_boundary(18)
        && trimmed.as_bytes()[..18].is_ascii()
        && trimmed.as_bytes()[2] == b'-'
        && trimmed.as_bytes()[5] == b' '
    {
        let ts = trimmed[..18].to_string();
        let rest = trimmed[18..].trim_start();
        if let Some((meta, msg)) = rest.split_once(": ") {
            if let Some((lvl_ch, tag_pid)) = meta.split_once('/') {
                let level = match lvl_ch.trim() {
                    "V" => LogLevel::Verbose,
                    "D" => LogLevel::Debug,
                    "I" => LogLevel::Info,
                    "W" => LogLevel::Warn,
                    "E" => LogLevel::Error,
                    "F" | "A" => LogLevel::Fatal,
                    _ => LogLevel::Unknown,
                };
                let (tag, pid) = if let Some((t, p)) = tag_pid.rsplit_once('(') {
                    let pid = p.trim_end_matches(')').trim().parse::<u32>().ok();
                    (Some(t.trim().to_string()), pid)
                } else {
                    (Some(tag_pid.trim().to_string()), None)
                };
                return LogServerMsg::Log {
                    ts,
                    level,
                    tag,
                    pid,
                    message: msg.to_string(),
                };
            }
        }
    }

    // iOS `log stream --style compact`: `2026-11-19 17:30:01.123 Df SpringBoard[456:789] message`
    let parts: Vec<&str> = trimmed.splitn(5, ' ').collect();
    if parts.len() == 5 && parts[0].len() == 10 && parts[0].contains('-') {
        let ts = format!("{} {}", parts[0], parts[1]);
        let level = match parts[2] {
            "Db" | "Debug" => LogLevel::Debug,
            "Df" | "Info" | "Default" => LogLevel::Info,
            "E" | "Error" => LogLevel::Error,
            "F" | "Fault" => LogLevel::Fatal,
            _ => LogLevel::Info,
        };
        let (tag, pid) = if let Some((proc_name, rest)) = parts[3].split_once('[') {
            let pid = rest
                .split([':', ']'])
                .next()
                .and_then(|s| s.parse::<u32>().ok());
            (Some(proc_name.to_string()), pid)
        } else {
            (Some(parts[3].to_string()), None)
        };
        return LogServerMsg::Log {
            ts,
            level,
            tag,
            pid,
            message: parts[4].to_string(),
        };
    }

    LogServerMsg::Log {
        ts: chrono::Utc::now().to_rfc3339(),
        level: LogLevel::Info,
        tag: None,
        pid: None,
        message: trimmed.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_logs_keep_the_newest_lines_matching_level_and_tag_or_message() {
        let raw = "--------- beginning of main\n\
            11-19 17:30:01.100 E/App( 200): first boom\n\
            11-19 17:30:01.200 W/BoomTag( 300): tag-only match\n\
            11-19 17:30:01.300 E/App( 200): unrelated error\n\
            11-19 17:30:01.400 D/Net( 100): boom below the floor\n\
            11-19 17:30:01.500 F/App( 200): last BOOM\n";
        let (lines, truncated) =
            parse_and_filter_logs(raw, Some(" Boom "), Some(LogLevel::Warn), 2);
        let msgs: Vec<&str> = lines.iter().map(|l| l.message.as_str()).collect();
        assert_eq!(msgs, ["tag-only match", "last BOOM"]);
        assert!(truncated, "three lines matched, the newest two kept");
        assert_eq!((lines[1].level, lines[1].pid), (LogLevel::Fatal, Some(200)));
        let (all, truncated) = parse_and_filter_logs(raw, None, None, 10);
        assert_eq!(
            (all.len(), truncated),
            (5, false),
            "the separator is no log line"
        );
    }

    #[test]
    fn logs_query_rejects_unknown_level_and_oversized_filter() {
        let q = |level: &str, filter: String| LogsQuery {
            filter: Some(filter),
            level: Some(level.into()),
        };
        let (f, lvl) = q(" E ", "boom".into()).validate().unwrap();
        assert_eq!((f.as_deref(), lvl), (Some("boom"), Some(LogLevel::Error)));
        assert_eq!(q("", "x".into()).validate().unwrap().1, None);
        assert!(q("bogus", "x".into()).validate().is_err());
        let long = "é".repeat(MAX_LOG_FILTER_CHARS + 1);
        assert!(q("info", long).validate().is_err());
        assert!(q("info", "é".repeat(MAX_LOG_FILTER_CHARS))
            .validate()
            .is_ok());
    }

    #[test]
    fn parses_android_ios_and_non_ascii_log_lines_without_panicking() {
        let and = parse_log_line("11-19 17:30:01.123 E/ReactNativeJS( 4210): TypeError: boom");
        match and {
            LogServerMsg::Log {
                ts,
                level,
                tag,
                pid,
                message,
            } => {
                assert_eq!(ts, "11-19 17:30:01.123");
                assert_eq!(level, LogLevel::Error);
                assert_eq!(tag.as_deref(), Some("ReactNativeJS"));
                assert_eq!(pid, Some(4210));
                assert_eq!(message, "TypeError: boom");
            }
            _ => panic!("expected Log"),
        }

        let ios = parse_log_line("2026-11-19 17:30:01.123 E MyApp[812:1234] Failed to fetch");
        match ios {
            LogServerMsg::Log {
                level,
                tag,
                pid,
                message,
                ..
            } => {
                assert_eq!(level, LogLevel::Error);
                assert_eq!(tag.as_deref(), Some("MyApp"));
                assert_eq!(pid, Some(812));
                assert_eq!(message, "Failed to fetch");
            }
            _ => panic!("expected Log"),
        }

        // Byte 18 falls inside a multi-byte UTF-8 char; must not panic.
        let utf8 = parse_log_line("01-02 x你好世界你好世界");
        assert!(matches!(utf8, LogServerMsg::Log { .. }));
    }

    #[test]
    fn parses_client_stream_messages() {
        assert!(!ClientStreamMsg::parse(r#"{"type":"ack","seq":1}"#)
            .unwrap()
            .is_drive());
        assert!(!ClientStreamMsg::parse(r#"{"type":"set_fps","fps":5}"#)
            .unwrap()
            .is_drive());
        assert!(
            ClientStreamMsg::parse(r#"{"type":"tap","x":0.5,"y":0.5,"normalized":true}"#)
                .unwrap()
                .is_drive()
        );
        assert!(
            ClientStreamMsg::parse(r#"{"type":"open_url","url":"http://localhost:5173"}"#)
                .unwrap()
                .is_drive()
        );
        assert!(ClientStreamMsg::parse(r#"{"type":"unknown"}"#).is_err());
    }

    fn setup_ws_ios_service() -> (
        Arc<crate::exec::fake::FakeCommandRunner>,
        Arc<SimulatorsService>,
    ) {
        use crate::exec::fake::{ok_out, FakeCommandRunner, FakeHostProbe};
        let runner = Arc::new(FakeCommandRunner::new());
        let probe = Arc::new(FakeHostProbe::new());
        probe.add_path("/Applications/Xcode.app");
        probe.add_which("xcrun", "/usr/bin/xcrun");
        probe.add_which("idb", "/opt/homebrew/bin/idb");
        runner.on_exact(
            "xcode-select",
            &["-p"],
            ok_out(b"/Applications/Xcode.app/Contents/Developer\n"),
        );
        runner.on_exact("xcodebuild", &["-version"], ok_out(b"Xcode 16.2\n"));
        runner.on_exact(
            "xcrun",
            &["simctl", "list", "runtimes", "-j"],
            ok_out(
                br#"{"runtimes":[{"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-18-2","name":"iOS 18.2","isAvailable":true}]}"#,
            ),
        );
        runner.on_exact(
            "xcrun",
            &["simctl", "list", "devices", "-j"],
            ok_out(
                br#"{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-18-2":[{"udid":"IOS-WS-1","name":"iPhone 16 Pro","state":"Booted","isAvailable":true}]}}"#,
            ),
        );
        runner.on_exact(
            "xcrun",
            &["simctl", "list", "-j"],
            ok_out(
                br#"{"runtimes":[{"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-18-2","name":"iOS 18.2","version":"18.2","isAvailable":true}],"devicetypes":[],"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-18-2":[{"udid":"IOS-WS-1","name":"iPhone 16 Pro","state":"Booted","isAvailable":true,"deviceTypeIdentifier":"com.apple.CoreSimulator.SimDeviceType.iPhone-16-Pro"}]}}"#,
            ),
        );
        let shot_seq = Arc::new(AtomicU64::new(0));
        runner.on(move |spec| {
            if spec.program.ends_with("xcrun")
                && spec.args.len() == 6
                && spec.args[0] == "simctl"
                && spec.args[1] == "io"
                && spec.args[2] == "IOS-WS-1"
                && spec.args[3] == "screenshot"
            {
                let n = shot_seq.fetch_add(1, Ordering::Relaxed);
                let mut png = Vec::new();
                png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
                png.extend_from_slice(&13u32.to_be_bytes());
                png.extend_from_slice(b"IHDR");
                png.extend_from_slice(&1179u32.to_be_bytes());
                png.extend_from_slice(&2556u32.to_be_bytes());
                png.extend_from_slice(&[8, 6, 0, 0, 0]);
                png.extend_from_slice(&n.to_le_bytes());
                std::fs::write(&spec.args[5], png).unwrap();
                Some(ok_out(b""))
            } else {
                None
            }
        });
        runner.on_exact(
            "idb",
            &["ui", "tap", "--udid", "IOS-WS-1", "197", "426"],
            ok_out(b""),
        );
        let svc = Arc::new(SimulatorsService::with_deps(runner.clone(), probe));
        (runner, svc)
    }

    #[tokio::test]
    async fn queued_drive_actions_are_dropped_when_can_drive_downgrades() {
        let (runner, svc) = setup_ws_ios_service();
        let target = svc.resolve_booted_target("ios:IOS-WS-1").await.unwrap();
        let cached_target = Arc::new(RwLock::new(Some(target)));
        let can_drive_flag = Arc::new(AtomicBool::new(false));
        let (out_tx, _out_rx) = mpsc::channel(8);

        runner.clear_recorded();
        let (in_tx, abort) = spawn_input_task(
            svc,
            "ios:IOS-WS-1".into(),
            cached_target,
            can_drive_flag,
            out_tx,
        );
        for _ in 0..5 {
            in_tx
                .send(ClientStreamMsg::Input(InputAction::Tap {
                    x: 0.5,
                    y: 0.5,
                    normalized: true,
                }))
                .await
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        abort.abort();

        assert!(
            runner.recorded().is_empty(),
            "queued drive actions must not execute after can_drive becomes false"
        );
    }

    #[tokio::test]
    async fn capture_task_gates_ticks_on_ack_budget_and_skips_reenumeration() {
        let (runner, svc) = setup_ws_ios_service();
        let target = svc.resolve_booted_target("ios:IOS-WS-1").await.unwrap();
        let cached_target = Arc::new(RwLock::new(Some(target)));
        let (_cfg_tx, cfg_rx) = watch::channel(CaptureConfig {
            fps: 10,
            paused: false,
        });
        let (_snap_tx, snap_rx) = mpsc::channel(4);
        let (out_tx, mut out_rx) = mpsc::channel(16);
        let acked_seq = Arc::new(AtomicU64::new(0));

        runner.clear_recorded();
        let abort = spawn_capture_task(CaptureTaskArgs {
            service: svc,
            device_id: "ios:IOS-WS-1".into(),
            cached_target,
            format: ScreenshotFormat::Png,
            initial_orientation: Orientation::Portrait,
            cfg_rx,
            snap_rx,
            acked_seq: acked_seq.clone(),
            out_tx,
        });

        // Wait for MAX_IN_FLIGHT_FRAMES (4) frames to arrive.
        let mut received = 0u64;
        while received < MAX_IN_FLIGHT_FRAMES {
            let msg = tokio::time::timeout(Duration::from_secs(2), out_rx.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(msg, Message::Binary(_)) {
                received += 1;
            }
        }
        // Sleep past several 100ms ticks without ACKing — no extra frames should be captured.
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(
            out_rx.try_recv().is_err(),
            "capture must pause once MAX_IN_FLIGHT_FRAMES are unacknowledged"
        );
        let before_ack_shots = runner
            .recorded()
            .iter()
            .filter(|(_, args)| args.get(1).map(String::as_str) == Some("io"))
            .count();
        assert_eq!(before_ack_shots as u64, MAX_IN_FLIGHT_FRAMES);

        // Advance ACK and verify capture resumes with 0 per-frame `simctl list` calls.
        acked_seq.store(MAX_IN_FLIGHT_FRAMES, Ordering::Release);
        let next_msg = tokio::time::timeout(Duration::from_secs(2), out_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(next_msg, Message::Binary(_)));
        abort.abort();

        let list_calls = runner
            .recorded()
            .iter()
            .filter(|(_, args)| args.get(1).map(String::as_str) == Some("list"))
            .count();
        assert_eq!(list_calls, 0, "capture task must not re-enumerate devices");
    }

    #[tokio::test]
    async fn stream_hub_shares_one_capture_producer_across_viewers() {
        let (runner, svc) = setup_ws_ios_service();
        let target = svc.resolve_booted_target("ios:IOS-WS-1").await.unwrap();
        let cached = Arc::new(RwLock::new(Some(target)));
        runner.clear_recorded();

        let t1 = svc
            .stream_hub()
            .subscribe(
                svc.clone(),
                "ios:IOS-WS-1".into(),
                cached.clone(),
                ScreenshotFormat::Png,
                Orientation::Portrait,
                5,
            )
            .await;
        let t2 = svc
            .stream_hub()
            .subscribe(
                svc.clone(),
                "ios:IOS-WS-1".into(),
                cached,
                ScreenshotFormat::Png,
                Orientation::Portrait,
                5,
            )
            .await;

        assert!(Arc::ptr_eq(&t1.producer, &t2.producer));
        let mut rx1 = t1.frame_rx.clone();
        let mut rx2 = t2.frame_rx.clone();
        tokio::time::timeout(Duration::from_secs(2), rx1.changed())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), rx2.changed())
            .await
            .unwrap()
            .unwrap();
        let f1 = rx1.borrow().clone().unwrap();
        let f2 = rx2.borrow().clone().unwrap();
        assert_eq!(f1.seq, f2.seq);
        assert_eq!(f1.encoded.len(), f2.encoded.len());
        drop(t1);
        drop(t2);
    }

    #[tokio::test]
    async fn saturating_input_queue_emits_transient_busy_warning() {
        let (_runner, svc) = setup_ws_ios_service();
        let target = svc.resolve_booted_target("ios:IOS-WS-1").await.unwrap();
        let cached = Arc::new(RwLock::new(Some(target)));
        let (_cfg_tx, cfg_rx) = watch::channel(CaptureConfig {
            fps: 2,
            paused: true,
        });
        let ticket = svc
            .stream_hub()
            .subscribe(
                svc.clone(),
                "ios:IOS-WS-1".into(),
                cached,
                ScreenshotFormat::Png,
                Orientation::Portrait,
                2,
            )
            .await;
        let (in_tx, _in_rx) = mpsc::channel::<ClientStreamMsg>(1);
        in_tx
            .try_send(ClientStreamMsg::Input(InputAction::Tap {
                x: 0.5,
                y: 0.5,
                normalized: true,
            }))
            .unwrap();
        let (out_tx, mut out_rx) = mpsc::channel(4);
        let acked_seq = AtomicU64::new(0);
        let ack_notify = Notify::new();
        let (snap_tx, _snap_rx) = watch::channel(0);
        drop(cfg_rx);

        handle_client_text(
            r#"{"type":"tap","x":0.5,"y":0.5,"normalized":true}"#,
            true,
            &acked_seq,
            &ack_notify,
            &snap_tx,
            &_cfg_tx,
            &ticket.producer,
            &in_tx,
            &out_tx,
        )
        .await;

        let msg = out_rx.recv().await.unwrap();
        let Message::Text(txt) = msg else {
            panic!("expected text busy warning");
        };
        assert!(
            txt.contains("\"code\":\"busy\"") && txt.contains("\"type\":\"warning\""),
            "{txt}"
        );
    }
}
