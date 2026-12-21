//! Per-session ordered persistence worker draining [`PersistOp`]s into
//! SQLite, coalescing repeated entity upserts **before** enqueue so a slow
//! writer never retains superseded payloads, bounding queued bytes, preserving
//! ordered barriers, and propagating write failures to [`PersistOp::Flush`]
//! waiters.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_core::agent_runtime::{
    RuntimeAccessMode, RuntimeEvent, RuntimeEventBody, RuntimeProvider,
};
use otto_core::Id;
use otto_state::{AgentRuntimeRepo, RawRuntimeEntityRow};
use tokio::sync::{oneshot, Notify};

use super::{
    admission, projection, PersistedSubmissionLedger, QueuedRecord, K_INFLIGHT_QUEUE, K_QUEUE,
    K_SUBMISSIONS, MAX_QUEUED_BYTES,
};

const MAX_UPSERT_BATCH: usize = 128;
/// Ceiling on queued (post-coalescing) upsert payload bytes per session.
const MAX_PENDING_BYTES: usize = 16 * 1024 * 1024;
/// Short coalescing window for sparse streaming upserts so rapid deltas fold
/// into a single SQLite transaction instead of one commit per delta.
const PERSIST_COALESCE_WAIT: Duration = Duration::from_millis(10);
const PERSIST_COALESCE_BYTES: usize = 64 * 1024;

pub(super) type FlushResult = std::result::Result<(), String>;

pub(super) enum PersistOp {
    Event {
        kind: &'static str,
        entity_id: String,
        ev: Arc<RuntimeEvent>,
    },
    Reserve(u64),
    NativeThreadId(String),
    /// The agent's own name for the conversation (the title stays auto).
    Title(String),
    ClearNativeThreadId,
    /// A provider or account switch took effect: the provider, its custom
    /// slug (`meta.provider_slug`), and its subscription account (`meta.account_id`).
    Provider(RuntimeProvider, Option<String>, Option<String>),
    /// The thread's model / effort / access, in the order they took effect.
    Model(Option<String>),
    Effort(Option<String>),
    Access(RuntimeAccessMode),
    /// The whole queue row, serialized by the persister (off the session lock).
    Queue(u64, Vec<QueuedRecord>),
    /// Durable submission idempotency ledger (`submission_receipts`, OT-03.01).
    Submissions(u64, PersistedSubmissionLedger),
    /// Durable in-flight prerequisite queue record bound to the running turn (OT-03.04).
    InFlightQueue(u64, Option<QueuedRecord>),
    /// A dispatch must not touch the agent before this exact row is durable.
    /// One in flight per session, guarded by the prompt lock.
    ClaimQueue(u64, Vec<QueuedRecord>, oneshot::Sender<FlushResult>),
    Closed,
    Opened,
    Flush(oneshot::Sender<FlushResult>),
}

enum PendingRow {
    Event {
        kind: &'static str,
        entity_id: String,
        ev: Arc<RuntimeEvent>,
        bytes: usize,
    },
    Queue {
        sequence: u64,
        queue: Vec<QueuedRecord>,
        bytes: usize,
        attachments: usize,
    },
    Submissions {
        sequence: u64,
        ledger: PersistedSubmissionLedger,
        bytes: usize,
    },
    InFlightQueue {
        sequence: u64,
        record: Option<QueuedRecord>,
        bytes: usize,
    },
}

impl PendingRow {
    fn sequence(&self) -> u64 {
        match self {
            Self::Event { ev, .. } => ev.sequence,
            Self::Queue { sequence, .. }
            | Self::Submissions { sequence, .. }
            | Self::InFlightQueue { sequence, .. } => *sequence,
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Event { bytes, .. }
            | Self::Queue { bytes, .. }
            | Self::Submissions { bytes, .. }
            | Self::InFlightQueue { bytes, .. } => *bytes,
        }
    }

    fn attachments(&self) -> usize {
        match self {
            Self::Queue { attachments, .. } => *attachments,
            Self::Event { .. } | Self::Submissions { .. } | Self::InFlightQueue { .. } => 0,
        }
    }

    fn into_raw_row(self) -> Option<RawRuntimeEntityRow> {
        match self {
            Self::Event {
                kind,
                entity_id,
                ev,
                ..
            } => raw_row_from_event(kind, entity_id, &ev),
            Self::Queue {
                sequence, queue, ..
            } => Some(queue_row(sequence, &queue)),
            Self::Submissions {
                sequence, ledger, ..
            } => Some(submissions_row(sequence, &ledger)),
            Self::InFlightQueue {
                sequence, record, ..
            } => Some(in_flight_queue_row(sequence, record.as_ref())),
        }
    }
}

fn submissions_row(sequence: u64, ledger: &PersistedSubmissionLedger) -> RawRuntimeEntityRow {
    let payload_json = serde_json::to_string(ledger).unwrap_or_else(|e| {
        tracing::error!(error = %e, "persister: failed to serialize submission ledger");
        "{}".into()
    });
    RawRuntimeEntityRow {
        kind: K_SUBMISSIONS.into(),
        entity_id: "submissions".into(),
        sequence,
        payload_json,
    }
}

fn in_flight_queue_row(sequence: u64, record: Option<&QueuedRecord>) -> RawRuntimeEntityRow {
    let payload_json = serde_json::to_string(&record).unwrap_or_else(|e| {
        tracing::error!(error = %e, "persister: failed to serialize in-flight queue prereq");
        "null".into()
    });
    RawRuntimeEntityRow {
        kind: K_INFLIGHT_QUEUE.into(),
        entity_id: "inflight".into(),
        sequence,
        payload_json,
    }
}

fn queue_row(sequence: u64, queue: &[QueuedRecord]) -> RawRuntimeEntityRow {
    let payload_json = serde_json::to_string(queue).unwrap_or_else(|e| {
        tracing::error!(error = %e, "persister: failed to serialize runtime queue");
        "[]".into()
    });
    RawRuntimeEntityRow {
        kind: K_QUEUE.into(),
        entity_id: "queue".into(),
        sequence,
        payload_json,
    }
}

fn estimate_event_bytes(ev: &RuntimeEvent) -> usize {
    let base = 256usize;
    match &ev.body {
        RuntimeEventBody::TurnItemUpdated { turn_item } => {
            base + turn_item.id.len()
                + turn_item.title.as_deref().map_or(0, str::len)
                + turn_item.kind.estimate_bytes()
        }
        RuntimeEventBody::ProviderSessionUpdated { provider_session } => {
            base + provider_session.last_error.as_deref().map_or(0, str::len)
        }
        RuntimeEventBody::RuntimeRequestUpdated { runtime_request } => {
            base + runtime_request.id.len()
        }
        RuntimeEventBody::PlanUpdated { plan } => base + plan.steps.len() * 64,
        _ => base,
    }
}

trait EstimateItemBytes {
    fn estimate_bytes(&self) -> usize;
}

impl EstimateItemBytes for otto_core::agent_runtime::TurnItemKind {
    fn estimate_bytes(&self) -> usize {
        use otto_core::agent_runtime::TurnItemKind;
        match self {
            TurnItemKind::UserMessage { text, .. }
            | TurnItemKind::AssistantMessage { text, .. }
            | TurnItemKind::Reasoning { text, .. } => text.len(),
            TurnItemKind::CommandExecution { input, output, .. } => {
                input.len() + output.as_deref().map_or(0, str::len)
            }
            TurnItemKind::FileChange {
                file_name,
                diff_str,
                ..
            } => file_name.len() + diff_str.as_deref().map_or(0, str::len),
            TurnItemKind::DynamicTool {
                tool_name, output, ..
            } => tool_name.len() + output.as_deref().map_or(0, str::len),
            TurnItemKind::SystemNotice { message, .. } => message.len(),
            TurnItemKind::ApprovalRequest { prompt, reason, .. } => {
                prompt.as_deref().map_or(0, str::len) + reason.as_deref().map_or(0, str::len)
            }
            TurnItemKind::Error { failure } => failure.message.len(),
            _ => 128,
        }
    }
}

#[derive(Default)]
struct UpsertSegment {
    rows: Vec<Option<PendingRow>>,
    pos: HashMap<(&'static str, String), usize>,
    head: usize,
}

impl UpsertSegment {
    fn is_empty(&self) -> bool {
        self.pos.is_empty()
    }

    fn drain_batch(&mut self, max_rows: usize) -> (Vec<PendingRow>, usize) {
        let mut out = Vec::with_capacity(self.pos.len().min(max_rows));
        let mut drained_bytes = 0usize;
        while self.head < self.rows.len() && out.len() < max_rows {
            if let Some(row) = self.rows[self.head].take() {
                let key = match &row {
                    PendingRow::Event {
                        kind, entity_id, ..
                    } => (*kind, entity_id.clone()),
                    PendingRow::Queue { .. } => (K_QUEUE, "queue".into()),
                    PendingRow::Submissions { .. } => (K_SUBMISSIONS, "submissions".into()),
                    PendingRow::InFlightQueue { .. } => (K_INFLIGHT_QUEUE, "inflight".into()),
                };
                self.pos.remove(&key);
                drained_bytes += row.bytes();
                out.push(row);
            }
            self.head += 1;
        }
        if self.pos.is_empty() {
            self.rows.clear();
            self.head = 0;
        }
        (out, drained_bytes)
    }
}

enum Segment {
    Upserts(UpsertSegment),
    Barrier(PersistOp),
}

struct PersistInbox {
    segments: VecDeque<Segment>,
    pending_bytes: usize,
    // A snapshot shares its attachments with the live queue (Arc). Reserve
    // one queue's budget separately so a valid 16–64 MiB snapshot never
    // exhausts the event backlog. Older snapshots across barriers count too.
    pending_attachments: usize,
    max_pending_bytes: usize,
    overflow_err: Option<String>,
    closed: bool,
    receiver_dropped: bool,
}

struct PersistQueue {
    inbox: Mutex<PersistInbox>,
    notify: Notify,
    senders: AtomicUsize,
}

pub(super) struct PersistSender {
    queue: Arc<PersistQueue>,
}

impl Clone for PersistSender {
    fn clone(&self) -> Self {
        self.queue.senders.fetch_add(1, Ordering::Relaxed);
        Self {
            queue: Arc::clone(&self.queue),
        }
    }
}

impl Drop for PersistSender {
    fn drop(&mut self) {
        if self.queue.senders.fetch_sub(1, Ordering::AcqRel) == 1 {
            let mut inbox = self.queue.inbox.lock().unwrap_or_else(|e| e.into_inner());
            inbox.closed = true;
            drop(inbox);
            self.queue.notify.notify_one();
        }
    }
}

impl PersistSender {
    pub(super) fn send(&self, op: PersistOp) -> std::result::Result<(), Box<PersistOp>> {
        let mut inbox = self.queue.inbox.lock().unwrap_or_else(|e| e.into_inner());
        if inbox.receiver_dropped {
            return Err(Box::new(op));
        }
        match op {
            PersistOp::Event {
                kind,
                entity_id,
                ev,
            } => {
                let bytes = estimate_event_bytes(&ev);
                let key = (kind, entity_id.clone());
                let row = PendingRow::Event {
                    kind,
                    entity_id,
                    ev,
                    bytes,
                };
                Self::push_upsert(&mut inbox, key, row);
            }
            PersistOp::Queue(sequence, queue) => {
                let attachments = queue
                    .iter()
                    .map(|q| admission::attachment_bytes(&q.req))
                    .sum();
                let bytes = 128 + queue.iter().map(|q| 128 + q.req.text.len()).sum::<usize>();
                let key = (K_QUEUE, "queue".into());
                let row = PendingRow::Queue {
                    sequence,
                    queue,
                    bytes,
                    attachments,
                };
                Self::push_upsert(&mut inbox, key, row);
            }
            PersistOp::Submissions(sequence, ledger) => {
                let bytes = 128 + ledger.receipts.len() * 192;
                let key = (K_SUBMISSIONS, "submissions".into());
                let row = PendingRow::Submissions {
                    sequence,
                    ledger,
                    bytes,
                };
                Self::push_upsert(&mut inbox, key, row);
            }
            PersistOp::InFlightQueue(sequence, record) => {
                let bytes = 128 + record.as_ref().map_or(0, |q| q.req.text.len());
                let key = (K_INFLIGHT_QUEUE, "inflight".into());
                let row = PendingRow::InFlightQueue {
                    sequence,
                    record,
                    bytes,
                };
                Self::push_upsert(&mut inbox, key, row);
            }
            barrier => {
                inbox.segments.push_back(Segment::Barrier(barrier));
            }
        }
        drop(inbox);
        self.queue.notify.notify_one();
        Ok(())
    }

    fn push_upsert(inbox: &mut PersistInbox, key: (&'static str, String), row: PendingRow) {
        let previous = match inbox.segments.back() {
            Some(Segment::Upserts(seg)) => seg.pos.get(&key).and_then(|&i| seg.rows[i].as_ref()),
            _ => None,
        };
        if previous.is_some_and(|old| old.sequence() > row.sequence()) {
            return;
        }
        let bytes = inbox.pending_bytes - previous.map_or(0, PendingRow::bytes) + row.bytes();
        let attachments = inbox.pending_attachments - previous.map_or(0, PendingRow::attachments)
            + row.attachments();
        if bytes > inbox.max_pending_bytes || attachments > MAX_QUEUED_BYTES {
            inbox.overflow_err.get_or_insert_with(|| {
                format!(
                    "agent runtime persistence backlog exceeded {} bytes or {} attachment bytes",
                    inbox.max_pending_bytes, MAX_QUEUED_BYTES
                )
            });
            return;
        }
        inbox.pending_bytes = bytes;
        inbox.pending_attachments = attachments;
        if !matches!(inbox.segments.back(), Some(Segment::Upserts(_))) {
            inbox
                .segments
                .push_back(Segment::Upserts(UpsertSegment::default()));
        }
        if let Some(Segment::Upserts(seg)) = inbox.segments.back_mut() {
            if let Some(&idx) = seg.pos.get(&key) {
                seg.rows[idx] = Some(row);
            } else {
                seg.pos.insert(key, seg.rows.len());
                seg.rows.push(Some(row));
            }
        }
    }

    #[cfg(test)]
    fn pending_bytes(&self) -> usize {
        self.queue
            .inbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_bytes
    }
}

pub(super) struct PersistReceiver {
    queue: Arc<PersistQueue>,
}

impl Drop for PersistReceiver {
    fn drop(&mut self) {
        let mut inbox = self.queue.inbox.lock().unwrap_or_else(|e| e.into_inner());
        inbox.receiver_dropped = true;
        for seg in inbox.segments.drain(..) {
            if let Segment::Barrier(PersistOp::Flush(done)) = seg {
                let _ = done.send(Err("agent runtime persister stopped".into()));
            }
        }
    }
}

pub(super) fn channel() -> (PersistSender, PersistReceiver) {
    channel_with_cap(MAX_PENDING_BYTES)
}

fn channel_with_cap(max_pending_bytes: usize) -> (PersistSender, PersistReceiver) {
    let queue = Arc::new(PersistQueue {
        inbox: Mutex::new(PersistInbox {
            segments: VecDeque::new(),
            pending_bytes: 0,
            pending_attachments: 0,
            max_pending_bytes,
            overflow_err: None,
            closed: false,
            receiver_dropped: false,
        }),
        notify: Notify::new(),
        senders: AtomicUsize::new(1),
    });
    (
        PersistSender {
            queue: Arc::clone(&queue),
        },
        PersistReceiver { queue },
    )
}

fn raw_row_from_event(
    kind: &'static str,
    entity_id: String,
    ev: &RuntimeEvent,
) -> Option<RawRuntimeEntityRow> {
    let payload_json = match &ev.body {
        RuntimeEventBody::ProviderSessionUpdated { provider_session } => {
            serde_json::to_string(provider_session).ok()?
        }
        RuntimeEventBody::ProviderThreadUpdated { provider_thread } => {
            serde_json::to_string(provider_thread).ok()?
        }
        RuntimeEventBody::ProviderTurnUpdated { provider_turn } => {
            serde_json::to_string(provider_turn).ok()?
        }
        RuntimeEventBody::TurnItemUpdated { turn_item } => serde_json::to_string(turn_item).ok()?,
        RuntimeEventBody::RuntimeRequestUpdated { runtime_request } => {
            serde_json::to_string(runtime_request).ok()?
        }
        RuntimeEventBody::PlanUpdated { plan } => serde_json::to_string(plan).ok()?,
        _ => {
            let row = projection::entity_row_from_event(kind, entity_id, ev)?;
            return Some(RawRuntimeEntityRow {
                kind: row.kind,
                entity_id: row.entity_id,
                sequence: row.sequence,
                payload_json: row.payload.to_string(),
            });
        }
    };
    Some(RawRuntimeEntityRow {
        kind: kind.into(),
        entity_id,
        sequence: ev.sequence,
        payload_json,
    })
}

enum NextWork {
    Upserts(Vec<PendingRow>, Option<String>),
    Barrier(PersistOp, Option<String>),
    Wait,
    Done,
}

pub(super) async fn persister(repo: AgentRuntimeRepo, id: Id, rx: PersistReceiver) {
    let mut pending_err: Option<String> = None;

    loop {
        let notified = rx.queue.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let should_coalesce = {
            let inbox = rx.queue.inbox.lock().unwrap_or_else(|e| e.into_inner());
            !inbox.closed
                && inbox.segments.len() == 1
                && inbox.pending_bytes + inbox.pending_attachments < PERSIST_COALESCE_BYTES
                && matches!(
                    inbox.segments.front(),
                    Some(Segment::Upserts(seg)) if seg.pos.len() < MAX_UPSERT_BATCH
                )
        };
        if should_coalesce {
            tokio::time::sleep(PERSIST_COALESCE_WAIT).await;
        }

        let next = {
            let mut inbox = rx.queue.inbox.lock().unwrap_or_else(|e| e.into_inner());
            let overflow = inbox.overflow_err.take();
            match inbox.segments.front_mut() {
                Some(Segment::Upserts(seg)) => {
                    let (rows, drained_bytes) = seg.drain_batch(MAX_UPSERT_BATCH);
                    let empty = seg.is_empty();
                    inbox.pending_bytes = inbox.pending_bytes.saturating_sub(drained_bytes);
                    inbox.pending_attachments -=
                        rows.iter().map(PendingRow::attachments).sum::<usize>();
                    if empty {
                        inbox.segments.pop_front();
                    }
                    NextWork::Upserts(rows, overflow)
                }
                Some(Segment::Barrier(_)) => match inbox.segments.pop_front() {
                    Some(Segment::Barrier(op)) => NextWork::Barrier(op, overflow),
                    _ => unreachable!(),
                },
                None => {
                    if let Some(err) = overflow {
                        pending_err.get_or_insert(err);
                    }
                    if inbox.closed {
                        NextWork::Done
                    } else {
                        NextWork::Wait
                    }
                }
            }
        };

        match next {
            NextWork::Upserts(batch, overflow) => {
                if let Some(err) = overflow {
                    tracing::warn!(session = %id, "agent runtime persistence overflow: {err}");
                    pending_err.get_or_insert(err);
                }
                let raw_rows: Vec<RawRuntimeEntityRow> = batch
                    .into_iter()
                    .filter_map(PendingRow::into_raw_row)
                    .collect();
                if !raw_rows.is_empty() {
                    if let Err(e) = repo.upsert_raw_entities(&id, &raw_rows).await {
                        tracing::warn!(session = %id, "agent runtime persistence failed: {e}");
                        pending_err.get_or_insert_with(|| e.to_string());
                    }
                }
            }
            NextWork::Barrier(other, overflow) => {
                if let Some(err) = overflow {
                    tracing::warn!(session = %id, "agent runtime persistence overflow: {err}");
                    pending_err.get_or_insert(err);
                }
                let res = match other {
                    PersistOp::Reserve(upto) => repo.reserve_seq(&id, upto).await,
                    PersistOp::NativeThreadId(n) => repo.set_native_thread_id(&id, &n).await,
                    PersistOp::Title(t) => repo.set_title(&id, &t, true).await,
                    PersistOp::ClearNativeThreadId => repo.clear_native_thread_id(&id).await,
                    PersistOp::Provider(p, slug, account_id) => {
                        repo.set_provider(&id, p, slug.as_deref(), account_id.as_deref())
                            .await
                    }
                    PersistOp::Model(Some(m)) => repo.set_model(&id, &m).await,
                    PersistOp::Model(None) => repo.clear_model(&id).await,
                    PersistOp::Effort(e) => repo.set_effort(&id, e.as_deref()).await,
                    PersistOp::Access(m) => repo.set_access_mode(&id, m).await,
                    PersistOp::Closed => repo.set_closed(&id).await,
                    PersistOp::Opened => repo.set_open(&id).await,
                    PersistOp::ClaimQueue(sequence, queue, done) => {
                        let row = queue_row(sequence, &queue);
                        let result = repo.upsert_raw_entities(&id, &[row]).await;
                        let _ = done.send(result.map_err(|err| err.to_string()));
                        Ok(())
                    }
                    PersistOp::Flush(done) => {
                        let status = match pending_err.take() {
                            Some(err) => Err(err),
                            None => Ok(()),
                        };
                        let _ = done.send(status);
                        Ok(())
                    }
                    PersistOp::Event { .. }
                    | PersistOp::Queue(_, _)
                    | PersistOp::Submissions(_, _)
                    | PersistOp::InFlightQueue(_, _) => unreachable!(),
                };
                if let Err(e) = res {
                    tracing::warn!(session = %id, "agent runtime persistence failed: {e}");
                    pending_err.get_or_insert_with(|| e.to_string());
                }
            }
            NextWork::Wait => {
                notified.await;
            }
            NextWork::Done => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use otto_core::agent_runtime::{
        RuntimeAccessMode, RuntimeProvider, TurnItem, TurnItemKind, TurnItemStatus,
    };
    use otto_state::{DbPool, NewRuntimeSession};

    async fn test_pool() -> DbPool {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) \
             VALUES ('u1', 'u', 'x', 'U', 0, ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w1', 'W', '/tmp', ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        pool.into()
    }

    fn sample_event(session_id: &Id, seq: u64, item_id: &str, text: &str) -> Arc<RuntimeEvent> {
        let now = Utc::now();
        Arc::new(RuntimeEvent {
            session_id: session_id.clone(),
            sequence: seq,
            ts: now,
            body: RuntimeEventBody::TurnItemUpdated {
                turn_item: TurnItem {
                    id: item_id.into(),
                    turn_id: Some("turn-1".into()),
                    parent_item_id: None,
                    ordinal: seq as u32,
                    status: TurnItemStatus::Running,
                    title: None,
                    started_at: Some(now),
                    completed_at: None,
                    updated_at: now,
                    error: None,
                    detail_omitted: false,
                    kind: TurnItemKind::AssistantMessage {
                        message_id: item_id.into(),
                        text: text.into(),
                        streaming: true,
                    },
                },
            },
        })
    }

    #[test]
    fn coalesces_superseded_events_before_enqueue_and_keeps_barriers_ordered() {
        let (tx, _rx) = channel();
        let sid = Id::new();
        let ev1 = sample_event(&sid, 1, "item-1", &"a".repeat(2048));
        let ev2 = sample_event(&sid, 2, "item-1", &"b".repeat(2048));
        let ev3 = sample_event(&sid, 3, "item-1", &"c".repeat(2048));

        assert!(tx
            .send(PersistOp::Event {
                kind: "turn_item",
                entity_id: "item-1".into(),
                ev: Arc::clone(&ev1),
            })
            .is_ok());
        let bytes_after_first = tx.pending_bytes();
        assert!(tx
            .send(PersistOp::Event {
                kind: "turn_item",
                entity_id: "item-1".into(),
                ev: Arc::clone(&ev2),
            })
            .is_ok());
        // Superseded payload dropped immediately before persister even wakes.
        assert_eq!(Arc::strong_count(&ev1), 1);
        assert_eq!(tx.pending_bytes(), bytes_after_first);

        // A barrier splits segments so later updates do not jump ahead of it.
        assert!(tx.send(PersistOp::Reserve(10)).is_ok());
        assert!(tx
            .send(PersistOp::Event {
                kind: "turn_item",
                entity_id: "item-1".into(),
                ev: Arc::clone(&ev3),
            })
            .is_ok());
        assert_eq!(Arc::strong_count(&ev2), 2);
        assert_eq!(Arc::strong_count(&ev3), 2);
    }

    #[tokio::test]
    async fn flush_propagates_upsert_failure_instead_of_ok() {
        let pool = test_pool().await;
        let repo = AgentRuntimeRepo::new(pool);
        let missing_sid = Id::new(); // Not inserted in runtime_sessions → FK violation on upsert.
        let (tx, rx) = channel();
        let worker = tokio::spawn(persister(repo, missing_sid.clone(), rx));

        assert!(tx
            .send(PersistOp::Event {
                kind: "turn_item",
                entity_id: "item-1".into(),
                ev: sample_event(&missing_sid, 1, "item-1", "hello"),
            })
            .is_ok());
        let (ftx, frx) = oneshot::channel();
        assert!(tx.send(PersistOp::Flush(ftx)).is_ok());
        let res = frx.await.expect("flush channel must reply");
        assert!(
            res.is_err(),
            "upsert failure must propagate to flush waiter"
        );

        drop(tx);
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn flush_succeeds_after_valid_upserts_and_propagates_overflow() {
        let pool = test_pool().await;
        let repo = AgentRuntimeRepo::new(pool);
        let sid = Id::new();
        repo.create(NewRuntimeSession {
            id: sid.clone(),
            workspace_id: Id::from("w1"),
            provider: RuntimeProvider::Claude,
            title: "t".into(),
            cwd: "/tmp".into(),
            model: None,
            access_mode: RuntimeAccessMode::ApprovalRequired,
            created_by: Id::from("u1"),
            parent_id: None,
            meta: None,
        })
        .await
        .unwrap();

        let (tx, rx) = channel_with_cap(512);
        let worker = tokio::spawn(persister(repo, sid.clone(), rx));

        // Normal small event fits within 512 bytes and flushes Ok.
        assert!(tx
            .send(PersistOp::Event {
                kind: "turn_item",
                entity_id: "item-ok".into(),
                ev: sample_event(&sid, 1, "item-ok", "hi"),
            })
            .is_ok());
        let (ftx, frx) = oneshot::channel();
        assert!(tx.send(PersistOp::Flush(ftx)).is_ok());
        assert_eq!(frx.await.unwrap(), Ok(()));

        // Oversized event exceeds the 512-byte cap and must fail the next flush.
        assert!(tx
            .send(PersistOp::Event {
                kind: "turn_item",
                entity_id: "item-big".into(),
                ev: sample_event(&sid, 2, "item-big", &"x".repeat(1024)),
            })
            .is_ok());
        let (ftx2, frx2) = oneshot::channel();
        assert!(tx.send(PersistOp::Flush(ftx2)).is_ok());
        assert!(frx2.await.unwrap().is_err());

        drop(tx);
        worker.await.unwrap();
    }
}
