//! What a person does to an item: resolve a gate, control the run, steer the
//! lead, open the pull request, edit or archive it. Each calls the matching
//! otto-flows operation, records who did what in the item's log, then
//! resyncs the item (which bumps `rev` and tells viewers).

use std::sync::Arc;

use otto_core::{Error, Result, domain::User};
use otto_flows::types::*;

use crate::machine::Mark;
use crate::place::Asker;
use crate::queue::links_of;
use crate::service::Factory;
use crate::store::{GateRow, ItemRow, Setup, StartAs};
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
        // Its own record says it, with the command; everybody who sees the
        // item reads this log, so not what the person wrote there.
        let private = matches!(gate.kind, GateKind::Permission | GateKind::Wait);
        if !private || action.id == "stop" {
            let said = if private { &action.label } else { &resolution };
            let text = format!("{} → {said}", gate.title);
            (self.store)
                .log(&item.id, "you", name.as_deref(), &text, Some(gate.stage))
                .await?;
        }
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
            (GateKind::Permission, a @ ("allow" | "deny" | "deny_note")) => {
                let run = run_of(item)?;
                let asks = flows.snapshot(run).await?.run;
                // As in the thread itself: its owner or a workspace admin.
                if !otto_flows::opens_threads(&**self.ctx.flows_ctx().roles(), user, &asks).await {
                    return Err(Error::Forbidden(
                        "only the person the run works for or a workspace admin can answer \
                         a permission request"
                            .into(),
                    ));
                }
                let said = answer.as_deref().or(note.as_deref());
                flows
                    .answer_permission(run, &ref_id, &user.id, a == "allow", said)
                    .await?;
            }
            (GateKind::Wait, a @ ("wait" | "look" | "again" | "again_how" | "without")) => {
                let run = run_of(item)?;
                let waits = flows.snapshot(run).await?.run;
                if !otto_flows::opens_threads(&**self.ctx.flows_ctx().roles(), user, &waits).await {
                    return Err(Error::Forbidden(
                        "only the person the run works for or a workspace admin can decide this"
                            .into(),
                    ));
                }
                let said = answer.or(note).unwrap_or_default();
                let (reason, how) = match a {
                    "again_how" => (String::new(), said),
                    _ => (said, String::new()),
                };
                let decided = AnswerFlowWaitReq {
                    word: match a {
                        "wait" => WaitWord::Wait,
                        "look" => WaitWord::Look,
                        "without" => WaitWord::Without,
                        _ => WaitWord::Again,
                    },
                    reason,
                    how,
                    look_again_minutes: None,
                };
                flows.decide_wait(run, &ref_id, &user.id, decided).await?;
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
                // On the finding itself, where the engine's own question
                // puts it too.
                flows
                    .accept_finding(run_of(item)?, &ref_id, &user.id)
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
                // The reason is on the run for everybody. What a person writes
                // about a command stays with the gate.
                let private = matches!(gate.kind, GateKind::Permission | GateKind::Wait);
                let reason = note.clone().filter(|_| !private);
                flows
                    .control(run, control_req(ControlAction::Cancel, reason))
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
    /// still be one it may work in.
    pub(crate) async fn resume_run(&self, item: &ItemRow) -> Result<()> {
        let run = run_of(item)?;
        let flows = self.flows().clone();
        let snap = flows.snapshot(run).await?;
        otto_flows::factory_hooks::resume_scope(&flows, &snap.run).await?;
        flows
            .control(run, control_req(ControlAction::Resume, None))
            .await?;
        Ok(())
    }

    pub async fn control(
        self: &Arc<Self>,
        item: &ItemRow,
        who: Asker<'_>,
        req: ControlReq,
    ) -> Result<()> {
        let name = self.name_of(&who.user.id).await;
        if let Some(run) = &item.flow_run_id
            && req.action != ControlVerb::StartOver
            && !self.store.run_exists(run).await?
        {
            // Settled when it was read: there is nothing left to stop.
            return match req.action {
                ControlVerb::Stop => Ok(()),
                _ => Err(Error::Conflict(
                    "its run was cleaned up; start the item over to do the work again".into(),
                )),
            };
        }
        let verb = match req.action {
            ControlVerb::Queue => "Put in the start queue",
            ControlVerb::RunNext => "Put first in the start queue",
            ControlVerb::Hold => "Held: out of the start queue",
            ControlVerb::Pause => "Paused",
            ControlVerb::Resume => "Resumed",
            ControlVerb::Stop => "Stopped",
            ControlVerb::Retry => "Retried",
            ControlVerb::StartOver => "Started over",
        };
        match (&item.flow_run_id, req.action) {
            (_, ControlVerb::StartOver) => {
                return self.start_over(item, who, name.as_deref()).await;
            }
            (None, ControlVerb::Hold) => {
                if item.held() {
                    return Ok(());
                }
                if !self.store.hold(&item.id).await? {
                    return Err(Error::Conflict(match item.state {
                        FactoryState::Queued => "the item is starting".into(),
                        state => format!("a {} item does not wait to start", state.as_str()),
                    }));
                }
                self.announce_queue(&item.workspace_id).await;
            }
            (
                None,
                ControlVerb::Resume
                | ControlVerb::Retry
                | ControlVerb::Queue
                | ControlVerb::RunNext,
            ) => {
                if item.starting_run_id.is_some() {
                    return Err(Error::Conflict("the item is starting".into()));
                }
                if !item.startable() {
                    return Err(Error::Conflict(format!(
                        "a {} item does not start",
                        item.state.as_str()
                    )));
                }
                // It starts for the person who says so now.
                let start_as = StartAs {
                    user: who.user.id.clone(),
                    person: who.person,
                    human: who.human,
                };
                if req.action == ControlVerb::Queue {
                    if !self.store.enqueue(&item.id, &start_as).await? {
                        return Err(Error::Conflict("the item already started".into()));
                    }
                    if !item.auto_start {
                        (self.store)
                            .log(&item.id, "you", name.as_deref(), verb, None)
                            .await?;
                    }
                    self.sync(&item.id).await?;
                    return self.pump(&item.workspace_id, Some(&item.id)).await;
                }
                if req.action == ControlVerb::RunNext {
                    if !self.store.put_first(&item.id, &start_as).await? {
                        return Err(Error::Conflict("the item already started".into()));
                    }
                    (self.store)
                        .log(&item.id, "you", name.as_deref(), verb, None)
                        .await?;
                    self.sync(&item.id).await?;
                    self.announce_queue(&item.workspace_id).await;
                    return self.pump(&item.workspace_id, Some(&item.id)).await;
                }
                self.opened().await?;
                self.store.set_start_as(&item.id, &start_as).await?;
                let text = match item.state {
                    FactoryState::Failed => "Tried again",
                    _ => "Started",
                };
                (self.store)
                    .log(&item.id, "you", name.as_deref(), text, None)
                    .await?;
                return self.start_now(&item.id).await;
            }
            (Some(_), ControlVerb::Queue | ControlVerb::RunNext | ControlVerb::Hold) => {
                return Err(Error::Conflict("the item already started".into()));
            }
            (None, ControlVerb::Stop) => {
                if item.state.finished() {
                    return Err(Error::Conflict("the item already finished".into()));
                }
                if !self.store.stop_waiting(&item.id).await? {
                    return Err(Error::Conflict(
                        "the item is starting; stop it in a moment".into(),
                    ));
                }
                self.announce_queue(&item.workspace_id).await;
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

    /// Add a repository to the item's open run. It is picked like the item's
    /// own: by a person, within their reach.
    pub async fn add_repository(
        &self,
        item: &ItemRow,
        who: Asker<'_>,
        req: AddRepositoryReq,
    ) -> Result<()> {
        let run = run_of(item)?;
        if item.state.finished() {
            return Err(Error::Conflict("the item's run is over".into()));
        }
        let wid = &item.workspace_id;
        let place = (self.place(who, wid, req.repo_id.as_deref(), req.path.as_deref()))
            .await?
            .ok_or_else(|| Error::Invalid("give `repo_id` or `path`".into()))?;
        if place.folder.is_some() {
            return Err(Error::Invalid(
                "this folder is not in a Git repository".into(),
            ));
        }
        // Registered in the workspace only once the run would take it.
        (self.flows())
            .takes_repository(run, &place.cwd, &req.note)
            .await?;
        let place = self.settle_place(who, wid, place).await?;
        (self.flows())
            .add_repository(run, &who.user.id, &place.cwd, &req.note)
            .await?;
        let name = self.name_of(&who.user.id).await;
        let text = format!("Added the repository {}", place.name);
        (self.store)
            .log(&item.id, "you", name.as_deref(), &text, None)
            .await?;
        self.sync(&item.id).await?;
        Ok(())
    }

    /// Edit an item. The title (and, as before, the kind and autonomy) may
    /// change at any time; how it runs only until it has a run.
    pub async fn patch(
        &self,
        item: &ItemRow,
        who: Asker<'_>,
        req: PatchFactoryItemReq,
    ) -> Result<()> {
        if req.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(Error::Invalid("the title cannot be empty".into()));
        }
        let set = &req.setup;
        let setup = req.depth.is_some()
            || set.flow_id.is_some()
            || set.config.is_some()
            || set.skills.is_some()
            || set.links.is_some()
            || set.instructions.is_some()
            || set.attachments.is_some();
        // The kind picks the flow and the autonomy its pauses: before the run
        // they are set-up too.
        let steers = req.kind.is_some() || req.autonomy.is_some();
        // While it is starting as well: its run may read them yet.
        if (setup || steers) && item.flow_run_id.is_none() {
            // The run starts in the name of the person who asked for it: an
            // agent may not rewrite what it does.
            let persons = [&item.extras.start_as, &item.extras.created_as]
                .into_iter()
                .flatten()
                .any(|w| w.human);
            if !who.human && (persons || item.extras.created_as.is_none()) {
                return Err(Error::Forbidden(
                    "only a signed-in person can change how this item runs".into(),
                ));
            }
        }
        if setup || (steers && item.startable()) {
            if !item.startable() {
                return Err(Error::Conflict(
                    "the item already started; how it runs cannot change".into(),
                ));
            }
            // It runs for whoever last changed what runs, with their access
            // and not the creator's; from the Mac only when both were there.
            let created = item.extras.created_as.as_ref();
            let start_as = StartAs {
                user: who.user.id.clone(),
                person: who.person && created.is_none_or(|c| c.person),
                human: who.human,
            };
            let other = item.starts_for().user != start_as.user;
            self.change_setup(item, &req, start_as).await?;
            let name = self.name_of(&who.user.id).await;
            let mut text = "Changed how it runs".to_string();
            if other {
                let name = name.as_deref().unwrap_or("them");
                text = format!("{text}; it now starts for {name}, with their access");
            }
            (self.store)
                .log(&item.id, "you", name.as_deref(), &text, None)
                .await?;
        }
        let req = PatchFactoryItemReq {
            title: req.title.map(|t| crate::honest::clip(t.trim(), 200)),
            ..req
        };
        self.store.patch(&item.id, &req).await?;
        self.sync(&item.id).await?;
        Ok(())
    }

    /// Check the item's new set-up as its start would, for the person it will
    /// start for (who changes it), then store it.
    async fn change_setup(
        &self,
        item: &ItemRow,
        req: &PatchFactoryItemReq,
        start_as: StartAs,
    ) -> Result<()> {
        let wid = &item.workspace_id;
        let mut next = item.clone();
        next.kind = req.kind.unwrap_or(item.kind);
        next.depth = req.depth.unwrap_or(item.depth);
        next.autonomy = req.autonomy.unwrap_or(item.autonomy);
        let set = req.setup.clone();
        if let Some(flow) = set.flow_id {
            next.flow_id = self.flow_id(wid, flow).await?;
        }
        if let Some(config) = set.config {
            next.config = config;
            next.extras.agent_config = !start_as.human;
        }
        let extras = &mut next.extras;
        if let Some(skills) = set.skills {
            extras.skills = skills.unwrap_or_default();
        }
        if let Some(links) = set.links {
            extras.links = links.unwrap_or_default();
        }
        if let Some(instructions) = set.instructions {
            extras.instructions = instructions.unwrap_or_default();
        }
        let settings = self.store.settings(wid).await?;
        extras.start_as = Some(start_as.clone());
        let choices = crate::plan::choices_of(&next);
        let (_, config, _) = self
            .effective(wid, &settings, &choices, &start_as, item.picked())
            .await?;
        let start = StartThreadFlowReq {
            title: Some(item.title.clone()),
            prompt: item.request.clone(),
            cwd: self.item_folder(item, start_as.human).await?,
            skills: next.extras.skills.clone(),
            external_links: links_of(item.source.url.as_deref(), &next.extras.links),
            instructions: next.extras.instructions.clone(),
            ..StartThreadFlowReq::default()
        };
        otto_flows::factory_hooks::check_start(self.flows(), &start, &config).await?;
        otto_flows::factory_hooks::check_accounts(self.flows(), &start_as.user, &config).await?;
        if let Some(images) = set.attachments {
            next.extras.attachments = self
                .keep_files(&item.id, images.unwrap_or_default())
                .await?;
        }
        let setup = Setup {
            kind: next.kind,
            depth: next.depth,
            autonomy: next.autonomy,
            flow_id: next.flow_id,
            config: next.config,
            extras: next.extras,
        };
        if !self.store.set_setup(&item.id, &setup).await? {
            return Err(Error::Conflict(
                "the item started meanwhile; how it runs cannot change".into(),
            ));
        }
        self.prune_files(&item.id, &setup.extras.attachments).await;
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
        self.drop_files(&item.id).await;
        self.drop_notice(item).await?;
        self.emit(item, rev, true);
        Ok(())
    }
}
