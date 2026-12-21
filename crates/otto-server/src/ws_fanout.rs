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

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use axum::extract::ws::Utf8Bytes;
use otto_core::event::Event;
use otto_core::Id;
use tokio::sync::{broadcast, mpsc};

/// Same depth as the daemon bus (ottod `broadcast::channel::<Event>(256)`).
const FANOUT_CAPACITY: usize = 256;

/// One bus event, shared by every socket.
pub struct EventFrame {
    pub event: Event,
    text: OnceLock<Option<Utf8Bytes>>,
}

impl EventFrame {
    pub fn new(event: Event) -> Self {
        Self {
            event,
            text: OnceLock::new(),
        }
    }

    /// The wire text, serialized on first use and shared afterwards (the
    /// clone is a refcount bump). `None` if the event does not serialize.
    pub fn text(&self) -> Option<Utf8Bytes> {
        self.text
            .get_or_init(|| serde_json::to_string(&self.event).ok().map(Utf8Bytes::from))
            .clone()
    }

    /// Whether some socket already serialized it (tests).
    pub fn is_serialized(&self) -> bool {
        self.text.get().is_some()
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
}

impl FanSubscription {
    pub fn set_topics(&self, filter: Option<HashSet<String>>) {
        *self.topics.write().unwrap_or_else(|e| e.into_inner()) = filter;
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
}

fn hubs() -> &'static Mutex<Vec<Hub>> {
    static HUBS: OnceLock<Mutex<Vec<Hub>>> = OnceLock::new();
    HUBS.get_or_init(|| Mutex::new(Vec::new()))
}

fn ensure_hub(
    bus: &broadcast::Sender<Event>,
) -> (broadcast::Sender<FanItem>, Arc<Mutex<Vec<SubEntry>>>) {
    let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
    hubs.retain(|h| h.bus.upgrade().is_some());
    if let Some(h) = hubs
        .iter()
        .find(|h| h.bus.upgrade().is_some_and(|b| b.same_channel(bus)))
    {
        return (h.tx.clone(), Arc::clone(&h.subs));
    }
    let (tx, _rx) = broadcast::channel(FANOUT_CAPACITY);
    let subs: Arc<Mutex<Vec<SubEntry>>> = Arc::new(Mutex::new(Vec::new()));
    otto_core::supervise::spawn_boxed(pump(bus.subscribe(), tx.clone(), Arc::clone(&subs)));
    hubs.push(Hub {
        bus: bus.downgrade(),
        tx: tx.clone(),
        subs: Arc::clone(&subs),
    });
    (tx, subs)
}

/// Subscribe to `bus` through its shared fan-out (started on first use).
/// Must be called inside a tokio runtime (it may spawn the pump).
pub fn subscribe(bus: &broadcast::Sender<Event>) -> broadcast::Receiver<FanItem> {
    let (tx, _) = ensure_hub(bus);
    tx.subscribe()
}

/// Subscribe a WebSocket connection with per-socket topic & audience routing.
pub fn subscribe_filtered(
    bus: &broadcast::Sender<Event>,
    user_id: Id,
    is_root: bool,
) -> FanSubscription {
    let (_, subs) = ensure_hub(bus);
    let (tx, rx) = mpsc::channel(FANOUT_CAPACITY);
    let topics = Arc::new(RwLock::new(None));
    let lagged = Arc::new(AtomicU64::new(0));
    let mut guard = subs.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|s| !s.tx.is_closed());
    guard.push(SubEntry {
        tx,
        topics: Arc::clone(&topics),
        user_id,
        is_root,
        lagged: Arc::clone(&lagged),
    });
    FanSubscription { rx, topics, lagged }
}

fn dispatch_event(tx: &broadcast::Sender<FanItem>, subs: &Mutex<Vec<SubEntry>>, event: Event) {
    let has_broadcast = tx.receiver_count() > 0;
    let mut guard = subs.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|s| !s.tx.is_closed());
    if !has_broadcast && guard.is_empty() {
        return;
    }
    let type_name = event.type_name();
    let mut frame: Option<Arc<EventFrame>> = None;
    let mut ev_opt = Some(event);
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

fn dispatch_lagged(tx: &broadcast::Sender<FanItem>, subs: &Mutex<Vec<SubEntry>>, n: u64) {
    let mut guard = subs.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|s| !s.tx.is_closed());
    for sub in guard.iter() {
        if let Err(mpsc::error::TrySendError::Full(_)) = sub.tx.try_send(FanItem::Lagged(n)) {
            sub.lagged.fetch_add(n, Ordering::Relaxed);
        }
    }
    drop(guard);
    if tx.receiver_count() > 0 {
        let _ = tx.send(FanItem::Lagged(n));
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
        dispatch_event(&tx, &subs, event);
    }
}

async fn pump(
    mut rx: broadcast::Receiver<Event>,
    tx: broadcast::Sender<FanItem>,
    subs: Arc<Mutex<Vec<SubEntry>>>,
) {
    loop {
        match rx.recv().await {
            Ok(event) => dispatch_event(&tx, &subs, event),
            Err(broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!(
                    "events fan-out lagged, skipped {n} events — resyncing every socket"
                );
                dispatch_lagged(&tx, &subs, n);
            }
            Err(broadcast::error::RecvError::Closed) => {
                subs.lock().unwrap_or_else(|e| e.into_inner()).clear();
                let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
                hubs.retain(|h| !h.tx.same_channel(&tx));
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
}
