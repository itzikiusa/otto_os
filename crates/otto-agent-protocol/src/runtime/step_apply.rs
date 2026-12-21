//! Driver step application: translating [`DriverEvent`]s into runtime events
//! and projection updates, flushing stdin writes/signals, and committing staged
//! turn context once writes succeed.

use std::time::Instant;

use chrono::Utc;
use otto_core::agent_runtime::{
    CancelReason, PlanArtifact, ProviderSessionStatus, ProviderThread, ResponseCapability,
    RuntimeEventBody, RuntimeRequest, RuntimeRequestStatus, TurnItemKind, TurnItemStatus,
    TurnTerminalStatus, TurnTokenUsage,
};

use crate::driver::{item, ChildSignal, DriverEvent, DriverStep};

use super::persister::PersistOp;
use super::{
    adopt_title, apply_text_delta, client_calls, coalesce_command_output, current_status, emit,
    finish_turn, has_pending, held_proc, open_agent_turn, probe_title, provider_lists,
    provider_negotiation, reopen, resolve_request, retire, selection, set_session_status,
    settled_status, steer, task_stop, upsert_item, Inner, Live, State,
};

fn step_forces_checkpoint(step: &DriverStep) -> bool {
    step.signal.is_some()
        // A final control acknowledgement can release the only copy of
        // a pending prompt. Persist that transition before any reply.
        || step.dispatch_turn.is_some()
        || step.events.iter().any(|ev| {
            matches!(
                ev,
                DriverEvent::Ready { .. }
                    | DriverEvent::TurnStarted { .. }
                    | DriverEvent::Request { .. }
                    | DriverEvent::Question { .. }
                    | DriverEvent::RequestClosed { .. }
                    | DriverEvent::Terminal { .. }
                    | DriverEvent::Fatal(_)
            )
        })
}

/// Apply a driver step: events, then stdin writes, then the signal.
pub(super) fn apply_step(inner: &Inner, live: &Live, st: &mut State, step: DriverStep) {
    apply_step_opts(inner, live, st, step, false, true);
}

pub(in crate::runtime) fn apply_step_opts(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    step: DriverStep,
    force_checkpoint: bool,
    sync_checkpoint: bool,
) {
    let advances_provider_clock = force_checkpoint
        || step.dispatch_turn.is_some()
        || step.events.iter().any(|ev| match ev {
            DriverEvent::TurnItem(i) => !i.id.ends_with(crate::driver::RETRY_NOTICE_SUFFIX),
            // Reading the existing buffer is a poll. The actual command
            // output reaches us separately through client_calls::deliver.
            DriverEvent::ClientCall {
                op: crate::driver::ClientOp::TerminalOutput { .. },
                ..
            } => false,
            _ => true,
        });
    apply_step_with_activity(
        inner,
        live,
        st,
        step,
        force_checkpoint,
        sync_checkpoint,
        advances_provider_clock,
    );
}

pub(super) fn provider_ready(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    native_thread_id: Option<String>,
    model: Option<String>,
) {
    if st
        .proc
        .as_mut()
        .is_some_and(|p| std::mem::take(&mut p.recovering))
    {
        reopen::record_recovery(inner, live, st, model.as_deref());
        if native_thread_id.is_none() {
            st.session.native_thread_id = None;
            let _ = live.persist.send(PersistOp::ClearNativeThreadId);
        }
    }
    if let Some(native) = native_thread_id {
        if st.session.native_thread_id.as_deref() != Some(native.as_str()) {
            st.session.native_thread_id = Some(native.clone());
            if !st.fresh_starting {
                let _ = live.persist.send(PersistOp::NativeThreadId(native));
            }
        }
    }
    if model.is_some() && (st.session.model.is_none() || st.model_from_provider) {
        st.session.model = model.clone();
        st.model_from_provider = true;
        // A fast first prompt may have been admitted while the CLI was
        // still discovering its default. Fill this turn's record as well.
        if let Some(mut turn) = st
            .turn
            .as_ref()
            .and_then(|t| st.proj.turns.get(&t.id))
            .filter(|turn| turn.model.is_none())
            .cloned()
        {
            turn.model = model;
            emit(
                inner,
                live,
                st,
                RuntimeEventBody::ProviderTurnUpdated {
                    provider_turn: turn,
                },
            );
        }
    }
    // What the agent reported it takes in its handshake.
    if let Some(p) = st.proc.as_mut() {
        p.handshake_pending = false;
        st.session.capabilities = p.driver.capabilities();
        if p.driver.confirms_effort() {
            selection::reconcile_effort(inner, live, st);
        }
    }
    // A failed resume can fall back to a brand new native thread.
    let previous = st
        .proj
        .thread
        .as_ref()
        .filter(|t| t.native_thread_id == st.session.native_thread_id);
    let provider_thread = ProviderThread {
        native_thread_id: st.session.native_thread_id.clone(),
        goal: previous.and_then(|t| t.goal.clone()),
        context_usage: previous.and_then(|t| t.context_usage.clone()),
        updated_at: Utc::now(),
    };
    emit(
        inner,
        live,
        st,
        RuntimeEventBody::ProviderThreadUpdated { provider_thread },
    );
    let status = if st.turn.is_some() {
        ProviderSessionStatus::Running
    } else {
        ProviderSessionStatus::Ready
    };
    set_session_status(inner, live, st, status, None);
}

/// Record the first useful output latency for the active turn keyed by
/// provider and isolated account (OT-04.23).
fn record_first_useful_sample(inner: &Inner, st: &mut State) {
    let Some(active) = st.turn.as_mut() else {
        return;
    };
    if active.first_useful_recorded {
        return;
    }
    active.first_useful_recorded = true;
    let elapsed_ms = active.started_at.elapsed().as_millis() as u64;
    inner
        .governance
        .record_latency_sample(provider_negotiation::FirstUsefulResponseSample {
            provider: st.session.provider_slug().to_string(),
            account_id: st.session.account_id().map(str::to_string),
            model: st.session.model.clone(),
            ttfr_ms: elapsed_ms,
            outcome: provider_negotiation::ResponseSampleOutcome::Useful,
            recorded_at_ms: Utc::now().timestamp_millis(),
        });
}

pub(super) fn scope_request_id(st: &State, native: &str) -> String {
    st.proc
        .as_ref()
        .map(|p| p.request_ids.scoped(native))
        .unwrap_or_else(|| native.to_string())
}

pub(super) fn apply_step_with_activity(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    step: DriverStep,
    force_checkpoint: bool,
    sync_checkpoint: bool,
    advances_provider_clock: bool,
) {
    let force = force_checkpoint || step_forces_checkpoint(&step);
    // Input admission and provider events start work intervals. Synthetic
    // projection updates and retry notices leave the provider clock alone.
    if advances_provider_clock {
        st.last_activity = Instant::now();
        live.deadline_changed.notify_waiters();
    }
    for ev in step.events {
        apply_driver_event(inner, live, st, ev);
    }
    flush_step_writes(
        inner,
        live,
        st,
        step.writes,
        step.signal,
        step.dispatch_turn,
    );
    if sync_checkpoint {
        held_proc::sync_holder_checkpoint(st, force);
    }
}

fn apply_driver_event(inner: &Inner, live: &Live, st: &mut State, ev: DriverEvent) {
    match ev {
        DriverEvent::Ready {
            native_thread_id,
            model,
        } => {
            provider_ready(inner, live, st, native_thread_id, model);
        }
        DriverEvent::CapabilitiesChanged => {
            if let Some(proc) = st.proc.as_ref() {
                st.session.capabilities = proc.driver.capabilities();
                selection::reconcile_effort(inner, live, st);
                let (status, last_error) = current_status(st);
                set_session_status(inner, live, st, status, last_error);
            }
        }
        DriverEvent::EffortApplied {
            turn_id,
            level,
            latest,
        } => {
            selection::confirm_effort(inner, live, st, &turn_id, level, latest);
        }
        DriverEvent::ModelApplied { turn_id, model } => {
            selection::confirm_model(inner, live, st, &turn_id, model);
        }
        DriverEvent::ModelNotApplied => selection::rollback_model(inner, live, st),
        DriverEvent::Interjection { item_id, status } => {
            steer::settle_delivery(inner, live, st, &item_id, status);
        }
        DriverEvent::TurnItem(mut item) => {
            if item.turn_id.is_none() {
                item.turn_id = st.turn.as_ref().map(|t| t.id.clone());
            }
            // OT-04.23: Record first useful response delay when the first
            // assistant output or actionable tool item arrives on a turn.
            let is_useful = matches!(
                &item.kind,
                TurnItemKind::AssistantMessage { text, .. } if !text.trim().is_empty()
            ) || matches!(
                &item.kind,
                TurnItemKind::CommandExecution { .. }
                    | TurnItemKind::FileChange { .. }
                    | TurnItemKind::DynamicTool { .. }
                    | TurnItemKind::Subagent { .. }
            );
            if is_useful {
                record_first_useful_sample(inner, st);
            }
            upsert_item(inner, live, st, item);
        }
        DriverEvent::TextDelta {
            item_id,
            message_id,
            reasoning,
            delta,
            started_at,
        } => {
            if !reasoning && !delta.is_empty() {
                record_first_useful_sample(inner, st);
            }
            apply_text_delta(
                inner, live, st, item_id, message_id, reasoning, delta, started_at,
            );
        }
        DriverEvent::Plan { steps, explanation } => {
            let turn_id = st.turn.as_ref().map(|t| t.id.clone());
            let id = format!("{}:plan", turn_id.as_deref().unwrap_or_default());
            let plan = PlanArtifact {
                id: id.clone(),
                turn_id: turn_id.clone(),
                steps: steps.clone(),
                explanation: explanation.clone(),
            };
            emit(inner, live, st, RuntimeEventBody::PlanUpdated { plan });
            let mut todo = item(
                id.clone(),
                TurnItemStatus::Running,
                None,
                TurnItemKind::TodoList {
                    plan_id: id,
                    steps,
                    explanation,
                },
            );
            todo.turn_id = turn_id;
            upsert_item(inner, live, st, todo);
        }
        DriverEvent::ClientCall { id, op } => client_calls::start(inner, st, id, op),
        DriverEvent::AgentSettings { model, access } => {
            selection::follow_agent(inner, live, st, model, access)
        }
        DriverEvent::CommandOutput { item_id, chunk } => {
            coalesce_command_output(inner, live, st, item_id, chunk);
        }
        ev @ (DriverEvent::Request { .. }
        | DriverEvent::Question { .. }
        | DriverEvent::RequestClosed { .. }) => apply_request_event(inner, live, st, ev),
        DriverEvent::Usage(usage) => apply_usage_event(inner, live, st, usage),
        DriverEvent::TurnCost(cost) => apply_turn_cost_event(inner, live, st, cost),
        DriverEvent::Commands(list) => {
            let commands = provider_lists::bounded_commands(list);
            if commands != st.proj.commands {
                emit(
                    inner,
                    live,
                    st,
                    RuntimeEventBody::CommandsUpdated { commands },
                );
            }
        }
        DriverEvent::Title(title) => adopt_title(inner, live, st, &title),
        DriverEvent::McpServers { servers, spawn } => {
            provider_lists::on_mcp(inner, live, st, servers, spawn)
        }
        DriverEvent::Goal(goal) => {
            if let Some(thread) = st.proj.thread.as_ref().filter(|t| t.goal != goal) {
                let provider_thread = ProviderThread {
                    goal,
                    updated_at: Utc::now(),
                    ..thread.clone()
                };
                emit(
                    inner,
                    live,
                    st,
                    RuntimeEventBody::ProviderThreadUpdated { provider_thread },
                );
            }
        }
        DriverEvent::ContextUsage(usage) => super::context_usage::update(inner, live, st, usage),
        DriverEvent::TurnStarted { turn_id } => open_agent_turn(inner, live, st, turn_id),
        DriverEvent::BackgroundTasks(tasks) => {
            let tasks = task_stop::carry_marks(&st.session.background_tasks, tasks);
            if st.session.background_tasks != tasks {
                // The idle release waits as long after background work as after a turn.
                st.session.last_active_at = Utc::now();
                st.background_ended_idle_at = (tasks.is_empty() && st.turn.is_none())
                    .then(Instant::now)
                    .or(st.background_ended_idle_at.filter(|_| tasks.is_empty()));
                st.session.background_tasks = tasks;
                let (status, last_error) = current_status(st);
                set_session_status(inner, live, st, status, last_error);
            }
        }
        DriverEvent::TaskStopAnswered { task_id, error } => {
            task_stop::on_answer(inner, live, st, task_id, error);
        }
        DriverEvent::Terminal {
            status,
            failure,
            reason,
        } => {
            let Some(active) = st.turn.as_ref() else {
                return;
            };
            // An interrupted turn the provider ends as failed is still
            // "interrupted" to the client (T3 Code's Codex adapter overrides
            // the terminal the same way).
            let status = if active.interrupting && status == TurnTerminalStatus::Failed {
                TurnTerminalStatus::Interrupted
            } else {
                status
            };
            finish_turn(inner, live, st, status, failure, reason);
            if !st.proc.as_ref().is_some_and(|p| p.driver.retrying_model()) {
                st.switch_from = None;
            }
            if st.session.title_auto {
                if let Some(path) = st.proc.as_ref().and_then(|p| p.driver.title_transcript()) {
                    probe_title(inner, &st.session.id, path);
                }
            }
        }
        DriverEvent::Fatal(failure) => {
            if st.turn.is_some() {
                finish_turn(
                    inner,
                    live,
                    st,
                    TurnTerminalStatus::Failed,
                    Some(failure.clone()),
                    None,
                );
            }
            if selection::drop_proc(inner, live, st, inner.config.close_grace) {
                if let Some(me) = inner.me.upgrade() {
                    retire(&me, &st.session);
                }
            }
            set_session_status(
                inner,
                live,
                st,
                ProviderSessionStatus::Stopped,
                Some(failure.message),
            );
        }
        DriverEvent::Error(failure) => selection::on_error(inner, live, st, failure),
    }
}

fn apply_request_event(inner: &Inner, live: &Live, st: &mut State, ev: DriverEvent) {
    match ev {
        DriverEvent::Request {
            id,
            kind,
            title,
            prompt,
            reason,
            options,
            tool_item_id,
        } => {
            let id = scope_request_id(st, &id);
            let turn_id = st.turn.as_ref().map(|t| t.id.clone());
            let request = RuntimeRequest {
                id: id.clone(),
                turn_id: turn_id.clone(),
                kind,
                status: RuntimeRequestStatus::Pending,
                response_capability: ResponseCapability::Live,
                created_at: Utc::now(),
                resolved_at: None,
                decision: None,
                cancel_reason: None,
                questions: vec![],
                question_title: None,
                answers: None,
                for_person: false,
                resolved_by: None,
            };
            let mut item = item(
                format!("{}:approval:{id}", turn_id.as_deref().unwrap_or_default()),
                TurnItemStatus::Waiting,
                title.clone(),
                TurnItemKind::ApprovalRequest {
                    request_id: id,
                    request_kind: kind,
                    prompt: prompt.or(title),
                    reason,
                    options,
                    tool_item_id,
                    cancel_reason: None,
                },
            );
            item.turn_id = turn_id;
            emit(
                inner,
                live,
                st,
                RuntimeEventBody::RuntimeRequestUpdated {
                    runtime_request: request,
                },
            );
            upsert_item(inner, live, st, item);
            set_session_status(inner, live, st, ProviderSessionStatus::Waiting, None);
        }
        DriverEvent::Question {
            id,
            title,
            questions,
            tool_item_id: _,
            for_person,
        } => {
            let id = scope_request_id(st, &id);
            let turn_id = st.turn.as_ref().map(|t| t.id.clone());
            let request = RuntimeRequest {
                id,
                turn_id,
                kind: otto_core::agent_runtime::RequestKind::Question,
                status: RuntimeRequestStatus::Pending,
                response_capability: ResponseCapability::Live,
                created_at: Utc::now(),
                resolved_at: None,
                decision: None,
                cancel_reason: None,
                questions,
                question_title: title,
                answers: None,
                for_person,
                resolved_by: None,
            };
            emit(
                inner,
                live,
                st,
                RuntimeEventBody::RuntimeRequestUpdated {
                    runtime_request: request,
                },
            );
            set_session_status(inner, live, st, ProviderSessionStatus::Waiting, None);
        }
        DriverEvent::RequestClosed { request_id, status } => {
            let request_id = scope_request_id(st, &request_id);
            let open = st
                .proj
                .requests
                .get(&request_id)
                .is_some_and(|r| r.status == RuntimeRequestStatus::Pending);
            if open {
                let reason =
                    (status == RuntimeRequestStatus::Cancelled).then_some(CancelReason::Agent);
                resolve_request(inner, live, st, &request_id, status, None, reason);
                if !has_pending(st) {
                    let next = settled_status(st);
                    set_session_status(inner, live, st, next, None);
                }
            }
        }
        _ => {}
    }
}

fn apply_usage_event(inner: &Inner, live: &Live, st: &mut State, usage: TurnTokenUsage) {
    let turn = st
        .turn
        .as_ref()
        .and_then(|t| st.proj.turns.get(&t.id))
        .cloned();
    if let Some(mut turn) = turn {
        let cost = usage
            .cost_usd
            .or_else(|| turn.turn_token_usage.as_ref().and_then(|u| u.cost_usd));
        turn.turn_token_usage = Some(TurnTokenUsage {
            cost_usd: cost,
            ..usage
        });
        emit(
            inner,
            live,
            st,
            RuntimeEventBody::ProviderTurnUpdated {
                provider_turn: turn,
            },
        );
    }
}

fn apply_turn_cost_event(inner: &Inner, live: &Live, st: &mut State, cost: f64) {
    let turn = st
        .turn
        .as_ref()
        .and_then(|t| st.proj.turns.get(&t.id))
        .cloned();
    if let Some(mut turn) = turn.filter(|_| cost.is_finite() && cost >= 0.0) {
        let mut usage = turn
            .turn_token_usage
            .take()
            .unwrap_or_else(|| TurnTokenUsage {
                unreported: TurnTokenUsage::missing_counts(None, None),
                ..Default::default()
            });
        usage.cost_usd = Some(cost);
        turn.turn_token_usage = Some(usage);
        emit(
            inner,
            live,
            st,
            RuntimeEventBody::ProviderTurnUpdated {
                provider_turn: turn,
            },
        );
    }
}

fn flush_step_writes(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    writes: Vec<String>,
    signal: Option<ChildSignal>,
    dispatch_turn: Option<String>,
) {
    let Some(p) = st.proc.as_ref() else {
        return;
    };
    let mut accepted = !writes.is_empty();
    for line in writes {
        accepted &= p.send_stdin(line);
    }
    if signal == Some(ChildSignal::Interrupt) {
        p.interrupt_process_group();
    }
    let dispatched_turn = dispatch_turn.filter(|id| st.turn.as_ref().is_some_and(|t| t.id == *id));
    if let Some(ref turn) = dispatched_turn {
        let status = if accepted {
            TurnItemStatus::Completed
        } else {
            TurnItemStatus::Interrupted
        };
        steer::settle_delivery(inner, live, st, &format!("{turn}:user"), status);
    }
    // OT-07.02 & OT-07.15: Commit staged turn context ONLY when the driver's
    // writes actually succeeded (immediately for synchronous sends, or when
    // deferred `dispatch_turn` succeeds). Never commit on failed writes or
    // unconfirmed pending dispatches.
    if accepted {
        let active_turn_id = st.turn.as_ref().map(|t| t.id.clone());
        let should_commit = st.pending_context_commit.as_ref().is_some_and(|pc| {
            if pc.awaiting_dispatch {
                dispatched_turn.as_deref() == Some(pc.turn_id.as_str())
            } else {
                active_turn_id.as_deref() == Some(pc.turn_id.as_str())
            }
        });
        if should_commit {
            if let Some(pc) = st.pending_context_commit.take() {
                pc.hook.commit_turn(
                    &pc.session_id,
                    &pc.workspace_id,
                    pc.turn_number,
                    pc.delivery_token.as_deref(),
                    pc.omission_token.as_deref(),
                );
            }
        }
    } else if st.pending_context_commit.as_ref().is_some_and(|pc| {
        !pc.awaiting_dispatch || dispatched_turn.as_deref() == Some(pc.turn_id.as_str())
    }) {
        st.pending_context_commit = None;
    }
}
