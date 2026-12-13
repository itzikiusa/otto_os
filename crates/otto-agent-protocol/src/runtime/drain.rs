//! The thread's queue going out one message at a time once no turn runs
//! (split out of `runtime.rs` to keep it under the size ratchet).

use super::*;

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

impl AgentRuntime {
    /// A message for a session whose turn is running: steer it into the
    /// turn (when the driver can), or queue it — first and stop the turn
    /// for `interrupt`.
    pub(super) async fn deliver_busy(
        &self,
        id: &Id,
        live: &Arc<Live>,
        req: &RuntimePromptReq,
        delivery: PromptDelivery,
        predecoded: Option<Vec<DecodedAttachment>>,
        requeue: Option<usize>,
    ) -> Result<RuntimePromptResp> {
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
                let rec = QueuedRecord {
                    id: new_id(),
                    created_at: Utc::now(),
                    req: Arc::new(RuntimePromptReq {
                        delivery: None,
                        ..req.clone()
                    }),
                    wake: None,
                    error: None,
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

    /// Drop a queued message and return its original prompt payload (`None`
    /// when it is not queued any more).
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
        emit_queue(&self.inner, &live, &mut st);
        Ok(Some(Arc::unwrap_or_clone(rec.req)))
    }

    /// Drop a queued message (`false` when it is not queued any more).
    pub async fn unqueue(&self, id: &Id, queued_id: &str) -> Result<bool> {
        Ok(self.unqueue_prompt(id, queued_id).await?.is_some())
    }

    /// Deliver a queued message now: steer it into the running turn, or
    /// (`interrupt`) stop the turn and send it next. With no turn running
    /// it simply goes out.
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
            Ok(_) => st.proj.queue.retain(|q| q.id != rec.id),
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

    /// Send the next queued message (subagent replies waiting together go
    /// as one, `children::merge_wakes`); a failure stays queued, marked.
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
            // person's message in it goes out in order.
            // A message whose delivery failed waits for a person's retry.
            let mut ready = st.proj.queue.iter().filter(|q| q.error.is_none());
            if st.proc.is_none() && ready.clone().all(|q| q.wake.is_some()) {
                return;
            }
            ready.next().cloned()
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
                    wakes.insert(resp.turn_id);
                }
                st.proj.queue.retain(|q| q.id != rec.id);
            }
            Err(e) => {
                // Never lost: it stays queued, marked, for Retry / Edit.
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
            // The ones behind it still go out (each failure is marked once).
            self.kick_queue(id);
        }
    }
}
