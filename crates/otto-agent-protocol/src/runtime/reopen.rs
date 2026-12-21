//! Reviving a closed or dormant session (split out of runtime.rs).

use std::sync::Arc;

use chrono::Utc;
use otto_core::agent_runtime::{
    ContextHandoff, ProviderSessionStatus, RuntimeSession, RuntimeSessionStatus, TurnItemKind,
    TurnItemStatus,
};
use otto_core::{new_id, Error, Id, Result};

use super::{
    handoff, item, set_session_status, unattended, upsert_item, AgentRuntime, Inner, Live,
    PersistOp, State,
};

/// Refusal alone is not proof of loss. A locked transcript, expired login
/// or connection failure must leave the original native thread resumable.
fn conversation_missing(st: &State) -> bool {
    let Some(error) = st
        .proj
        .session
        .as_ref()
        .and_then(|s| s.last_error.as_deref())
    else {
        return false;
    };
    let e = error.to_ascii_lowercase();
    if ["auth", "login", "credential", "unauthorized", "forbidden"]
        .iter()
        .any(|s| e.contains(s))
    {
        return false;
    }
    [
        "no conversation found with session id",
        "no rollout found for thread id",
        "session not found",
        "no such session",
        "agent does not support session resume",
    ]
    .iter()
    .any(|m| e.contains(m))
        || st
            .session
            .native_thread_id
            .as_deref()
            .is_some_and(|id| e.contains(&format!("session {} not found", id.to_ascii_lowercase())))
}

pub(super) const RECOVERY_PREFIX: &str = "resume-recovery:";

/// The replacement handshake succeeded. The same account will receive a
/// bounded history with its next normal prompt, even if Otto restarts first.
/// Keep the exact block in the timeline so the person can inspect it.
pub(super) fn record_recovery(inner: &Inner, live: &Live, st: &mut State, model: Option<&str>) {
    let provider = st.session.provider_slug();
    let name = if provider == st.session.provider.as_str() {
        crate::driver::provider_name(st.session.provider)
    } else {
        provider
    };
    let target_model = model.or(st.session.model.as_deref());
    let opts = super::fresh::handoff_options_for_state(
        st,
        provider,
        target_model,
        "",
        true,
        handoff::PinnedOverflowPolicy::TruncateWithStats,
        &super::SwitchTransferOptions::default(),
    );
    let plan = handoff::build_with_options(
        st.proj.items.values(),
        st.proj.plans.values(),
        provider,
        name,
        provider,
        &opts,
    );
    let block = plan.handoff;
    let report = plan.report;
    let account = st.session.account_id().map(str::to_string);
    let message = if block.text.is_empty() {
        "The earlier conversation could not be resumed. This agent started a new conversation."
            .to_string()
    } else if report.pinned_kept > 0 || report.pinned_omitted > 0 {
        let mut msg = format!(
            "The earlier conversation could not be resumed. Otto will include {} pinned decision(s) and {} recent turn(s) in the next message ({}/{} tokens).",
            report.pinned_kept,
            block.turns,
            report.total_tokens,
            report.allowance.handoff_tokens,
        );
        if report.pinned_omitted > 0 {
            use std::fmt::Write as _;
            let _ = write!(
                msg,
                " {} pinned decision(s) did not fit within the handoff allowance.",
                report.pinned_omitted
            );
        }
        msg.push_str(" Earlier images and tool output stay here.");
        msg
    } else {
        format!(
            "The earlier conversation could not be resumed. Otto will include {} recent turn(s) in the next message. Earlier images and tool output stay here.",
            block.turns
        )
    };
    let handoff = (!block.text.is_empty()).then(|| ContextHandoff {
        from_account_id: account.clone(),
        to_account_id: account,
        from_model: st.session.model.clone(),
        to_model: model
            .map(str::to_string)
            .or_else(|| st.session.model.clone()),
        ..block
    });
    upsert_item(
        inner,
        live,
        st,
        item(
            format!("{RECOVERY_PREFIX}{}", new_id()),
            TurnItemStatus::Completed,
            None,
            TurnItemKind::SessionBoundary { handoff },
        ),
    );
    upsert_item(
        inner,
        live,
        st,
        item(
            new_id(),
            TurnItemStatus::Completed,
            None,
            TurnItemKind::SystemNotice {
                message,
                task_settlement: None,
            },
        ),
    );
}

impl AgentRuntime {
    /// Retry a transient refusal once. Only confirmed loss can start a new
    /// native conversation. An engine thread always requires an exact resume.
    pub(super) async fn spawn_resuming(&self, live: &Arc<Live>) -> Result<()> {
        let (already, resume) = {
            let st = live.lock();
            (st.proc.is_some(), st.session.native_thread_id.is_some())
        };
        if !already {
            otto_core::heap(|| self.ensure_process(live)).await?;
        }
        if !resume {
            if already {
                self.card_swarm_members(live).await;
            }
            return Ok(());
        }
        self.finish_resume(live).await
    }

    /// The first launch already happened. A failed fast HTTP handshake
    /// leaves no process, so wait_started observes that refusal immediately.
    /// Run under the prompt lock so the retry cannot race a real send.
    async fn finish_resume(&self, live: &Arc<Live>) -> Result<()> {
        for attempt in 0..2 {
            if self.wait_started(live).await {
                if live
                    .lock()
                    .proc
                    .as_ref()
                    .is_some_and(|p| p.handshake_pending)
                {
                    return Err(Error::Invalid(
                        "The agent is still resuming this conversation. Retry in a moment.".into(),
                    ));
                }
                self.card_swarm_members(live).await;
                return Ok(());
            }
            if attempt == 1 || conversation_missing(&live.lock()) {
                break;
            }
            otto_core::heap(|| self.ensure_process(live)).await?;
        }
        {
            let st = live.lock();
            if otto_core::agent_runtime::is_engine_thread(st.session.meta.as_ref()) {
                return Err(Error::Invalid(unattended::RESUME_REFUSED.into()));
            }
            if !conversation_missing(&st) {
                let why = st
                    .proj
                    .session
                    .as_ref()
                    .and_then(|s| s.last_error.as_deref())
                    .unwrap_or("the agent stopped before it was ready");
                return Err(Error::Invalid(format!(
                    "Could not resume the conversation. {why}. Retry or start with fresh context."
                )));
            }
        }
        otto_core::heap(|| self.ensure_process_for(live, true)).await?;
        if !self.fresh_process_ready(live).await {
            return Err(super::fresh::not_started(&live.lock()));
        }
        Ok(())
    }

    /// Under prompt_lock, settle the previous close before competing with
    /// other peers for a slot. A refused reopen leaves the session closed.
    pub(super) async fn reserve_linked_reopen(&self, id: &Id, live: &Live) -> Result<()> {
        let parent = {
            let st = live.lock();
            if st.session.status != RuntimeSessionStatus::Closed {
                return Ok(());
            }
            st.session.parent_id.clone()
        };
        if let Some(parent) = parent {
            let cap = self.inner.host.max_linked_open().await;
            self.flush_result(id).await?;
            self.inner.repo.reopen_linked(id, &parent, cap).await?;
        }
        Ok(())
    }

    /// The linked reservation already persisted the open. A root keeps
    /// using its ordered persister so it never pays for a slot check.
    pub(super) fn mark_reopened(live: &Live, st: &mut super::State) {
        st.session.status = RuntimeSessionStatus::Dormant;
        if st.session.parent_id.is_none() {
            let _ = live.persist.send(PersistOp::Opened);
        }
    }

    /// Clear the legacy arm left by an older daemon before reopening.
    async fn prepare_reopen(&self, id: &Id, live: &Live) -> Result<()> {
        let armed = {
            let st = live.lock();
            st.session.status == RuntimeSessionStatus::Closed
                && super::usage_hook::resume_at::resume_at_of(&st.session).is_some()
        };
        if armed {
            self.set_resume_at(id, None).await?;
        }
        self.reserve_linked_reopen(id, live).await
    }

    /// Revive a closed or dormant session: it takes prompts again and its agent is
    /// respawned now, resuming the provider's own thread (`native_thread_id`).
    /// Confirmed loss starts a new conversation with a visible handoff.
    /// Other failures keep the original key. A live process is left alone.
    /// What waits in its queue (a child thread's reply) then goes out.
    pub async fn reopen(&self, id: &Id) -> Result<RuntimeSession> {
        let live = self.live(id).await?;
        let _prompt = live.prompt_lock.lock().await;
        self.prepare_reopen(id, &live).await?;
        {
            let mut st = live.lock();
            if st.session.status == RuntimeSessionStatus::Closed {
                Self::mark_reopened(&live, &mut st);
            } else if st.proc.is_some() {
                return Ok(st.session.clone());
            }
            // A revive is activity: the idle release must not stop it again.
            st.session.last_active_at = Utc::now();
        }
        self.flush(id).await;
        self.spawn_resuming(&live).await?;
        let (s, queued) = {
            let st = live.lock();
            (st.session.clone(), !st.proj.queue.is_empty())
        };
        // What waited for the person — a child thread's reply above all —
        // goes out now, oldest first (after this call: the drain takes the
        // prompt lock held here).
        if queued {
            self.kick_queue(id);
        }
        Ok(s)
    }

    /// A closed thread takes turns again — it becomes `dormant` — but no
    /// agent is spawned here: the next turn's spawn does that, with its
    /// pre-admitted place and (an engine thread) a strict resume.
    pub async fn reopen_dormant(&self, id: &Id) -> Result<RuntimeSession> {
        let live = self.live(id).await?;
        let _prompt = live.prompt_lock.lock().await;
        self.prepare_reopen(id, &live).await?;
        let s = {
            let mut st = live.lock();
            if st.session.status == RuntimeSessionStatus::Closed {
                Self::mark_reopened(&live, &mut st);
            }
            st.session.last_active_at = Utc::now();
            st.session.clone()
        };
        self.flush(id).await;
        Ok(s)
    }

    /// Low-latency HTTP reopen: validates & spawns the CLI process immediately
    /// (`< 30 ms`), returning the revived [`RuntimeSession`] without blocking
    /// the HTTP caller for up to `start_wait` (20 s) on MCP/CLI boot. A
    /// background task finishes the readiness check, fresh-thread fallback on
    /// refused resume, and queued reply delivery.
    pub async fn reopen_fast(&self, id: &Id) -> Result<RuntimeSession> {
        let live = self.live(id).await?;
        let (s, resume_key, epoch, need_bg_watch) = {
            let _prompt = live.prompt_lock.lock().await;
            self.prepare_reopen(id, &live).await?;
            {
                let mut st = live.lock();
                if st.session.status == RuntimeSessionStatus::Closed {
                    Self::mark_reopened(&live, &mut st);
                } else if st.proc.is_some() {
                    return Ok(st.session.clone());
                }
                st.session.last_active_at = Utc::now();
            }
            self.flush(id).await;
            self.ensure_process(&live).await?;
            let st = live.lock();
            let resume_key = st.session.native_thread_id.clone();
            let need_bg = resume_key.is_some() || !st.proj.queue.is_empty();
            (st.session.clone(), resume_key, st.epoch, need_bg)
        };
        if need_bg_watch {
            let rt = self.clone();
            let sid = id.clone();
            let live_bg = Arc::clone(&live);
            tokio::spawn(async move {
                let started = resume_key.is_none() || rt.wait_started(&live_bg).await;
                if started && resume_key.is_some() {
                    rt.card_swarm_members(&live_bg).await;
                }
                if !started {
                    let _prompt = live_bg.prompt_lock.lock().await;
                    let idle = {
                        let st = live_bg.lock();
                        st.proc.is_none()
                            && st.turn.is_none()
                            && st.starting == 0
                            // A send or fresh start may already have handled
                            // this refusal while we waited for the lock.
                            && st.epoch == epoch
                            && st.session.native_thread_id == resume_key
                            // Closed again meanwhile: it stays closed.
                            && st.session.status != RuntimeSessionStatus::Closed
                    };
                    if !idle {
                        return;
                    }
                    if let Err(e) = rt.finish_resume(&live_bg).await {
                        tracing::warn!(session = %sid, "background reopen_fast resume failed: {e}");
                        let mut st = live_bg.lock();
                        if st.proc.is_none() && st.turn.is_none() {
                            set_session_status(
                                &rt.inner,
                                &live_bg,
                                &mut st,
                                ProviderSessionStatus::Error,
                                Some(e.to_string()),
                            );
                        }
                        return;
                    }
                }
                let queued = {
                    let st = live_bg.lock();
                    !st.proj.queue.is_empty() && st.turn.is_none()
                };
                if queued {
                    rt.kick_queue(&sid);
                }
            });
        }
        Ok(s)
    }
}
