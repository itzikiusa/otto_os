use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use otto_agent_protocol::AgentRuntime;
use otto_core::{Error, Id, Result, cancel_signal::CancelSignal, event::Event, new_id};
use otto_sessions::SessionManager;
use otto_state::DbPool;
use serde_json::json;
use tokio::sync::{Mutex, OnceCell, broadcast};

use crate::executor::{FlowAgentExecutor, RuntimeFlowExecutor};
use crate::heavy_lock::{AcquireHeavyLockReq, HeavyLockLease, HeavyLockManager, HeavyLockStatus};
use crate::presets;
use crate::store::Store;
use crate::token_opt::{fingerprint, near_duplicate};
use crate::types::*;

pub struct FlowsService {
    pub(crate) store: Store,
    pub(crate) executor: Arc<dyn FlowAgentExecutor>,
    pub(crate) lock: Arc<HeavyLockManager>,
    pub(crate) worktrees: PathBuf,
    ready: OnceCell<()>,
    jobs: Mutex<HashMap<Id, CancelSignal>>,
    pub(crate) preset_writes: Mutex<()>,
    pub(crate) integration: Mutex<()>,
}

impl FlowsService {
    pub fn with_executor(
        pool: DbPool,
        events: broadcast::Sender<Event>,
        executor: Arc<dyn FlowAgentExecutor>,
        worktrees: PathBuf,
    ) -> Arc<Self> {
        let service = Arc::new(Self {
            store: Store::new(pool, events),
            executor,
            lock: Arc::default(),
            worktrees,
            ready: OnceCell::new(),
            jobs: Mutex::new(HashMap::new()),
            preset_writes: Mutex::new(()),
            integration: Mutex::new(()),
        });
        service.watch_lock();
        service
    }

    fn watch_lock(self: &Arc<Self>) {
        let mut revision = self.lock.subscribe();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut prior = HashSet::new();
            while revision.changed().await.is_ok() {
                let Some(service) = weak.upgrade() else {
                    break;
                };
                let status = service.lock.status();
                let active: HashSet<_> = status
                    .holder
                    .iter()
                    .map(|h| h.run_id.clone())
                    .chain(status.waiting.iter().map(|w| w.run_id.clone()))
                    .collect();
                let runs: Vec<_> = prior.union(&active).cloned().collect();
                for run in runs {
                    if let Err(error) = service.lock_metrics(&run).await {
                        tracing::warn!(%run, %error, "updating Thread Flow heavy-lock state");
                    }
                }
                prior = active;
            }
        });
    }

    pub fn daemon(
        pool: DbPool,
        events: broadcast::Sender<Event>,
        runtime: AgentRuntime,
        manager: Arc<SessionManager>,
        data_dir: &std::path::Path,
    ) -> Arc<Self> {
        let executor = Arc::new(RuntimeFlowExecutor::new(
            runtime,
            manager,
            pool.clone(),
            events.clone(),
        ));
        let service = Self::with_executor(
            pool,
            events,
            executor,
            data_dir.join("otto-runs").join("thread-flow-worktrees"),
        );
        let weak = Arc::downgrade(&service);
        tokio::spawn(async move {
            if let Some(service) = weak.upgrade()
                && let Err(error) = service.initialize().await
            {
                tracing::error!(%error, "initializing Thread Flows");
            }
        });
        service
    }

    pub async fn initialize(&self) -> Result<()> {
        self.ready
            .get_or_try_init(|| async {
                self.store.seed_presets(&presets::builtins()).await?;
                for id in self.store.stale_runs().await? {
                    let stale = self
                        .store
                        .change(&id, |snap, _| {
                            let stale: Vec<_> = snap
                                .agents
                                .iter()
                                .filter(|a| a.finished_at.is_none())
                                .filter_map(|a| a.session_id.clone())
                                .collect();
                            park(
                                snap,
                                RunStatus::Paused,
                                Some("Daemon restarted. Resume when ready.".into()),
                            );
                            Ok(stale)
                        })
                        .await?;
                    for thread in stale {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(3),
                            self.executor.stop(&thread),
                        )
                        .await;
                    }
                }
                Ok(())
            })
            .await
            .map(|_| ())
    }

    pub async fn snapshot(&self, id: &str) -> Result<FlowRunSnapshot> {
        self.initialize().await?;
        self.store.snapshot(id).await
    }

    pub async fn start(
        self: &Arc<Self>,
        workspace: Id,
        user: Id,
        req: StartThreadFlowReq,
    ) -> Result<FlowRunSnapshot> {
        self.initialize().await?;
        if req.prompt.trim().is_empty() || req.cwd.trim().is_empty() {
            return Err(Error::Invalid(
                "a prompt and repository directory are required".into(),
            ));
        }
        let cwd = tokio::fs::canonicalize(&req.cwd)
            .await
            .map_err(|e| Error::Invalid(format!("cwd: {e}")))?;
        if !cwd.is_dir() {
            return Err(Error::Invalid("cwd must be a directory".into()));
        }
        let preset = presets::resolve(&self.store, Some(&workspace), &req.preset_id).await?;
        let mut config = presets::apply_override(&preset.config, req.config_override)?;
        let mut resolved = HashMap::new();
        for role in [
            &mut config.roles.planner,
            &mut config.roles.plan_reviewer,
            &mut config.roles.implementer,
            &mut config.roles.task_reviewer,
            &mut config.roles.lens_reviewer,
            &mut config.roles.skeptic,
            &mut config.roles.fixer,
            &mut config.roles.summarizer,
        ]
        .into_iter()
        .chain(&mut config.extra_planners)
        {
            let key = serde_json::to_string(&role)?;
            if let Some(value) = resolved.get(&key) {
                *role = FlowRoleAssignment::clone(value);
            } else {
                let value = self.executor.resolve(&workspace, role).await?;
                resolved.insert(key, value.clone());
                *role = value;
            }
        }
        let mut skills = config.skills.clone();
        skills.extend(req.skills);
        let mut seen = HashSet::new();
        skills.retain(|s| !s.trim().is_empty() && seen.insert(s.clone()));
        let instructions = [config.instructions.as_str(), req.instructions.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let now = Utc::now();
        let mut run = ThreadFlowRun {
            id: new_id(),
            workspace_id: workspace,
            root_session_id: req.root_session_id,
            preset_id: preset.id,
            preset_name: preset.name,
            title: req
                .title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| req.prompt.trim().chars().take(80).collect()),
            prompt: req.prompt,
            cwd: cwd.to_string_lossy().into_owned(),
            status: RunStatus::Queued,
            current_step_id: None,
            current_iteration: 0,
            config,
            external_links: req.external_links,
            skills,
            instructions,
            context_digest: None,
            metrics: FlowRunMetrics::default(),
            summary_markdown: None,
            comparison: None,
            error_message: None,
            created_by: user,
            created_at: now,
            updated_at: now,
            finished_at: None,
        };
        run.root_session_id = self.executor.root(&run).await?;
        let steps = run
            .config
            .steps
            .iter()
            .enumerate()
            .map(|(step_order, step)| ThreadFlowStep {
                id: new_id(),
                run_id: run.id.clone(),
                step_key: step.key.clone(),
                title: step.title.clone(),
                step_order,
                status: if step.enabled {
                    StepStatus::Pending
                } else {
                    StepStatus::Skipped
                },
                delegated_to_ai: step.delegate_to_ai,
                iteration: 0,
                budget_secs: if step.budget_secs == 0 {
                    run.config.default_step_budget_secs
                } else {
                    step.budget_secs
                },
                active_secs: 0,
                lock_wait_secs: 0,
                output_summary: None,
                started_at: None,
                finished_at: (!step.enabled).then_some(now),
            })
            .collect();
        let snap = FlowRunSnapshot {
            run,
            steps,
            tasks: Vec::new(),
            findings: Vec::new(),
            questions: Vec::new(),
            agents: Vec::new(),
        };
        self.store.insert(&snap).await?;
        self.launch(&snap.run.id).await;
        Ok(snap)
    }

    async fn launch(self: &Arc<Self>, id: &str) {
        let mut jobs = self.jobs.lock().await;
        if jobs.contains_key(id) {
            return;
        }
        let signal = CancelSignal::new();
        jobs.insert(id.into(), signal.clone());
        let id = id.to_string();
        let service = self.clone();
        tokio::spawn(async move {
            service.supervise(id, signal).await;
        });
    }

    async fn supervise(self: Arc<Self>, id: Id, mut signal: CancelSignal) {
        loop {
            let driven = crate::engine::drive(&self, &id, &signal).await;
            if let Err(error) = driven
                && !signal.is_cancelled()
                && let Err(write_error) = self
                    .store
                    .change(&id, |snap, _| {
                        if matches!(snap.run.status, RunStatus::Running | RunStatus::Queued) {
                            park(snap, RunStatus::Failed, Some(error.public_message()));
                        }
                        Ok(())
                    })
                    .await
            {
                tracing::error!(%id, %error, %write_error, "settling Thread Flow failure");
            }
            self.lock.remove_run(&id);
            let _ = self.lock_metrics(&id).await;
            let mut jobs = self.jobs.lock().await;
            let state = self.store.run(&id).await;
            if state.is_ok_and(|run| run.status == RunStatus::Running) {
                signal = CancelSignal::new();
                jobs.insert(id.clone(), signal.clone());
            } else {
                jobs.remove(&id);
                break;
            }
        }
    }

    pub async fn control(
        self: &Arc<Self>,
        id: &str,
        req: ControlFlowReq,
    ) -> Result<FlowRunSnapshot> {
        self.initialize().await?;
        // Order the durable transition and its cancellation against the loop
        // that hands a stopped attempt to its replacement.
        let jobs = self.jobs.lock().await;
        let restart = self
            .store
            .change(id, |snap, _| {
                let status = snap.run.status;
                match req.action {
                    ControlAction::Pause
                        if matches!(
                            status,
                            RunStatus::Running | RunStatus::Queued | RunStatus::WaitingInput
                        ) =>
                    {
                        park(snap, RunStatus::Paused, req.reason);
                        Ok(true)
                    }
                    ControlAction::Resume if status == RunStatus::Paused => {
                        snap.run.error_message = None;
                        snap.run.status = if blocking_questions(snap) {
                            RunStatus::WaitingInput
                        } else {
                            RunStatus::Running
                        };
                        Ok(false)
                    }
                    ControlAction::Cancel if !status.terminal() => {
                        park(snap, RunStatus::Cancelled, req.reason);
                        Ok(true)
                    }
                    ControlAction::SkipStep if !status.terminal() => {
                        let index = snap
                            .steps
                            .iter()
                            .position(|s| {
                                req.step_key.as_deref().map_or(
                                    Some(&s.id) == snap.run.current_step_id.as_ref(),
                                    |key| s.step_key == key,
                                )
                            })
                            .ok_or_else(|| Error::NotFound("flow step".into()))?;
                        if !snap.run.config.steps[index].skippable
                            || !matches!(
                                snap.steps[index].status,
                                StepStatus::Pending
                                    | StepStatus::Running
                                    | StepStatus::WaitingInput
                            )
                        {
                            return Err(Error::Conflict("this step cannot be skipped".into()));
                        }
                        let current =
                            snap.run.current_step_id.as_ref() == Some(&snap.steps[index].id);
                        if current {
                            park(
                                snap,
                                if status == RunStatus::WaitingInput {
                                    RunStatus::Running
                                } else {
                                    status
                                },
                                None,
                            );
                            for q in &mut snap.questions {
                                if q.status == QuestionStatus::Open
                                    && q.step_key.as_ref() == Some(&snap.steps[index].step_key)
                                {
                                    q.status = QuestionStatus::Dismissed;
                                    q.answered_at = Some(Utc::now());
                                }
                            }
                        }
                        let step = &mut snap.steps[index];
                        step.status = StepStatus::Skipped;
                        step.output_summary = req.reason;
                        step.finished_at = Some(Utc::now());
                        Ok(current)
                    }
                    _ => Err(Error::Conflict(format!(
                        "cannot {:?} a {:?} flow",
                        req.action, status
                    ))),
                }
            })
            .await?;
        if restart && let Some(signal) = jobs.get(id) {
            signal.cancel();
        }
        drop(jobs);
        if self.store.run(id).await?.status == RunStatus::Running {
            self.launch(id).await;
        }
        self.snapshot(id).await
    }

    pub async fn answer(
        self: &Arc<Self>,
        id: &str,
        qid: &str,
        actor: &str,
        req: AnswerFlowQuestionReq,
    ) -> Result<ThreadFlowQuestion> {
        let (q, resume) = self
            .store
            .change(id, |snap, _| {
                ensure_open(snap)?;
                let q = snap
                    .questions
                    .iter_mut()
                    .find(|q| q.id == qid)
                    .ok_or_else(|| Error::NotFound("flow question".into()))?;
                answer_question(
                    q,
                    actor,
                    &req.answer,
                    if req.dismiss {
                        QuestionStatus::Dismissed
                    } else {
                        QuestionStatus::AnsweredUser
                    },
                )?;
                let task_id = q.task_id.clone();
                let result = q.clone();
                if let Some(task) = snap
                    .tasks
                    .iter_mut()
                    .find(|t| Some(&t.id) == task_id.as_ref())
                    && task.status == TaskStatus::NeedsInput
                    && !snap.questions.iter().any(|q| {
                        q.task_id == task_id && q.status == QuestionStatus::Open && q.blocking
                    })
                {
                    task.status = TaskStatus::Pending;
                    task.updated_at = Utc::now();
                }
                let resume =
                    snap.run.status == RunStatus::WaitingInput && !blocking_questions(snap);
                if resume {
                    snap.run.status = RunStatus::Running;
                }
                Ok((result, resume))
            })
            .await?;
        if resume {
            self.launch(id).await;
        }
        Ok(q)
    }

    pub async fn update_task(
        &self,
        id: &str,
        tid: &str,
        req: UpdateFlowTaskReq,
    ) -> Result<ThreadFlowTask> {
        self.store
            .change(id, |snap, _| {
                ensure_open(snap)?;
                let task = snap
                    .tasks
                    .iter_mut()
                    .find(|t| t.id == tid)
                    .ok_or_else(|| Error::NotFound("flow task".into()))?;
                if let Some(checks) = req.skill_checks {
                    task.skill_checks = checks;
                }
                if let Some(notes) = req.review_notes {
                    task.review_notes = notes;
                }
                if let Some(status) = req.status {
                    if matches!(status, TaskStatus::Done | TaskStatus::ReadyForReview)
                        && !skills_passed(task, snap.run.config.enforce_skill_evals)
                    {
                        return Err(Error::Conflict(
                            "the task is missing required skill checks".into(),
                        ));
                    }
                    task.status = status;
                }
                task.updated_at = Utc::now();
                Ok(task.clone())
            })
            .await
    }

    pub async fn report_finding(
        &self,
        id: &str,
        req: ReportFlowFindingReq,
    ) -> Result<ThreadFlowFinding> {
        self.store
            .change(id, |snap, _| {
                ensure_open(snap)?;
                record_finding(snap, req)
            })
            .await
    }

    pub async fn update_finding(
        &self,
        id: &str,
        fid: &str,
        req: UpdateFlowFindingReq,
    ) -> Result<ThreadFlowFinding> {
        self.store
            .change(id, |snap, _| {
                ensure_open(snap)?;
                if req
                    .assigned_task_id
                    .as_ref()
                    .and_then(Option::as_ref)
                    .is_some_and(|id| !snap.tasks.iter().any(|task| &task.id == id))
                {
                    return Err(Error::Invalid("assigned task is outside this flow".into()));
                }
                if req
                    .duplicate_of
                    .as_ref()
                    .and_then(Option::as_ref)
                    .is_some_and(|id| {
                        id == fid
                            || !snap
                                .findings
                                .iter()
                                .any(|f| &f.id == id && f.duplicate_of.is_none())
                    })
                {
                    return Err(Error::Invalid(
                        "duplicate must reference a primary finding in this flow".into(),
                    ));
                }
                let f = snap
                    .findings
                    .iter_mut()
                    .find(|f| f.id == fid)
                    .ok_or_else(|| Error::NotFound("flow finding".into()))?;
                if !finding_transition(f.status, req.status) {
                    return Err(Error::Conflict(format!(
                        "cannot move a {:?} finding to {:?}",
                        f.status, req.status
                    )));
                }
                f.status = req.status;
                if let Some(note) = req.verifier_note {
                    f.verifier_note = note;
                }
                if let Some(task) = req.assigned_task_id {
                    f.assigned_task_id = task;
                }
                if let Some(duplicate) = req.duplicate_of {
                    f.duplicate_of = duplicate;
                }
                if f.status == FindingStatus::Deduped && f.duplicate_of.is_none() {
                    return Err(Error::Invalid(
                        "a deduped finding needs duplicate_of".into(),
                    ));
                }
                f.updated_at = Utc::now();
                Ok(f.clone())
            })
            .await
    }

    pub fn heavy_status(&self) -> HeavyLockStatus {
        self.lock.status()
    }

    pub async fn acquire(
        &self,
        req: AcquireHeavyLockReq,
        cancel: &CancelSignal,
    ) -> Result<HeavyLockLease> {
        if req.command_label.trim().is_empty() || req.command_label.len() > 300 {
            return Err(Error::Invalid(
                "a command label of 1–300 bytes is required".into(),
            ));
        }
        let (run, agent) = (req.run_id.clone(), req.agent_id.clone());
        let wait = Duration::from_secs(req.timeout_secs.unwrap_or(600).clamp(1, 86_400));
        let snap = self.store.snapshot(&run).await?;
        if snap.run.status != RunStatus::Running {
            return Err(Error::Conflict("the flow is not running".into()));
        }
        let a = snap
            .agents
            .iter()
            .find(|a| {
                a.id == agent && matches!(a.status, AgentStatus::Queued | AgentStatus::Running)
            })
            .ok_or_else(|| Error::NotFound("active flow agent".into()))?;
        let lease_for = Duration::from_secs(a.budget_secs.saturating_add(30).min(86_430));
        let mut ticket = self.lock.enqueue(req)?;
        let step = snap.run.current_step_id;
        let base = a.lock_wait_secs;
        let mut admission = LockAdmission {
            service: self,
            run: run.clone(),
            agent,
            step,
            base,
            charged: 0,
        };
        admission.progress(0, true).await?;
        let deadline = tokio::time::Instant::now() + wait;
        let result = loop {
            let waited = ticket.wait_secs();
            tokio::select! {
                result = ticket.acquire(lease_for) => break result,
                () = cancel.cancelled() => break Err(Error::Conflict("heavy lock wait cancelled".into())),
                () = tokio::time::sleep_until(deadline) => break Err(Error::Conflict("heavy lock wait timed out".into())),
                () = tokio::time::sleep(Duration::from_secs(1)) => {
                    admission.progress(waited.saturating_add(1), true).await?;
                }
            }
        };
        let waited = result
            .as_ref()
            .map(|l| l.wait_secs)
            .unwrap_or_else(|_| ticket.wait_secs());
        drop(ticket);
        if let Err(err) = admission.progress(waited, false).await {
            if let Ok(lease) = &result {
                self.lock.release(&lease.lease_id);
            }
            return Err(err);
        }
        result
    }

    pub async fn release(&self, id: &str) -> Result<()> {
        let holder = self
            .heavy_status()
            .holder
            .filter(|h| h.lease_id == id)
            .ok_or_else(|| Error::NotFound("heavy lock lease".into()))?;
        if !self.lock.release(id) {
            return Err(Error::NotFound("heavy lock lease".into()));
        }
        self.lock_metrics(&holder.run_id).await
    }

    pub(crate) async fn lock_metrics(&self, run: &str) -> Result<()> {
        let state = self.lock.status();
        self.store
            .change(run, |snap, _| {
                snap.run.metrics.heavy_lock_holder = state
                    .holder
                    .filter(|h| h.run_id == snap.run.id)
                    .map(|h| h.agent_id);
                snap.run.metrics.heavy_lock_queue_depth = state.queue_depth;
                Ok(())
            })
            .await
    }
}

struct LockAdmission<'a> {
    service: &'a FlowsService,
    run: Id,
    agent: Id,
    step: Option<Id>,
    base: u64,
    charged: u64,
}

impl LockAdmission<'_> {
    async fn progress(&mut self, waited: u64, waiting: bool) -> Result<()> {
        let state = self.service.lock.status();
        let increment = waited.saturating_sub(self.charged);
        self.service
            .store
            .change(&self.run, |snap, _| {
                let Some(agent) = snap.agents.iter_mut().find(|a| a.id == self.agent) else {
                    return Ok(());
                };
                if matches!(
                    agent.status,
                    AgentStatus::Queued | AgentStatus::Running | AgentStatus::WaitingLock
                ) {
                    agent.status = if waiting {
                        AgentStatus::WaitingLock
                    } else {
                        AgentStatus::Running
                    };
                    agent.activity = if waiting {
                        "Waiting for heavy lock"
                    } else {
                        "Running"
                    }
                    .into();
                }
                agent.lock_wait_secs = self.base + waited;
                agent.last_heartbeat_at = Utc::now();
                if let Some(step) = snap
                    .steps
                    .iter_mut()
                    .find(|s| Some(&s.id) == self.step.as_ref())
                {
                    step.lock_wait_secs += increment;
                }
                snap.run.metrics.lock_wait_secs += increment;
                snap.run.metrics.heavy_lock_holder = state
                    .holder
                    .filter(|h| h.run_id == snap.run.id)
                    .map(|h| h.agent_id);
                snap.run.metrics.heavy_lock_queue_depth = state.queue_depth;
                Ok(())
            })
            .await?;
        self.charged = waited;
        Ok(())
    }
}

pub(crate) fn ensure_open(snap: &FlowRunSnapshot) -> Result<()> {
    if snap.run.status.terminal() {
        return Err(Error::Conflict("the flow already settled".into()));
    }
    Ok(())
}

pub(crate) fn blocking_questions(snap: &FlowRunSnapshot) -> bool {
    snap.questions
        .iter()
        .any(|q| q.blocking && q.status == QuestionStatus::Open)
}

pub(crate) fn park(snap: &mut FlowRunSnapshot, status: RunStatus, reason: Option<String>) {
    let now = Utc::now();
    snap.run.status = status;
    snap.run.error_message = reason;
    if status.terminal() {
        snap.run.finished_at = Some(now);
    }
    for step in &mut snap.steps {
        if matches!(step.status, StepStatus::Running | StepStatus::WaitingInput) {
            step.status = match status {
                RunStatus::Failed => StepStatus::Failed,
                RunStatus::Cancelled => StepStatus::Skipped,
                _ => StepStatus::Pending,
            };
            step.finished_at = status.terminal().then_some(now);
        } else if status == RunStatus::Cancelled && step.status == StepStatus::Pending {
            step.status = StepStatus::Skipped;
            step.finished_at = Some(now);
        }
    }
    for task in &mut snap.tasks {
        if status == RunStatus::Cancelled
            && !matches!(task.status, TaskStatus::Done | TaskStatus::Skipped)
        {
            task.status = TaskStatus::Skipped;
            task.updated_at = now;
            continue;
        }
        let retry = match task.status {
            TaskStatus::InProgress => Some(TaskStatus::Pending),
            TaskStatus::InReview => Some(TaskStatus::ReadyForReview),
            _ => None,
        };
        if let Some(next) = retry {
            task.status = next;
            task.updated_at = now;
        }
    }
    if status == RunStatus::Cancelled {
        for question in &mut snap.questions {
            if question.status == QuestionStatus::Open {
                question.status = QuestionStatus::Dismissed;
                question.answered_at = Some(now);
            }
        }
    }
    for agent in &mut snap.agents {
        if agent.finished_at.is_none()
            && matches!(
                agent.status,
                AgentStatus::Queued
                    | AgentStatus::Running
                    | AgentStatus::WaitingLock
                    | AgentStatus::WaitingInput
                    | AgentStatus::Stalled
            )
        {
            agent.status = AgentStatus::Cancelled;
            agent.finished_at = Some(now);
        }
    }
}

pub(crate) fn answer_question(
    q: &mut ThreadFlowQuestion,
    actor: &str,
    answer: &str,
    status: QuestionStatus,
) -> Result<()> {
    if q.status != QuestionStatus::Open {
        return Err(Error::Conflict("flow question is already settled".into()));
    }
    if status != QuestionStatus::Dismissed && answer.trim().is_empty() {
        return Err(Error::Invalid("an answer is required".into()));
    }
    q.status = status;
    q.answer = (status != QuestionStatus::Dismissed).then(|| answer.into());
    q.answered_by = Some(actor.into());
    q.answered_at = Some(Utc::now());
    Ok(())
}

pub(crate) fn skills_passed(task: &ThreadFlowTask, enforce: bool) -> bool {
    let passed = |skill: &str, kind: &str| {
        task.skill_checks.iter().any(|check| {
            check.skill == skill
                && check.kind.as_deref().unwrap_or("skill") == kind
                && check.passed == Some(true)
                && check
                    .detail
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
        })
    };
    task.required_skills
        .iter()
        .all(|skill| passed(skill, "skill") && (!enforce || passed(skill, "eval")))
}

pub(crate) fn record_finding(
    snap: &mut FlowRunSnapshot,
    req: ReportFlowFindingReq,
) -> Result<ThreadFlowFinding> {
    if [req.title.as_str(), req.lens.as_str(), req.claim.as_str()]
        .iter()
        .any(|s| s.trim().is_empty())
    {
        return Err(Error::Invalid(
            "finding title, lens and claim are required".into(),
        ));
    }
    let round = req.round.unwrap_or(snap.run.current_iteration.max(1));
    if round == 0 {
        return Err(Error::Invalid("finding round must be positive".into()));
    }
    let key = fingerprint(&req);
    let now = Utc::now();
    if let Some(f) = snap.findings.iter_mut().find(|f| {
        req.id.as_ref() == Some(&f.id)
            || (f.round == round
                && f.lens == req.lens
                && f.fingerprint == key
                && f.reviewer_session_id == req.reviewer_session_id)
    }) {
        if f.fingerprint != key || f.round != round {
            return Err(Error::Conflict(
                "the finding id already has a different identity".into(),
            ));
        }
        if f.status == FindingStatus::Unverified {
            f.claim = req.claim;
            f.evidence = req.evidence;
            f.severity = req.severity;
            f.updated_at = now;
        }
        return Ok(f.clone());
    }
    let duplicate_of = snap
        .findings
        .iter()
        .find(|f| {
            f.round == round
                && f.duplicate_of.is_none()
                && (f.fingerprint == key || near_duplicate(f, &req))
        })
        .map(|f| f.id.clone());
    let f = ThreadFlowFinding {
        id: new_id(),
        run_id: snap.run.id.clone(),
        round,
        lens: req.lens,
        severity: req.severity,
        title: req.title,
        file_path: req.file_path,
        line_start: req.line_start,
        symbol: req.symbol,
        claim: req.claim,
        evidence: req.evidence,
        fingerprint: key,
        status: if duplicate_of.is_some() {
            FindingStatus::Deduped
        } else {
            FindingStatus::Unverified
        },
        duplicate_of,
        verifier_note: None,
        assigned_task_id: None,
        reviewer_session_id: req.reviewer_session_id,
        fixer_session_id: None,
        created_at: now,
        updated_at: now,
    };
    snap.findings.push(f.clone());
    Ok(f)
}

fn finding_transition(from: FindingStatus, to: FindingStatus) -> bool {
    use FindingStatus::*;
    from == to
        || matches!(
            (from, to),
            (Unverified, Verified | Refuted | Deduped)
                | (Verified, Assigned | Refuted | Deduped)
                | (Assigned, Fixed | Verified | Refuted)
                | (Fixed, Reverified | Verified | Refuted)
        )
}

pub(crate) fn checkpoint(
    out: &mut Vec<(&'static str, serde_json::Value)>,
    key: &str,
    value: impl serde::Serialize,
) {
    out.push(("checkpoint", json!({"key": key, "value": value})));
}
