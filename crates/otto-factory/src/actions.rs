//! What a person does to an item: resolve a gate, control the run, steer the
//! lead, open the pull request, edit or archive it. Each calls the matching
//! otto-flows operation, records who did what in the item's log, then
//! resyncs the item (which bumps `rev` and tells viewers).

use otto_core::{Error, Result, domain::User};
use otto_flows::types::*;

use crate::machine::Mark;
use crate::service::Factory;
use crate::store::{GateRow, ItemRow};
use crate::types::*;

fn run_of(item: &ItemRow) -> Result<&str> {
    item.flow_run_id
        .as_deref()
        .ok_or_else(|| Error::Conflict("the item has not started".into()))
}

fn control_req(action: ControlAction, reason: Option<String>) -> ControlFlowReq {
    ControlFlowReq {
        action,
        step_key: None,
        reason,
        adopt_reply: false,
    }
}

impl Factory {
    /// Resolve open gate `gate_id` with one of its actions. 409 when the gate
    /// is already closed, 400 for an action it does not offer.
    pub async fn resolve_gate(
        &self,
        item: &ItemRow,
        user: &User,
        gate_id: &str,
        req: ResolveGateReq,
    ) -> Result<()> {
        let GateRow { gate, .. } = (self.store.gates(&item.id).await?.into_iter())
            .find(|g| g.gate.id == gate_id)
            .ok_or_else(|| Error::NotFound("gate".into()))?;
        if gate.status != GateStatus::Open {
            return Err(Error::Conflict("the gate is already closed".into()));
        }
        let action = (gate.actions.iter())
            .find(|a| a.id == req.action)
            .ok_or_else(|| Error::Invalid(format!("the gate offers no action '{}'", req.action)))?
            .clone();
        let text = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let (answer, note) = (text(&req.answer), text(&req.note));
        if action.needs_answer && answer.is_none() && note.is_none() {
            return Err(Error::Invalid("this action needs an answer".into()));
        }
        let name = self.name_of(&user.id).await;
        let by = name.clone().unwrap_or_else(|| user.id.clone());
        let resolution = match answer.as_ref().or(note.as_ref()) {
            Some(text) => format!("{}: {}", action.label, crate::honest::clip(text, 400)),
            None => action.label.clone(),
        };
        // Claim the gate BEFORE its effect: of two concurrent resolves (two
        // tabs, two people) only one runs the effect (one fix direction, one
        // resume); the other gets 409. A failed effect reopens the gate.
        if !(self.store)
            .close_gate(&gate.id, GateStatus::Resolved, Some(&by), &resolution)
            .await?
        {
            return Err(Error::Conflict("the gate is already closed".into()));
        }
        if let Err(error) = self
            .gate_effect(item, user, &gate, &action, answer, note)
            .await
        {
            if let Err(e) = self.store.reopen_gate(&gate.id).await {
                tracing::warn!(gate = %gate.id, error = %e, "reopening a Factory gate");
            }
            return Err(error);
        }
        let text = format!("{} → {resolution}", gate.title);
        (self.store)
            .log(&item.id, "you", name.as_deref(), &text, Some(gate.stage))
            .await?;
        self.sync(&item.id).await?;
        Ok(())
    }

    /// What a gate's action does, once the gate is claimed.
    async fn gate_effect(
        &self,
        item: &ItemRow,
        user: &User,
        gate: &FactoryGate,
        action: &GateAction,
        answer: Option<String>,
        note: Option<String>,
    ) -> Result<()> {
        let flows = self.flows().clone();
        let ref_id = gate
            .reference
            .as_ref()
            .map(|r| r.id.clone())
            .unwrap_or_default();
        let answer_q = |answer: String, dismiss: bool| AnswerFlowQuestionReq { answer, dismiss };
        match (gate.kind, action.id.as_str()) {
            (GateKind::Question, a) if a.starts_with("option:") => {
                let run = run_of(item)?;
                let label = action.label.clone();
                flows
                    .answer(run, &ref_id, &user.id, answer_q(label, false))
                    .await?;
            }
            (GateKind::Question, "answer") => {
                let run = run_of(item)?;
                let text = answer.clone().or(note.clone()).unwrap_or_default();
                flows
                    .answer(run, &ref_id, &user.id, answer_q(text, false))
                    .await?;
            }
            (GateKind::Question, "skip") => {
                let run = run_of(item)?;
                flows
                    .answer(run, &ref_id, &user.id, answer_q(String::new(), true))
                    .await?;
            }
            (GateKind::ApprovePlan, "approve" | "change") => {
                let run = run_of(item)?;
                if action.id == "change" {
                    let message = answer.clone().or(note.clone()).unwrap_or_default();
                    let direct = DirectFlowReq {
                        message,
                        rethink: false,
                    };
                    flows.direct(run, &user.id, direct).await?;
                }
                flows
                    .answer(run, &ref_id, &user.id, answer_q("Continue".into(), false))
                    .await?;
            }
            (GateKind::Finding, "fix") => {
                let run = run_of(item)?;
                let snap = flows.snapshot(run).await?;
                let f = (snap.findings.iter()).find(|f| f.id == ref_id);
                let message = match f {
                    Some(f) => format!(
                        "Fix this verified review finding, then re-run the checks: {} ({}:{}) — {}",
                        f.title,
                        f.file_path,
                        f.line_start.unwrap_or(0),
                        f.claim
                    ),
                    None => return Err(Error::NotFound("finding".into())),
                };
                let message = crate::honest::clip(&message, 1_900);
                flows
                    .direct(
                        run,
                        &user.id,
                        DirectFlowReq {
                            message,
                            rethink: false,
                        },
                    )
                    .await?;
            }
            (GateKind::Finding, "accept") => {
                (self.store)
                    .set_mark(&item.id, &ref_id, Mark::Accepted, note.as_deref(), &user.id)
                    .await?;
            }
            (GateKind::Finding, "dismiss") => {
                (self.store)
                    .set_mark(
                        &item.id,
                        &ref_id,
                        Mark::Dismissed,
                        note.as_deref(),
                        &user.id,
                    )
                    .await?;
                // Tell the open run too; a settled run keeps its record.
                if let Some(run) = &item.flow_run_id {
                    let refute = UpdateFlowFindingReq {
                        status: FindingStatus::Refuted,
                        verifier_note: Some(Some("Dismissed by a person in Factory".into())),
                        assigned_task_id: None,
                        duplicate_of: None,
                    };
                    let _ = flows.update_finding(run, &ref_id, refute).await;
                }
            }
            (GateKind::CheckDecision, a @ ("fix" | "skip" | "not_relevant")) => {
                let run = run_of(item)?;
                let decision = match a {
                    "fix" => CheckDecisionKind::Fix,
                    "skip" => CheckDecisionKind::Skip,
                    _ => CheckDecisionKind::NotRelevant,
                };
                let update = UpdateFlowCheckReq {
                    decision: Some(decision),
                    note: note.clone().or(answer.clone()),
                    ..UpdateFlowCheckReq::default()
                };
                flows.update_check(run, &ref_id, &user.id, update).await?;
            }
            (GateKind::Resume | GateKind::Limit, "resume") | (GateKind::Conflict, "retry") => {
                self.resume_run(item).await?;
            }
            (_, "stop") => {
                let run = run_of(item)?;
                flows
                    .control(run, control_req(ControlAction::Cancel, note.clone()))
                    .await?;
            }
            (GateKind::OpenPr, "open_pr") => {
                return Err(Error::Invalid(
                    "open the preview (GET …/pull-request/preview) and confirm with POST …/pull-request"
                        .into(),
                ));
            }
            (GateKind::OpenPr, "finish") => {
                self.store.finish_without_pr(&item.id).await?;
            }
            (_, other) => return Err(Error::Invalid(format!("unsupported action '{other}'"))),
        }
        Ok(())
    }

    /// Resume, with the thread-flows route's guard: the run's folder must
    /// still be inside the workspace.
    async fn resume_run(&self, item: &ItemRow) -> Result<()> {
        let run = run_of(item)?;
        let flows = self.flows().clone();
        let snap = flows.snapshot(run).await?;
        let cwd =
            otto_flows::factory_hooks::checkout_scope(&flows, &item.workspace_id, &snap.run.cwd)
                .await?;
        if cwd != snap.run.cwd {
            return Err(Error::Conflict(
                "the flow directory changed since it was selected".into(),
            ));
        }
        flows
            .control(run, control_req(ControlAction::Resume, None))
            .await?;
        Ok(())
    }

    pub async fn control(
        &self,
        item: &ItemRow,
        user: &User,
        person: bool,
        req: ControlReq,
    ) -> Result<()> {
        let name = self.name_of(&user.id).await;
        let verb = match req.action {
            ControlVerb::Pause => "Paused",
            ControlVerb::Resume => "Resumed",
            ControlVerb::Stop => "Stopped",
            ControlVerb::Retry => "Retried",
        };
        match (&item.flow_run_id, req.action) {
            (None, ControlVerb::Resume | ControlVerb::Retry) => {
                if item.state != FactoryState::Queued {
                    return Err(Error::Conflict(format!(
                        "a {} item does not start",
                        item.state.as_str()
                    )));
                }
                self.store
                    .log(&item.id, "you", name.as_deref(), "Started", None)
                    .await?;
                return self.start(&item.id, user, person).await;
            }
            (None, ControlVerb::Stop) => {
                if item.state.finished() {
                    return Err(Error::Conflict("the item already finished".into()));
                }
                (self.store)
                    .settle_without_run(&item.id, FactoryState::Stopped, None)
                    .await?;
            }
            (None, ControlVerb::Pause) => {
                return Err(Error::Conflict("the item has not started".into()));
            }
            (Some(run), ControlVerb::Pause) => {
                self.flows()
                    .control(run, control_req(ControlAction::Pause, req.reason.clone()))
                    .await?;
            }
            (Some(_), ControlVerb::Resume | ControlVerb::Retry) => self.resume_run(item).await?,
            (Some(run), ControlVerb::Stop) => {
                self.flows()
                    .control(run, control_req(ControlAction::Cancel, req.reason.clone()))
                    .await?;
            }
        }
        let text = match req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            Some(r) => format!("{verb}: {}", crate::honest::clip(r, 400)),
            None => verb.to_string(),
        };
        self.store
            .log(&item.id, "you", name.as_deref(), &text, None)
            .await?;
        self.sync(&item.id).await?;
        Ok(())
    }

    pub async fn directions(&self, item: &ItemRow, user: &User, req: DirectionsReq) -> Result<()> {
        let run = run_of(item)?;
        let message = req.message.clone();
        let direct = DirectFlowReq {
            message: req.message,
            rethink: req.rethink,
        };
        self.flows().direct(run, &user.id, direct).await?;
        let name = self.name_of(&user.id).await;
        let text = format!("Direction: {}", crate::honest::clip(message.trim(), 400));
        self.store
            .log(&item.id, "you", name.as_deref(), &text, None)
            .await?;
        self.sync(&item.id).await?;
        Ok(())
    }

    pub async fn patch(&self, item: &ItemRow, req: PatchFactoryItemReq) -> Result<()> {
        if req.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(Error::Invalid("the title cannot be empty".into()));
        }
        let req = PatchFactoryItemReq {
            title: req.title.map(|t| crate::honest::clip(t.trim(), 200)),
            ..req
        };
        self.store.patch(&item.id, &req).await?;
        self.sync(&item.id).await?;
        Ok(())
    }

    /// Archive a finished item; its run, branch and PR stay untouched.
    pub async fn delete(&self, item: &ItemRow) -> Result<()> {
        if !item.state.finished() {
            return Err(Error::Conflict(
                "only a done, stopped or failed item can be deleted; stop it first".into(),
            ));
        }
        let rev = self.store.archive(&item.id).await?;
        self.emit_deleted(item, rev);
        Ok(())
    }
}
