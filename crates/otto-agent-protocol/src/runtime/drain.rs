//! The thread's queue going out one message at a time once no turn runs
//! (split out of `runtime.rs` to keep it under the size ratchet).

use std::collections::HashSet;

use super::*;

const PREREQ_REMOVED_ERR: &str =
    "Prerequisite was removed before completing. Rebind or remove its dependency to run.";

/// True when `rec` still has at least one prerequisite ID present in `queue`
/// (either waiting to run or sitting failed in the queue) OR currently running
/// as an in-flight turn (`active_prereq_id`, OT-03.04).
pub(super) fn has_unsatisfied_dependency(
    queue: &[QueuedRecord],
    active_prereq_id: Option<&str>,
    rec: &QueuedRecord,
) -> bool {
    rec.depends_on.iter().any(|dep| {
        active_prereq_id == Some(dep.as_str()) || queue.iter().any(|other| other.id == *dep)
    })
}

/// A queued record is ready to drain iff it has no delivery error AND every
/// persisted prerequisite in `depends_on` has already completed cleanly.
pub(super) fn is_ready(
    queue: &[QueuedRecord],
    active_prereq_id: Option<&str>,
    rec: &QueuedRecord,
) -> bool {
    rec.error.is_none() && !has_unsatisfied_dependency(queue, active_prereq_id, rec)
}

/// Deduplicate `depends_on`, rejecting self-dependencies and dependency cycles
/// across the current queue.
fn validate_dependencies(
    queue: &[QueuedRecord],
    target_id: &str,
    depends_on: &[Id],
) -> Result<Vec<Id>> {
    let mut cleaned = Vec::with_capacity(depends_on.len());
    let mut seen = HashSet::new();
    for dep in depends_on {
        let trimmed = dep.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == target_id {
            return Err(Error::Invalid(
                "a queued message cannot depend on itself".into(),
            ));
        }
        if seen.insert(trimmed.to_string()) {
            cleaned.push(trimmed.to_string());
        }
    }
    // Walk transitive dependencies from each proposed prerequisite; hitting
    // `target_id` would create a cycle.
    for start in &cleaned {
        let mut stack = vec![start.as_str()];
        let mut visited = HashSet::new();
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur) {
                continue;
            }
            if cur == target_id {
                return Err(Error::Invalid(
                    "dependency cycle detected in queued messages".into(),
                ));
            }
            if let Some(rec) = queue.iter().find(|q| q.id == cur) {
                for next in &rec.depends_on {
                    stack.push(next.as_str());
                }
            }
        }
    }
    Ok(cleaned)
}

/// A crash between handing input to the provider and saving the updated
/// queue leaves delivery uncertain. Write the retry guard *before* sending,
/// keeping the in-memory projection unchanged for connected clients. All
/// writers of this queue hold the prompt lock until the attempt is resolved.
pub(super) async fn claim(live: &Live, id: &str) -> Result<()> {
    let (tx, rx) = oneshot::channel();
    {
        let st = live.lock();
        let mut queue = st.proj.queue.clone();
        let entry = queue
            .iter_mut()
            .find(|q| q.id == id)
            .ok_or_else(|| Error::NotFound("that message is no longer queued".into()))?;
        entry.error =
            Some("Otto restarted during delivery. Check the conversation before retrying.".into());
        live.persist
            .send(PersistOp::ClaimQueue(st.session.last_sequence, queue, tx))
            .map_err(|_| Error::Internal("agent runtime persister stopped".into()))?;
    }
    rx.await
        .map_err(|_| Error::Internal("agent runtime persister stopped".into()))?
        .map_err(Error::Internal)
}

/// A steer belongs to an existing turn. Its opening user item cannot tell us
/// whether the steer itself was delivered.
pub(super) struct QueuedTurn {
    id: Id,
    opening: bool,
}

/// Keep the in-flight record even when nothing depends on it yet. A client
/// can bind a dependent while the turn runs (OT-03.04).
fn track_delivery(live: &Live, st: &mut State, mut rec: QueuedRecord, resp: &RuntimePromptResp) {
    st.proj.queue.retain(|q| q.id != rec.id);
    if resp.turn_id.is_empty() {
        return;
    }
    let turn = QueuedTurn {
        id: resp.turn_id.clone(),
        opening: !resp.steered && resp.pending_steer_id.is_none(),
    };
    if st.turn.as_ref().is_some_and(|t| t.id == turn.id) {
        rec.error = None;
        st.active_queue_prereq = Some((turn, rec.clone()));
        let _ = live.persist.send(PersistOp::InFlightQueue(
            st.session.last_sequence,
            Some(rec),
        ));
    } else if let Some(status) = st.proj.turns.get(&turn.id).map(|t| t.status) {
        // A fast provider can settle before the drain reacquires the lock.
        // The caller publishes the final queue after this reconciliation.
        if status.is_terminal() {
            restore_after_turn(&mut st.proj, &turn, rec, status);
        }
    }
}

pub(super) fn finish_queued_turn(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    turn_id: &Id,
    status: TurnTerminalStatus,
) {
    let Some((turn, rec)) = st.active_queue_prereq.take() else {
        return;
    };
    let _ = live
        .persist
        .send(PersistOp::InFlightQueue(st.session.last_sequence, None));
    if turn.id == *turn_id && restore_after_turn(&mut st.proj, &turn, rec, status.turn_status()) {
        emit_queue(inner, live, st);
    }
}

fn restore_after_turn(
    proj: &mut Projection,
    turn: &QueuedTurn,
    mut rec: QueuedRecord,
    status: ProviderTurnStatus,
) -> bool {
    if status == ProviderTurnStatus::Completed {
        return false;
    }
    // A provider crash after transport submission fails the turn. The sent
    // prompt is already in the transcript. Only park it for retry if another
    // queued prompt needs its successful result. A refused or uncertain
    // dispatch has no completed opening message and must stay recoverable.
    if status == ProviderTurnStatus::Failed && turn.opening {
        let sent = proj
            .items
            .get(&format!("{}:user", turn.id))
            .is_some_and(|item| {
                item.status == TurnItemStatus::Completed
                    && item.turn_id.as_ref() == Some(&turn.id)
                    && matches!(item.kind, TurnItemKind::UserMessage { .. })
            });
        if sent && !proj.queue.iter().any(|q| q.depends_on.contains(&rec.id)) {
            return false;
        }
    }
    if proj.queue.iter().any(|q| q.id == rec.id) {
        return false;
    }
    rec.error = Some(format!(
        "Prerequisite turn ended with status {status:?} before completing. Retry, edit, or rebind dependents."
    ));
    proj.queue.insert(0, rec);
    true
}

/// Keep a requeued prompt in its original slot, or carry the prerequisites
/// and submission identity for a newly queued prompt.
pub(super) struct QueuePlacement {
    pub(super) requeue: Option<usize>,
    pub(super) depends_on: Vec<Id>,
    pub(super) submission_id: Option<String>,
}

impl AgentRuntime {
    /// A message for a session whose turn is running: steer it into the
    /// turn (when the driver can), or queue it — first and stop the turn
    /// for `interrupt`.
    pub(super) async fn deliver_busy_with_options(
        &self,
        id: &Id,
        live: &Arc<Live>,
        req: &RuntimePromptReq,
        delivery: PromptDelivery,
        predecoded: Option<Vec<DecodedAttachment>>,
        placement: QueuePlacement,
    ) -> Result<RuntimePromptResp> {
        let QueuePlacement {
            requeue,
            depends_on,
            submission_id,
        } = placement;
        // Dropping a pin needs a restart: such a message waits its turn.
        let clears = selection::clear_needs_restart(&live.lock(), req);
        if delivery == PromptDelivery::Steer && !clears {
            let attachments = self.store_attachments_from(id, req, predecoded).await?;
            let for_driver = selection::for_driver(req);
            let stored = self.with_paths(id, &for_driver, &attachments);
            let send_error =
                match steer_turn(&self.inner, id, live, stored.as_ref(), attachments.clone()).await
                {
                    Ok(Some(resp)) => return Ok(resp),
                    fallback => fallback.err(),
                };
            for a in &attachments {
                let _ = tokio::fs::remove_file(self.attachments(id).join(&a.id)).await;
            }
            if let Some(err) = send_error {
                return Err(err);
            }
        }
        let front = delivery == PromptDelivery::Interrupt;
        let (queued_id, sequence) = {
            let mut st = live.lock();
            if st.session.status == RuntimeSessionStatus::Closed {
                return Err(Error::Conflict("the session is closed".into()));
            }
            // A steer can fall back to the queue. Keep its identity, files
            // and place ahead of later prompts on every connected client.
            let (slot, rec) = if let Some(slot) = requeue {
                let mut rec = st.proj.queue.remove(slot);
                rec.error = None;
                (slot, rec)
            } else {
                admission::check_queue_room(&st.proj.queue, req)?;
                let qid = new_id();
                let validated_deps = validate_dependencies(&st.proj.queue, &qid, &depends_on)?;
                let rec = QueuedRecord {
                    id: qid,
                    created_at: Utc::now(),
                    req: Arc::new(RuntimePromptReq {
                        delivery: None,
                        ..req.clone()
                    }),
                    wake: None,
                    error: None,
                    depends_on: validated_deps,
                    submission_id,
                };
                (st.proj.queue.len(), rec)
            };
            let qid = rec.id.clone();
            st.proj.queue.insert(if front { 0 } else { slot }, rec);
            (qid, emit_queue(&self.inner, live, &mut st))
        };
        if front {
            self.interrupt(id).await?;
        }
        // The turn may have ended meanwhile: nothing would drain it then.
        self.kick_queue(id);
        Ok(RuntimePromptResp {
            turn_id: String::new(),
            sequence,
            queued_id: Some(queued_id),
            steered: false,
            pending_steer_id: None,
        })
    }

    /// Update or clear the persisted prerequisite IDs (`depends_on`) for a
    /// queued prompt without deleting or re-creating it (OT-03.04).
    pub async fn set_queue_dependencies(
        &self,
        id: &Id,
        queued_id: &str,
        depends_on: Vec<Id>,
    ) -> Result<u64> {
        let live = self.live(id).await?;
        let _prompt = live.prompt_lock.lock().await;
        let sequence = {
            let mut st = live.lock();
            let Some(idx) = st.proj.queue.iter().position(|q| q.id == queued_id) else {
                return Err(Error::NotFound("that message is no longer queued".into()));
            };
            let cleaned = validate_dependencies(&st.proj.queue, queued_id, &depends_on)?;
            let entry = &mut st.proj.queue[idx];
            entry.depends_on = cleaned;
            if entry.error.as_deref() == Some(PREREQ_REMOVED_ERR) {
                entry.error = None;
            }
            emit_queue(&self.inner, &live, &mut st)
        };
        self.kick_queue(id);
        Ok(sequence)
    }

    /// Read persisted prerequisite IDs for every currently queued message in
    /// session `id`, preserving explicit empty dependency lists (`[]`) so
    /// independent items are distinguishable across clients (OT-03.04).
    pub async fn queue_dependencies(&self, id: &Id) -> Result<HashMap<Id, Vec<Id>>> {
        let live = self.live(id).await?;
        let st = live.lock();
        Ok(st
            .proj
            .queue
            .iter()
            .map(|q| (q.id.clone(), q.depends_on.clone()))
            .collect())
    }

    /// Drop a queued message and return its original prompt payload (`None`
    /// when it is not queued any more). Any remaining queued messages that
    /// depended on the removed prompt are held with an explicit error instead
    /// of silently running past an uncompleted prerequisite.
    pub async fn unqueue_prompt(
        &self,
        id: &Id,
        queued_id: &str,
    ) -> Result<Option<RuntimePromptReq>> {
        let live = self.live(id).await?;
        // Serialized with delivery: a message the drain is sending right now
        // is not also handed back for Edit (a second send) or "removed".
        let _prompt = live.prompt_lock.lock().await;
        let mut st = live.lock();
        let Some(idx) = st.proj.queue.iter().position(|q| q.id == queued_id) else {
            return Ok(None);
        };
        let rec = st.proj.queue.remove(idx);
        for dependent in &mut st.proj.queue {
            if dependent.depends_on.iter().any(|dep| dep == &rec.id) {
                dependent.depends_on.retain(|dep| dep != &rec.id);
                if dependent.error.is_none() {
                    dependent.error = Some(PREREQ_REMOVED_ERR.into());
                }
            }
        }
        emit_queue(&self.inner, &live, &mut st);
        Ok(Some(Arc::unwrap_or_clone(rec.req)))
    }

    /// Drop a queued message (`false` when it is not queued any more).
    pub async fn unqueue(&self, id: &Id, queued_id: &str) -> Result<bool> {
        Ok(self.unqueue_prompt(id, queued_id).await?.is_some())
    }

    /// Deliver a queued message now: steer it into the running turn, or
    /// (`interrupt`) stop the turn and send it next. With no turn running
    /// it simply goes out. Refuses to bypass unsatisfied `depends_on` until
    /// the prerequisite succeeds or the dependency is explicitly changed.
    pub async fn deliver_queued(
        &self,
        id: &Id,
        queued_id: &str,
        delivery: PromptDelivery,
    ) -> Result<RuntimePromptResp> {
        // An HTTP client disappearing mid-steer must not leave an accepted
        // write eligible to be sent a second time by the automatic drain.
        let (rt, id, queued_id) = (self.clone(), id.clone(), queued_id.to_owned());
        tokio::spawn(async move { rt.deliver_entry(&id, &queued_id, delivery).await })
            .await
            .map_err(|e| Error::Internal(format!("queue delivery failed: {e}")))?
    }

    async fn deliver_entry(
        &self,
        id: &Id,
        queued_id: &str,
        delivery: PromptDelivery,
    ) -> Result<RuntimePromptResp> {
        let live = self.live(id).await?;
        let _prompt = live.prompt_lock.lock().await;
        let (slot, rec) = {
            let mut st = live.lock();
            let Some(n) = st.proj.queue.iter().position(|q| q.id == queued_id) else {
                return Err(Error::NotFound("that message is no longer queued".into()));
            };
            let active_prereq = st.active_queue_prereq.as_ref().map(|(_, q)| q.id.as_str());
            if has_unsatisfied_dependency(&st.proj.queue, active_prereq, &st.proj.queue[n]) {
                return Err(Error::Conflict(
                    "This queued message is waiting on an unfinished prerequisite. Rebind or remove its dependency first."
                        .into(),
                ));
            }
            if delivery == PromptDelivery::Queue && st.proj.queue[n].error.is_some() {
                // Retry a failed one in its place in line.
                st.proj.queue[n].error = None;
                let sequence = emit_queue(&self.inner, &live, &mut st);
                drop(st);
                self.kick_queue(id);
                return Ok(RuntimePromptResp {
                    turn_id: String::new(),
                    sequence,
                    queued_id: Some(queued_id.to_string()),
                    steered: false,
                    pending_steer_id: None,
                });
            }
            if delivery == PromptDelivery::Queue {
                return Ok(RuntimePromptResp {
                    turn_id: String::new(),
                    sequence: st.session.last_sequence,
                    queued_id: Some(queued_id.to_string()),
                    steered: false,
                    pending_steer_id: None,
                });
            }
            (n, st.proj.queue[n].clone())
        };
        let res = match claim(&live, queued_id).await {
            Ok(()) => {
                self.prompt_locked(id, &live, &rec.req, Some((slot, delivery)))
                    .await
            }
            Err(e) => Err(e),
        };
        let mut st = live.lock();
        match &res {
            Ok(resp) if resp.queued_id.is_some() => return res, // deliver_busy published it
            Ok(resp) => {
                if let Some(sid) = rec.submission_id.clone() {
                    let fp = prompt_payload_fingerprint(&rec.req);
                    st.record_submission_receipt(&live.persist, sid, fp, resp.clone());
                }
                track_delivery(&live, &mut st, rec, resp);
            }
            Err(e) => {
                if let Some(q) = st.proj.queue.iter_mut().find(|q| q.id == rec.id) {
                    q.error = Some(e.to_string());
                }
            }
        }
        emit_queue(&self.inner, &live, &mut st);
        res
    }

    /// Send the next queued message once no turn runs (spawned off the
    /// sync paths that end a turn).
    pub(super) fn kick_queue(&self, id: &Id) {
        kick_queue(&self.inner, id);
    }

    /// Send the next ready queued message (subagent replies waiting together go
    /// as one, `children::merge_wakes`). A failed message stays queued and any
    /// queued prompt whose `depends_on` references it stays held until the
    /// prerequisite succeeds or its dependency is explicitly changed, while
    /// independent queued prompts continue draining normally.
    pub(super) async fn drain_queue(&self, id: &Id) {
        let Ok(live) = self.live(id).await else {
            return;
        };
        let _one = live.drain_lock.lock().await;
        let _prompt = live.prompt_lock.lock().await;
        let next = {
            let mut st = live.lock();
            if st.session.status == RuntimeSessionStatus::Closed || st.turn.is_some() {
                return;
            }
            children::merge_wakes(&self.inner, &live, &mut st);
            // A child thread's reply never respawns a stopped agent: it waits
            // for the person (their next message, or Revive). A queue with a
            // person's ready message in it goes out in order.
            // Both failed messages and prompts with unsatisfied `depends_on`
            // prerequisites are skipped until ready.
            let active_prereq = st.active_queue_prereq.as_ref().map(|(_, q)| q.id.as_str());
            let ready: Vec<&QueuedRecord> = st
                .proj
                .queue
                .iter()
                .filter(|q| is_ready(&st.proj.queue, active_prereq, q))
                .collect();
            if ready.is_empty() {
                return;
            }
            if st.proc.is_none() && ready.iter().all(|q| q.wake.is_some()) {
                return;
            }
            ready.into_iter().next().cloned()
        };
        let Some(rec) = next else {
            return;
        };
        let res = match claim(&live, &rec.id).await {
            Ok(()) => self.prompt_now(id, &live, &rec.req).await,
            Err(err) => Err(err),
        };
        let mut st = live.lock();
        let failed = res
            .as_ref()
            .is_err_and(|e| !matches!(e, Error::Conflict(m) if m == TURN_RUNNING));
        match res {
            // A turn started first: this one waits for its end.
            Err(Error::Conflict(m)) if m == TURN_RUNNING => {}
            Ok(resp) => {
                if rec.wake.is_some() {
                    let mut wakes = live.wake_turns.lock().unwrap_or_else(|e| e.into_inner());
                    wakes.insert(resp.turn_id.clone());
                }
                if let Some(sid) = rec.submission_id.clone() {
                    let fp = prompt_payload_fingerprint(&rec.req);
                    st.record_submission_receipt(&live.persist, sid, fp, resp.clone());
                }
                track_delivery(&live, &mut st, rec, &resp);
            }
            Err(e) => {
                // Never lost: it stays queued, marked, for Retry / Edit.
                // Dependent prompts referencing `rec.id` remain blocked by
                // `is_ready`, while independent prompts can still proceed.
                if let Some(q) = st.proj.queue.iter_mut().find(|q| q.id == rec.id) {
                    q.error = Some(e.to_string());
                }
                let mut n = item(
                    new_id(),
                    TurnItemStatus::Failed,
                    None,
                    TurnItemKind::SystemNotice {
                        message: format!(
                            "A queued message could not be sent: {e}. It is still queued — retry, edit or remove it."
                        ),
                        task_settlement: None,
                    },
                );
                n.turn_id = None;
                upsert_item(&self.inner, &live, &mut st, n);
            }
        }
        emit_queue(&self.inner, &live, &mut st);
        drop(st);
        if failed {
            // Only ready (independent) messages behind it will drain; anything
            // depending on `rec.id` stays held by `is_ready`.
            self.kick_queue(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_record(id: &str, text: &str, depends_on: Vec<&str>, error: Option<&str>) -> QueuedRecord {
        QueuedRecord {
            id: id.into(),
            created_at: Utc::now(),
            req: Arc::new(RuntimePromptReq::of(text)),
            wake: None,
            error: error.map(str::to_string),
            depends_on: depends_on.into_iter().map(str::to_string).collect(),
            submission_id: None,
        }
    }

    #[test]
    fn undelivered_opening_prompt_remains_retryable_even_without_dependents() {
        for delivery in [
            TurnItemStatus::Pending,
            TurnItemStatus::Failed,
            TurnItemStatus::Interrupted,
        ] {
            let mut proj = Projection::default();
            let turn = QueuedTurn {
                id: "turn".into(),
                opening: true,
            };
            let mut message = item(
                "turn:user".into(),
                delivery,
                None,
                TurnItemKind::UserMessage {
                    text: "start".into(),
                    attachments: vec![],
                },
            );
            message.turn_id = Some(turn.id.clone());
            proj.items.insert(message.id.clone(), message);
            let rec = mk_record("q", "start", vec![], None);
            assert!(restore_after_turn(
                &mut proj,
                &turn,
                rec,
                ProviderTurnStatus::Failed
            ));
            assert_eq!(proj.queue.len(), 1);
            assert_eq!(proj.queue[0].id, "q");
            assert_eq!(proj.queue[0].req.text, "start");
            assert!(proj.queue[0].error.is_some());
            assert!(!is_ready(&proj.queue, None, &proj.queue[0]));
        }
    }

    #[test]
    fn failed_prerequisite_holds_dependent_verify_while_independent_question_is_ready() {
        // Queue: create (failed), verify (depends_on: [create]), question (independent).
        let queue = vec![
            mk_record(
                "create",
                "create migration",
                vec![],
                Some("connection refused"),
            ),
            mk_record("verify", "verify migration", vec!["create"], None),
            mk_record("question", "independent question", vec![], None),
        ];

        assert!(
            !is_ready(&queue, None, &queue[0]),
            "failed create waits for retry"
        );
        assert!(
            !is_ready(&queue, None, &queue[1]),
            "verify must stay held while create is still in the queue"
        );
        assert!(
            is_ready(&queue, None, &queue[2]),
            "independent question must remain ready to drain"
        );

        // Persisted JSON round-trip preserves depends_on across disconnect/restart.
        let json = serde_json::to_string(&queue).unwrap();
        let reloaded: Vec<QueuedRecord> = serde_json::from_str(&json).unwrap();
        assert_eq!(reloaded[1].depends_on, vec!["create".to_string()]);
        assert!(!is_ready(&reloaded, None, &reloaded[1]));
        assert!(is_ready(&reloaded, None, &reloaded[2]));

        // While create is in-flight, verify stays held even after create leaves queue.
        let after_create_dequeued = vec![reloaded[1].clone()];
        assert!(!is_ready(
            &after_create_dequeued,
            Some("create"),
            &after_create_dequeued[0]
        ));

        // Once create succeeds and clears in-flight, verify becomes ready.
        assert!(is_ready(
            &after_create_dequeued,
            None,
            &after_create_dequeued[0]
        ));
    }

    #[test]
    fn validate_dependencies_rejects_self_and_cycles() {
        let queue = vec![
            mk_record("a", "step A", vec![], None),
            mk_record("b", "step B", vec!["a"], None),
        ];
        assert!(validate_dependencies(&queue, "a", &["a".into()]).is_err());
        assert!(validate_dependencies(&queue, "a", &["b".into()]).is_err());
        assert_eq!(
            validate_dependencies(&queue, "c", &["b".into(), "b".into()]).unwrap(),
            vec!["b".to_string()]
        );
    }
}
