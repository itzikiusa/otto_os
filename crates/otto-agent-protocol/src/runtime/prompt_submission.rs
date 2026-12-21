//! Prompt submission, deduplication, queue admission and dispatch to a live turn.
use super::*;

impl AgentRuntime {
    pub async fn prompt(&self, id: &Id, text: &str) -> Result<RuntimePromptResp> {
        self.prompt_with(id, &RuntimePromptReq::of(text)).await
    }

    /// A prompt with an optional model / effort / access mode and inline
    /// images and files.
    pub async fn prompt_with(&self, id: &Id, req: &RuntimePromptReq) -> Result<RuntimePromptResp> {
        self.prompt_with_options(id, req, Vec::new(), None).await
    }

    /// Like [`Self::prompt_with`], additionally persisting explicit prerequisite
    /// queue dependency IDs (`depends_on`, OT-03.04) and an optional idempotent
    /// `submission_id` (OT-03.01).
    pub async fn prompt_with_options(
        &self,
        id: &Id,
        req: &RuntimePromptReq,
        depends_on: Vec<Id>,
        submission_id: Option<String>,
    ) -> Result<RuntimePromptResp> {
        self.prompt_with_switch_options(
            id,
            req,
            depends_on,
            submission_id,
            SwitchTransferOptions::default(),
        )
        .await
    }

    /// Like [`Self::prompt_with_options`], also carrying explicit switch
    /// transfer controls (turn exclusions, image reattachment selections,
    /// confirmed effort mapping; OT-04.01, OT-04.05, OT-04.09, OT-04.13).
    pub async fn prompt_with_switch_options(
        &self,
        id: &Id,
        req: &RuntimePromptReq,
        depends_on: Vec<Id>,
        submission_id: Option<String>,
        transfer: SwitchTransferOptions,
    ) -> Result<RuntimePromptResp> {
        struct InFlightGuard {
            live: Arc<Live>,
            sid: String,
        }
        impl Drop for InFlightGuard {
            fn drop(&mut self) {
                let mut map = self
                    .live
                    .in_flight_submissions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                map.remove(&self.sid);
            }
        }

        let live = self.live(id).await?;
        let clean_sid = submission_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let fingerprint = prompt_payload_fingerprint(req);

        // OT-03.01: Register in-flight submission BEFORE awaiting `prompt_lock`
        // so concurrent `submission_status` queries see `"pending"` rather than
        // `"not_found"`, and reject payload-mismatched retries using the same ID.
        let _in_flight_guard = if let Some(ref sid) = clean_sid {
            let mut map = live
                .in_flight_submissions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing_fp) = map.get(sid) {
                if existing_fp != &fingerprint {
                    return Err(Error::Conflict(
                        "This submission_id is already in flight with different prompt text or attachments. Use a new submission ID for edited content."
                            .into(),
                    ));
                }
                // Same ID and identical payload already in-flight; fall through
                // to wait on `prompt_lock` and receive the cached receipt once done.
                None
            } else {
                map.insert(sid.clone(), fingerprint.clone());
                Some(InFlightGuard {
                    live: Arc::clone(&live),
                    sid: sid.clone(),
                })
            }
        } else {
            None
        };

        let _prompt = live.prompt_lock.lock().await;
        if let Some(ref sid) = clean_sid {
            let st = live.lock();
            if let Some(existing) = st.submission_receipts.get(sid) {
                if existing.payload_fingerprint != fingerprint {
                    return Err(Error::Conflict(
                        "This submission_id was already accepted with different prompt text or attachments. Start a fresh submission for edited content."
                            .into(),
                    ));
                }
                return Ok(existing.resp.clone());
            }
            if let Some(q) = st
                .proj
                .queue
                .iter()
                .find(|q| q.submission_id.as_deref() == Some(sid.as_str()))
            {
                let q_fp = prompt_payload_fingerprint(&q.req);
                if q_fp != fingerprint {
                    return Err(Error::Conflict(
                        "This submission_id is already queued with different prompt text or attachments. Start a fresh submission for edited content."
                            .into(),
                    ));
                }
                return Ok(RuntimePromptResp {
                    turn_id: String::new(),
                    sequence: st.session.last_sequence,
                    queued_id: Some(q.id.clone()),
                    steered: false,
                    pending_steer_id: None,
                });
            }
        }
        mcp_reload::check_pending(&live.lock())?;
        self.cancel_resume(id).await; // new input (a switch, a fresh start) takes over
        let res = otto_telemetry::context::measure_result(
            "threads.prompt",
            otto_core::heap(|| {
                self.prompt_locked_with_options(
                    id,
                    &live,
                    req,
                    None,
                    depends_on,
                    clean_sid.clone(),
                    &transfer,
                )
            }),
        )
        .await;
        if let (Ok(resp), Some(sid)) = (&res, clean_sid) {
            let mut st = live.lock();
            st.record_submission_receipt(&live.persist, sid, fingerprint, resp.clone());
        }
        res
    }

    /// Run [`Self::prompt_with_options`] in a detached task so an HTTP client
    /// disconnect never leaves an accepted submission half-applied.
    pub async fn prompt_owned_to_end_with_options(
        &self,
        id: &Id,
        req: RuntimePromptReq,
        depends_on: Vec<Id>,
        submission_id: Option<String>,
    ) -> Result<RuntimePromptResp> {
        self.prompt_owned_to_end_with_switch_options(
            id,
            req,
            depends_on,
            submission_id,
            SwitchTransferOptions::default(),
        )
        .await
    }

    pub async fn prompt_owned_to_end_with_switch_options(
        &self,
        id: &Id,
        req: RuntimePromptReq,
        depends_on: Vec<Id>,
        submission_id: Option<String>,
        transfer: SwitchTransferOptions,
    ) -> Result<RuntimePromptResp> {
        let (rt, id) = (self.clone(), id.clone());
        tokio::spawn(async move {
            rt.prompt_with_switch_options(&id, &req, depends_on, submission_id, transfer)
                .await
        })
        .await
        .map_err(|e| Error::Internal(format!("the prompt task failed: {e}")))?
    }

    /// Authoritative delivery check for a client `submission_id` (OT-03.01).
    pub async fn submission_status(
        &self,
        id: &Id,
        submission_id: &str,
    ) -> Result<PromptSubmissionStatus> {
        let live = self.live(id).await?;
        // 1. Check in-flight admission BEFORE declaring `not_found`.
        if let Some(fp) = live
            .in_flight_submissions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(submission_id)
            .cloned()
        {
            let seq = live.lock().session.last_sequence;
            return Ok(PromptSubmissionStatus {
                submission_id: submission_id.to_string(),
                status: "pending",
                turn_id: None,
                queued_id: None,
                sequence: Some(seq),
                payload_fingerprint: Some(fp),
            });
        }
        let st = live.lock();
        if let Some(q) = st
            .proj
            .queue
            .iter()
            .find(|q| q.submission_id.as_deref() == Some(submission_id))
        {
            return Ok(PromptSubmissionStatus {
                submission_id: submission_id.to_string(),
                status: "queued",
                turn_id: None,
                queued_id: Some(q.id.clone()),
                sequence: Some(st.session.last_sequence),
                payload_fingerprint: Some(prompt_payload_fingerprint(&q.req)),
            });
        }
        if let Some(stored) = st.submission_receipts.get(submission_id) {
            return Ok(PromptSubmissionStatus {
                submission_id: submission_id.to_string(),
                status: if stored.resp.queued_id.is_some() && stored.resp.turn_id.is_empty() {
                    "queued"
                } else {
                    "delivered"
                },
                turn_id: (!stored.resp.turn_id.is_empty()).then(|| stored.resp.turn_id.clone()),
                queued_id: stored.resp.queued_id.clone(),
                sequence: Some(stored.resp.sequence),
                payload_fingerprint: Some(stored.payload_fingerprint.clone()),
            });
        }
        if st.submission_evicted_count > 0 {
            return Ok(PromptSubmissionStatus {
                submission_id: submission_id.to_string(),
                status: "expired",
                turn_id: None,
                queued_id: None,
                sequence: Some(st.session.last_sequence),
                payload_fingerprint: None,
            });
        }
        Ok(PromptSubmissionStatus {
            submission_id: submission_id.to_string(),
            status: "not_found",
            turn_id: None,
            queued_id: None,
            sequence: Some(st.session.last_sequence),
            payload_fingerprint: None,
        })
    }

    pub(super) async fn prompt_locked(
        &self,
        id: &Id,
        live: &Arc<Live>,
        raw_req: &RuntimePromptReq,
        queued: Option<(usize, PromptDelivery)>,
    ) -> Result<RuntimePromptResp> {
        let default_transfer = SwitchTransferOptions::default();
        self.prompt_locked_with_options(
            id,
            live,
            raw_req,
            queued,
            Vec::new(),
            None,
            &default_transfer,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn prompt_locked_with_options(
        &self,
        id: &Id,
        live: &Arc<Live>,
        raw_req: &RuntimePromptReq,
        queued: Option<(usize, PromptDelivery)>,
        depends_on: Vec<Id>,
        submission_id: Option<String>,
        transfer: &SwitchTransferOptions,
    ) -> Result<RuntimePromptResp> {
        let normalized = admission::normalize(raw_req);
        let req = normalized.as_ref();
        let delivery = queued.map(|(_, d)| d).or(req.delivery);
        let requeue = queued.map(|(slot, _)| slot);
        if let Some(m) = req.model.as_deref().filter(|m| !m.is_empty()) {
            crate::http::drafts::validate_model_name(m)?;
        }
        if req.text.trim().is_empty() && req.images.is_empty() && req.files.is_empty() {
            return Err(Error::Invalid("prompt text is empty".into()));
        }
        if let Some(bad) = req.images.iter().find(|i| !i.mime.starts_with("image/")) {
            return Err(Error::Invalid(format!(
                "'{}' is not an image type",
                bad.mime
            )));
        }
        if let Some(bad) = req.files.iter().find(|f| f.mime != "application/pdf") {
            return Err(Error::Invalid(format!(
                "'{}' ({}) is not supported; only PDF files can be attached",
                bad.name, bad.mime
            )));
        }
        // Same caps as a saved draft (`http::drafts`): 20 attachments, 1 KiB names.
        if req.images.len() + req.files.len() > 20 {
            return Err(Error::PayloadTooLarge(
                "at most 20 attachments per prompt".into(),
            ));
        }
        for img in &req.images {
            if img.name.as_ref().is_some_and(|n| n.len() > 1024) {
                return Err(Error::Invalid("attachment filename is too long".into()));
            }
        }
        for file in &req.files {
            if file.name.len() > 1024 {
                return Err(Error::Invalid("attachment filename is too long".into()));
            }
        }
        let decoded = Self::validate_and_decode_attachments(req).await?;
        let switch = self.provider_switch(live, req)?;
        if req.fresh_context || switch.is_some() {
            return otto_core::heap(|| self.prompt_fresh(id, live, req, switch, transfer)).await;
        }
        for _ in 0..8 {
            if !poll_driver_sideband(&self.inner, live, None).await {
                break;
            }
        }
        {
            let mut st = live.lock();
            let ready_to_settle = idle_settle_deadline(&st, &self.inner.config).is_some();
            if ready_to_settle {
                if let Some(proc) = st.proc.as_mut() {
                    let step = proc.driver.on_idle_settle();
                    if !step.events.is_empty() || !step.writes.is_empty() || step.signal.is_some() {
                        apply_step(&self.inner, live, &mut st, step);
                    }
                }
            }
        }
        let has_pending_dep =
            delivery == Some(PromptDelivery::Queue) && !depends_on.is_empty() && {
                let st = live.lock();
                depends_on.iter().any(|dep| {
                    st.active_queue_prereq
                        .as_ref()
                        .is_some_and(|(_, q)| &q.id == dep)
                        || st.proj.queue.iter().any(|q| &q.id == dep)
                })
            };
        let placement = drain::QueuePlacement {
            requeue,
            depends_on,
            submission_id,
        };
        if has_pending_dep {
            return self
                .deliver_busy_with_options(
                    id,
                    live,
                    req,
                    PromptDelivery::Queue,
                    Some(decoded),
                    placement,
                )
                .await;
        }
        let first = check_can_prompt(&live.lock());
        match (first, delivery) {
            (Err(Error::Conflict(m)), Some(d)) if m == TURN_RUNNING => {
                return self
                    .deliver_busy_with_options(id, live, req, d, Some(decoded), placement)
                    .await;
            }
            (r, _) => r?,
        }
        match otto_core::heap(|| self.prompt_now_decoded(id, live, req, Some(decoded))).await {
            Err(Error::Conflict(m)) if m == TURN_RUNNING && delivery.is_some() => {
                let d = delivery.unwrap_or(PromptDelivery::Queue);
                self.deliver_busy_with_options(id, live, req, d, None, placement)
                    .await
            }
            other => other,
        }
    }

    /// Start a turn with `req` (no turn may be running).
    pub(super) async fn prompt_now(
        &self,
        id: &Id,
        live: &Arc<Live>,
        req: &RuntimePromptReq,
    ) -> Result<RuntimePromptResp> {
        self.prompt_now_decoded(id, live, req, None).await
    }

    pub(crate) async fn prompt_now_decoded(
        &self,
        id: &Id,
        live: &Arc<Live>,
        req: &RuntimePromptReq,
        predecoded: Option<Vec<DecodedAttachment>>,
    ) -> Result<RuntimePromptResp> {
        // Includes retries and queue drains. A provider switch has applied
        // its actual target here and can still roll back a refused prompt.
        if let Some(check) = self.inner.spend_check.get() {
            let admission = {
                let st = live.lock();
                check(&st.session.workspace_id, st.session.provider_slug())
            };
            admission.await?;
        }
        let live = Arc::clone(live);
        let _starting = Starting::new(&live);
        let mut selection = selection::Admission::new(&self.inner, &live);
        let req = &self.apply_selection(&live, req, &mut selection).await?;
        otto_core::heap(|| self.spawn_resuming(&live)).await?;
        if req.fresh_context && !self.fresh_process_ready(&live).await {
            return Err(fresh::not_started(&live.lock()));
        }
        if !req.images.is_empty() || !req.files.is_empty() {
            let still_starting = live
                .lock()
                .proc
                .as_ref()
                .is_some_and(|p| p.handshake_pending);
            if still_starting {
                let _ = self.wait_started(&live).await;
            }
        }
        let background = self.workspace_background(&live, req).await;
        // OT-07.02 & OT-07.15: Fetch fresh Workspace OUTSIDE live.lock() when a
        // TurnContextHook is installed so stage_turn can inspect current approvals.
        let fresh_workspace = if self.turn_context_hook().is_some() {
            let ws_id = live.lock().session.workspace_id.clone();
            self.inner.host.workspace(&ws_id).await.ok()
        } else {
            None
        };
        let attachments = self.store_attachments_from(id, req, predecoded).await?;
        let req = self.with_paths(id, req, &attachments);
        let res = self.start_turn(
            &live,
            req.as_ref(),
            attachments.clone(),
            &mut selection,
            background,
            fresh_workspace.as_ref(),
        );
        if res.is_err() {
            for a in &attachments {
                let _ = tokio::fs::remove_file(self.attachments(id).join(&a.id)).await;
            }
        }
        res
    }

    fn is_decision_prefix_eligible(session: &RuntimeSession, req: &RuntimePromptReq) -> bool {
        if crate::driver::is_slash_command(&req.text) {
            return false;
        }
        if session.meta_flag("untrusted") || session.meta_flag("read_only") {
            return false;
        }
        if let Some(meta) = session.meta.as_ref() {
            if meta.get("project_settings").is_some_and(|v| v == false) {
                return false;
            }
            if let Some(source) = meta.get("source").and_then(|v| v.as_str()) {
                if matches!(
                    source,
                    "review"
                        | "review_summarizer"
                        | "channel"
                        | "slack"
                        | "telegram"
                        | "webhook"
                        | "untrusted"
                ) {
                    return false;
                }
            }
        }
        true
    }

    fn start_turn(
        &self,
        live: &Arc<Live>,
        req: &RuntimePromptReq,
        attachments: Vec<Attachment>,
        selection: &mut selection::Admission<'_>,
        mut background: Option<String>,
        fresh_workspace: Option<&otto_core::domain::Workspace>,
    ) -> Result<RuntimePromptResp> {
        let mut st = live.lock();
        check_can_prompt(&st)?;
        let work = claim_personal_chat_work(&st)?;
        let turn_id = new_id();
        let (mut sent, input) = delegation::for_driver(&self.inner, &st, req, background.is_some());
        let next_turn_number = u64::from(st.proj.next_turn_ordinal.saturating_add(1));
        let mut staged_commit: Option<PendingTurnContextCommit> = None;
        if let (Some(hook), Some(ws)) = (self.turn_context_hook(), fresh_workspace) {
            // Gate BOTH stage_turn and commit_turn on workspace match, !archived,
            // and eligibility so slash/review/read_only/channel turns never
            // consume an undelivered delta or omission (OT-07.02, OT-07.15).
            if ws.id == st.session.workspace_id
                && !ws.archived
                && Self::is_decision_prefix_eligible(&st.session, req)
            {
                let viewer =
                    (!st.session.created_by.is_empty()).then_some(st.session.created_by.as_str());
                let staged = hook.stage_turn(
                    &st.session.id,
                    ws,
                    viewer,
                    &st.session.cwd,
                    st.session.provider_slug(),
                    next_turn_number,
                );
                // OT-07.15: Strip omitted sections from ACP workspace_background.
                if !staged.omitted_sections.is_empty() {
                    background = workspace_text::strip_omitted_background_sections(
                        background,
                        &staged.omitted_sections,
                    );
                }
                let mut prefix_parts: Vec<String> = Vec::new();
                if let Some(p) = staged
                    .prompt_prefix
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    prefix_parts.push(p.to_string());
                }
                if !staged.omitted_sections.is_empty() {
                    let already_mentioned = prefix_parts.iter().any(|p| {
                        staged
                            .omitted_sections
                            .iter()
                            .all(|s| p.contains(s.as_str()))
                    });
                    if !already_mentioned {
                        prefix_parts.push(format!(
                            "[One-turn context omission: disregard sections ({}) for this turn only.]",
                            staged.omitted_sections.join(", ")
                        ));
                    }
                }
                if !prefix_parts.is_empty() {
                    let prefix = prefix_parts.join("\n\n");
                    let target = sent.to_mut();
                    if target.text.trim().is_empty() {
                        target.text = prefix;
                    } else {
                        target.text = format!("{prefix}\n\n{}", target.text);
                    }
                }
                staged_commit = Some(PendingTurnContextCommit {
                    turn_id: turn_id.clone(),
                    hook,
                    session_id: st.session.id.clone(),
                    workspace_id: st.session.workspace_id.clone(),
                    turn_number: next_turn_number,
                    delivery_token: staged.delivery_token,
                    omission_token: staged.omission_token,
                    awaiting_dispatch: false,
                });
            }
        }
        let (step, awaiting_dispatch, confirms_effort) = {
            let Some(proc) = st.proc.as_mut() else {
                // It died in its handshake (signed out, bad argv) before this
                // prompt reached it; the next prompt respawns.
                let why = st.proj.session.as_ref().and_then(|s| s.last_error.clone());
                return Err(Error::Invalid(format!(
                    "the agent could not start: {}",
                    why.unwrap_or_else(|| "it exited".into())
                )));
            };
            let step = proc
                .driver
                .prompt_with_background(&turn_id, &sent, background)
                .map_err(|e| Error::Invalid(e.0))?;
            let awaiting_dispatch = proc.driver.pending_dispatch().is_some();
            let confirms_effort = proc.driver.confirms_effort();
            (step, awaiting_dispatch, confirms_effort)
        };
        if let Some(ref mut pc) = staged_commit {
            pc.awaiting_dispatch = awaiting_dispatch;
        }
        st.pending_context_commit = staged_commit;
        if work.is_some() {
            st.personal_chat_work = work;
        }
        if req.fresh_context {
            self.commit_fresh(live, &mut st, &turn_id);
        }
        selection.commit(&mut st);
        if !confirms_effort {
            selection::accept_effort(&self.inner, live, &mut st, req);
        }
        let now = Utc::now();
        // OT-04.11: Track requested vs acknowledged reasoning effort per turn and account.
        let requested_effort = req
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut ack_rec = provider_negotiation::record_reasoning_request(
            st.session.provider_slug(),
            st.session.account_id(),
            &turn_id,
            requested_effort,
        );
        if !confirms_effort {
            if let Some(level) = requested_effort {
                let supported = st
                    .session
                    .capabilities
                    .efforts
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(level));
                if supported {
                    provider_negotiation::apply_reasoning_acknowledgement(
                        &mut ack_rec,
                        level,
                        now.timestamp_millis(),
                    );
                } else {
                    provider_negotiation::mark_reasoning_unacknowledged(
                        &mut ack_rec,
                        false,
                        "provider does not advertise requested effort level",
                    );
                }
            }
        }
        st.reasoning_acks.insert(turn_id.clone(), ack_rec);
        st.proj.next_turn_ordinal += 1;
        let turn = ProviderTurn {
            id: turn_id.clone(),
            ordinal: st.proj.next_turn_ordinal,
            status: ProviderTurnStatus::Running,
            started_at: Some(now),
            completed_at: None,
            turn_token_usage: None,
            context_used_tokens: None,
            origin: TurnOrigin::User,
            input: Some(input),
            model: st.session.model.clone(),
            effort: if confirms_effort {
                st.session.effort.clone()
            } else {
                req.effort.clone()
            },
        };
        st.turn = Some(ActiveTurn {
            id: turn_id.clone(),
            origin: TurnOrigin::User,
            client_terminal_waits: 0,
            interrupting: false,
            stalled_after: None,
            started_at: Instant::now(),
            first_useful_recorded: false,
        });
        let sequence = emit(
            &self.inner,
            live,
            &mut st,
            RuntimeEventBody::ProviderTurnUpdated {
                provider_turn: turn,
            },
        );
        let mut user = item(
            format!("{turn_id}:user"),
            if awaiting_dispatch {
                TurnItemStatus::Pending
            } else {
                TurnItemStatus::Completed
            },
            None,
            TurnItemKind::UserMessage {
                text: req.text.clone(),
                attachments,
            },
        );
        user.started_at = Some(now);
        user.completed_at = (!awaiting_dispatch).then_some(now);
        user.turn_id = Some(turn_id.clone());
        upsert_item(&self.inner, live, &mut st, user);
        set_session_status(
            &self.inner,
            live,
            &mut st,
            ProviderSessionStatus::Running,
            None,
        );
        st.session.last_active_at = now;
        st.background_ended_idle_at = None;
        apply_step_opts(&self.inner, live, &mut st, step, true, true);
        let stop = std::mem::take(&mut st.stop_requested);
        drop(st);
        admission::watch_dispatch(&self.inner, live);
        if stop {
            interrupt_turn(&self.inner, live);
        }
        Ok(RuntimePromptResp {
            turn_id,
            sequence,
            queued_id: None,
            steered: false,
            pending_steer_id: None,
        })
    }
}
