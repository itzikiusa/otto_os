//! What a thread runs on: the model, reasoning effort and access mode a
//! person (or an opening agent) picked. They are session state, persisted
//! in the order they take effect, re-applied on every respawn, and each
//! accepted change leaves one quiet timeline row ("Model: opus → sonnet"),
//! so the person can see what ran. A live switch the agent refuses puts the
//! thread back on the model it actually runs.
use super::*;
use otto_core::agent_runtime::{RuntimeAccessMode, MODEL_SWITCH_REFUSED};

#[path = "selection_admission.rs"]
mod admission;
pub(super) use admission::Admission;

/// What a prompt's `model` / `effort` asks for. `""` is the documented way
/// to drop a pin ("Default model"): the provider's own default runs next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Pick {
    Keep,
    Set(String),
    Clear,
}

pub(super) fn pick(raw: Option<&str>) -> Pick {
    match raw.map(str::trim) {
        None => Pick::Keep,
        Some("") => Pick::Clear,
        Some(v) => Pick::Set(v.to_string()),
    }
}

/// `req` as a driver takes it: no empty model / effort (a clear is the
/// runtime's business — the driver sees no override).
pub(super) fn for_driver(req: &RuntimePromptReq) -> RuntimePromptReq {
    fn keep(v: &Option<String>) -> Option<String> {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    }
    RuntimePromptReq {
        model: keep(&req.model),
        effort: keep(&req.effort),
        ..req.clone()
    }
}

/// The session runs a pinned model (not one the agent merely reported).
fn pinned(st: &State) -> Option<&String> {
    st.session
        .model
        .as_ref()
        .filter(|_| !st.model_from_provider)
}

/// A clear that needs a restart: the pin (model or effort) this process was
/// launched with goes away. No driver can unset either live.
pub(super) fn clear_needs_restart(st: &State, req: &RuntimePromptReq) -> bool {
    (pick(req.model.as_deref()) == Pick::Clear && pinned(st).is_some())
        || (pick(req.effort.as_deref()) == Pick::Clear && st.session.effort.is_some())
}

/// One timeline row for an accepted change of `field` ("Model", "Effort",
/// "Access"). `title` names the field so a client can style it; the message
/// is the readable line.
pub(super) fn note_change(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    field: &str,
    from: Option<&str>,
    to: Option<&str>,
) {
    let message = format!(
        "{field}: {} → {}",
        from.unwrap_or("default"),
        to.unwrap_or("default")
    );
    note(inner, live, st, field, message);
}

fn note(inner: &Inner, live: &Live, st: &mut State, field: &str, message: String) {
    let mut n = item(
        format!("selection:{}", new_id()),
        TurnItemStatus::Completed,
        Some(field.to_string()),
        TurnItemKind::SystemNotice {
            message,
            task_settlement: None,
        },
    );
    n.turn_id = st.turn.as_ref().map(|t| t.id.clone());
    upsert_item(inner, live, st, n);
}

/// A model change takes effect now: in memory, persisted in order, noted.
/// `live_switch` arms the rollback a refusal triggers.
pub(super) fn set_model(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    to: Option<String>,
    live_switch: bool,
) {
    let from = pinned(st).cloned();
    if !(live_switch && st.proc.as_ref().is_some_and(|p| p.driver.retrying_model())) {
        st.switch_from = live_switch.then(|| (st.session.model.clone(), st.model_from_provider));
    }
    st.session.model = to.clone();
    st.model_from_provider = false;
    if st.staging_selection {
        return;
    }
    let _ = live.persist.send(PersistOp::Model(to.clone()));
    if from != to {
        note_change(inner, live, st, "Model", from.as_deref(), to.as_deref());
    }
}

pub(super) fn set_access(inner: &Inner, live: &Live, st: &mut State, to: RuntimeAccessMode) {
    let from = std::mem::replace(&mut st.session.access_mode, to);
    if st.staging_selection {
        return;
    }
    let _ = live.persist.send(PersistOp::Access(to));
    note_change(
        inner,
        live,
        st,
        "Access",
        Some(from.as_str()),
        Some(to.as_str()),
    );
}

/// The agent switched its own mode or model: the thread follows (noted
/// like a person's switch, nothing is sent back).
pub(super) fn follow_agent(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    model: Option<String>,
    access: Option<RuntimeAccessMode>,
) {
    if let Some(m) = model.filter(|m| st.session.model.as_ref() != Some(m)) {
        set_model(inner, live, st, Some(m), false);
    }
    if let Some(a) = access.filter(|a| *a != st.session.access_mode) {
        set_access(inner, live, st, a);
    }
    // Send the new selection even if the process and turn status did not
    // change (an ACP config notification can arrive between turns).
    let (status, last_error) = current_status(st);
    set_session_status(inner, live, st, status, last_error);
}

pub(super) fn set_effort(inner: &Inner, live: &Live, st: &mut State, to: Option<String>) {
    if st.session.effort == to {
        return;
    }
    let from = std::mem::replace(&mut st.session.effort, to.clone());
    if st.staging_selection {
        return;
    }
    let _ = live.persist.send(PersistOp::Effort(to.clone()));
    note_change(inner, live, st, "Effort", from.as_deref(), to.as_deref());
}

/// The agent took a prompt carrying `effort`: it is the thread's now.
pub(super) fn accept_effort(inner: &Inner, live: &Live, st: &mut State, req: &RuntimePromptReq) {
    if let Pick::Set(e) = pick(req.effort.as_deref()) {
        // Only a level this agent lists: one it dropped (an ACP agent with no
        // effort option takes the turn at its default) is not the thread's.
        let takes = &st.session.capabilities.efforts;
        if takes.iter().any(|t| t.eq_ignore_ascii_case(&e)) {
            set_effort(inner, live, st, Some(e));
        }
    }
}

pub(super) fn rollback_model(inner: &Inner, live: &Live, st: &mut State) {
    // OT-04.26: If a live model switch was staged pending adapter acknowledgement,
    // `st.session.model` was never mutated — reject the pending change and leave
    // the old committed model intact and persisted.
    if let Some(pending) = st.pending_model_switch.take() {
        let refused = pending.requested_model.clone();
        let prev = st.session.model.clone();
        let ack = provider_negotiation::InPlaceAdapterAck::Rejected {
            request_id: pending.request_id.clone(),
            reason: "model switch refused".into(),
        };
        if let Some(in_place) = st.in_place_state.as_mut() {
            let _ = provider_negotiation::apply_in_place_ack(in_place, ack);
        }
        let message = format!(
            "Model: {} was refused — still on {}",
            refused.as_deref().unwrap_or("default"),
            prev.as_deref().unwrap_or("default")
        );
        note(inner, live, st, "Model", message);
        let (status, last_error) = current_status(st);
        set_session_status(inner, live, st, status, last_error);
        return;
    }
    if let Some((prev, reported)) = st.switch_from.take() {
        let refused = std::mem::replace(&mut st.session.model, prev.clone());
        st.model_from_provider = reported;
        let _ = live.persist.send(PersistOp::Model(pinned(st).cloned()));
        let turn = st
            .turn
            .as_ref()
            .and_then(|t| st.proj.turns.get(&t.id))
            .cloned();
        if let Some(mut turn) = turn {
            turn.model = prev.clone();
            emit(
                inner,
                live,
                st,
                RuntimeEventBody::ProviderTurnUpdated {
                    provider_turn: turn,
                },
            );
        }
        let message = format!(
            "Model: {} was refused — still on {}",
            refused.as_deref().unwrap_or("default"),
            prev.as_deref().unwrap_or("default")
        );
        note(inner, live, st, "Model", message);
        let (status, last_error) = current_status(st);
        set_session_status(inner, live, st, status, last_error);
    }
}

/// Commit a staged in-place live model switch ONLY once the adapter
/// acknowledges it on the wire, preserving process and native thread (OT-04.26).
pub(super) fn confirm_model(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    turn_id: &Id,
    model: String,
) {
    let pending = st.pending_model_switch.take();
    if let (Some(p), Some(in_place)) = (pending.as_ref(), st.in_place_state.as_mut()) {
        let ack = provider_negotiation::InPlaceAdapterAck::Accepted {
            request_id: p.request_id.clone(),
            applied_model: Some(model.clone()),
            applied_effort: None,
        };
        let _ = provider_negotiation::apply_in_place_ack(in_place, ack);
    }
    let from = pinned(st).cloned();
    if st.session.model.as_deref() != Some(model.as_str()) || st.model_from_provider {
        st.session.model = Some(model.clone());
        st.model_from_provider = false;
        let _ = live.persist.send(PersistOp::Model(Some(model.clone())));
        if from.as_deref() != Some(model.as_str()) {
            note_change(inner, live, st, "Model", from.as_deref(), Some(&model));
        }
    }
    if let Some(mut turn) = st
        .proj
        .turns
        .get(turn_id)
        .filter(|t| t.model.as_deref() != Some(model.as_str()))
        .cloned()
    {
        turn.model = Some(model);
        emit(
            inner,
            live,
            st,
            RuntimeEventBody::ProviderTurnUpdated {
                provider_turn: turn,
            },
        );
    }
    let (status, last_error) = current_status(st);
    set_session_status(inner, live, st, status, last_error);
}

/// A driver error. A refused live model switch rolls the thread back to the
/// model it runs (memory, DB, the running turn's record) and says so; every
/// error is also an `error` row, as before.
pub(super) fn on_error(inner: &Inner, live: &Live, st: &mut State, failure: ProviderFailure) {
    if failure.code.as_deref() == Some(MODEL_SWITCH_REFUSED) {
        rollback_model(inner, live, st);
    }
    let mut e = item(
        new_id(),
        TurnItemStatus::Failed,
        None,
        TurnItemKind::Error { failure },
    );
    e.turn_id = st.turn.as_ref().map(|t| t.id.clone());
    upsert_item(inner, live, st, e);
}

/// Take the running process out for good (a switch restart, fresh context,
/// a fatal driver error): it stops, and the background work it owned is
/// settled — a new process never reports the old one's list, so a stale
/// one would keep the thread "busy" forever. `false` when none ran. The
/// caller retires the spawn's credentials (before any respawn mints new).
pub(super) fn drop_proc(inner: &Inner, live: &Live, st: &mut State, grace: Duration) -> bool {
    let Some(p) = st.proc.take() else {
        return false;
    };
    live.proc_ended.notify_waiters();
    super::client_calls::drop_session(&st.session.id);
    stop_child(p, grace);
    st.switch_from = None;
    settle_background(inner, live, st, TurnItemStatus::Interrupted);
    true
}

impl AgentRuntime {
    /// A catalog-specific level is applied only when the selected login
    /// advertises it. Explicitly incompatible picks are refused before any
    /// change. An incompatible inherited pin clears on a model change.
    pub(crate) async fn check_codex_selection(
        &self,
        owner: &Id,
        meta: Option<&serde_json::Value>,
        model: Option<&str>,
        effort: &str,
        inherited: bool,
    ) -> Result<bool> {
        let model = model.unwrap_or_default().trim();
        let account = meta
            .and_then(|m| m.get("account_id"))
            .and_then(serde_json::Value::as_str);
        let takes = if model.is_empty() {
            !effort.eq_ignore_ascii_case("persistent")
        } else {
            self.inner
                .host
                .codex_takes_effort(owner, account, model, effort)
                .await?
        };
        if !takes && !inherited {
            return Err(Error::Invalid(format!(
                "Choose a Codex model that supports ‘{effort}’ on this account, or select Default reasoning."
            )));
        }
        Ok(takes)
    }

    /// Apply the prompt's model / effort / access picks before its turn
    /// starts (caller: `prompt_now`, no turn running). A driver that cannot
    /// switch live, or a pin being dropped, restarts in the new selection and
    /// resumes its thread. Returns the request as the driver should get it,
    /// with the thread's stored effort filled in when the prompt names none
    /// (so every respawn runs at the effort the person picked).
    pub(super) async fn apply_selection(
        &self,
        live: &Arc<Live>,
        req: &RuntimePromptReq,
        admission: &mut Admission<'_>,
    ) -> Result<RuntimePromptReq> {
        let model = pick(req.model.as_deref());
        let mut out = for_driver(req);
        let mut clear_effort = pick(req.effort.as_deref()) == Pick::Clear;
        let selection = {
            let st = live.lock();
            let s = &st.session;
            let changed = match &model {
                Pick::Keep => false,
                Pick::Set(m) => s.model.as_ref() != Some(m),
                Pick::Clear => s.model.is_some(),
            };
            (s.provider == otto_core::agent_runtime::RuntimeProvider::Codex
                && !clear_effort
                && (changed || (out.effort.is_some() && out.effort != s.effort)))
                .then(|| s.clone())
        };
        if let Some(s) = selection {
            let id = if model == Pick::Keep {
                s.model.as_deref()
            } else {
                out.model.as_deref()
            };
            if let Some(level) = out.effort.as_deref().or(s.effort.as_deref()) {
                clear_effort = !self
                    .check_codex_selection(
                        &s.created_by,
                        s.meta.as_ref(),
                        id,
                        level,
                        out.effort.is_none(),
                    )
                    .await?;
            }
        }
        let wants_switch = model != Pick::Keep || clear_effort || req.access_mode.is_some();
        if wants_switch || req.fresh_context {
            let _spawning = live.spawn_lock.lock().await;
            let stale = {
                let mut st = live.lock();
                check_can_prompt(&st)?;
                let restart_clear =
                    clear_needs_restart(&st, req) || (clear_effort && st.session.effort.is_some());
                let mode = req.access_mode.filter(|m| *m != st.session.access_mode);
                if req.fresh_context
                    || mode.is_some()
                    || restart_clear
                    || matches!(&model, Pick::Set(m) if pinned(&st) != Some(m))
                {
                    admission.stage(&mut st);
                }
                let new_model = match &model {
                    Pick::Set(m) if st.session.model.as_ref() != Some(m) => Some(Some(m.clone())),
                    // The model the agent reported, now pinned: no switch.
                    Pick::Set(_) if st.model_from_provider => {
                        st.model_from_provider = false;
                        None
                    }
                    Pick::Clear if pinned(&st).is_some() => Some(None),
                    _ => None,
                };
                let live_switch = !restart_clear
                    && st.proc.as_ref().is_some_and(|p| {
                        (new_model.is_none() || p.driver.switches_model_live())
                            && mode.is_none_or(|m| p.driver.switches_access_live(m))
                    });
                let confirms_model = st.proc.as_ref().is_some_and(|p| p.driver.confirms_model());
                if let Some(m) = new_model.clone() {
                    if live_switch && confirms_model && m.is_some() {
                        // OT-04.26: Keep the committed selection intact & persisted
                        // until the adapter acknowledges the live model switch on
                        // the wire (preserving process and native thread).
                        let req_id = new_id();
                        let session_id = st.session.id.clone();
                        let provider_slug = st.session.provider_slug().to_string();
                        let account_id = st.session.account_id().map(str::to_string);
                        let native_thread_id = st.session.native_thread_id.clone();
                        let supported_efforts = st.session.capabilities.efforts.clone();
                        let cur_model = st.session.model.clone();
                        let cur_effort = st.session.effort.clone();
                        let cur_epoch = st.epoch as u32;
                        let state = st.in_place_state.get_or_insert_with(|| {
                            provider_negotiation::InPlaceSessionState {
                                session_id,
                                provider: provider_slug,
                                account_id,
                                native_thread_id: native_thread_id.clone(),
                                provider_available: true,
                                supports_live_model_switch: true,
                                supports_live_effort_switch: true,
                                supported_models: Vec::new(),
                                supported_efforts,
                                active_model: cur_model.clone(),
                                active_effort: cur_effort.clone(),
                                process_generation: cur_epoch,
                                pending_change: None,
                            }
                        });
                        state.active_model = cur_model.clone();
                        state.active_effort = cur_effort.clone();
                        state.native_thread_id = native_thread_id;
                        state.process_generation = cur_epoch;
                        state.pending_change = None;
                        let change_req = provider_negotiation::InPlaceChangeRequest {
                            target_model: m.clone(),
                            target_effort: None,
                        };
                        let _ = provider_negotiation::request_in_place_change(
                            state,
                            req_id.clone(),
                            &change_req,
                        );
                        st.pending_model_switch =
                            Some(provider_negotiation::PendingInPlaceChange {
                                request_id: req_id,
                                previous_model: cur_model,
                                previous_effort: cur_effort,
                                requested_model: m,
                                requested_effort: None,
                            });
                    } else {
                        set_model(&self.inner, live, &mut st, m, live_switch);
                    }
                }
                if clear_effort {
                    set_effort(&self.inner, live, &mut st, None);
                }
                if let Some(m) = mode {
                    set_access(&self.inner, live, &mut st, m);
                }
                let changed = new_model.is_some() || mode.is_some() || restart_clear;
                let grace = self.inner.config.interrupt_grace;
                if changed && !live_switch && drop_proc(&self.inner, live, &mut st, grace) {
                    Some(st.session.clone())
                } else {
                    None
                }
            };
            if let Some(session) = stale {
                // Before the respawn mints its own (the retire is keyed by session).
                self.inner.host.retire(&session).await;
            }
        }
        if out.effort.is_none() {
            out.effort = live.lock().session.effort.clone();
        }
        Ok(out)
    }

    /// Merge a client-owned thread-meta patch (`otto_core::agent_runtime::
    /// THREAD_META_KEYS`, already validated) into the session's `meta` and
    /// tell every client through `provider_session.updated` (its `thread`).
    /// Allowed on a `closed` session too (History, pins).
    pub async fn update_thread_meta(
        &self,
        id: &Id,
        patch: serde_json::Map<String, serde_json::Value>,
    ) -> Result<RuntimeSession> {
        let patch = serde_json::Value::Object(patch);
        if !self.inner.live.contains_key(id) {
            // The sidebar marks a thread seen 1.5 s after opening it. A read
            // must not create a whole Live (and a persister) just for that.
            let _guard = self.inner.loading.lock(id).await;
            if !self.inner.live.contains_key(id) && self.inner.repo.long_history(id).await? {
                let (session, provider_session) =
                    self.inner.repo.patch_cold_thread(id, &patch).await?;
                let event = RuntimeEvent {
                    sequence: session.last_sequence,
                    session_id: id.clone(),
                    ts: provider_session.updated_at,
                    body: RuntimeEventBody::ProviderSessionUpdated { provider_session },
                };
                self.inner.host.publish(&session, Arc::new(event));
                return Ok(session);
            }
        }
        let live = self.live(id).await?;
        self.inner.repo.patch_meta(id, &patch).await?;
        let mut st = live.lock();
        let mut meta = match st.session.meta.take() {
            Some(serde_json::Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        for (k, v) in patch.as_object().into_iter().flatten() {
            if v.is_null() {
                meta.remove(k);
            } else {
                meta.insert(k.clone(), v.clone());
            }
        }
        st.session.meta = (!meta.is_empty()).then_some(serde_json::Value::Object(meta));
        let (status, last_error) = current_status(&st);
        set_session_status(&self.inner, &live, &mut st, status, last_error);
        Ok(st.session.clone())
    }

    /// Store `effort` as the thread's (create, an opening agent's pick with
    /// no prompt). Checked against what the provider takes.
    pub async fn set_effort(&self, id: &Id, effort: Option<&str>) -> Result<RuntimeSession> {
        let live = self.live(id).await?;
        let mut st = live.lock();
        let effort = effort.map(str::trim).filter(|e| !e.is_empty());
        if let Some(e) = effort {
            check_effort(&st.session.capabilities, st.session.provider_slug(), e)?;
        }
        set_effort(&self.inner, &live, &mut st, effort.map(str::to_string));
        Ok(st.session.clone())
    }
}

/// `effort` is one of the levels `caps` lists (a 400 naming `who` if not).
pub fn check_effort(
    caps: &otto_core::agent_runtime::RuntimeCapabilities,
    who: &str,
    effort: &str,
) -> Result<()> {
    if caps.efforts.iter().any(|t| t.eq_ignore_ascii_case(effort)) {
        return Ok(());
    }
    Err(Error::Invalid(format!(
        "{who} has no '{effort}' reasoning effort"
    )))
}

/// A live list supersedes the old pin, including a default-only option.
pub(super) fn reconcile_effort(inner: &Inner, live: &Live, st: &mut State) {
    if st.session.effort.as_ref().is_some_and(|level| {
        !st.session
            .capabilities
            .efforts
            .iter()
            .any(|e| e.eq_ignore_ascii_case(level))
    }) {
        set_effort(inner, live, st, None);
    }
}

/// A prompt and its configuration can finish in either order. Update the
/// original turn, and never let a late acknowledgement revert a newer pin.
pub(super) fn confirm_effort(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    turn_id: &Id,
    level: String,
    latest: bool,
) {
    // OT-04.11: record adapter reasoning acknowledgement (acknowledged vs overridden).
    if let Some(rec) = st.reasoning_acks.get_mut(turn_id) {
        provider_negotiation::apply_reasoning_acknowledgement(
            rec,
            &level,
            Utc::now().timestamp_millis(),
        );
    }
    if let Some(mut turn) = st
        .proj
        .turns
        .get(turn_id)
        .filter(|t| t.effort.as_ref() != Some(&level))
        .cloned()
    {
        turn.effort = Some(level.clone());
        emit(
            inner,
            live,
            st,
            RuntimeEventBody::ProviderTurnUpdated {
                provider_turn: turn,
            },
        );
    }
    if latest
        && st
            .session
            .capabilities
            .efforts
            .iter()
            .any(|e| e.eq_ignore_ascii_case(&level))
    {
        set_effort(inner, live, st, Some(level));
        let (status, last_error) = current_status(st);
        set_session_status(inner, live, st, status, last_error);
    }
}

#[cfg(test)]
#[path = "selection_tests.rs"]
mod tests;
