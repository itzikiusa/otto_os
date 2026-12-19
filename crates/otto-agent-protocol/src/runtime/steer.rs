use std::future::Future;
use std::pin::Pin;

use otto_core::agent_runtime::RuntimeProvider;

use crate::acp::AcpDriver;
use crate::process::StdinWrite;

use super::*;

impl AgentRuntime {
    /// Share the governed approval source with steering when the daemon's
    /// step runner watches MCP approvals for this runtime.
    pub fn set_mcp_approval_repo(&self, repo: otto_state::McpApprovalRepo) {
        let _ = self.inner.mcp_approvals.set(repo);
    }
}

pub(super) async fn steer_turn(
    inner: &Arc<Inner>,
    id: &Id,
    live: &Arc<Live>,
    req: &RuntimePromptReq,
    attachments: Vec<Attachment>,
) -> Result<Option<RuntimePromptResp>> {
    let provider = live.lock().session.provider;
    let agy = provider == RuntimeProvider::Agy;
    let acp_steer = matches!(provider, RuntimeProvider::Agy | RuntimeProvider::Grok);
    if acp_steer {
        if let Some(repo) = inner.mcp_approvals.get() {
            match repo.pending_for_session(id).await {
                Ok(pending) if pending.is_empty() => {}
                Ok(_) => return Ok(None),
                Err(error) => {
                    tracing::warn!(session = %id, %error, "governed MCP approval check failed");
                    return Ok(None);
                }
            }
        }
    }
    // The confirmation task keeps this lock if the caller drops its request.
    let guard = Arc::clone(&live.steer_lock).lock_owned().await;
    let (pending, receipt, rpc_id, epoch) = {
        let mut st = live.lock();
        let Some(turn) = st.turn.as_ref().filter(|turn| !turn.interrupting) else {
            return Ok(None);
        };
        // Claude's task notification opens a turn without a user prompt.
        // It can finish without reading stdin again. Keep the follow-up in
        // the durable queue instead of acknowledging a steer it may discard.
        if provider == RuntimeProvider::Claude && turn.origin == TurnOrigin::Agent {
            return Ok(None);
        }
        let turn_id = turn.id.clone();
        // Neither ACP steering wire format carries a changed effort. Wait
        // for the next prompt instead of recording a pick the agent missed.
        if acp_steer {
            let active_effort = st
                .proj
                .turns
                .get(&turn_id)
                .and_then(|turn| turn.effort.as_deref());
            if has_pending(&st)
                || req.effort.as_deref().is_some_and(|e| {
                    active_effort.is_none_or(|active| !active.eq_ignore_ascii_case(e))
                })
            {
                return Ok(None);
            }
        }
        let model_change = req
            .model
            .as_ref()
            .filter(|m| st.session.model.as_ref() != Some(*m))
            .cloned();
        let mode_change = req.access_mode.filter(|m| *m != st.session.access_mode);
        let Some(proc) = st.proc.as_mut() else {
            return Ok(None);
        };
        if model_change.is_some() && !proc.driver.steers_model_live()
            || mode_change.is_some_and(|m| !proc.driver.steers_access_live(m))
        {
            return Ok(None);
        }
        // Holders launched by an older daemon can still accept a queued prompt.
        if agy
            && matches!(&proc.transport, ProcTransport::Held { client, .. }
            if !client.supports_stdin_confirmation())
        {
            return Ok(None);
        }

        let before = acp_steer.then(|| proc.driver.snapshot_state());
        let Ok(mut step) = proc.driver.steer(req) else {
            return Ok(None);
        };
        // Virtual transports deliver straight to an in-memory agent.
        let confirm = agy
            && !matches!(
                &proc.transport,
                ProcTransport::Direct {
                    stdin: ProcessStdin::Virtual(_),
                    ..
                }
            );
        let confirmed_write = match send_steer(proc, std::mem::take(&mut step.writes), confirm) {
            Ok(write) => write,
            Err(()) => {
                if let Some(before) = before {
                    proc.driver.restore_state(&before).map_err(|error| {
                        Error::Internal(format!("could not roll back ACP steer: {error}"))
                    })?;
                }
                return Err(input_closed());
            }
        };
        let epoch = proc.epoch;
        let confirms_effort = proc.driver.confirms_effort();
        let mut user = item(
            step.pending_steer_id
                .clone()
                .unwrap_or_else(|| format!("{turn_id}:steer:{}", new_id())),
            if step.pending_steer_id.is_some() {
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
        user.turn_id = Some(turn_id.clone());
        let mut pending = SteerItem {
            user,
            turn_id,
            model_change,
            mode_change,
        };
        let Some((rpc_id, receipt)) = confirmed_write else {
            if let Some(item_id) = step.pending_steer_id.take() {
                watch_interjection(inner, live, item_id);
            }
            let response = pending.publish(inner, live, &mut st, (!confirms_effort).then_some(req));
            apply_step_opts(inner, live, &mut st, step, true, true);
            drop(st);
            super::admission::watch_dispatch(inner, live);
            return Ok(Some(response));
        };

        // The driver already split the stream. Close the preceding segment
        // and reserve the user's timeline slot while stdout can still race us.
        apply_step_with_activity(inner, live, &mut st, step, false, false, false);
        st.proj.next_item_ordinal += 1;
        pending.user.ordinal = st.proj.next_item_ordinal;
        (pending, receipt, rpc_id, epoch)
    };
    let inner = Arc::clone(inner);
    let live = Arc::clone(live);
    tokio::spawn(async move {
        let _guard = guard;
        let written = receipt.await;
        let mut st = live.lock();
        let proc = st.proc.as_mut().filter(|p| p.epoch == epoch);
        if !written {
            if let Some(proc) = proc {
                let step = AcpDriver::rollback_steer(proc.driver.as_mut(), rpc_id);
                apply_step_with_activity(&inner, &live, &mut st, step, true, true, false);
            }
            return Err(input_closed());
        }
        let still_running = proc.is_some()
            && st
                .turn
                .as_ref()
                .is_some_and(|turn| turn.id == pending.turn_id);
        let response = pending.publish(&inner, &live, &mut st, None);
        if still_running {
            apply_step_opts(&inner, &live, &mut st, DriverStep::default(), true, true);
        }
        Ok(Some(response))
    })
    .await
    .map_err(|error| Error::Internal(format!("steer confirmation failed: {error}")))?
}

type WriteReceipt = Pin<Box<dyn Future<Output = bool> + Send>>;

fn send_steer(
    proc: &Proc,
    writes: Vec<String>,
    confirm: bool,
) -> std::result::Result<Option<(u64, WriteReceipt)>, ()> {
    if !confirm {
        return writes
            .into_iter()
            .all(|line| proc.send_stdin(line))
            .then_some(None)
            .ok_or(());
    }
    // An ACP replacement steer sends exactly one session/prompt RPC.
    #[derive(serde::Deserialize)]
    struct RpcId {
        id: u64,
    }
    let [line]: [String; 1] = writes.try_into().map_err(|_| ())?;
    let rpc: RpcId = serde_json::from_str(&line).map_err(|_| ())?;
    confirm_stdin(proc, line)
        .map(|receipt| Some((rpc.id, receipt)))
        .ok_or(())
}

fn confirm_stdin(proc: &Proc, line: String) -> Option<WriteReceipt> {
    match &proc.transport {
        ProcTransport::Direct {
            stdin: ProcessStdin::Pipe(stdin),
            ..
        } => {
            let (reply, receipt) = oneshot::channel();
            stdin.send(StdinWrite::new(line, Some(reply))).ok()?;
            Some(Box::pin(async move { receipt.await.unwrap_or(false) }))
        }
        ProcTransport::Held { client, .. } => Some(Box::pin(client.send_stdin_confirmed(line)?)),
        ProcTransport::Direct {
            stdin: ProcessStdin::Virtual(_),
            ..
        } => None,
    }
}

fn input_closed() -> Error {
    Error::Conflict("the agent stopped accepting input".into())
}

struct SteerItem {
    user: TurnItem,
    turn_id: Id,
    model_change: Option<String>,
    mode_change: Option<otto_core::agent_runtime::RuntimeAccessMode>,
}

impl SteerItem {
    fn publish(
        self,
        inner: &Inner,
        live: &Live,
        st: &mut State,
        effort: Option<&RuntimePromptReq>,
    ) -> RuntimePromptResp {
        if let Some(m) = self.model_change {
            selection::set_model(inner, live, st, Some(m), true);
        }
        if let Some(m) = self.mode_change {
            selection::set_access(inner, live, st, m);
        }
        if let Some(req) = effort {
            selection::accept_effort(inner, live, st, req);
        }
        let (status, last_error) = current_status(st);
        set_session_status(inner, live, st, status, last_error);
        let pending_steer_id =
            (self.user.status == TurnItemStatus::Pending).then(|| self.user.id.clone());
        upsert_item(inner, live, st, self.user);
        st.session.last_active_at = Utc::now();
        RuntimePromptResp {
            turn_id: self.turn_id,
            sequence: st.session.last_sequence,
            queued_id: None,
            steered: pending_steer_id.is_none(),
            pending_steer_id,
        }
    }
}

fn watch_interjection(inner: &Arc<Inner>, live: &Arc<Live>, item_id: Id) {
    let inner = Arc::downgrade(inner);
    let live = Arc::downgrade(live);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let (Some(inner), Some(live)) = (inner.upgrade(), live.upgrade()) else {
            return;
        };
        let mut st = live.lock();
        settle_delivery(
            &inner,
            &live,
            &mut st,
            &item_id,
            TurnItemStatus::Interrupted,
        );
    });
}

pub(super) fn settle_delivery(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    item_id: &Id,
    status: TurnItemStatus,
) {
    let Some(mut user) = st
        .proj
        .items
        .get(item_id)
        .filter(|i| {
            matches!(i.kind, TurnItemKind::UserMessage { .. })
                && (i.status == TurnItemStatus::Pending
                    || (i.status == TurnItemStatus::Interrupted
                        && status != TurnItemStatus::Interrupted))
        })
        .cloned()
    else {
        return;
    };
    user.status = status;
    user.error = match status {
        TurnItemStatus::Failed => Some(format!(
            "{} declined this message.",
            crate::driver::provider_name(st.session.provider)
        )),
        TurnItemStatus::Interrupted => {
            Some("Delivery unconfirmed. Check the reply before resending.".into())
        }
        _ => None,
    };
    upsert_item(inner, live, st, user);
}
