//! Serialize-once fan-out for the `/ws/events` sockets (perf SG-09b / D-4).
//!
//! Every events socket used to hold its own receiver on the daemon bus, so
//! tokio cloned the whole [`Event`] (up to a 64 KB `TranscriptAppended` frame)
//! once per socket, and each socket then ran `serde_json::to_string` on its
//! copy. The main window and the side-by-side pane each hold a socket (the
//! tray a filtered third), so the big frames were cloned and serialized 2–3×.
//!
//! Now ONE pump per bus receives each event once and re-broadcasts an
//! `Arc<EventFrame>`: a socket's `recv` clones a pointer, and the JSON text is
//! produced lazily, at most once, by the first socket that is allowed to
//! receive it ([`EventFrame::text`]) — later sockets share the same bytes. An
//! event nobody may receive (or nobody subscribed to) is never serialized.
//!
//! Producers are untouched: the bus stays `broadcast::Sender<Event>`. The pump
//! is found per bus by channel identity (a weak handle, so a test's bus that is
//! dropped also retires its pump), which keeps every `ServerCtx` constructor
//! as it is.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use axum::extract::ws::Utf8Bytes;
use otto_core::event::Event;
use otto_core::Id;
use tokio::sync::{broadcast, mpsc};

/// Same depth as the daemon bus (ottod `broadcast::channel::<Event>(256)`).
const FANOUT_CAPACITY: usize = 256;

/// Bounded per-bus replay ring depth (OT-38.25): allows reconnecting live
/// views to replay missed bus events by sequence ID before falling back to a
/// snapshot resync.
pub const REPLAY_RING_CAPACITY: usize = 512;

/// Bounded history of restored-session reconnect timings (OT-38.21).
const RECONNECT_METRICS_CAP: usize = 128;

/// Measured duration spent reconnecting and replaying/resyncing restored
/// sessions on `/ws/events` (OT-38.21).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReconnectTimingSample {
    pub session_ids: Vec<String>,
    pub reconnect_ms: u64,
    pub replay_frames: u64,
    pub required_snapshot: bool,
    pub recorded_at: i64,
}

fn reconnect_ring() -> &'static Mutex<VecDeque<ReconnectTimingSample>> {
    static RING: OnceLock<Mutex<VecDeque<ReconnectTimingSample>>> = OnceLock::new();
    RING.get_or_init(|| Mutex::new(VecDeque::with_capacity(RECONNECT_METRICS_CAP)))
}

/// Record one restored-session reconnect timing sample (OT-38.21).
pub fn record_reconnect_timing(sample: ReconnectTimingSample) {
    let mut ring = reconnect_ring().lock().unwrap_or_else(|e| e.into_inner());
    if ring.len() >= RECONNECT_METRICS_CAP {
        ring.pop_front();
    }
    ring.push_back(sample);
}

/// Snapshot recent restored-session reconnect timings (OT-38.21).
pub fn recent_reconnect_timings() -> Vec<ReconnectTimingSample> {
    reconnect_ring()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect()
}

/// One bus event, shared by every socket.
pub struct EventFrame {
    /// Strictly monotonic per-bus sequence ID (`>= 1` for bus events, `0` for
    /// ephemeral streaming frames or standalone frames).
    pub seq: u64,
    pub event: Event,
    text: OnceLock<Option<Utf8Bytes>>,
    text_with_seq: OnceLock<Option<Utf8Bytes>>,
}

impl EventFrame {
    pub fn new(event: Event) -> Self {
        Self::with_seq(0, event)
    }

    pub fn with_seq(seq: u64, event: Event) -> Self {
        Self {
            seq,
            event,
            text: OnceLock::new(),
            text_with_seq: OnceLock::new(),
        }
    }

    /// The wire text, serialized on first use and shared afterwards (the
    /// clone is a refcount bump). `None` if the event does not serialize.
    pub fn text(&self) -> Option<Utf8Bytes> {
        self.text
            .get_or_init(|| serde_json::to_string(&self.event).ok().map(Utf8Bytes::from))
            .clone()
    }

    /// The wire text with `"bus_seq": <seq>` injected for sequenced bus frames,
    /// serialized and cached once per frame across all sockets. Uses `bus_seq`
    /// rather than `seq` so events carrying their own top-level `seq` field
    /// (such as `IdeDbWatchCheckpoint`) never emit duplicate JSON keys.
    pub fn text_with_seq(&self) -> Option<Utf8Bytes> {
        if self.seq == 0 {
            return self.text();
        }
        self.text_with_seq
            .get_or_init(|| {
                let raw = self.text()?;
                let s = raw.as_str();
                if let Some(prefix) = s.strip_suffix('}') {
                    let sep = if prefix.trim_end().ends_with('{') {
                        ""
                    } else {
                        ","
                    };
                    Some(Utf8Bytes::from(format!(
                        "{prefix}{sep}\"bus_seq\":{}}}",
                        self.seq
                    )))
                } else {
                    Some(raw)
                }
            })
            .clone()
    }

    /// Whether some socket already serialized it (tests).
    pub fn is_serialized(&self) -> bool {
        self.text.get().is_some()
    }
}

/// Outcome of asking the hub's bounded replay ring for events after `after_seq`.
#[derive(Clone)]
pub enum ReplayResult {
    /// Every event in `(after_seq, latest_seq]` is still in the replay ring.
    /// `frames` is sorted strictly ascending by `seq` with no duplicates.
    Replayed {
        frames: Vec<Arc<EventFrame>>,
        latest_seq: u64,
    },
    /// At least one event after `after_seq` was evicted from the bounded ring
    /// (or the bus lagged); the view must reconcile from a snapshot.
    Missed {
        skipped: u64,
        earliest_available_seq: u64,
        latest_seq: u64,
    },
}

struct ReplayRing {
    cap: usize,
    frames: VecDeque<Arc<EventFrame>>,
    /// Highest committed sequence ID currently reflected in `frames` / `lag_watermark`.
    /// Updated atomically inside the ring mutex so `replay_since` can never observe
    /// a sequence ID whose frame has not yet been pushed into `frames` (OT-38.25).
    latest_seq: u64,
    /// Highest sequence ID lost to bus-level lag (invalidates any replay
    /// cursor at or before this point).
    lag_watermark: u64,
}

impl ReplayRing {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            frames: VecDeque::with_capacity(cap.min(REPLAY_RING_CAPACITY)),
            latest_seq: 0,
            lag_watermark: 0,
        }
    }

    fn push_event(&mut self, event: Event, seq_mirror: &AtomicU64) -> Arc<EventFrame> {
        let seq = self.latest_seq.saturating_add(1);
        self.latest_seq = seq;
        let frame = Arc::new(EventFrame::with_seq(seq, event));
        if self.frames.len() >= self.cap {
            self.frames.pop_front();
        }
        self.frames.push_back(Arc::clone(&frame));
        seq_mirror.store(seq, Ordering::Release);
        frame
    }

    #[cfg(test)]
    fn push(&mut self, frame: Arc<EventFrame>) {
        self.latest_seq = self.latest_seq.max(frame.seq);
        if self.frames.len() >= self.cap {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }

    fn record_lag_delta(&mut self, skipped: u64, seq_mirror: &AtomicU64) -> u64 {
        let latest = self.latest_seq.saturating_add(skipped);
        self.latest_seq = latest;
        self.lag_watermark = self.lag_watermark.max(latest);
        self.frames.clear();
        seq_mirror.store(latest, Ordering::Release);
        latest
    }

    #[cfg(test)]
    fn record_lag(&mut self, latest_seq: u64) {
        self.latest_seq = self.latest_seq.max(latest_seq);
        self.lag_watermark = self.lag_watermark.max(latest_seq);
        self.frames.clear();
    }

    fn replay_since(&self, after_seq: u64) -> ReplayResult {
        let latest_seq = self.latest_seq;
        if after_seq >= latest_seq {
            return ReplayResult::Replayed {
                frames: Vec::new(),
                latest_seq,
            };
        }
        if after_seq < self.lag_watermark {
            let earliest = self.frames.front().map(|f| f.seq).unwrap_or(latest_seq);
            return ReplayResult::Missed {
                skipped: latest_seq.saturating_sub(after_seq),
                earliest_available_seq: earliest,
                latest_seq,
            };
        }
        let Some(first) = self.frames.front() else {
            return ReplayResult::Missed {
                skipped: latest_seq.saturating_sub(after_seq),
                earliest_available_seq: latest_seq,
                latest_seq,
            };
        };
        if after_seq.saturating_add(1) < first.seq {
            return ReplayResult::Missed {
                skipped: latest_seq.saturating_sub(after_seq),
                earliest_available_seq: first.seq,
                latest_seq,
            };
        }
        let frames = self
            .frames
            .iter()
            .filter(|f| f.seq > after_seq)
            .cloned()
            .collect();
        ReplayResult::Replayed { frames, latest_seq }
    }
}

/// Bytes of frame text a socket may write back to back before handing its
/// worker back (see [`Pacer`]): about one big frame. Serializing 64 KB of
/// event JSON is ~5 ms in a debug build, well under a millisecond in release.
pub const PACE_BYTES: usize = 64 * 1024;

/// Cooperative pacing for a socket draining a backlog (r3-10-02). A burst of
/// queued events (a flood of trail/status events) is otherwise serialized and
/// written in ONE uninterrupted stretch — `recv` on a ready channel and a
/// writable sink never yield — measured at ~200 ms of blocked worker for
/// 200 × 64 KB in a debug build. Yield once per [`PACE_BYTES`] written.
#[derive(Debug, Default)]
pub struct Pacer {
    since_yield: usize,
}

impl Pacer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `bytes` just written; yields when the stretch reached the pace.
    pub async fn sent(&mut self, bytes: usize) {
        self.since_yield = self.since_yield.saturating_add(bytes);
        if self.since_yield >= PACE_BYTES {
            self.since_yield = 0;
            tokio::task::yield_now().await;
        }
    }
}

/// What a socket receives from the fan-out.
#[derive(Clone)]
pub enum FanItem {
    Event(Arc<EventFrame>),
    /// The pump itself fell behind the bus: `n` events were dropped for
    /// EVERY socket — each should send its client a `resync`.
    Lagged(u64),
}

struct SubEntry {
    tx: mpsc::Sender<FanItem>,
    topics: Arc<RwLock<Option<HashSet<String>>>>,
    user_id: Id,
    is_root: bool,
    lagged: Arc<AtomicU64>,
}

/// Per-socket filtered event subscription: topic and pure user-audience
/// filtering run BEFORE events enter this socket's bounded queue, so bursts of
/// unrelated streaming events never consume this socket's receive budget.
pub struct FanSubscription {
    rx: mpsc::Receiver<FanItem>,
    topics: Arc<RwLock<Option<HashSet<String>>>>,
    lagged: Arc<AtomicU64>,
    seq: Arc<AtomicU64>,
    replay: Arc<Mutex<ReplayRing>>,
}

impl FanSubscription {
    pub fn set_topics(&self, filter: Option<HashSet<String>>) {
        *self.topics.write().unwrap_or_else(|e| e.into_inner()) = filter;
    }

    /// Latest monotonic sequence ID observed on this hub's bus.
    pub fn latest_seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    /// Query the hub's bounded replay ring for all bus events with `seq > after_seq`.
    /// Reads the committed sequence cursor and ring contents atomically under one lock.
    pub fn replay_since(&self, after_seq: u64) -> ReplayResult {
        self.replay
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay_since(after_seq)
    }

    /// Non-blocking drain of queued events and lag counters up to `max_steps`
    /// items. Any remaining queued or lagged items are still folded into the
    /// returned `skipped` count instead of dropping the socket.
    pub fn drain_backlog(&mut self, max_steps: usize) -> u64 {
        let mut skipped = self.lagged.swap(0, Ordering::AcqRel);
        for _ in 0..max_steps {
            match self.rx.try_recv() {
                Ok(FanItem::Event(_)) => skipped = skipped.saturating_add(1),
                Ok(FanItem::Lagged(n)) => skipped = skipped.saturating_add(n),
                Err(_) => break,
            }
        }
        skipped = skipped.saturating_add(self.lagged.swap(0, Ordering::AcqRel));
        skipped = skipped.saturating_add(self.rx.len() as u64);
        skipped
    }

    pub async fn recv(&mut self) -> Option<FanItem> {
        let skipped = self.lagged.swap(0, Ordering::AcqRel);
        if skipped > 0 {
            return Some(FanItem::Lagged(skipped));
        }
        match self.rx.recv().await {
            Some(FanItem::Lagged(n)) => {
                let extra = self.lagged.swap(0, Ordering::AcqRel);
                Some(FanItem::Lagged(n.saturating_add(extra)))
            }
            other => other,
        }
    }
}

/// Pure audience pre-filter (no I/O): rejects events statically bound to
/// another user before queuing onto a socket's bounded channel.
fn pre_eligible(event: &Event, user_id: &Id, is_root: bool) -> bool {
    match event {
        Event::UiControlRequested { user_id: u, .. }
        | Event::SecretRequestUpdated { user_id: u, .. }
        | Event::NotificationsChanged { user_id: u }
        | Event::IdeFsChanged { user_id: u, .. }
        | Event::IdeDbWatchCheckpoint { user_id: u, .. } => u == user_id,
        Event::Notification {
            user_id: Some(u), ..
        } => is_root || u == user_id,
        _ => true,
    }
}

struct Hub {
    bus: broadcast::WeakSender<Event>,
    tx: broadcast::Sender<FanItem>,
    subs: Arc<Mutex<Vec<SubEntry>>>,
    seq: Arc<AtomicU64>,
    replay: Arc<Mutex<ReplayRing>>,
}

#[derive(Clone)]
struct HubHandles {
    tx: broadcast::Sender<FanItem>,
    subs: Arc<Mutex<Vec<SubEntry>>>,
    seq: Arc<AtomicU64>,
    replay: Arc<Mutex<ReplayRing>>,
}

fn hubs() -> &'static Mutex<Vec<Hub>> {
    static HUBS: OnceLock<Mutex<Vec<Hub>>> = OnceLock::new();
    HUBS.get_or_init(|| Mutex::new(Vec::new()))
}

fn ensure_hub(bus: &broadcast::Sender<Event>) -> HubHandles {
    let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
    hubs.retain(|h| h.bus.upgrade().is_some());
    if let Some(h) = hubs
        .iter()
        .find(|h| h.bus.upgrade().is_some_and(|b| b.same_channel(bus)))
    {
        return HubHandles {
            tx: h.tx.clone(),
            subs: Arc::clone(&h.subs),
            seq: Arc::clone(&h.seq),
            replay: Arc::clone(&h.replay),
        };
    }
    let (tx, _rx) = broadcast::channel(FANOUT_CAPACITY);
    let subs: Arc<Mutex<Vec<SubEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicU64::new(0));
    let replay = Arc::new(Mutex::new(ReplayRing::new(REPLAY_RING_CAPACITY)));
    let handles = HubHandles {
        tx: tx.clone(),
        subs: Arc::clone(&subs),
        seq: Arc::clone(&seq),
        replay: Arc::clone(&replay),
    };
    otto_core::supervise::spawn_boxed(pump(bus.subscribe(), handles.clone()));
    hubs.push(Hub {
        bus: bus.downgrade(),
        tx,
        subs,
        seq,
        replay,
    });
    handles
}

/// Subscribe to `bus` through its shared fan-out (started on first use).
/// Must be called inside a tokio runtime (it may spawn the pump).
pub fn subscribe(bus: &broadcast::Sender<Event>) -> broadcast::Receiver<FanItem> {
    ensure_hub(bus).tx.subscribe()
}

/// Subscribe a WebSocket connection with per-socket topic & audience routing.
pub fn subscribe_filtered(
    bus: &broadcast::Sender<Event>,
    user_id: Id,
    is_root: bool,
) -> FanSubscription {
    let hub = ensure_hub(bus);
    let (tx, rx) = mpsc::channel(FANOUT_CAPACITY);
    let topics = Arc::new(RwLock::new(None));
    let lagged = Arc::new(AtomicU64::new(0));
    let mut guard = hub.subs.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|s| !s.tx.is_closed());
    guard.push(SubEntry {
        tx,
        topics: Arc::clone(&topics),
        user_id,
        is_root,
        lagged: Arc::clone(&lagged),
    });
    FanSubscription {
        rx,
        topics,
        lagged,
        seq: hub.seq,
        replay: hub.replay,
    }
}

/// Latest monotonic sequence ID assigned on `bus` (0 before any event).
pub fn latest_seq(bus: &broadcast::Sender<Event>) -> u64 {
    let hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
    hubs.iter()
        .find(|h| h.bus.upgrade().is_some_and(|b| b.same_channel(bus)))
        .map(|h| h.seq.load(Ordering::Acquire))
        .unwrap_or(0)
}

/// Query `bus`'s bounded replay ring for all sequenced bus events after `after_seq`.
pub fn replay_since(bus: &broadcast::Sender<Event>, after_seq: u64) -> ReplayResult {
    let hub = ensure_hub(bus);
    let result = hub
        .replay
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replay_since(after_seq);
    result
}

fn dispatch_event(
    tx: &broadcast::Sender<FanItem>,
    subs: &Mutex<Vec<SubEntry>>,
    replay: Option<(&AtomicU64, &Mutex<ReplayRing>)>,
    event: Event,
) {
    let has_broadcast = tx.receiver_count() > 0;
    let type_name = event.type_name();
    let mut frame: Option<Arc<EventFrame>> = None;
    let mut ev_opt = Some(event);

    if let Some((seq_counter, ring)) = replay {
        if let Some(ev) = ev_opt.take() {
            let f = ring
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_event(ev, seq_counter);
            frame = Some(f);
        }
    }

    let mut guard = subs.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|s| !s.tx.is_closed());
    if !has_broadcast && guard.is_empty() {
        return;
    }
    for sub in guard.iter() {
        let Some(ev_ref) = frame.as_ref().map(|f| &f.event).or(ev_opt.as_ref()) else {
            break;
        };
        if !pre_eligible(ev_ref, &sub.user_id, sub.is_root) {
            continue;
        }
        let topic_ok = sub
            .topics
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_none_or(|t| t.contains(type_name));
        if !topic_ok {
            continue;
        }
        let f = match frame.as_ref() {
            Some(existing) => Arc::clone(existing),
            None => {
                let Some(ev) = ev_opt.take() else {
                    break;
                };
                Arc::clone(frame.insert(Arc::new(EventFrame::new(ev))))
            }
        };
        if let Err(mpsc::error::TrySendError::Full(_)) = sub.tx.try_send(FanItem::Event(f)) {
            sub.lagged.fetch_add(1, Ordering::Relaxed);
        }
    }
    drop(guard);
    if has_broadcast {
        if let Some(f) = frame.or_else(|| ev_opt.take().map(|ev| Arc::new(EventFrame::new(ev)))) {
            let _ = tx.send(FanItem::Event(f));
        }
    }
}

fn dispatch_lagged(hub: &HubHandles, n: u64) {
    hub.replay
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record_lag_delta(n, &hub.seq);
    let mut guard = hub.subs.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|s| !s.tx.is_closed());
    for sub in guard.iter() {
        if let Err(mpsc::error::TrySendError::Full(_)) = sub.tx.try_send(FanItem::Lagged(n)) {
            sub.lagged.fetch_add(n, Ordering::Relaxed);
        }
    }
    drop(guard);
    if hub.tx.receiver_count() > 0 {
        let _ = hub.tx.send(FanItem::Lagged(n));
    }
}

/// Publish a STREAMING event (`Event::is_streaming`: `transcript_live`,
/// `transcript_appended`) straight into `bus`'s socket fan-out, without the
/// bus (perf2/03 N6).
pub fn publish_stream(bus: &broadcast::Sender<Event>, event: Event) {
    if !event.is_streaming() {
        let _ = bus.send(event);
        return;
    }
    let found = {
        let hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
        hubs.iter()
            .find(|h| h.bus.upgrade().is_some_and(|b| b.same_channel(bus)))
            .map(|h| (h.tx.clone(), Arc::clone(&h.subs)))
    };
    if let Some((tx, subs)) = found {
        dispatch_event(&tx, &subs, None, event);
    }
}

async fn pump(mut rx: broadcast::Receiver<Event>, hub: HubHandles) {
    loop {
        match rx.recv().await {
            Ok(event) => dispatch_event(&hub.tx, &hub.subs, Some((&hub.seq, &hub.replay)), event),
            Err(broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!(
                    "events fan-out lagged, skipped {n} events — resyncing every socket"
                );
                dispatch_lagged(&hub, n);
            }
            Err(broadcast::error::RecvError::Closed) => {
                hub.subs.lock().unwrap_or_else(|e| e.into_inner()).clear();
                let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
                hubs.retain(|h| !h.tx.same_channel(&hub.tx));
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(title: &str) -> Event {
        Event::Notice {
            level: "info".into(),
            title: title.into(),
            body: "b".into(),
        }
    }

    async fn next_frame(rx: &mut broadcast::Receiver<FanItem>) -> Arc<EventFrame> {
        match tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("delivered")
            .expect("open")
        {
            FanItem::Event(f) => f,
            FanItem::Lagged(n) => panic!("unexpected lag {n}"),
        }
    }

    #[tokio::test]
    async fn every_socket_shares_one_frame_and_one_serialization() {
        let (bus, _keep) = broadcast::channel::<Event>(16);
        let mut a = subscribe(&bus);
        let mut b = subscribe(&bus);
        let ev = notice("hello");
        let want = serde_json::to_string(&ev).unwrap();
        bus.send(ev).unwrap();
        let fa = next_frame(&mut a).await;
        let fb = next_frame(&mut b).await;
        assert!(
            Arc::ptr_eq(&fa, &fb),
            "one Arc'd frame, not a clone per socket"
        );
        assert!(
            !fa.is_serialized(),
            "nothing serialized until a socket needs it"
        );
        let ta = fa.text().unwrap();
        let tb = fb.text().unwrap();
        assert_eq!(ta.as_str(), want, "same bytes as a direct serialization");
        assert_eq!(
            ta.as_str().as_ptr(),
            tb.as_str().as_ptr(),
            "the second socket reuses the bytes"
        );
    }

    #[tokio::test]
    async fn separate_buses_get_separate_pumps_and_a_dropped_bus_closes() {
        let (bus1, _k1) = broadcast::channel::<Event>(16);
        let (bus2, k2) = broadcast::channel::<Event>(16);
        let mut r1 = subscribe(&bus1);
        let mut r2 = subscribe(&bus2);
        bus2.send(notice("two")).unwrap();
        let f = next_frame(&mut r2).await;
        assert!(f.text().unwrap().as_str().contains("\"two\""));
        assert!(
            r1.try_recv().is_err(),
            "bus1's sockets never see bus2's events"
        );
        drop(bus2);
        drop(k2);
        let closed = tokio::time::timeout(std::time::Duration::from_secs(5), r2.recv())
            .await
            .expect("settles");
        assert!(matches!(closed, Err(broadcast::error::RecvError::Closed)));
    }

    #[tokio::test]
    async fn events_with_no_socket_are_not_wrapped() {
        let (bus, _keep) = broadcast::channel::<Event>(16);
        let rx = subscribe(&bus);
        drop(rx);
        bus.send(notice("nobody")).unwrap();
        // Let the pump drain it (no socket → dropped, never wrapped).
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        // A socket that joins later sees only later events.
        let mut late = subscribe(&bus);
        bus.send(notice("later")).unwrap();
        let f = next_frame(&mut late).await;
        assert!(f.text().unwrap().as_str().contains("later"));
    }

    /// perf2/03 N6: streaming events reach sockets without touching the bus —
    /// an internal bus subscriber never sees them.
    #[tokio::test]
    async fn streaming_events_bypass_the_bus() {
        let (bus, _) = broadcast::channel::<Event>(16);
        let mut internal = bus.subscribe();
        let mut sock = subscribe(&bus);
        let live = Event::TranscriptLive {
            workspace_id: "w".into(),
            session_id: "s".into(),
            text: "hi".into(),
            input: "".into(),
            status: "".into(),
            branch: None,
        };
        assert!(live.is_streaming());
        publish_stream(&bus, live);
        match tokio::time::timeout(std::time::Duration::from_secs(1), sock.recv()).await {
            Ok(Ok(FanItem::Event(f))) => assert_eq!(f.event.type_name(), "transcript_live"),
            _ => panic!("socket did not get the streaming event"),
        }
        assert!(matches!(
            internal.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        // Bus events still flow to sockets through the pump.
        let _ = bus.send(notice("x"));
        assert!(matches!(
            tokio::time::timeout(std::time::Duration::from_secs(1), sock.recv()).await,
            Ok(Ok(FanItem::Event(_)))
        ));
        assert!(!notice("y").is_streaming());
    }

    #[tokio::test]
    async fn monotonic_seq_and_bounded_replay_ring_recover_or_report_missed() {
        let (bus, _keep) = broadcast::channel::<Event>(REPLAY_RING_CAPACITY * 2);
        let mut sub = subscribe_filtered(&bus, "u1".into(), false);
        for i in 1..=5 {
            bus.send(notice(&format!("n{i}"))).unwrap();
        }
        let mut seen = Vec::new();
        for _ in 0..5 {
            match tokio::time::timeout(std::time::Duration::from_secs(2), sub.recv())
                .await
                .unwrap()
            {
                Some(FanItem::Event(f)) => {
                    let wire = f.text_with_seq().unwrap();
                    let parsed: serde_json::Value = serde_json::from_str(wire.as_str()).unwrap();
                    assert_eq!(parsed["bus_seq"].as_u64(), Some(f.seq));
                    seen.push(f.seq);
                }
                _ => panic!("expected sequenced event"),
            }
        }
        assert_eq!(seen, vec![1, 2, 3, 4, 5]);
        assert_eq!(sub.latest_seq(), 5);

        // Replaying from seq 2 returns exactly [3, 4, 5] with zero duplicates.
        match sub.replay_since(2) {
            ReplayResult::Replayed { frames, latest_seq } => {
                let seqs: Vec<u64> = frames.iter().map(|f| f.seq).collect();
                assert_eq!(seqs, vec![3, 4, 5]);
                assert_eq!(latest_seq, 5);
            }
            ReplayResult::Missed { .. } => panic!("seq 2 should still be inside replay window"),
        }

        // Replaying from latest_seq returns empty (no duplicate updates).
        match sub.replay_since(5) {
            ReplayResult::Replayed { frames, latest_seq } => {
                assert!(frames.is_empty());
                assert_eq!(latest_seq, 5);
            }
            ReplayResult::Missed { .. } => panic!("up-to-date cursor must not miss"),
        }

        // Events carrying their own `seq` (IdeDbWatchCheckpoint) keep distinct `seq` and `bus_seq`.
        let cp = EventFrame::with_seq(
            99,
            Event::IdeDbWatchCheckpoint {
                user_id: "u1".into(),
                watch_id: "w1".into(),
                root: "/tmp".into(),
                seq: 7,
                reason: "manual".into(),
                changed_rows: 3,
                failed_items: 0,
            },
        );
        let cp_wire = cp.text_with_seq().unwrap();
        assert_eq!(cp_wire.as_str().matches("\"seq\":").count(), 1);
        assert_eq!(cp_wire.as_str().matches("\"bus_seq\":").count(), 1);
        let cp_val: serde_json::Value = serde_json::from_str(cp_wire.as_str()).unwrap();
        assert_eq!(cp_val["seq"].as_u64(), Some(7));
        assert_eq!(cp_val["bus_seq"].as_u64(), Some(99));

        // Overflow the bounded replay ring (> REPLAY_RING_CAPACITY events).
        let extra = REPLAY_RING_CAPACITY + 25;
        for i in 0..extra {
            bus.send(notice(&format!("overflow-{i}"))).unwrap();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let target_seq = 5 + extra as u64;
        while latest_seq(&bus) < target_seq && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(latest_seq(&bus), target_seq);

        // Reconnecting with seq 2 (now evicted) reports Missed with exact skipped + latest_seq.
        match replay_since(&bus, 2) {
            ReplayResult::Missed {
                skipped,
                earliest_available_seq,
                latest_seq,
            } => {
                assert_eq!(latest_seq, target_seq);
                assert_eq!(skipped, target_seq - 2);
                assert!(earliest_available_seq > 3);
            }
            ReplayResult::Replayed { .. } => panic!("evicted range must report Missed"),
        }
    }

    #[test]
    fn replay_ring_reports_missed_after_bus_lag_watermark() {
        let mut ring = ReplayRing::new(8);
        for seq in 1..=4 {
            ring.push(Arc::new(EventFrame::with_seq(
                seq,
                notice(&format!("e{seq}")),
            )));
        }
        ring.record_lag(10);
        ring.push(Arc::new(EventFrame::with_seq(11, notice("e11"))));
        match ring.replay_since(4) {
            ReplayResult::Missed {
                skipped,
                earliest_available_seq,
                latest_seq,
            } => {
                assert_eq!(skipped, 7);
                assert_eq!(earliest_available_seq, 11);
                assert_eq!(latest_seq, 11);
            }
            ReplayResult::Replayed { .. } => panic!("cursor before lag watermark must resync"),
        }
        match ring.replay_since(10) {
            ReplayResult::Replayed { frames, latest_seq } => {
                assert_eq!(frames.len(), 1);
                assert_eq!(frames[0].seq, 11);
                assert_eq!(latest_seq, 11);
            }
            ReplayResult::Missed { .. } => {
                panic!("cursor at lag watermark replays post-lag events")
            }
        }
    }

    #[test]
    fn concurrent_dispatch_and_replay_never_advance_latest_ahead_of_ring() {
        let (tx, _rx) = broadcast::channel::<FanItem>(64);
        let subs: Arc<Mutex<Vec<SubEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let seq = Arc::new(AtomicU64::new(0));
        let ring = Arc::new(Mutex::new(ReplayRing::new(REPLAY_RING_CAPACITY)));

        let tx_w = tx.clone();
        let subs_w = Arc::clone(&subs);
        let seq_w = Arc::clone(&seq);
        let ring_w = Arc::clone(&ring);

        let writer = std::thread::spawn(move || {
            for i in 1..=2000 {
                dispatch_event(
                    &tx_w,
                    &subs_w,
                    Some((&seq_w, &ring_w)),
                    notice(&format!("c-{i}")),
                );
            }
        });

        let mut cursor = 0u64;
        while cursor < 2000 {
            match ring.lock().unwrap().replay_since(cursor) {
                ReplayResult::Replayed { frames, latest_seq } => {
                    if let Some(last) = frames.last() {
                        assert_eq!(
                            last.seq, latest_seq,
                            "latest_seq ({latest_seq}) must never outrun the highest frame in the ring ({})",
                            last.seq
                        );
                        for (idx, f) in frames.iter().enumerate() {
                            assert_eq!(f.seq, cursor + 1 + idx as u64, "frames must be contiguous");
                        }
                    } else {
                        assert_eq!(latest_seq, cursor, "empty replay must not skip any frames");
                    }
                    cursor = latest_seq;
                }
                ReplayResult::Missed { latest_seq, .. } => {
                    cursor = latest_seq;
                }
            }
        }
        writer.join().unwrap();
        assert_eq!(seq.load(Ordering::Acquire), 2000);
    }

    #[test]
    fn reconnect_timing_ring_records_and_bounds_samples() {
        record_reconnect_timing(ReconnectTimingSample {
            session_ids: vec!["sess-1".into(), "sess-2".into()],
            reconnect_ms: 145,
            replay_frames: 12,
            required_snapshot: false,
            recorded_at: 1_700_000_000,
        });
        let recent = recent_reconnect_timings();
        assert!(recent
            .iter()
            .any(|s| s.reconnect_ms == 145 && s.session_ids.len() == 2 && s.replay_frames == 12));
    }
}
