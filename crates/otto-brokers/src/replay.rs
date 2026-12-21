//! Replay publication preserves acknowledged progress even if a later send fails.
//! The publisher seam keeps byte transformations and partial-result handling on
//! the same path for the Kafka adapter and deterministic failure tests.
//!
//! Intent is persisted BEFORE the first send (data-integrity-4-05): the
//! `broker_replays` row starts `running` and `on_start` (the `replay.start`
//! audit entry) runs, then the evidence is checkpointed every
//! [`CHECKPOINT_EVERY`] acknowledgements and the row ends `done` / `failed`.
//! A daemon stop mid-loop leaves a `running` row with the evidence up to the
//! last checkpoint, which the next start marks `interrupted`.
//!
//! In-process cancellation (concurrency-async-5-01 / data-integrity-5-04): the
//! route runs the replay in its own task, so a client that disconnects no
//! longer drops the loop. Should the future still be dropped mid-loop (an
//! abort, a panic in a send), [`Interrupted`] writes every acknowledged
//! message so far and marks the row `interrupted` instead of leaving it
//! `running` with up to [`CHECKPOINT_EVERY`]` - 1` acknowledgements unrecorded.

use crate::kafka::RawMessage;
use crate::types::{ProduceResp, ReplayEvidence, ReplayReq, ReplayResp};
use otto_core::{Id, Result};
use otto_state::BrokerOpsRepo;
use std::future::Future;

/// Acknowledgements between evidence checkpoints.
pub(crate) const CHECKPOINT_EVERY: usize = 100;

pub(crate) async fn publish<F, Fut, S, SFut>(
    ops: Option<&BrokerOpsRepo>,
    cluster_id: &Id,
    req: &ReplayReq,
    messages: Vec<RawMessage>,
    on_start: S,
    mut send: F,
) -> ReplayResp
where
    F: FnMut(RawMessage) -> Fut,
    Fut: Future<Output = Result<ProduceResp>>,
    S: FnOnce(Id) -> SFut,
    SFut: Future<Output = ()>,
{
    let mut evidence = Vec::with_capacity(messages.len());
    let mut error = None;
    let mut replay_id = otto_core::new_id();
    let mut tracked = false;
    if let Some(ops) = ops {
        match ops
            .start_replay(cluster_id, &req.source_topic, &req.target_topic)
            .await
        {
            Ok(row) => {
                replay_id = row.id;
                tracked = true;
            }
            // Without a record of intent, an interrupted run would leave no
            // trace of what it sent: refuse before anything is produced.
            Err(e) => {
                return ReplayResp {
                    replay_id,
                    source_topic: req.source_topic.clone(),
                    target_topic: req.target_topic.clone(),
                    count: 0,
                    evidence,
                    error: Some(format!(
                        "Replay not started: its evidence record could not be created ({e}). No messages were published."
                    )),
                    evidence_saved: false,
                };
            }
        }
    }
    let mut guard = Interrupted {
        ops: ops.filter(|_| tracked).cloned(),
        replay_id: replay_id.clone(),
        evidence: std::mem::take(&mut evidence),
        status: "interrupted",
    };
    // The intent row already exists during the audit await. Cancellation
    // here must mark it interrupted even with no sends to checkpoint yet.
    on_start(replay_id.clone()).await;
    // Append-only JSON array buffer (`[...`) so checkpoints and the final write
    // never re-clone or re-serialize prior acknowledgements.
    let mut evidence_json = Vec::with_capacity(messages.len().saturating_mul(96).max(2));
    evidence_json.push(b'[');
    for mut m in messages {
        let key_preview = m.key.as_deref().and_then(|k| {
            std::str::from_utf8(k).ok().map(|s| {
                let mut chars = s.trim_end_matches('\0').chars();
                let mut preview: String = chars.by_ref().take(64).collect();
                if chars.next().is_some() {
                    preview.push('…');
                }
                preview
            })
        });
        if let Some(t) = &req.transform {
            if let Some(key) = &t.set_key {
                m.key = Some(key.as_bytes().to_vec());
            }
            if let Some((hk, hv)) = &t.add_header {
                if let Some(pos) = m.headers.iter().position(|(k, _)| k == hk) {
                    m.headers[pos] = (hk.clone(), Some(hv.as_bytes().to_vec()));
                } else {
                    m.headers.push((hk.clone(), Some(hv.as_bytes().to_vec())));
                }
            }
        }
        let (partition, offset) = (m.partition, m.offset);
        let evidence = &mut guard.evidence;
        match send(m).await {
            Ok(resp) => {
                let item = ReplayEvidence {
                    partition,
                    offset,
                    key_preview,
                    target_partition: resp.partition,
                    target_offset: resp.offset,
                };
                if tracked {
                    if evidence_json.len() > 1 {
                        evidence_json.push(b',');
                    }
                    let _ = serde_json::to_writer(&mut evidence_json, &item);
                }
                evidence.push(item);
            }
            Err(e) => {
                error = Some(format!(
                    "Replay stopped after {} acknowledged messages: {e}. The failed send may also have reached Kafka; retrying can duplicate messages.",
                    evidence.len()
                ));
                break;
            }
        }
        if tracked && evidence.len().is_multiple_of(CHECKPOINT_EVERY) {
            if let Some(ops) = ops {
                // A missed checkpoint only widens the gap an interruption
                // could lose; the final write below still reports failure.
                evidence_json.push(b']');
                let json_str = std::str::from_utf8(&evidence_json).unwrap_or("[]");
                if let Err(e) = ops
                    .update_replay_json(&replay_id, evidence.len() as i64, json_str, "running")
                    .await
                {
                    tracing::warn!(replay = %replay_id, error = %e, "replay evidence checkpoint failed");
                }
                evidence_json.pop();
            }
        }
    }

    // The driver can be cancelled while waiting for the final write. Keep
    // the guard armed with the same terminal status so either write wins.
    guard.status = if error.is_some() { "failed" } else { "done" };
    let mut evidence_saved = false;
    if let (true, Some(ops)) = (tracked, ops) {
        evidence_json.push(b']');
        let json_str = std::str::from_utf8(&evidence_json).unwrap_or("[]");
        match ops
            .update_replay_json(
                &replay_id,
                guard.evidence.len() as i64,
                json_str,
                guard.status,
            )
            .await
        {
            Ok(()) => evidence_saved = true,
            Err(e) => {
                let save_error = format!("Evidence could not be saved: {e}. Keep the returned evidence; retrying can duplicate messages.");
                error = Some(match error {
                    Some(prior) => format!("{prior} {save_error}"),
                    None => save_error,
                });
            }
        }
    }
    guard.ops = None;
    let evidence = std::mem::take(&mut guard.evidence);
    ReplayResp {
        replay_id,
        source_topic: req.source_topic.clone(),
        target_topic: req.target_topic.clone(),
        count: evidence.len(),
        evidence,
        error,
        evidence_saved,
    }
}

/// Drop guard over the publish loop: while armed (`ops` is `Some`), dropping
/// it writes the acknowledged evidence with the last known status from a
/// spawned task (a `Drop` cannot await).
struct Interrupted {
    ops: Option<BrokerOpsRepo>,
    replay_id: Id,
    evidence: Vec<ReplayEvidence>,
    status: &'static str,
}

impl Drop for Interrupted {
    fn drop(&mut self) {
        let Some(ops) = self.ops.take() else { return };
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let id = std::mem::take(&mut self.replay_id);
        let evidence = std::mem::take(&mut self.evidence);
        let status = self.status;
        rt.spawn(async move {
            let count = evidence.len() as i64;
            let json = serde_json::to_value(&evidence).unwrap_or_default();
            if let Err(e) = ops.update_replay(&id, count, json, status).await {
                tracing::warn!(replay = %id, error = %e, "interrupted replay not recorded");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::Error;

    #[tokio::test]
    async fn nth_publish_failure_persists_acknowledged_prefix_and_stops() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        // Use the production repository against an isolated minimal evidence table.
        sqlx::query("CREATE TABLE broker_replays (id TEXT PRIMARY KEY, cluster_id TEXT, source_topic TEXT, target_topic TEXT, count INTEGER, evidence_json TEXT, status TEXT NOT NULL DEFAULT 'done', created_at TEXT)")
            .execute(&pool).await.unwrap();
        let ops = BrokerOpsRepo::new(pool);
        let req: ReplayReq = serde_json::from_value(serde_json::json!({
            "source_topic":"source", "target_topic":"target", "selector":{"type":"latest", "count":3}
        })).unwrap();
        let messages = (0..3)
            .map(|offset| RawMessage {
                partition: 0,
                offset,
                timestamp_ms: None,
                timestamp_type: "NotAvailable",
                key: None,
                value: Some(vec![42]),
                headers: vec![],
                size: 1,
                decoded_value: None,
            })
            .collect();
        let sent = std::cell::RefCell::new(Vec::new());
        let started = std::cell::Cell::new(None);
        let response = publish(
            Some(&ops),
            &"isolated".into(),
            &req,
            messages,
            |id: Id| {
                // The row exists (running) before the first send.
                assert!(sent.borrow().is_empty(), "intent recorded before sending");
                started.set(Some(id));
                std::future::ready(())
            },
            |m| {
                sent.borrow_mut().push(m.offset);
                std::future::ready(if m.offset == 1 {
                    Err(Error::Upstream("injected send failure".into()))
                } else {
                    Ok(ProduceResp {
                        partition: 0,
                        offset: 100 + m.offset,
                    })
                })
            },
        )
        .await;
        assert_eq!(started.take().as_ref(), Some(&response.replay_id));
        assert_eq!(
            sent.into_inner(),
            vec![0, 1],
            "do not continue producing after the failed send"
        );
        assert_eq!(response.count, 1);
        assert!(response
            .error
            .as_deref()
            .unwrap()
            .contains("retrying can duplicate"));
        assert!(response.evidence_saved);
        let saved = ops.get_replay(&response.replay_id).await.unwrap();
        assert_eq!(saved.count, 1);
        assert_eq!(saved.status, "failed");
        let evidence: serde_json::Value = serde_json::from_str(&saved.evidence_json).unwrap();
        assert_eq!(evidence[0]["offset"], 0);
        assert_eq!(evidence[0]["target_offset"], 100);
    }

    #[tokio::test]
    async fn replay_dropped_during_the_start_callback_is_interrupted() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE broker_replays (id TEXT PRIMARY KEY, cluster_id TEXT, source_topic TEXT, target_topic TEXT, count INTEGER, evidence_json TEXT, status TEXT NOT NULL DEFAULT 'done', created_at TEXT)")
            .execute(&pool).await.unwrap();
        let ops = BrokerOpsRepo::new(pool);
        let req: ReplayReq = serde_json::from_value(serde_json::json!({
            "source_topic":"source", "target_topic":"target", "selector":{"type":"latest", "count":1}
        })).unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let cluster = "isolated".to_string();
        let replay = publish(
            Some(&ops),
            &cluster,
            &req,
            vec![],
            |id| async move {
                tx.send(id).unwrap();
                std::future::pending().await
            },
            |_| std::future::pending(),
        );
        let id = tokio::select! {
            _ = replay => panic!("start callback cannot complete"),
            id = rx => id.unwrap(),
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let saved = ops.get_replay(&id).await.unwrap();
                if saved.status != "running" {
                    assert_eq!(saved.status, "interrupted");
                    assert_eq!(saved.count, 0);
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("intent left running after cancellation");
    }

    #[tokio::test]
    async fn cancellation_while_saving_final_evidence_preserves_the_outcome() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE broker_replays (id TEXT PRIMARY KEY, cluster_id TEXT, source_topic TEXT, target_topic TEXT, count INTEGER, evidence_json TEXT, status TEXT NOT NULL DEFAULT 'done', created_at TEXT)")
            .execute(&pool).await.unwrap();
        let ops = BrokerOpsRepo::new(pool.clone());
        let req: ReplayReq = serde_json::from_value(serde_json::json!({
            "source_topic":"source", "target_topic":"target", "selector":{"type":"latest", "count":1}
        })).unwrap();
        let message = RawMessage {
            partition: 0,
            offset: 42,
            timestamp_ms: None,
            timestamp_type: "NotAvailable",
            key: None,
            value: Some(vec![1]),
            headers: vec![],
            size: 1,
            decoded_value: None,
        };
        let cluster = String::from("isolated");
        let (tx, rx) = tokio::sync::oneshot::channel();
        let replay = publish(
            Some(&ops),
            &cluster,
            &req,
            vec![message],
            |id| async move {
                // Keep the only connection checked out. The first await
                // that can yield after the send is the final UPDATE.
                assert!(tx.send((id, pool.acquire().await.unwrap())).is_ok());
            },
            |_| {
                std::future::ready(Ok(ProduceResp {
                    partition: 0,
                    offset: 73,
                }))
            },
        );
        let (id, held) = tokio::select! {
            _ = replay => panic!("final save should be blocked"),
            result = rx => result.unwrap(),
        };
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let saved = ops.get_replay(&id).await.unwrap();
                if saved.status != "running" {
                    assert_eq!(saved.status, "done");
                    assert_eq!(saved.count, 1);
                    let evidence: serde_json::Value =
                        serde_json::from_str(&saved.evidence_json).unwrap();
                    assert_eq!(evidence[0]["target_offset"], 73);
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("final write lost on cancellation");
    }

    /// concurrency-async-5-01 / data-integrity-5-04: a replay future dropped
    /// mid-loop (here after 3 acknowledgements — below the 100-ack checkpoint)
    /// leaves the row `interrupted` with all 3 acknowledged messages, not
    /// `running` with none.
    #[tokio::test]
    async fn a_dropped_replay_is_marked_interrupted_with_its_acknowledgements() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE broker_replays (id TEXT PRIMARY KEY, cluster_id TEXT, source_topic TEXT, target_topic TEXT, count INTEGER, evidence_json TEXT, status TEXT NOT NULL DEFAULT 'done', created_at TEXT)")
            .execute(&pool).await.unwrap();
        let ops = BrokerOpsRepo::new(pool);
        let req: ReplayReq = serde_json::from_value(serde_json::json!({
            "source_topic":"source", "target_topic":"target", "selector":{"type":"latest", "count":10}
        })).unwrap();
        let messages = (0..10)
            .map(|offset| RawMessage {
                partition: 0,
                offset,
                timestamp_ms: None,
                timestamp_type: "NotAvailable",
                key: None,
                value: Some(vec![1]),
                headers: vec![],
                size: 1,
                decoded_value: None,
            })
            .collect();
        let started = std::sync::Mutex::new(None::<Id>);
        let (acked_tx, mut acked_rx) = tokio::sync::mpsc::unbounded_channel::<i64>();
        let cluster: Id = "isolated".into();
        let fut = publish(
            Some(&ops),
            &cluster,
            &req,
            messages,
            |id: Id| {
                *started.lock().unwrap() = Some(id);
                std::future::ready(())
            },
            |m| {
                let tx = acked_tx.clone();
                async move {
                    if m.offset >= 3 {
                        // The 4th send never completes: the request goes away.
                        std::future::pending::<()>().await;
                    }
                    let _ = tx.send(m.offset);
                    Ok(ProduceResp {
                        partition: 0,
                        offset: 100 + m.offset,
                    })
                }
            },
        );
        tokio::select! {
            _ = fut => panic!("the publish loop cannot finish"),
            _ = async { for _ in 0..3 { acked_rx.recv().await; } } => {}
        }
        // `fut` is dropped here; the guard's write runs on a spawned task.
        let id = started.lock().unwrap().clone().unwrap();
        let mut saved = ops.get_replay(&id).await.unwrap();
        for _ in 0..50 {
            if saved.status != "running" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            saved = ops.get_replay(&id).await.unwrap();
        }
        assert_eq!(saved.status, "interrupted");
        assert_eq!(saved.count, 3);
        let evidence: serde_json::Value = serde_json::from_str(&saved.evidence_json).unwrap();
        assert_eq!(evidence[2]["target_offset"], 102);
    }
}
