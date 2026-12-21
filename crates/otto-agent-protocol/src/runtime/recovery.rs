//! Reconcile sessions at boot and after restore, and drain processes at shutdown.
use super::*;

impl AgentRuntime {
    /// Boot recovery (T3 Code `reconcileProjection`,
    /// `ProviderRuntimeRecoveryService.ts:369-396`): every turn a previous
    /// life left open ends `interrupted` (T3 Code says `cancelled`; Otto
    /// reports what happened to the person — the daemon stopped it), its open
    /// items too, every pending request `expired` / not resumable, the
    /// provider session `stopped`. Written above the persisted sequence
    /// floor. The next prompt respawns the CLI and resumes the provider's own
    /// session id. Also removes the attachments of sessions that no longer
    /// exist (a workspace delete cascades their rows). A child thread whose
    /// turn this cut off reports it to its parent (`children.rs`). Returns
    /// sessions touched.
    pub async fn recover(&self) -> Result<usize> {
        let none = std::collections::HashSet::new();
        let touched = self.recover_excluding(&none).await?;
        self.arm_resumes();
        Ok(touched)
    }

    /// Evict idle cached projections and reconcile non-live sessions in SQLite
    /// after a state-archive restore without auto-spawning queued prompts.
    pub async fn settle_after_restore(&self) -> Result<usize> {
        let active: std::collections::HashSet<Id> = self
            .inner
            .live
            .iter()
            .filter_map(|e| {
                let st = e.value().lock();
                (st.proc.is_some() || st.starting > 0).then(|| e.key().clone())
            })
            .collect();
        self.inner.live.retain(|id, _| active.contains(id));
        self.inner.repo.expire_drafts().await?;
        let candidate_ids: Vec<Id> = self
            .inner
            .repo
            .session_ids()
            .await?
            .into_iter()
            .filter(|sid| !active.contains(sid))
            .collect();
        let mut by_session: std::collections::BTreeMap<Id, Vec<otto_state::RawRuntimeEntityRow>> =
            std::collections::BTreeMap::new();
        for (sid, row) in self
            .inner
            .repo
            .open_entities_for_recovery(&candidate_ids)
            .await?
        {
            by_session.entry(sid).or_default().push(row);
        }
        let mut touched = 0;
        for (sid, entities) in by_session {
            let mut changed_rows = Vec::new();
            for mut r in entities {
                if let Some(next_str) = settle_archived_entity_json(&r.kind, &r.payload_json) {
                    r.payload_json = next_str;
                    changed_rows.push(r);
                }
            }
            if !changed_rows.is_empty() {
                let rec = self.inner.repo.get(&sid).await?;
                let mut seq = rec.seq_reserved.max(rec.session.last_sequence);
                for r in &mut changed_rows {
                    seq += 1;
                    r.sequence = seq;
                }
                touched += 1;
                self.inner
                    .repo
                    .upsert_raw_entities(&sid, &changed_rows)
                    .await?;
            }
        }
        Ok(touched)
    }

    pub(crate) async fn recover_excluding(
        &self,
        excluded: &std::collections::HashSet<Id>,
    ) -> Result<usize> {
        self.inner.repo.expire_drafts().await?;
        let candidate_ids: Vec<Id> = self
            .inner
            .repo
            .session_ids()
            .await?
            .into_iter()
            .filter(|sid| !excluded.contains(sid))
            .collect();
        let mut by_session: std::collections::BTreeMap<Id, Vec<otto_state::RawRuntimeEntityRow>> =
            std::collections::BTreeMap::new();
        for (sid, row) in self
            .inner
            .repo
            .open_entities_for_recovery(&candidate_ids)
            .await?
        {
            by_session.entry(sid).or_default().push(row);
        }
        let mut touched = 0;
        let mut queued = Vec::new();
        let mut cut_children = Vec::new();
        for (sid, entities) in by_session {
            let rec = self.inner.repo.get(&sid).await?;
            let mut seq = rec.seq_reserved.max(rec.session.last_sequence);
            let now = Utc::now();
            let mut rows = Vec::new();
            // Messages a PERSON queued before the restart go out now (which
            // respawns the agent). A queue holding only child threads'
            // replies waits for the person instead (children.rs).
            if !rec.closed
                && entities
                    .iter()
                    .any(|e| e.kind == K_QUEUE && has_person_entry_raw(e))
            {
                queued.push(sid.clone());
            }
            let is_child = rec.session.child_of().is_some();
            // The latest turn this restart cut off (ordinal, id).
            let mut cut: Option<(u32, Id)> = None;
            let mut cut_turn: Option<(u32, Id)> = None;
            // The latest turn, and whether background work it left died.
            let mut latest: Option<(u32, Id)> = None;
            let mut background_cut = false;
            for mut r in entities {
                let changed = match r.kind.as_str() {
                    K_TURN => serde_json::from_str::<ProviderTurn>(&r.payload_json)
                        .ok()
                        .inspect(|t| {
                            if latest.as_ref().is_none_or(|(o, _)| t.ordinal > *o) {
                                latest = Some((t.ordinal, t.id.clone()));
                            }
                        })
                        .filter(|t| !t.status.is_terminal())
                        .map(|mut t| {
                            if cut_turn.as_ref().is_none_or(|(o, _)| t.ordinal > *o) {
                                cut_turn = Some((t.ordinal, t.id.clone()));
                            }
                            if is_child && cut.as_ref().is_none_or(|(o, _)| t.ordinal > *o) {
                                cut = Some((t.ordinal, t.id.clone()));
                            }
                            t.status = ProviderTurnStatus::Interrupted;
                            t.completed_at = Some(now);
                            serde_json::to_string(&t)
                        }),
                    K_ITEM => serde_json::from_str::<TurnItem>(&r.payload_json)
                        .ok()
                        .filter(|i| i.status.is_open() || i.is_streaming())
                        .map(|mut i| {
                            settle_item(&mut i, TurnItemStatus::Interrupted, now);
                            serde_json::to_string(&i)
                        }),
                    K_REQUEST => serde_json::from_str::<RuntimeRequest>(&r.payload_json)
                        .ok()
                        .filter(|q| q.status == RuntimeRequestStatus::Pending)
                        .map(|mut q| {
                            q.status = RuntimeRequestStatus::Expired;
                            q.response_capability = ResponseCapability::NotResumable {
                                reason: "The server restarted while this request was pending."
                                    .into(),
                            };
                            serde_json::to_string(&q)
                        }),
                    K_SESSION => serde_json::from_str::<ProviderSession>(&r.payload_json)
                        .ok()
                        .filter(|s| {
                            s.status != ProviderSessionStatus::Stopped
                                || !s.background_tasks.is_empty()
                        })
                        .map(|mut s| {
                            // The process (and its background work) is gone.
                            background_cut |= !s.background_tasks.is_empty();
                            s.background_tasks.clear();
                            s.status = ProviderSessionStatus::Stopped;
                            s.updated_at = now;
                            serde_json::to_string(&s)
                        }),
                    _ => None,
                };
                if let Some(Ok(json)) = changed {
                    seq += 1;
                    r.payload_json = json;
                    r.sequence = seq;
                    rows.push(r);
                }
            }
            if !rows.is_empty() {
                touched += 1;
                self.inner.repo.upsert_raw_entities(&sid, &rows).await?;
            }
            // If background work died after its turn already reached a terminal
            // state, resolve the latest turn on demand (rare path only).
            if background_cut && cut_turn.is_none() && latest.is_none() {
                if let Ok(all) = self.inner.repo.raw_entities(&sid).await {
                    for r in all {
                        if r.kind == K_TURN {
                            if let Ok(t) = serde_json::from_str::<ProviderTurn>(&r.payload_json) {
                                if latest.as_ref().is_none_or(|(o, _)| t.ordinal > *o) {
                                    latest = Some((t.ordinal, t.id));
                                }
                            }
                        }
                    }
                }
            }
            // An engine thread remembers which turn the restart cut (or whose
            // background work it killed), so its step ends as a server
            // restart even after a second restart.
            let cut_turn = cut_turn.or(latest.filter(|_| background_cut));
            if let (Some((_, turn)), true) = (
                &cut_turn,
                otto_core::agent_runtime::is_engine_thread(rec.session.meta.as_ref()),
            ) {
                let mut mark = serde_json::Map::new();
                mark.insert(unattended::RESTART_CUT_KEY.into(), turn.clone().into());
                self.inner.repo.patch_meta(&sid, &mark.into()).await?;
            }
            if let Some((_, turn)) = cut {
                cut_children.push((rec.session, turn));
            }
        }
        // After every session's own settling, so each parent loads its
        // recovered state before the notice lands in it.
        self.report_restart_cut(cut_children).await;
        if let Ok(mut dirs) = tokio::fs::read_dir(&self.inner.config.attachments_dir).await {
            while let Ok(Some(d)) = dirs.next_entry().await {
                let sid = d.file_name().to_string_lossy().to_string();
                if matches!(self.inner.repo.get(&sid).await, Err(Error::NotFound(_))) {
                    let _ = tokio::fs::remove_dir_all(d.path()).await;
                }
            }
        }
        for sid in queued {
            self.kick_queue(&sid);
        }
        Ok(touched)
    }

    /// Daemon teardown: close every live child's stdin and SIGTERM its
    /// process group now (no grace timer — the tokio runtime is about to
    /// stop), then wait for the queued DB writes. The next boot's
    /// [`Self::recover`] settles the turns they leave open.
    pub async fn shutdown(&self) {
        let lives: Vec<Arc<Live>> = self
            .inner
            .live
            .iter()
            .map(|e| Arc::clone(e.value()))
            .collect();
        let mut held_shutdowns = Vec::new();
        for live in &lives {
            let (proc, sid) = {
                let mut st = live.lock();
                (st.proc.take(), st.session.id.clone())
            };
            // After the take: a terminal still starting sees its epoch gone.
            client_calls::drop_session(&sid);
            if let Some(p) = proc {
                live.proc_ended.notify_waiters();
                match p.transport {
                    ProcTransport::Direct { stdin, control } => {
                        drop(stdin);
                        let _ = control.send(ChildControl::Signal(libc::SIGTERM));
                    }
                    ProcTransport::Held { client, .. } => {
                        held_shutdowns.push(tokio::spawn(async move {
                            client.shutdown(Duration::ZERO).await;
                        }));
                    }
                }
            }
        }
        for task in held_shutdowns {
            let _ = task.await;
        }
        for live in lives {
            let (tx, rx) = oneshot::channel();
            let _ = live.persist.send(PersistOp::Flush(tx));
            let _ = rx.await;
        }
    }

    /// Evict all cached in-memory [`Live`] sessions (stopping any live child
    /// processes first) and reconcile the persisted projection after a
    /// portable state-archive restore.
    pub async fn reset_for_restore(&self) -> Result<usize> {
        let keys: Vec<Id> = self.inner.live.iter().map(|e| e.key().clone()).collect();
        let mut held_shutdowns = Vec::new();
        for id in keys {
            if let Some((_, live)) = self.inner.live.remove(&id) {
                let proc = {
                    let mut st = live.lock();
                    st.epoch += 1;
                    st.proc.take()
                };
                client_calls::drop_session(&id);
                if let Some(p) = proc {
                    live.proc_ended.notify_waiters();
                    match p.transport {
                        ProcTransport::Direct { stdin, control } => {
                            drop(stdin);
                            let _ = control.send(ChildControl::Signal(libc::SIGTERM));
                        }
                        ProcTransport::Held { client, .. } => {
                            held_shutdowns.push(tokio::spawn(async move {
                                client.shutdown(Duration::ZERO).await;
                            }));
                        }
                    }
                }
            }
        }
        for task in held_shutdowns {
            let _ = task.await;
        }
        self.recover().await
    }
}
