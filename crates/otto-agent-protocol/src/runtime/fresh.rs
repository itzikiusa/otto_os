//! Explicit provider replacement inside a visible thread. Admission is serialized
//! with ordinary prompts and queue drains; history is never rebuilt or deleted.
//! A provider switch is the same replacement onto another provider, whose
//! first prompt carries a context handoff (`handoff.rs`; T3 Code's
//! `ProviderSwitchService` `create_with_handoff`). Everything provider-specific
//! (MCP, access mapping, sandbox, usage) is re-derived by the normal spawn.
use super::*;
use base64::Engine as _;
use otto_core::agent_runtime::{
    ContextHandoff, PromptImage, RuntimeCapabilities, RuntimeProvider, PROVIDER_SLUG_META_KEY,
};

/// Explicit user-selected options for a provider/account switch (OT-04.01,
/// OT-04.04, OT-04.05, OT-04.09, OT-04.13). Carried identically into both
/// read-only preview and the actual send planner.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SwitchTransferOptions {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_turn_numbers: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_turn_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reattach_image_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_effort: Option<String>,
}

/// Request for read-only pre-send switch preview (`POST /runtime-sessions/{id}/switch-preview`,
/// OT-04.01, OT-04.04, OT-04.05, OT-04.09, OT-04.13, OT-04.25).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SwitchPreviewReq {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub incoming_text: String,
    #[serde(default)]
    pub transfer: SwitchTransferOptions,
}

/// Complete read-only switch preview derived from live session state and the
/// exact send planner.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SwitchPreviewResp {
    pub handoff: handoff_transfer::AccountHandoffPreview,
    pub control_check: switch_controls::ProviderSwitchCheck,
    pub billing_flag: account_governance::FallbackBillingFlag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_pin_decision: Option<account_governance::WorkspaceAccountDecision>,
}

/// A prompt's `provider` or `account_id` naming another provider or
/// subscription account than the thread currently runs.
pub(super) struct Switch {
    provider: RuntimeProvider,
    slug: String,
    /// `meta.provider_slug` for a custom provider; `None` for a built-in.
    meta_slug: Option<String>,
    /// Target `meta.account_id`: `None` = default login, `Some(id)` = named account.
    account_id: Option<String>,
}

/// What a switch replaced, put back when its first prompt fails.
struct Before {
    provider: RuntimeProvider,
    /// Provider metadata before (only these keys are put back: a pin or
    /// "seen" patched meanwhile stays).
    slug: Option<serde_json::Value>,
    account: Option<serde_json::Value>,
    model: Option<String>,
    effort: Option<String>,
    model_from_provider: bool,
    capabilities: RuntimeCapabilities,
    shown_model: Option<Option<String>>,
    /// The old agent's slash commands, put aside until the new one says its
    /// own (a new process never re-sends the old list).
    commands: Vec<otto_core::agent_runtime::ProviderCommand>,
}

impl Before {
    fn restore(self, st: &mut State) {
        st.session.provider = self.provider;
        swap_meta(st, PROVIDER_SLUG_META_KEY, self.slug);
        swap_meta(st, "account_id", self.account);
        st.session.model = self.model;
        st.session.effort = self.effort;
        st.model_from_provider = self.model_from_provider;
        st.session.capabilities = self.capabilities;
        if let (Some(ps), Some(m)) = (st.proj.session.as_mut(), self.shown_model) {
            ps.model = m;
        }
        st.proj.commands = self.commands;
    }
}

/// Set (or with `None` remove) one provider field, returning its old value.
fn swap_meta(
    st: &mut State,
    key: &str,
    to: Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    let mut meta = match st.session.meta.take() {
        Some(serde_json::Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    let was = match to {
        Some(v) => meta.insert(key.into(), v),
        None => meta.remove(key),
    };
    st.session.meta = (!meta.is_empty()).then_some(serde_json::Value::Object(meta));
    was
}

/// Build destination-model-aware handoff options from live session state.
pub(super) fn handoff_options_for_state(
    st: &State,
    to_provider: &str,
    to_model: Option<&str>,
    incoming_text: &str,
    same_provider: bool,
    overflow_policy: handoff::PinnedOverflowPolicy,
    transfer: &SwitchTransferOptions,
) -> handoff::HandoffOptions {
    // Reuse the provider-reported context window when staying on the same
    // provider and model (account switches or resume recovery).
    let context_window_override = if same_provider && to_model == st.session.model.as_deref() {
        st.proj
            .thread
            .as_ref()
            .and_then(|t| t.context_usage.as_ref())
            .and_then(|u| u.max_tokens)
            .and_then(|m| usize::try_from(m).ok())
            .filter(|&m| m > 0)
    } else {
        None
    };
    let dest_tokenizer = handoff::resolve_destination_tokenizer(to_provider, to_model);
    handoff::HandoffOptions {
        destination: handoff::DestinationTarget {
            provider: to_provider.to_string(),
            model: to_model.map(str::to_string),
            context_window_override,
            max_handoff_tokens_override: None,
            incoming_prompt_tokens: handoff::estimate_tokens_with_tokenizer(
                incoming_text,
                dest_tokenizer,
            ),
        },
        pinned_decisions: handoff::pinned_decisions_from_meta(st.session.meta.as_ref()),
        extract_inline_pins: true,
        max_pinned_tokens: None,
        overflow_policy,
        excluded_turn_numbers: transfer.excluded_turn_numbers.clone(),
        excluded_turn_ids: transfer.excluded_turn_ids.clone(),
        reattach_image_ids: transfer.reattach_image_ids.clone(),
        target_supports_vision: None,
    }
}

/// Shared planner used identically by BOTH read-only switch preview and live
/// `prepare_switch` so the preview excerpt, sender label, budget, exclusions,
/// and vision-gated image selection match what the driver receives byte-for-byte
/// (OT-04.01, OT-04.04, OT-04.05, OT-04.13).
pub(super) fn build_switch_plan(
    st: &State,
    to_slug: &str,
    model: Option<&str>,
    text: &str,
    transfer: &SwitchTransferOptions,
) -> handoff::HandoffPlan {
    let from = st.session.provider_slug().to_string();
    // A named account reads as its own slug ("claudework").
    let from_name = if from == st.session.provider.as_str() {
        crate::driver::provider_name(st.session.provider)
    } else {
        &from
    };
    let opts = handoff_options_for_state(
        st,
        to_slug,
        model,
        text,
        to_slug == from,
        handoff::PinnedOverflowPolicy::PauseOnOverflow,
        transfer,
    );
    handoff::build_with_options(
        st.proj.items.values(),
        st.proj.plans.values(),
        &from,
        from_name,
        to_slug,
        &opts,
    )
}

/// Build the actual handoff once, before any irreversible part of a switch.
/// A command must stay at the beginning of the provider's input.
fn prepare_switch(
    st: &State,
    sw: Switch,
    model: Option<&str>,
    text: &str,
    transfer: &SwitchTransferOptions,
) -> Result<(Switch, ContextHandoff, Vec<handoff::ReattachedImageRef>)> {
    let plan = build_switch_plan(st, &sw.slug, model, text, transfer);
    if let Some(reason) = plan.pause_reason() {
        return Err(Error::Conflict(reason));
    }
    let reattached = plan.report.reattached_images.clone();
    let h = plan.handoff;
    if !h.text.is_empty() && crate::driver::is_slash_command(text) {
        return Err(Error::Invalid(
            "Send a regular message first to carry conversation history to the new provider or account. Or cancel the switch and run the slash command here.".into(),
        ));
    }
    Ok((sw, h, reattached))
}

/// Move the thread onto `sw` in memory (persisted once the first prompt is
/// accepted, `commit_fresh`), with `model` (the prompt's pick) or the new
/// provider's default, and the handoff its first prompt carries.
fn switch_to(st: &mut State, sw: Switch, h: ContextHandoff, model: Option<String>) -> Before {
    let from_account_id = st.session.account_id().map(str::to_string);
    let to_account_id = sw.account_id.clone();
    let slug = swap_meta(
        st,
        PROVIDER_SLUG_META_KEY,
        sw.meta_slug.clone().map(Into::into),
    );
    let before = Before {
        provider: std::mem::replace(&mut st.session.provider, sw.provider),
        slug,
        // Switch `meta.account_id` to the target login (`None` = default login).
        account: swap_meta(st, "account_id", sw.account_id.map(Into::into)),
        model: std::mem::replace(&mut st.session.model, model.clone()),
        effort: st.session.effort.take(),
        model_from_provider: std::mem::replace(&mut st.model_from_provider, false),
        capabilities: std::mem::replace(
            &mut st.session.capabilities,
            RuntimeCapabilities::for_provider(sw.provider),
        ),
        shown_model: st.proj.session.as_mut().map(|ps| ps.model.take()),
        commands: std::mem::take(&mut st.proj.commands),
    };
    st.handoff = Some(ContextHandoff {
        from_account_id,
        to_account_id,
        from_model: before.model.clone(),
        to_model: model,
        ..h
    });
    before
}

/// Resolve the effective destination model identically across both
/// `preview_switch` and `prompt_fresh` (OT-04.04): an explicit `req_model`
/// always wins; on an account-only switch within the same provider slug,
/// inherit the source thread's active model so preview and send share the
/// exact same model and context window.
pub(crate) fn resolve_switch_destination_model(
    req_model: Option<&str>,
    cur_slug: &str,
    cur_model: Option<&str>,
    dest_slug: &str,
) -> Option<String> {
    req_model
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .or_else(|| {
            (dest_slug == cur_slug)
                .then_some(cur_model)
                .flatten()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string)
        })
}

impl AgentRuntime {
    /// Resolve actual image bytes for explicitly reattached historical images
    /// (OT-04.05) so they flow through the destination driver's normal image
    /// input path.
    async fn resolve_reattached_images(
        &self,
        id: &Id,
        refs: &[handoff::ReattachedImageRef],
    ) -> Result<Vec<PromptImage>> {
        let mut out = Vec::with_capacity(refs.len());
        for img in refs {
            let path = self.attachments(id).join(&img.attachment_id);
            let bytes = tokio::fs::read(&path).await.map_err(|_| {
                Error::NotFound(format!(
                    "reattached image '{}' is no longer available on disk",
                    img.attachment_id
                ))
            })?;
            out.push(PromptImage {
                mime: img.mime.clone(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
                name: img.name.clone(),
            });
        }
        Ok(out)
    }

    /// Caller holds `prompt_lock`. Taking the old proc under the state lock also
    /// prevents its pump from starting background work after the idle check.
    /// With `switch`, the new process runs on that provider.
    pub(super) async fn prompt_fresh(
        &self,
        id: &Id,
        live: &Arc<Live>,
        req: &RuntimePromptReq,
        mut switch: Option<Switch>,
        transfer: &SwitchTransferOptions,
    ) -> Result<RuntimePromptResp> {
        // OT-04.02 & OT-04.09: verify every active control requirement (including
        // destination account/model Codex effort compatibility and any confirmed
        // effort mapping) BEFORE mutating session state, reserving linked slots,
        // or tearing down the active source process.
        let mut effective_effort = req.effort.clone();
        if let Some(ref sw) = switch {
            if let Some(confirmed) = transfer
                .confirmed_effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                effective_effort = Some(confirmed.to_string());
            }
            let check_req = RuntimePromptReq {
                effort: effective_effort.clone(),
                ..req.clone()
            };
            if let Err(conflict) = self.check_switch_controls(live, sw, &check_req).await {
                let error = conflict.into_error();
                live.lock().last_switch_conflict = Some(*conflict);
                return Err(error);
            }
            live.lock().last_switch_conflict = None;
        }
        // A switch sets the model itself (`apply_selection` then sees none).
        // Resolve destination model identically to `preview_switch` so
        // account-only switches inherit the source model and context window
        // (OT-04.04).
        let model = switch.as_ref().and_then(|sw| {
            let st = live.lock();
            resolve_switch_destination_model(
                req.model.as_deref(),
                st.session.provider_slug(),
                st.session.model.as_deref(),
                &sw.slug,
            )
        });
        let mut switched_req;
        let has_switch = switch.is_some();
        let req_eff = if has_switch {
            switched_req = RuntimePromptReq {
                fresh_context: true,
                provider: None,
                account_id: None,
                model: None,
                effort: effective_effort,
                ..req.clone()
            };
            &mut switched_req
        } else {
            switched_req = req.clone();
            &mut switched_req
        };
        // Closed threads can retain queued prompts. Refuse before reserving
        // a linked slot for the replacement; no pump runs while closed.
        let closed = live.lock().session.status == RuntimeSessionStatus::Closed;
        let mut prepared = None;
        if closed {
            {
                let st = live.lock();
                if !st.proj.queue.is_empty() {
                    return Err(Error::Conflict(busy_message(&st, "starting fresh")));
                }
                if let Some(sw) = switch.take() {
                    prepared = Some(prepare_switch(
                        &st,
                        sw,
                        model.as_deref(),
                        &req_eff.text,
                        transfer,
                    )?);
                }
            }
            self.reserve_linked_reopen(id, live).await?;
        }
        // Prepare reattached historical image bytes BEFORE tearing down the
        // running process so a missing attachment fails cleanly without
        // disturbing the active source process (OT-04.05).
        let reattach_refs: Vec<handoff::ReattachedImageRef> = if let Some((_, _, ref refs)) =
            prepared
        {
            refs.clone()
        } else if let Some(ref sw) = switch {
            let st = live.lock();
            let plan = build_switch_plan(&st, &sw.slug, model.as_deref(), &req_eff.text, transfer);
            if let Some(reason) = plan.pause_reason() {
                return Err(Error::Conflict(reason));
            }
            plan.report.reattached_images
        } else {
            Vec::new()
        };
        if !reattach_refs.is_empty() {
            let mut extra = self.resolve_reattached_images(id, &reattach_refs).await?;
            extra.extend(req_eff.images.iter().cloned());
            req_eff.images = extra;
        }
        let (old_native, old_thread, was_closed, dropped, before) = {
            let mut st = live.lock();
            // Only background work left, and the person said to stop it:
            // replacing the process below stops and settles it.
            let stop_bg = req_eff.stop_background && only_background(&st);
            if !stop_bg && (is_busy(&st) || has_pending(&st) || !st.proj.queue.is_empty()) {
                let what = if has_switch {
                    "switching provider"
                } else {
                    "starting fresh"
                };
                return Err(Error::Conflict(busy_message(&st, what)));
            }
            // For a live thread the idle check, history snapshot and process
            // replacement must share this lock. A closed thread was already
            // checked before reserving its linked slot.
            if let Some(sw) = switch {
                prepared = Some(prepare_switch(
                    &st,
                    sw,
                    model.as_deref(),
                    &req_eff.text,
                    transfer,
                )?);
            }
            let grace = self.inner.config.close_grace;
            let dropped =
                selection::drop_proc(&self.inner, live, &mut st, grace).then(|| st.session.clone());
            // A list no process reports any more is settled all the same.
            settle_background(&self.inner, live, &mut st, TurnItemStatus::Interrupted);
            let old_native = st.session.native_thread_id.take();
            let old_thread = st.proj.thread.take();
            let was_closed = st.session.status == RuntimeSessionStatus::Closed;
            if was_closed {
                Self::mark_reopened(live, &mut st);
            }
            st.fresh_starting = true;
            let before = prepared.map(|(sw, h, _)| switch_to(&mut st, sw, h, model));
            (old_native, old_thread, was_closed, dropped, before)
        };
        if let Some(session) = dropped {
            // Before the fresh spawn mints its own (the retire is keyed by session).
            self.inner.host.retire(&session).await;
        }
        let result = self.prompt_now_decoded(id, live, req_eff, None).await;
        if result.is_err() {
            let mut st = live.lock();
            // Keep the earlier resumable conversation if the first send failed.
            if selection::drop_proc(&self.inner, live, &mut st, self.inner.config.close_grace) {
                retire(&self.inner, &st.session);
            }
            st.fresh_starting = false;
            // A switch that did not take: back on the provider it ran.
            st.handoff = None;
            if let Some(b) = before {
                let shown = st.proj.commands.clone();
                b.restore(&mut st);
                if st.proj.commands != shown {
                    let commands = st.proj.commands.clone();
                    emit(
                        &self.inner,
                        live,
                        &mut st,
                        RuntimeEventBody::CommandsUpdated { commands },
                    );
                }
            }
            st.session.native_thread_id = old_native.clone();
            let restored = old_thread.unwrap_or(ProviderThread {
                native_thread_id: old_native,
                goal: None,
                context_usage: None,
                updated_at: Utc::now(),
            });
            emit(
                &self.inner,
                live,
                &mut st,
                RuntimeEventBody::ProviderThreadUpdated {
                    provider_thread: restored,
                },
            );
            let closed = was_closed || st.session.status == RuntimeSessionStatus::Closed;
            set_session_status(
                &self.inner,
                live,
                &mut st,
                ProviderSessionStatus::Stopped,
                None,
            );
            if closed {
                st.session.status = RuntimeSessionStatus::Closed;
                let _ = live.persist.send(PersistOp::Closed);
            }
        }
        result
    }

    /// The prompt's `provider` or `account_id`, when either moves the thread
    /// to a different provider or subscription login (enabled, with a
    /// structured driver); `None` when both match the thread's current target.
    pub(super) fn provider_switch(
        &self,
        live: &Live,
        req: &RuntimePromptReq,
    ) -> Result<Option<Switch>> {
        let (current_provider, current_slug, current_meta_slug, current_account) = {
            let st = live.lock();
            let slug = st.session.provider_slug().to_string();
            let meta_slug = (slug != st.session.provider.as_str()).then(|| slug.clone());
            let account = st.session.account_id().map(str::to_string);
            (st.session.provider, slug, meta_slug, account)
        };
        let requested_provider = req
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let provider_changed = requested_provider.is_some_and(|s| s != current_slug);
        let (provider, slug, meta_slug) =
            if let Some(s) = requested_provider.filter(|_| provider_changed) {
                let (p, ms) = self.resolve_target_provider(current_provider, Some(s))?;
                if self.inner.drivers.create(p).is_none() {
                    return Err(Error::Invalid(format!(
                        "no structured driver for provider '{}' yet",
                        p.as_str()
                    )));
                }
                (p, s.to_string(), ms)
            } else {
                (current_provider, current_slug, current_meta_slug)
            };
        let target_account = match req.account_id.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.len() > 256 {
                    return Err(Error::Invalid("invalid provider account ID".into()));
                }
                if trimmed.is_empty() {
                    None
                } else {
                    if meta_slug.is_some()
                        || !matches!(provider, RuntimeProvider::Claude | RuntimeProvider::Codex)
                    {
                        return Err(Error::Invalid(
                            "subscription accounts support Claude and Codex".into(),
                        ));
                    }
                    Some(trimmed.to_string())
                }
            }
            None => {
                if provider_changed {
                    None
                } else {
                    current_account.clone()
                }
            }
        };
        let account_changed = target_account != current_account;
        if !provider_changed && !account_changed {
            return Ok(None);
        }
        // OT-04.07: Enforce persisted workspace account pin policy before any
        // provider/account switch teardown.
        let workspace_id = live.lock().session.workspace_id.clone();
        if let Some(decision) = self.inner.governance.check_workspace_account_admission(
            &workspace_id,
            &slug,
            target_account.as_deref(),
            true,
        ) {
            if !decision.selectable {
                return Err(Error::Forbidden(decision.reason));
            }
        }
        Ok(Some(Switch {
            provider,
            slug,
            meta_slug,
            account_id: target_account,
        }))
    }

    /// Fresh sends wait for initialization instead of accepting a prompt into a
    /// driver queue whose handshake might fail. A timeout leaves the draft armed.
    pub(super) async fn fresh_process_ready(&self, live: &Arc<Live>) -> bool {
        self.wait_started(live).await;
        let st = live.lock();
        st.proc.as_ref().is_some_and(|p| !p.handshake_pending)
    }

    /// Called after the driver accepts the first prompt, under the state lock.
    /// An invalid/unsupported prompt therefore never creates a divider.
    pub(super) fn commit_fresh(&self, live: &Live, st: &mut State, turn_id: &Id) {
        st.fresh_starting = false;
        let handoff = st.handoff.take();
        if handoff.is_some() {
            // The switch took: the thread runs on this provider/account from now on.
            let s = &st.session;
            let slug = (s.provider_slug() != s.provider.as_str()).then(|| s.provider_slug().into());
            let account_id = s.account_id().map(str::to_string);
            let _ = live
                .persist
                .send(PersistOp::Provider(s.provider, slug, account_id));
            // The staged model, effort and permission are persisted by
            // selection::Admission after this provider/account commit.
            // The old agent's commands go unless the new one listed its own.
            if st.proj.commands.is_empty() {
                let commands = Vec::new();
                emit(
                    &self.inner,
                    live,
                    st,
                    RuntimeEventBody::CommandsUpdated { commands },
                );
            }
        }
        let op = match &st.session.native_thread_id {
            Some(n) => PersistOp::NativeThreadId(n.clone()),
            None => PersistOp::ClearNativeThreadId,
        };
        let _ = live.persist.send(op);
        let mut boundary = item(
            format!("{turn_id}:session-boundary"),
            TurnItemStatus::Completed,
            None,
            TurnItemKind::SessionBoundary { handoff },
        );
        boundary.turn_id = Some(turn_id.clone());
        upsert_item(&self.inner, live, st, boundary);
    }
}

/// Nothing but background work keeps the thread busy: no turn, no pending
/// request, no queued message.
pub(super) fn only_background(st: &State) -> bool {
    st.turn.is_none()
        && !has_pending(st)
        && st.proj.queue.is_empty()
        && !st.session.background_tasks.is_empty()
}

/// The 409 for an action that needs the thread idle (`what`: "starting
/// fresh"), naming the option when only background work is in the way.
pub(super) fn busy_message(st: &State, what: &str) -> String {
    if only_background(st) {
        let n = st.session.background_tasks.len();
        format!(
            "{n} background task(s) still run — stop them first, or send again with \
             `stop_background: true` to stop them before {what}."
        )
    } else {
        // Name what is in the way, and how to clear it.
        let mut why = Vec::new();
        if st.turn.is_some() {
            why.push("the agent is still working (wait for it or Stop it)".to_string());
        }
        if has_pending(st) {
            why.push("a request waits for your answer (answer or skip it)".to_string());
        }
        let queued = st.proj.queue.len();
        if queued > 0 {
            why.push(format!("{queued} queued message(s) (send or remove them)"));
        }
        let bg = st.session.background_tasks.len();
        if bg > 0 {
            why.push(format!("{bg} background task(s) still run (stop them)"));
        }
        format!("Not {what} yet: {}.", why.join("; "))
    }
}

impl AgentRuntime {
    /// Stop the leftover background work of a thread with nothing else
    /// running (`stop_background`): its process is replaced the way a switch
    /// restart does it (the work settled, its credentials retired); the next
    /// prompt respawns and resumes. `false` when anything else is in the way.
    pub(super) async fn stop_background_only(&self, id: &Id) -> Result<bool> {
        let live = self.live(id).await?;
        let _prompt = live.prompt_lock.lock().await;
        let dropped = {
            let mut st = live.lock();
            if !only_background(&st) {
                return Ok(!is_busy(&st) && !has_pending(&st));
            }
            let grace = self.inner.config.close_grace;
            let dropped = selection::drop_proc(&self.inner, &live, &mut st, grace)
                .then(|| st.session.clone());
            settle_background(&self.inner, &live, &mut st, TurnItemStatus::Interrupted);
            dropped
        };
        if let Some(session) = dropped {
            self.inner.host.retire(&session).await;
        }
        Ok(true)
    }
}

/// A provider switch's first prompt as the driver reads it: the handoff, then
/// the message (the timeline keeps the message alone).
pub(super) fn with_handoff(st: &State, req: &RuntimePromptReq) -> Option<RuntimePromptReq> {
    let h = if req.fresh_context {
        st.handoff.as_ref()?
    } else {
        // Commands must stay at the beginning. The recovery is consumed
        // only when the driver dispatches a regular user message.
        if crate::driver::is_slash_command(&req.text) {
            return None;
        }
        let boundary = st.proj.items.get(st.proj.pending_recovery.as_ref()?)?;
        let TurnItemKind::SessionBoundary { handoff: Some(h) } = &boundary.kind else {
            return None;
        };
        if h.to_provider != st.session.provider_slug()
            || h.to_account_id.as_deref() != st.session.account_id()
        {
            return None;
        }
        h
    };
    if h.text.is_empty() {
        return None;
    }
    Some(RuntimePromptReq {
        text: handoff::prompt_text(h, &req.text),
        ..req.clone()
    })
}

/// A fresh (or switched) agent did not come up: say why when it said
/// (signed out, an unsupported account), so the composer can show it.
pub(super) fn not_started(st: &State) -> Error {
    Error::Invalid(
        match st.proj.session.as_ref().and_then(|s| s.last_error.clone()) {
            Some(w) => format!("the fresh agent could not start: {w}"),
            None => "the fresh agent could not start — retry the message".into(),
        },
    )
}

impl AgentRuntime {
    /// [`Self::prompt_with`] run to its end even when the caller goes away
    /// (a page reload drops the HTTP request): a provider switch or fresh
    /// start is otherwise left half-done in memory, neither committed nor
    /// restored. Takes ownership of `req` to avoid cloning up to 32 MiB of
    /// base64 image/file attachments.
    pub async fn prompt_owned_to_end(
        &self,
        id: &Id,
        req: RuntimePromptReq,
    ) -> Result<RuntimePromptResp> {
        let (rt, id) = (self.clone(), id.clone());
        tokio::spawn(async move { rt.prompt_with(&id, &req).await })
            .await
            .map_err(|e| Error::Internal(format!("the prompt task failed: {e}")))?
    }

    pub async fn prompt_to_end(
        &self,
        id: &Id,
        req: &RuntimePromptReq,
    ) -> Result<RuntimePromptResp> {
        self.prompt_owned_to_end(id, req.clone()).await
    }

    /// Preview the context handoff for switching `id` to `target_provider` /
    /// `target_model`, reporting the destination allowance, reserved pinned
    /// decisions, omitted turn previews, and whether mandatory constraints
    /// would pause the switch. Performs no state mutation.
    pub async fn preview_handoff(
        &self,
        id: &Id,
        target_provider: Option<&str>,
        target_model: Option<&str>,
        incoming_text: &str,
    ) -> Result<handoff::HandoffPlan> {
        let live = self.live(id).await?;
        let st = live.lock();
        let from = st.session.provider_slug().to_string();
        let from_name = if from == st.session.provider.as_str() {
            crate::driver::provider_name(st.session.provider)
        } else {
            &from
        };
        let to = target_provider
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&from);
        let model = target_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if to == from {
                    st.session.model.as_deref()
                } else {
                    None
                }
            });
        let opts = handoff_options_for_state(
            &st,
            to,
            model,
            incoming_text,
            to == from,
            handoff::PinnedOverflowPolicy::PauseOnOverflow,
            &SwitchTransferOptions::default(),
        );
        Ok(handoff::build_with_options(
            st.proj.items.values(),
            st.proj.plans.values(),
            &from,
            from_name,
            to,
            &opts,
        ))
    }

    /// Unified read-only switch preview derived from actual session state,
    /// resolved destination availability, workspace pin policy, control check,
    /// billing arrangement, and the exact send planner (`build_switch_plan`)
    /// (OT-04.01, OT-04.04, OT-04.05, OT-04.07, OT-04.13, OT-04.25).
    /// Performs ZERO state mutations.
    pub async fn preview_switch(
        &self,
        id: &Id,
        req: &SwitchPreviewReq,
    ) -> Result<SwitchPreviewResp> {
        let live = self.live(id).await?;
        let (workspace_id, cur_provider, cur_slug, cur_account, cur_model) = {
            let st = live.lock();
            (
                st.session.workspace_id.clone(),
                st.session.provider,
                st.session.provider_slug().to_string(),
                st.session.account_id().map(str::to_string),
                st.session.model.clone(),
            )
        };
        let requested_provider = req
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (dest_provider_opt, dest_slug, dest_available, unavailable_reason) =
            if let Some(slug) = requested_provider {
                if slug == cur_slug {
                    (Some(cur_provider), cur_slug.clone(), true, None)
                } else {
                    match self.resolve_target_provider(cur_provider, Some(slug)) {
                        Ok((p, _)) => {
                            if self.inner.drivers.create(p).is_some() {
                                (Some(p), slug.to_string(), true, None)
                            } else {
                                (
                                    Some(p),
                                    slug.to_string(),
                                    false,
                                    Some(format!(
                                        "no structured driver for provider '{}'",
                                        p.as_str()
                                    )),
                                )
                            }
                        }
                        Err(e) => (None, slug.to_string(), false, Some(e.to_string())),
                    }
                }
            } else {
                (Some(cur_provider), cur_slug.clone(), true, None)
            };

        let dest_account = match req.account_id.as_deref() {
            Some(raw) if !raw.trim().is_empty() => Some(raw.trim().to_string()),
            Some(_) => None,
            None => {
                if dest_slug == cur_slug {
                    cur_account.clone()
                } else {
                    None
                }
            }
        };
        let dest_model = resolve_switch_destination_model(
            req.model.as_deref(),
            &cur_slug,
            cur_model.as_deref(),
            &dest_slug,
        );

        let source_label = self
            .inner
            .governance
            .label_for(&cur_slug, cur_account.as_deref());
        let dest_label = self
            .inner
            .governance
            .label_for(&dest_slug, dest_account.as_deref());
        let source_identity = handoff_transfer::AccountIdentity::available_account(
            cur_slug.clone(),
            cur_account.clone(),
            source_label,
            None,
        );
        let dest_identity = if dest_available {
            handoff_transfer::AccountIdentity::available_account(
                dest_slug.clone(),
                dest_account.clone(),
                dest_label,
                None,
            )
        } else {
            handoff_transfer::AccountIdentity::unavailable_provider(
                dest_slug.clone(),
                dest_label,
                unavailable_reason
                    .clone()
                    .unwrap_or_else(|| format!("Destination '{dest_slug}' is unavailable.")),
            )
        };

        let plan = {
            let st = live.lock();
            build_switch_plan(
                &st,
                &dest_slug,
                dest_model.as_deref(),
                &req.incoming_text,
                &req.transfer,
            )
        };
        let mut handoff = handoff_transfer::preview_from_plan(
            source_identity,
            dest_identity,
            dest_model.clone(),
            plan,
        );

        let workspace_pin_decision = self.inner.governance.check_workspace_account_admission(
            &workspace_id,
            &dest_slug,
            dest_account.as_deref(),
            dest_available,
        );
        if let Some(ref dec) = workspace_pin_decision {
            if !dec.selectable {
                handoff.can_transfer = false;
                handoff.blocked_reason = Some(dec.reason.clone());
                handoff.payload_text.clear();
            }
        }

        let prompt_for_check = RuntimePromptReq {
            text: req.incoming_text.clone(),
            provider: Some(dest_slug.clone()),
            account_id: dest_account.clone(),
            model: dest_model.clone(),
            effort: req
                .transfer
                .confirmed_effort
                .clone()
                .or_else(|| req.effort.clone()),
            ..RuntimePromptReq::default()
        };
        let control_check = if let Some(dp) = dest_provider_opt.filter(|_| dest_available) {
            let sw = Switch {
                provider: dp,
                slug: dest_slug.clone(),
                meta_slug: (dest_slug != dp.as_str()).then(|| dest_slug.clone()),
                account_id: dest_account.clone(),
            };
            match self
                .check_switch_controls(&live, &sw, &prompt_for_check)
                .await
            {
                Ok(checked_requirements) => switch_controls::ProviderSwitchCheck::Compatible {
                    from_provider: cur_slug.clone(),
                    to_provider: dest_slug.clone(),
                    checked_requirements,
                },
                Err(conflict) => switch_controls::ProviderSwitchCheck::Interrupted(conflict),
            }
        } else {
            switch_controls::ProviderSwitchCheck::Compatible {
                from_provider: cur_slug.clone(),
                to_provider: dest_slug.clone(),
                checked_requirements: Vec::new(),
            }
        };

        let primary_billing =
            self.inner
                .governance
                .billing_profile_for(&cur_slug, cur_account.as_deref(), true);
        let fallback_billing = self.inner.governance.billing_profile_for(
            &dest_slug,
            dest_account.as_deref(),
            dest_available,
        );
        let billing_flag =
            account_governance::evaluate_fallback_billing(&primary_billing, &fallback_billing);

        Ok(SwitchPreviewResp {
            handoff,
            control_check,
            billing_flag,
            workspace_pin_decision,
        })
    }

    /// Register or override the control capability profile for an adapter slug
    /// (built-in or custom). Used both by upgraded/custom adapters and tests.
    pub fn set_adapter_capabilities(
        &self,
        adapter_id: impl Into<String>,
        capabilities: switch_controls::ProviderCapabilities,
    ) {
        self.inner
            .adapter_capabilities
            .insert(adapter_id.into(), capabilities);
    }

    /// Remove a previously registered capability override for `adapter_id`.
    pub fn clear_adapter_capabilities(&self, adapter_id: &str) {
        self.inner.adapter_capabilities.remove(adapter_id);
    }

    /// Resolve the effective [`switch_controls::ProviderCapabilities`] for a
    /// provider/slug.
    pub fn adapter_capabilities(
        &self,
        provider: RuntimeProvider,
        slug: Option<&str>,
    ) -> switch_controls::ProviderCapabilities {
        let key = slug
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| provider.as_str());
        self.resolve_adapter_capabilities(provider, key)
    }

    pub(super) fn resolve_adapter_capabilities(
        &self,
        provider: RuntimeProvider,
        slug: &str,
    ) -> switch_controls::ProviderCapabilities {
        if let Some(caps) = self.inner.adapter_capabilities.get(slug) {
            return caps.clone();
        }
        if let Some(caps) = self.inner.adapter_capabilities.get(provider.as_str()) {
            return caps.clone();
        }
        let mut caps = switch_controls::ProviderCapabilities::for_provider(provider);
        caps.adapter_id = slug.to_string();
        caps
    }

    /// Evaluate all active control requirements for switching `live` onto `sw`.
    /// Performs zero state mutations on `live`.
    pub(super) async fn check_switch_controls(
        &self,
        live: &Live,
        sw: &Switch,
        req: &RuntimePromptReq,
    ) -> std::result::Result<
        Vec<switch_controls::ControlRequirement>,
        Box<switch_controls::ProviderSwitchConflict>,
    > {
        let (session_snapshot, preserved) = {
            let st = live.lock();
            let last_turn = st.proj.turn_entries.last();
            let preserved = switch_controls::PreservedConversationState {
                session_id: st.session.id.clone(),
                provider: st.session.provider,
                provider_slug: st.session.provider_slug().to_string(),
                native_thread_id: st.session.native_thread_id.clone(),
                last_turn_id: last_turn.map(|t| t.id.clone()),
                last_turn_ordinal: last_turn.map_or(0, |t| t.ordinal),
                last_sequence: st.session.last_sequence,
                resumable: st.session.native_thread_id.is_some()
                    || st.proc.is_some()
                    || st.session.status != RuntimeSessionStatus::Closed,
            };
            (st.session.clone(), preserved)
        };
        let host_sandboxed = self.inner.host.sandboxed(&session_snapshot).await;
        let host_network_guard = self.inner.host.network_profile_active(&session_snapshot);
        let reqs = switch_controls::extract_control_requirements(
            &session_snapshot,
            req,
            host_sandboxed,
            host_network_guard,
        );
        let dest_caps = self.resolve_adapter_capabilities(sw.provider, &sw.slug);
        let overrides: Vec<switch_controls::ProviderCapabilities> = self
            .inner
            .adapter_capabilities
            .iter()
            .map(|e| e.value().clone())
            .collect();
        let known = switch_controls::known_adapter_profiles(overrides);
        let checked = switch_controls::evaluate_provider_switch_controls(
            preserved.clone(),
            &dest_caps,
            &reqs,
            &known,
        )?;

        // OT-04.02 & OT-04.09: Validate destination Codex account/model effort
        // BEFORE any teardown (`drop_proc`) so e.g. `effort: "persistent"` with
        // no explicit Codex model returns a structured ProviderSwitchConflict
        // (with an EffortMappingProposal) and leaves the source process, epoch,
        // and native thread untouched.
        if sw.provider == RuntimeProvider::Codex {
            let requested_effort = req
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    checked.iter().find_map(|r| {
                        if r.control == switch_controls::ControlKind::ModelEffortLock {
                            r.required_level.strip_prefix("effort:")
                        } else {
                            None
                        }
                    })
                });
            if let Some(level) = requested_effort {
                let mut dest_meta_obj = serde_json::Map::new();
                if let Some(ref acct) = sw.account_id {
                    dest_meta_obj
                        .insert("account_id".into(), serde_json::Value::String(acct.clone()));
                }
                let dest_meta =
                    (!dest_meta_obj.is_empty()).then_some(serde_json::Value::Object(dest_meta_obj));
                let dest_model = req
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty());
                if let Err(err) = self
                    .check_codex_selection(
                        &session_snapshot.created_by,
                        dest_meta.as_ref(),
                        dest_model,
                        level,
                        false,
                    )
                    .await
                {
                    let alternatives: Vec<String> = dest_caps
                        .supported_efforts
                        .iter()
                        .filter(|e| !e.eq_ignore_ascii_case(level))
                        .cloned()
                        .collect();
                    let proposal = match provider_negotiation::propose_effort_mapping(
                        level,
                        &sw.slug,
                        sw.account_id.as_deref(),
                        dest_model,
                        &alternatives,
                        true,
                    ) {
                        provider_negotiation::EffortMappingOutcome::NeedsConfirmation(p) => Some(p),
                        _ => None,
                    };
                    let unmet = switch_controls::UnmetControl {
                        control: switch_controls::ControlKind::ModelEffortLock,
                        required_level: format!("effort:{level}"),
                        destination_support: switch_controls::ControlSupport::Partial,
                        source: "codex_model_effort_validator".into(),
                        explanation: err.to_string(),
                    };
                    let summary = format!(
                        "Provider switch from '{}' to '{}' was interrupted before teardown: {}. Your original '{}' conversation remains active and resumable.",
                        preserved.provider_slug, sw.slug, err, preserved.provider_slug
                    );
                    return Err(Box::new(switch_controls::ProviderSwitchConflict {
                        code: switch_controls::PROVIDER_SWITCH_CONFLICT_CODE.into(),
                        from_provider: preserved.provider_slug.clone(),
                        to_provider: sw.slug.clone(),
                        summary,
                        unmet_controls: vec![unmet],
                        suggested_adapters: Vec::new(),
                        effort_proposal: proposal,
                        preserved_conversation: preserved,
                    }));
                }
            }
        }
        Ok(checked)
    }

    /// Return the most recent interrupted provider switch conflict diagnostic
    /// recorded for `id`, if any (for UI inspection after a 409 Conflict).
    pub async fn last_switch_conflict(
        &self,
        id: &Id,
    ) -> Result<Option<switch_controls::ProviderSwitchConflict>> {
        let live = self.live(id).await?;
        let conflict = live.lock().last_switch_conflict.clone();
        Ok(conflict)
    }

    /// Read-only preflight check evaluating whether switching `id` according to
    /// `req` satisfies every required control. Never mutates session state.
    pub async fn evaluate_provider_switch(
        &self,
        id: &Id,
        req: &RuntimePromptReq,
    ) -> Result<switch_controls::ProviderSwitchCheck> {
        let live = self.live(id).await?;
        let Some(sw) = self.provider_switch(&live, req)? else {
            let from = live.lock().session.provider_slug().to_string();
            return Ok(switch_controls::ProviderSwitchCheck::Compatible {
                from_provider: from.clone(),
                to_provider: from,
                checked_requirements: Vec::new(),
            });
        };
        let from = live.lock().session.provider_slug().to_string();
        match self.check_switch_controls(&live, &sw, req).await {
            Ok(checked_requirements) => Ok(switch_controls::ProviderSwitchCheck::Compatible {
                from_provider: from,
                to_provider: sw.slug,
                checked_requirements,
            }),
            Err(conflict) => Ok(switch_controls::ProviderSwitchCheck::Interrupted(conflict)),
        }
    }

    /// Attempt a provider switch prompt, returning the structured
    /// [`switch_controls::ProviderSwitchConflict`] if interrupted by unmet
    /// controls while leaving the source conversation untouched and resumable.
    pub async fn switch_provider_checked(
        &self,
        id: &Id,
        req: &RuntimePromptReq,
    ) -> Result<switch_controls::ProviderSwitchOutcome> {
        let live = self.live(id).await?;
        if let Some(sw) = self.provider_switch(&live, req)? {
            if let Err(conflict) = self.check_switch_controls(&live, &sw, req).await {
                live.lock().last_switch_conflict = Some((*conflict).clone());
                return Ok(switch_controls::ProviderSwitchOutcome::Interrupted(
                    conflict,
                ));
            }
        }
        match self.prompt_with(id, req).await {
            Ok(resp) => Ok(switch_controls::ProviderSwitchOutcome::Switched(resp)),
            Err(Error::Conflict(msg)) => {
                if let Some(conflict) = live.lock().last_switch_conflict.clone() {
                    Ok(switch_controls::ProviderSwitchOutcome::Interrupted(
                        Box::new(conflict),
                    ))
                } else {
                    Err(Error::Conflict(msg))
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Read-only preview of what a destination isolated account will receive in
    /// a handoff (OT-04.04, OT-04.05, OT-04.12, OT-04.13). Never mutates either
    /// account's history.
    pub async fn preview_account_handoff(
        &self,
        id: &Id,
        req: &handoff_transfer::AccountHandoffPreviewRequest,
    ) -> Result<handoff_transfer::AccountHandoffPreview> {
        let live = self.live(id).await?;
        let st = live.lock();
        let mut enriched = req.clone();
        if enriched.pinned_decisions.is_empty() {
            enriched.pinned_decisions =
                handoff::pinned_decisions_from_meta(st.session.meta.as_ref());
        }
        Ok(handoff_transfer::preview_account_handoff(
            st.proj.items.values(),
            st.proj.plans.values(),
            &enriched,
        ))
    }

    /// Export a session's conversation history with explicit account-change
    /// labels and per-account isolation attribution (OT-04.08).
    pub async fn export_session_history(
        &self,
        id: &Id,
        account_labels: &HashMap<String, String>,
    ) -> Result<handoff_transfer::ExportedConversationHistory> {
        let live = self.live(id).await?;
        let mut merged_labels = self.inner.governance.account_labels_map();
        for (k, v) in account_labels {
            merged_labels.insert(k.clone(), v.clone());
        }
        let st = live.lock();
        Ok(handoff_transfer::export_conversation_history(
            st.session.id.clone(),
            st.session.provider_slug(),
            st.session.account_id(),
            st.proj.items.values(),
            &merged_labels,
        ))
    }

    /// Trace a resumed session back through all prior account and provider
    /// changes (OT-04.24).
    pub async fn trace_session_account_lineage(
        &self,
        id: &Id,
        account_labels: &HashMap<String, String>,
    ) -> Result<handoff_transfer::AccountLineageTrace> {
        let live = self.live(id).await?;
        let mut merged_labels = self.inner.governance.account_labels_map();
        for (k, v) in account_labels {
            merged_labels.insert(k.clone(), v.clone());
        }
        let st = live.lock();
        Ok(handoff_transfer::trace_account_lineage(
            st.session.id.clone(),
            st.session.native_thread_id.clone(),
            st.session.provider_slug(),
            st.session.account_id(),
            st.session.model.as_deref(),
            st.proj.items.values(),
            &merged_labels,
        ))
    }

    /// Report the CLI executable actually selected by each registered adapter,
    /// using the SAME configured program, account, and path resolution as
    /// `prepare_runtime_spawn` (OT-04.19).
    pub fn report_adapter_executables(
        &self,
        search_paths: &[PathBuf],
    ) -> Vec<account_governance::AdapterExecutableReport> {
        let host_configured = self.inner.host.configured_adapter_programs();
        let gov_configured = self.inner.governance.configured_adapters();

        // Map default provider slugs whose program was explicitly configured in
        // ProviderRegistry or governance so built-in bare probes are replaced
        // by the actual configured executable.
        let mut override_by_slug: std::collections::HashMap<
            String,
            account_governance::ConfiguredAdapterEntry,
        > = std::collections::HashMap::new();
        for entry in host_configured {
            if entry.account_id.is_none() {
                override_by_slug.insert(entry.adapter_id.clone(), entry);
            }
        }
        for entry in &gov_configured {
            if entry.account_id.is_none() {
                override_by_slug.insert(entry.adapter_id.clone(), entry.clone());
            }
        }

        let mut reports = Vec::new();
        let mut covered_adapters = std::collections::HashSet::new();
        for provider in RuntimeProvider::ALL {
            let slug = provider.as_str().to_string();
            let configured_prog = override_by_slug
                .get(&slug)
                .and_then(|e| e.configured_program.as_deref());
            let mut report = account_governance::report_configured_adapter_executable(
                self.inner.drivers.as_ref(),
                provider,
                Some(&slug),
                None,
                configured_prog,
                search_paths,
            );
            if !self.inner.host.is_provider_enabled(&slug) {
                report.available = false;
                report.error = Some(format!("Provider '{slug}' is disabled in settings."));
            }
            covered_adapters.insert((slug, None::<String>));
            reports.push(report);
        }

        // Emit custom provider slugs from host ProviderRegistry (e.g. `claudework`)
        // and any per-account / governance-registered overrides.
        for (slug, entry) in override_by_slug {
            if covered_adapters.contains(&(slug.clone(), None)) {
                continue;
            }
            covered_adapters.insert((slug.clone(), None));
            reports.push(account_governance::report_configured_adapter_executable(
                self.inner.drivers.as_ref(),
                entry.provider,
                Some(&entry.adapter_id),
                entry.account_id.as_deref(),
                entry.configured_program.as_deref(),
                search_paths,
            ));
        }
        for custom in gov_configured {
            let key = (custom.adapter_id.clone(), custom.account_id.clone());
            if covered_adapters.contains(&key) {
                continue;
            }
            covered_adapters.insert(key);
            reports.push(account_governance::report_configured_adapter_executable(
                self.inner.drivers.as_ref(),
                custom.provider,
                Some(&custom.adapter_id),
                custom.account_id.as_deref(),
                custom.configured_program.as_deref(),
                search_paths,
            ));
        }
        reports
    }
}
