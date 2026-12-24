use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::{FutureExt, StreamExt, stream};
use otto_agent_protocol::AgentRuntime;
use otto_core::{Error, Id, Result, cancel_signal::CancelSignal, event::Event, new_id};
use otto_sessions::SessionManager;
use otto_state::DbPool;
use serde_json::json;
use tokio::sync::{Mutex, OnceCell, broadcast};

use crate::engine::RepoCheckpoint;
use crate::executor::{FlowAgentExecutor, RuntimeFlowExecutor};
use crate::heavy_lock::{AcquireHeavyLockReq, HeavyLockLease, HeavyLockManager, HeavyLockStatus};
use crate::presets;
use crate::store::Store;
use crate::token_opt::{clip, fingerprint, near_duplicate, prompt_title};
use crate::types::*;

/// The per-step budget 0.7.9 presets stamped on every step; 0 is unlimited.
const LEGACY_STEP_BUDGET_SECS: u64 = 600;

/// The one folder beside the runs' evidence that is no run's: attachments of
/// Factory items that have not started.
pub(crate) const WAITING_ITEMS: &str = "factory-items";
/// The run checkpoint holding the folder a person picked for it.
pub(crate) const PICKED_FOLDER: &str = "picked_folder";
/// Why a run is paused that a daemon restart cut short.
pub const INTERRUPTED: &str = "Daemon restarted. Resume when ready.";
/// A start request without its attachments: it is kept whole on the run.
const MAX_START_BYTES: usize = 40 * 1024;

/// Who asks for a run, and what the caller already settled about it.
#[derive(Debug, Clone, Default)]
pub struct StartBy {
    /// A person at this Mac: may test live targets.
    pub person: bool,
    /// A signed-in person's own credential: may use the repositories
    /// registered in the workspace, wherever they are.
    pub human: bool,
    /// The folder a person picked for this run (canonical).
    pub picked: Option<String>,
    /// The run's id, when the caller recorded it before asking.
    pub run_id: Option<Id>,
    /// Factory's settings over the flow, instead of `config_override`.
    pub layers: Option<Box<crate::plan::Layers>>,
    /// The repositories the plan may add (`planner_picks_repos`): what who
    /// asks may already work in. `None` = the workspace's own.
    pub candidates: Option<Vec<RepoCandidate>>,
}

/// A repository a run's plan may add, stored with the run at its start.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RepoCandidate {
    pub name: String,
    /// Its root, canonical.
    pub path: String,
}

/// The start request's size rule.
pub(crate) fn start_size(req: &StartThreadFlowReq) -> Result<()> {
    if serde_json::to_vec(req)?.len() > MAX_START_BYTES {
        return Err(Error::PayloadTooLarge(
            "Thread Flow start request exceeds 40 KiB".into(),
        ));
    }
    Ok(())
}

const MAX_ATTACHMENTS: usize = 6;
const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;

/// A start request's attachments checked (type, magic bytes, sizes) and
/// decoded off the async workers: `(name, mime, bytes)`.
pub(crate) async fn decode_attachments(
    items: Vec<otto_core::agent_runtime::PromptImage>,
) -> Result<Vec<(Option<String>, String, Vec<u8>)>> {
    if items.len() > MAX_ATTACHMENTS {
        return Err(Error::PayloadTooLarge(format!(
            "a flow takes at most {MAX_ATTACHMENTS} attachments"
        )));
    }
    let decoded = tokio::task::spawn_blocking(move || {
        items
            .into_iter()
            .map(|a| {
                let bytes =
                    otto_agent_protocol::validate_attachment_bytes(&a.mime, &a.data_base64)?;
                Ok((a.name, a.mime, bytes))
            })
            .collect::<Result<Vec<_>>>()
    })
    .await
    .map_err(|e| Error::Internal(format!("decoding flow attachments: {e}")))??;
    if decoded.iter().map(|(_, _, b)| b.len()).sum::<usize>() > MAX_ATTACHMENT_BYTES {
        return Err(Error::PayloadTooLarge(
            "a flow's attachments exceed 20 MiB in all".into(),
        ));
    }
    Ok(decoded)
}

pub struct FlowsService {
    pub(crate) store: Store,
    pub(crate) executor: Arc<dyn FlowAgentExecutor>,
    pub(crate) lock: Arc<HeavyLockManager>,
    pub(crate) worktrees: PathBuf,
    /// Copied verification evidence: `<run>/<check>/<round>/<file>`.
    pub(crate) evidence: PathBuf,
    /// The ottod binary the Record step's `ottod cases` commands run: this
    /// process's own executable.
    pub(crate) ottod: PathBuf,
    presets_seeded: OnceCell<()>,
    ready: OnceCell<()>,
    /// Set once the boot recovery is over (sessions adopted, interrupted runs
    /// settled): only then may something start a run by itself.
    booted: tokio::sync::watch::Sender<bool>,
    /// The runs this start of the daemon found at work and paused.
    cut_now: std::sync::Mutex<HashSet<Id>>,
    pub(crate) jobs: Mutex<HashMap<Id, CancelSignal>>,
    pub(crate) preset_writes: Mutex<()>,
    /// One integration gate per Git root (see [`Self::integrate`]).
    integration: otto_core::keyed_lock::KeyedLocks<String>,
    /// Runs whose root thread already heard about the current resource
    /// shortage; cleared once a sample comes back clean.
    resource_notices: std::sync::Mutex<HashSet<Id>>,
    /// The daemon side of a Security Review (targets, the checks, cases).
    security: std::sync::OnceLock<Arc<dyn crate::security::SecurityHost>>,
    /// The sandbox and login `PATH` Otto runs command checks with; without
    /// it every check goes to the verifier agent.
    checks: std::sync::OnceLock<Arc<dyn crate::engine::CheckHost>>,
    /// When something that runs long is asked about.
    pace: std::sync::OnceLock<crate::engine::Pace>,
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
            evidence: worktrees.with_file_name("thread-flow-evidence"),
            ottod: std::env::current_exe().unwrap_or_else(|_| "ottod".into()),
            worktrees,
            presets_seeded: OnceCell::new(),
            ready: OnceCell::new(),
            booted: tokio::sync::watch::Sender::new(false),
            cut_now: std::sync::Mutex::default(),
            jobs: Mutex::new(HashMap::new()),
            preset_writes: Mutex::new(()),
            integration: otto_core::keyed_lock::KeyedLocks::new(),
            resource_notices: std::sync::Mutex::default(),
            security: std::sync::OnceLock::new(),
            checks: std::sync::OnceLock::new(),
            pace: std::sync::OnceLock::new(),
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
        // Initialization (seeding built-in presets and recovering stale runs)
        // is awaited deterministically by `boot::recover_before_serve` before
        // the server listens, and lazily on first service call via `self.ready`.
        // Spawning a detached writer here raced with fresh-profile state
        // archive preview/restore and tests.
        Self::with_executor(
            pool,
            events,
            executor,
            data_dir.join("otto-runs").join("thread-flow-worktrees"),
        )
    }

    /// Fast idempotent preset seeding — safe to await before serving so
    /// built-in rows are present before any archive preview/restore without
    /// blocking startup on stale worker teardown or worktree cleanup.
    pub async fn seed_presets(&self) -> Result<()> {
        self.presets_seeded
            .get_or_try_init(|| async {
                self.store.seed_presets(&presets::builtins()).await?;
                Ok(())
            })
            .await
            .map(|_| ())
    }

    /// Settle interrupted runs left over from a previous daemon life and clean
    /// up worktrees of completed/cancelled runs. Intended to run after session
    /// adoption completes (never blocking daemon startup).
    pub async fn recover_stale_runs(&self) -> Result<()> {
        self.seed_presets().await?;
        self.ready
            .get_or_try_init(|| async {
                let mut stale_threads: Vec<Id> = Vec::new();
                for id in self.store.stale_runs().await? {
                    // One unreadable run must not keep every other run (and
                    // the service) from recovering.
                    let stale = self
                        .store
                        .change(&id, |snap, _| {
                            let stale: Vec<_> = snap
                                .agents
                                .iter()
                                .filter(|a| a.finished_at.is_none())
                                .filter_map(|a| a.session_id.clone())
                                .collect();
                            if snap.run.status == RunStatus::WaitingInput {
                                park(snap, RunStatus::WaitingInput, None);
                                for step in &mut snap.steps {
                                    if Some(&step.id) == snap.run.current_step_id.as_ref() {
                                        step.status = StepStatus::WaitingInput;
                                    }
                                }
                            } else {
                                park(snap, RunStatus::Paused, Some(INTERRUPTED.into()));
                            }
                            Ok(stale)
                        })
                        .await;
                    if stale.is_ok()
                        && let Err(error) = crate::engine::outcome::record(self, &id, None).await
                    {
                        tracing::warn!(%id, %error, "writing an interrupted Thread Flow's result");
                    }
                    match stale {
                        Ok(stale) => {
                            stale_threads.extend(stale);
                            let mut cut = self.cut_now.lock().unwrap_or_else(|e| e.into_inner());
                            cut.insert(id);
                        }
                        Err(error) => {
                            tracing::warn!(%id, %error, "settling an interrupted Thread Flow");
                        }
                    }
                }
                stream::iter(stale_threads)
                    .for_each_concurrent(8, |thread| async move {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(3),
                            self.executor.stop(&thread),
                        )
                        .await;
                    })
                    .await;
                // Retry cleanup for Completed/Cancelled runs and garbage-collect
                // abandoned Failed runs' worktrees older than 7 days so disk
                // space cannot grow unbounded.
                // Evidence goes with its run.
                if let Ok(mut dirs) = tokio::fs::read_dir(&self.evidence).await {
                    while let Ok(Some(dir)) = dirs.next_entry().await {
                        if let Some(id) = dir.file_name().to_str().filter(|n| *n != WAITING_ITEMS)
                            && matches!(self.store.run(id).await, Err(Error::NotFound(_)))
                        {
                            let _ = tokio::fs::remove_dir_all(dir.path()).await;
                        }
                    }
                }
                let gc_cutoff = Utc::now() - chrono::Duration::days(7);
                if let Ok(mut dirs) = tokio::fs::read_dir(&self.worktrees).await {
                    while let Ok(Some(dir)) = dirs.next_entry().await {
                        if let Some(id) = dir.file_name().to_str()
                            && self.store.run(id).await.is_ok_and(|run| {
                                matches!(run.status, RunStatus::Completed | RunStatus::Cancelled)
                                    || (run.status == RunStatus::Failed
                                        && run.finished_at.unwrap_or(run.updated_at) < gc_cutoff)
                            })
                            && let Err(error) = self.cleanup_worktrees(id).await
                        {
                            tracing::warn!(%id, %error, "recovering Thread Flow worktrees");
                        }
                    }
                }
                Ok(())
            })
            .await
            .map(|_| ())
    }

    /// Reset legacy 600 s budgets on built-in presets, e.g. after a state
    /// archive restore brought back 0.7.9 rows.
    pub async fn normalize_preset_budgets(&self) -> Result<()> {
        self.store.normalize_preset_budgets().await
    }

    /// Seed built-in presets on boot, logging any error instead of aborting startup.
    pub async fn seed_presets_logged(&self) {
        if let Err(e) = self.seed_presets().await {
            tracing::warn!("thread-flows preset seeding: {e}");
        }
    }

    /// Spawn [`Self::recover_stale_runs`] in the background after session
    /// adoption completes so boot never blocks on per-worker stop timeouts.
    pub fn spawn_recover_stale_runs(self: &Arc<Self>) {
        let flows = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(e) = flows.recover_stale_runs().await {
                tracing::warn!("thread-flows recovery: {e}");
            }
            flows.booted.send_replace(true);
        });
    }

    /// Whether run `id` was at work when the daemon stopped. One that was
    /// paused already waits for its person, whatever paused it.
    pub fn cut_by_this_restart(&self, id: &str) -> bool {
        let cut = self.cut_now.lock().unwrap_or_else(|e| e.into_inner());
        cut.iter().any(|run| run.as_str() == id)
    }

    /// Returns once [`Self::spawn_recover_stale_runs`] is through.
    pub async fn booted(&self) {
        let _ = self.booted.subscribe().wait_for(|done| *done).await;
    }

    pub async fn initialize(&self) -> Result<()> {
        self.recover_stale_runs().await
    }

    pub async fn snapshot(&self, id: &str) -> Result<FlowRunSnapshot> {
        self.initialize().await?;
        self.store.snapshot(id).await
    }

    /// The daemon side of Security Review runs; set once at boot.
    pub fn set_security_host(&self, host: Arc<dyn crate::security::SecurityHost>) {
        let _ = self.security.set(host);
    }

    pub(crate) fn security_host(&self) -> Result<&Arc<dyn crate::security::SecurityHost>> {
        self.security.get().ok_or_else(|| {
            Error::Conflict("security reviews with targets are not available here".into())
        })
    }

    /// Start a flow for no person (a trigger, an in-process caller): it may
    /// not test live targets.
    pub async fn start(
        self: &Arc<Self>,
        workspace: Id,
        user: Id,
        req: StartThreadFlowReq,
    ) -> Result<FlowRunSnapshot> {
        self.start_by(workspace, user, req, false).await
    }

    /// `person`: a signed-in person's own credential asked, which alone may
    /// start a Security Review against live targets.
    pub async fn start_by(
        self: &Arc<Self>,
        workspace: Id,
        user: Id,
        req: StartThreadFlowReq,
        person: bool,
    ) -> Result<FlowRunSnapshot> {
        let by = StartBy {
            person,
            ..StartBy::default()
        };
        self.start_with(workspace, user, req, by).await
    }

    /// [`Self::start_by`] with everything the caller may know ([`StartBy`]).
    pub async fn start_with(
        self: &Arc<Self>,
        workspace: Id,
        user: Id,
        mut req: StartThreadFlowReq,
        by: StartBy,
    ) -> Result<FlowRunSnapshot> {
        self.initialize().await?;
        if req.prompt.trim().is_empty() || req.cwd.trim().is_empty() {
            return Err(Error::Invalid(
                "a prompt and repository directory are required".into(),
            ));
        }
        let attachments = decode_attachments(std::mem::take(&mut req.attachments)).await?;
        start_size(&req)?;
        let cwd = tokio::fs::canonicalize(&req.cwd)
            .await
            .map_err(|e| Error::Invalid(format!("cwd: {e}")))?;
        if !cwd.is_dir() {
            return Err(Error::Invalid("cwd must be a directory".into()));
        }
        // Two flows posting into one thread would interleave their turns.
        if let Some(root) = &req.root_session_id
            && let Some(live) = self.store.live_run_on_root(root, None).await?
        {
            return Err(Error::Conflict(format!(
                "Thread Flow {live} is still active in this thread; finish or cancel it first"
            )));
        }
        let settings = match by.layers {
            Some(layers) => crate::plan::Settings::Layers(layers),
            None => crate::plan::Settings::Override(req.config_override.take()),
        };
        let reach = crate::api::Reach {
            registered: by.human,
            picked: by.picked.as_deref(),
        };
        let (preset, mut config) = crate::plan::resolve(
            self,
            &workspace,
            &req.preset_id,
            settings,
            by.person,
            &reach,
        )
        .await?;
        crate::plan::measurable(self, &cwd, &config).await?;
        let candidates = match (crate::engine::repos::picks(&config), by.candidates) {
            (false, _) => None,
            (true, Some(given)) => Some(given),
            (true, None) => Some(self.own_repositories(&workspace, &reach).await),
        };
        let (branch, base_sha, base_branch) =
            own_branch_request(&cwd, config.read_only, req.branch.take(), req.base.take()).await?;
        let mut resolved = HashMap::new();
        for role in crate::plan::picks(&mut config) {
            let key = serde_json::to_string(&role)?;
            if let Some(value) = resolved.get(&key) {
                *role = FlowRoleAssignment::clone(value);
            } else {
                let value = self.executor.resolve(&workspace, role).await?;
                self.executor.check_account(&user, &value).await?;
                resolved.insert(key, value.clone());
                *role = value;
            }
        }
        let facts = |s: &FlowStepSpec| s.enabled && s.key == crate::engine::FACTS_STEP;
        if config.steps.iter().any(facts)
            && config.roles.collector == FlowRoleAssignment::default()
            && let Some(light) = Box::pin(crate::plan::collector(
                self,
                &workspace,
                &config.roles.planner,
            ))
            .await
        {
            config.roles.collector = light;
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
        let id = by.run_id.unwrap_or_else(new_id);
        let attachments = self.save_attachments(&id, attachments).await?;
        let run = ThreadFlowRun {
            directions: Vec::new(),
            id,
            workspace_id: workspace,
            root_session_id: req.root_session_id,
            preset_id: preset.id,
            preset_name: preset.name,
            title: req
                .title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| prompt_title(&req.prompt)),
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
            goal: None,
            pull_requests: Vec::new(),
            review_scores: Vec::new(),
            attachments,
            outcome: None,
            // The requested name and base until the run cuts its branch.
            branch,
            base_branch,
            base_sha,
            worktree_path: None,
            branches: Vec::new(),
            branch_notice: None,
            plan_changes: Vec::new(),
            permissions: Vec::new(),
            waits: Vec::new(),
        };
        // Once session creation begins, the run and its thread must settle
        // together even if the HTTP caller disconnects.
        let service = self.clone();
        let mut notes = Vec::new();
        if let Some(folder) = by.picked {
            checkpoint(&mut notes, PICKED_FOLDER, folder);
        }
        if let Some(candidates) = candidates {
            checkpoint(&mut notes, crate::engine::repos::CANDIDATES, candidates);
        }
        tokio::spawn(async move { service.persist_start(run, notes).await })
            .await
            .map_err(|error| Error::Internal(format!("starting Thread Flow: {error}")))?
    }

    /// The repositories registered in workspace `wid` that a run started with
    /// `reach` could work in: what its plan may add when the caller did not say.
    async fn own_repositories(
        &self,
        wid: &Id,
        reach: &crate::api::Reach<'_>,
    ) -> Vec<RepoCandidate> {
        let git = otto_state::GitStore::new(self.store.pool.clone());
        let repos = git.list_repos(wid).await.unwrap_or_else(|error| {
            tracing::warn!(%wid, %error, "listing the repositories a plan may add");
            Vec::new()
        });
        let mut out: Vec<RepoCandidate> = Vec::new();
        for repo in repos {
            let scope = crate::api::checkout_scope(&self.store.pool, wid, &repo.path, reach);
            if let Ok(path) = scope.await
                && !out.iter().any(|c| c.path == path)
            {
                out.push(RepoCandidate {
                    name: repo.name,
                    path,
                });
            }
        }
        out
    }

    /// `command` of a check a person or an agent wrote for run `id`, as it runs
    /// from the run's folder.
    async fn homed(&self, id: &str, command: Option<String>) -> Result<Option<String>> {
        let Some(command) = command else {
            return Ok(None);
        };
        Ok(Some(match self.store.checkpoint(id, "repo").await? {
            Some(repo) => {
                serde_json::from_value::<crate::engine::RepoCheckpoint>(repo)?.homed(command)
            }
            None => command,
        }))
    }

    async fn persist_start(
        self: &Arc<Self>,
        mut run: ThreadFlowRun,
        notes: Vec<(&'static str, serde_json::Value)>,
    ) -> Result<FlowRunSnapshot> {
        let now = run.created_at;
        let created_root = run.root_session_id.is_none();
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
        // The preset's standing checks, for every run whatever its steps.
        let checks = (run.config.checks.iter().enumerate())
            .map(|(n, c)| c.row(&run.id, n + 1, run.config.verify_fix_rounds))
            .collect();
        let snap = FlowRunSnapshot {
            run,
            steps,
            tasks: Vec::new(),
            findings: Vec::new(),
            questions: Vec::new(),
            agents: Vec::new(),
            checks,
        };
        if let Err(error) = self.store.insert(&snap, notes).await {
            if created_root && let Some(id) = &snap.run.root_session_id {
                self.executor.discard_root(id).await;
            }
            return Err(error);
        }
        self.notify_root(
            &snap.run,
            &format!(
                "▶ Thread Flow \"{}\" ({}) started.\nObjective: {}",
                snap.run.title,
                snap.run.preset_name,
                clip(&snap.run.prompt, 1_500)
            ),
        )
        .await;
        self.launch(&snap.run.id).await;
        Ok(snap)
    }

    /// Post a progress note to the run's root thread. Best effort.
    pub(crate) async fn notify_root(&self, run: &ThreadFlowRun, message: &str) {
        if let Some(root) = &run.root_session_id {
            self.executor.notify_thread(root, message).await;
        }
    }

    /// Serialize Git integration per repository root, so workers of any
    /// flow on one checkout never race a base snapshot or `git apply`.
    pub(crate) async fn integrate(&self, root: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.integration.lock(root).await
    }

    /// Sample host resources and record them on the run (display only).
    pub(crate) async fn record_resources(&self, id: &str) -> Result<ResourceSnapshot> {
        let run = self.store.run(id).await?;
        let sample = crate::watchdog::sample(&run.cwd, &self.worktrees, &run.config).await?;
        self.store
            .change(id, |snap, _| {
                if !snap.run.status.terminal() {
                    snap.run.metrics.resources = Some(sample.clone());
                }
                Ok(())
            })
            .await?;
        if sample.warning.is_none() {
            self.resource_notices().remove(id);
        }
        Ok(sample)
    }

    fn resource_notices(&self) -> std::sync::MutexGuard<'_, HashSet<Id>> {
        self.resource_notices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Admit new agent work, waiting while the machine is short of disk or
    /// RAM. A breach is re-sampled about 2 s apart, so a short spike costs
    /// seconds; once it holds for three samples the root thread hears why
    /// (once per shortage, however many agents wait) and the wait
    /// re-samples every resource tick until it clears. The run
    /// stays Running and agents already running are never stopped.
    /// `false` = cancelled.
    pub(crate) async fn admit(&self, id: &str, cancel: &CancelSignal) -> Result<bool> {
        let (gap, tick) = if cfg!(test) {
            (Duration::from_millis(10), Duration::from_millis(50))
        } else {
            (Duration::from_secs(2), crate::watchdog::RESOURCE_TICK)
        };
        let run = self.store.run(id).await?;
        if run.metrics.resources.as_ref().is_some_and(|sample| {
            sample.warning.is_none()
                && Utc::now()
                    .signed_duration_since(sample.sampled_at)
                    .num_seconds()
                    < crate::watchdog::RESOURCE_TICK.as_secs() as i64
        }) {
            return Ok(true);
        }
        let mut breaches = 0;
        loop {
            let Some(warning) = self.record_resources(id).await?.warning else {
                return Ok(true);
            };
            breaches += 1;
            // Parallel agents share one breach: the thread hears it once.
            if breaches == 3 && self.resource_notices().insert(id.into()) {
                self.notify_root(
                    &run,
                    &format!("⏳ Thread Flow is waiting for resources before starting more agents: {warning}"),
                )
                .await;
            }
            tokio::select! {
                () = cancel.cancelled() => return Ok(false),
                () = tokio::time::sleep(if breaches < 3 { gap } else { tick }) => {}
            }
        }
    }

    pub(crate) async fn remove_checkout(&self, root: &Path, path: &Path) {
        if let Err(error) = crate::token_opt::remove_worktree(root, path).await {
            tracing::warn!(?path, %error, "removing Thread Flow worktree");
        }
    }

    /// Remove checkout `path` of a run in `repo`: its worktree, or each
    /// repository's worktree in it and then the folder with its loose files.
    pub(crate) async fn remove_workspace(&self, repo: &RepoCheckpoint, path: &Path) {
        if repo.one().is_some() {
            let git = repo.git_cwd("").unwrap_or_default();
            return self.remove_checkout(&git, path).await;
        }
        for rel in repo.repos.keys() {
            let worktree = path.join(rel);
            if worktree.is_dir() {
                let git = repo.git_cwd(rel).unwrap_or_default();
                self.remove_checkout(&git, &worktree).await;
            }
        }
        // A failed Git cleanup stays registered and visible for diagnosis.
        if repo.repos.keys().all(|rel| !path.join(rel).exists()) {
            let _ = tokio::fs::remove_dir_all(path).await;
        }
    }

    async fn cleanup_worktrees(&self, id: &str) -> Result<()> {
        // The context files handed to its agents in the run's own folder.
        if let Ok(run) = self.store.run(id).await
            && let Some(dir) = crate::token_opt::own_context_dir(Path::new(&run.cwd), id).await
        {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
        let directory = self.worktrees.join(id);
        let mut entries = match tokio::fs::read_dir(&directory).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(Error::Internal(error.to_string())),
        };
        let repo: RepoCheckpoint = match self.store.checkpoint(id, "repo").await? {
            Some(repo) => serde_json::from_value(repo)?,
            None => {
                // Stopped before its plan chose the repositories: what that
                // turn read may still be here.
                if let Ok(run) = self.store.run(id).await {
                    let copy = directory.join(crate::engine::READING);
                    crate::branch::drop_read(Path::new(&run.cwd), &copy, &self.worktrees).await;
                    let _ = tokio::fs::remove_dir(directory).await;
                }
                return Ok(());
            }
        };
        if repo.repos.is_empty() {
            return Ok(());
        }
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| Error::Internal(e.to_string()))?
        {
            // The run's own worktrees go last, and differently (below).
            if repo.own_branch() && entry.file_name() == crate::engine::INTEGRATION_DIR {
                continue;
            }
            if entry.file_type().await.is_ok_and(|kind| kind.is_dir()) {
                self.remove_workspace(&repo, &entry.path()).await;
            }
        }
        if repo.own_branch() {
            self.retire_branches(id, &repo).await;
        }
        // Remove the run's empty container. A failed Git cleanup leaves the
        // checkout registered and visible for diagnosis.
        let _ = tokio::fs::remove_dir(directory).await;
        Ok(())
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
            let drive = otto_core::heap(|| crate::engine::drive(&self, &id, &signal));
            let driven = std::panic::AssertUnwindSafe(drive)
                .catch_unwind()
                .await
                .unwrap_or_else(|_| Err(Error::Internal("Thread Flow worker panicked".into())));
            // Recoverable stops park the run (every turn and worktree kept);
            // only a stop no Resume can fix fails it.
            let mut stop = None;
            if let Err(error) = driven
                && !signal.is_cancelled()
            {
                let classified = crate::engine::outcome::classify(&error);
                match self
                    .store
                    .change(&id, |snap, _| {
                        let live = matches!(
                            snap.run.status,
                            RunStatus::Running | RunStatus::Queued | RunStatus::WaitingInput
                        );
                        if live {
                            let reason = match classified.resume.as_str() {
                                "" => classified.reason.clone(),
                                resume => format!("{} {resume}", classified.reason),
                            };
                            park(snap, classified.status, Some(reason));
                        }
                        Ok(live)
                    })
                    .await
                {
                    Ok(true) => stop = Some(classified),
                    Ok(false) => {}
                    Err(write_error) => {
                        tracing::error!(%id, %error, %write_error, "settling Thread Flow failure");
                    }
                }
            }
            // A stopped run always leaves a result; a failed one's is put in
            // better words later, however long that takes.
            if let Err(error) = crate::engine::outcome::record(&self, &id, stop).await {
                tracing::warn!(%id, %error, "writing a stopped Thread Flow's result");
            }
            // The engine's tests script every turn; this is a real summarizer's.
            if !cfg!(test) {
                tokio::spawn(crate::engine::outcome::rewrite(self.clone(), id.clone()));
            }
            self.lock.remove_run(&id);
            let _ = self.lock_metrics(&id).await;
            // Clean up worktrees on final Completed/Cancelled runs; preserve
            // Failed runs' worktrees so Continue/Resume can pick up cleanly.
            if self
                .store
                .run(&id)
                .await
                .is_ok_and(|run| matches!(run.status, RunStatus::Completed | RunStatus::Cancelled))
                && let Err(error) = self.cleanup_worktrees(&id).await
            {
                tracing::warn!(%id, %error, "cleaning up Thread Flow worktrees");
            }
            let mut jobs = self.jobs.lock().await;
            let state = self.store.run(&id).await;
            if state
                .as_ref()
                .is_ok_and(|run| run.status == RunStatus::Running)
            {
                signal = CancelSignal::new();
                jobs.insert(id.clone(), signal.clone());
            } else {
                jobs.remove(&id);
                drop(jobs);
                if let Ok(run) = state
                    && let Some(note) = settled_notice(&run)
                {
                    self.notify_root(&run, &note).await;
                }
                break;
            }
        }
    }

    /// Append a course correction without rewriting the original objective.
    /// A rethink stops in-flight turns through the ordinary pause path. The
    /// plan and the interrupted work run in order on the next resume.
    pub async fn direct(
        self: &Arc<Self>,
        id: &str,
        user: &Id,
        req: DirectFlowReq,
    ) -> Result<FlowRunSnapshot> {
        self.initialize().await?;
        let message = req.message.trim().to_owned();
        if message.is_empty() || message.len() > 2_000 {
            return Err(Error::Invalid("enter a direction of 1–2000 bytes".into()));
        }
        let service = self.clone();
        let id = id.to_owned();
        let by = user.clone();
        tokio::spawn(async move {
            let jobs = service.jobs.lock().await;
            service
                .store
                .change(&id, |snap, _| {
                    if snap.run.status.terminal() || snap.run.directions.len() >= 12 {
                        return Err(Error::Conflict(
                            "this flow cannot accept another direction".into(),
                        ));
                    }
                    snap.run.directions.push(FlowDirection {
                        id: new_id(),
                        by,
                        message,
                        at: Utc::now(),
                        rethink: req.rethink,
                        plan: None,
                    });
                    if req.rethink {
                        park(
                            snap,
                            RunStatus::Paused,
                            Some("Resume to rethink the remaining work.".into()),
                        );
                    }
                    Ok(())
                })
                .await?;
            if req.rethink
                && let Some(signal) = jobs.get(&id)
            {
                signal.cancel();
            }
            drop(jobs);
            service.snapshot(&id).await
        })
        .await
        .map_err(|error| Error::Internal(format!("redirecting Thread Flow: {error}")))?
    }

    pub async fn control(
        self: &Arc<Self>,
        id: &str,
        req: ControlFlowReq,
    ) -> Result<FlowRunSnapshot> {
        self.initialize().await?;
        let service = self.clone();
        let id = id.to_string();
        tokio::spawn(async move { service.apply_control(&id, req).await })
            .await
            .map_err(|error| Error::Internal(format!("controlling Thread Flow: {error}")))?
    }

    async fn apply_control(
        self: &Arc<Self>,
        id: &str,
        req: ControlFlowReq,
    ) -> Result<FlowRunSnapshot> {
        // As at start: two flows driving one thread would interleave turns.
        // Resume, and a skip that revives a failed flow, both restart it.
        let run = self.store.run(id).await?;
        if (req.action == ControlAction::Resume
            || (req.action == ControlAction::SkipStep && run.status == RunStatus::Failed))
            && let Some(root) = run.root_session_id
            && let Some(live) = self.store.live_run_on_root(&root, Some(id)).await?
        {
            return Err(Error::Conflict(format!(
                "Thread Flow {live} is still active in this thread; finish or cancel it first"
            )));
        }
        // When resuming a failed flow, inspect recent manual replies OUTSIDE
        // the global integration/jobs locks so slow transcript replays never
        // block other flows. Re-verify the failed step inside the lock below.
        let adopted_for_step = if req.action == ControlAction::Resume {
            let current_snap = self.store.snapshot(id).await?;
            if current_snap.run.status == RunStatus::Failed {
                let failed_idx = current_snap.steps.iter().position(|s| {
                    s.status == StepStatus::Failed
                        || Some(&s.id) == current_snap.run.current_step_id.as_ref()
                });
                let failed_step = failed_idx.map(|i| &current_snap.steps[i]);
                let failed_step_id = failed_step.map(|s| s.id.clone());
                let failed_at = current_snap.run.finished_at;
                let since = failed_at.unwrap_or(current_snap.run.updated_at);
                // `adopt_reply: true` ("Use reply") explicitly imports ONLY from
                // the shared root thread; plain Resume (`adopt_reply: false`)
                // inspects ONLY the failed step's own worker session.
                let mut candidates: Vec<Id> = Vec::new();
                if req.adopt_reply {
                    if let Some(root) = &current_snap.run.root_session_id {
                        candidates.push(root.clone());
                    }
                } else {
                    let step_started = failed_step.and_then(|s| s.started_at);
                    if let Some(worker) = current_snap
                        .agents
                        .iter()
                        .rev()
                        .filter(|a| step_started.is_none_or(|st| a.started_at >= st))
                        // Not one that worked beside the failed step.
                        .filter(|a| a.step_id.is_none() || a.step_id == failed_step_id)
                        .find_map(|a| a.session_id.clone())
                    {
                        candidates.push(worker);
                    }
                }
                let mut found = None;
                for sid in candidates {
                    if let Some(reply) = self.executor.latest_reply_after(&sid, since).await
                        && let Ok(report) = crate::engine::parse_report_strict(&reply)
                        && (!report.questions.is_empty() || !report.summary.trim().is_empty())
                    {
                        found = failed_step_id
                            .clone()
                            .map(|step_id| (step_id, failed_at, report));
                        break;
                    }
                }
                if req.adopt_reply && found.is_none() {
                    return Err(Error::Conflict(
                        "No completed JSON report was found in the thread after this step failed."
                            .into(),
                    ));
                }
                found
            } else {
                None
            }
        } else {
            None
        };
        // Order the durable transition and its cancellation against the loop
        // that hands a stopped attempt to its replacement. Integration needs
        // no lock here: re-applying an integrated slice is a no-op.
        let jobs = self.jobs.lock().await;
        let (restart, was_failed_cancel) = self
            .store
            .change(id, |snap, out| {
                let status = snap.run.status;
                match req.action {
                    ControlAction::Pause
                        if matches!(
                            status,
                            RunStatus::Running | RunStatus::Queued | RunStatus::WaitingInput
                        ) =>
                    {
                        park(snap, RunStatus::Paused, req.reason);
                        Ok((true, false))
                    }
                    ControlAction::Resume
                        if matches!(status, RunStatus::Paused | RunStatus::Failed) =>
                    {
                        let prior_finished_at = snap.run.finished_at;
                        let prior_error = snap.run.error_message.take();
                        // The stopped run's result gives way to the new attempt's.
                        if snap.run.outcome.take().is_some() {
                            snap.run.summary_markdown = None;
                        }
                        snap.run.finished_at = None;
                        // Lift legacy 600 s step budgets (now unlimited) —
                        // including runs started under 0.7.9's 600 s default —
                        // and any budget that just stopped this run.
                        let budget_error = prior_error
                            .as_deref()
                            .is_some_and(|e| e.contains("active-time budget"));
                        if budget_error
                            || matches!(
                                snap.run.config.default_step_budget_secs,
                                0 | LEGACY_STEP_BUDGET_SECS
                            )
                        {
                            for step in &mut snap.steps {
                                if !matches!(step.status, StepStatus::Completed | StepStatus::Skipped)
                                    && (step.budget_secs == LEGACY_STEP_BUDGET_SECS
                                        || (budget_error && step.status == StepStatus::Failed))
                                {
                                    step.budget_secs = 0;
                                }
                            }
                        }
                        // A resumed task gets a fresh fix allowance.
                        for task in &snap.tasks {
                            if task.status == TaskStatus::NeedsFixes {
                                checkpoint(out, &format!("fix-base:{}", task.id), task.fix_attempts);
                            }
                        }
                        if status == RunStatus::Failed {
                            let failed_idx = snap.steps.iter().position(|s| {
                                s.status == StepStatus::Failed
                                    || Some(&s.id) == snap.run.current_step_id.as_ref()
                            });
                            if let Some(idx) = failed_idx {
                                let step_id = snap.steps[idx].id.clone();
                                let step_key = snap.steps[idx].step_key.clone();
                                let step_kind = snap.run.config.steps.get(idx).map(|s| s.kind);
                                let report = adopted_for_step
                                    .as_ref()
                                    .filter(|(sid, fat, _)| {
                                        *sid == step_id && *fat == prior_finished_at
                                    })
                                    .map(|(_, _, r)| r);
                                if let Some(report) = report {
                                    // Validate and deduplicate question drafts
                                    // first: only enter WaitingInput if at
                                    // least one new open blocking question is
                                    // actually added.
                                    let now = Utc::now();
                                    let mut added_questions = 0usize;
                                    let delegated = snap.run.config.delegate_questions_to_ai
                                        || snap.run.config.steps.get(idx).is_some_and(|step| step.delegate_to_ai);
                                    for draft in report.questions.iter().take(10) {
                                        let q_text = draft.question.trim();
                                        if q_text.is_empty() {
                                            continue;
                                        }
                                        if snap.questions.iter().any(|q| {
                                            q.step_key.as_deref() == Some(step_key.as_str())
                                                && q.question.trim() == q_text
                                        }) {
                                            continue;
                                        }
                                        snap.questions.push(ThreadFlowQuestion {
                                            id: new_id(),
                                            run_id: snap.run.id.clone(),
                                            task_id: None,
                                            step_key: Some(step_key.clone()),
                                            question: q_text.to_string(),
                                            context: draft.context.clone(),
                                            options: draft.options.clone(),
                                            status: QuestionStatus::Open,
                                            answer: None,
                                            answered_by: None,
                                            blocking: !delegated,
                                            created_at: now,
                                            answered_at: None,
                                            recommended: draft.options.first().cloned(),
                                            auto_answer_at: None,
                                        });
                                        added_questions += 1;
                                    }
                                    if added_questions > 0 {
                                        snap.steps[idx].status = if delegated { StepStatus::Pending } else { StepStatus::WaitingInput };
                                        snap.steps[idx].finished_at = None;
                                        snap.run.current_step_id = Some(step_id);
                                        snap.run.status = if delegated { RunStatus::Running } else { RunStatus::WaitingInput };
                                        return Ok((false, false));
                                    }
                                    // Only adopt a summary on steps whose sole
                                    // durable output is `output_summary`:
                                    // never drop findings on `security_scan`
                                    // or tasks on `Plan` steps.
                                    let summary_only_step = step_kind.is_some_and(|kind| {
                                        crate::engine::summary_only(kind, &step_key)
                                    }) && report.findings.is_empty();
                                    if summary_only_step && !report.summary.trim().is_empty() {
                                        snap.steps[idx].status = StepStatus::Completed;
                                        snap.steps[idx].output_summary =
                                            Some(report.summary.clone());
                                        snap.steps[idx].finished_at = Some(Utc::now());
                                        if matches!(
                                            step_kind,
                                            Some(StepKind::Summary | StepKind::FinalSummary)
                                        ) {
                                            snap.run.summary_markdown =
                                                Some(report.summary.clone());
                                            if snap.run.config.capture_before_after
                                                && !report.comparison.is_empty()
                                            {
                                                snap.run.comparison =
                                                    Some(report.comparison.clone());
                                            }
                                        }
                                        snap.run.status = RunStatus::Running;
                                        return Ok((false, false));
                                    }
                                }
                                if req.adopt_reply {
                                    return Err(Error::Conflict(
                                        "The thread reply did not contain adoptable questions or a summary for this step."
                                            .into(),
                                    ));
                                }
                                let step = &mut snap.steps[idx];
                                step.status = StepStatus::Pending;
                                step.finished_at = None;
                            }
                        }
                        if blocking_questions(snap) {
                            snap.run.status = RunStatus::WaitingInput;
                            if let Some(step) = snap.steps.iter_mut().find(|step| {
                                Some(&step.id) == snap.run.current_step_id.as_ref()
                                    && !matches!(
                                        step.status,
                                        StepStatus::Completed | StepStatus::Skipped
                                    )
                            }) {
                                step.status = StepStatus::WaitingInput;
                                step.finished_at = None;
                            }
                        } else {
                            snap.run.status = RunStatus::Running;
                        }
                        Ok((false, false))
                    }
                    ControlAction::Cancel if !status.terminal() || status == RunStatus::Failed => {
                        park(snap, RunStatus::Cancelled, req.reason);
                        Ok((true, status == RunStatus::Failed))
                    }
                    ControlAction::SkipStep
                        if !status.terminal() || status == RunStatus::Failed =>
                    {
                        let index = snap
                            .steps
                            .iter()
                            .position(|s| {
                                req.step_key.as_deref().map_or(
                                    Some(&s.id) == snap.run.current_step_id.as_ref()
                                        || s.status == StepStatus::Failed,
                                    |key| s.step_key == key,
                                )
                            })
                            .ok_or_else(|| Error::NotFound("flow step".into()))?;
                        if !snap
                            .run
                            .config
                            .steps
                            .get(index)
                            .is_some_and(|step| step.skippable)
                            || !matches!(
                                snap.steps[index].status,
                                StepStatus::Pending
                                    | StepStatus::Running
                                    | StepStatus::WaitingInput
                                    | StepStatus::Failed
                            )
                        {
                            return Err(Error::Conflict("this step cannot be skipped".into()));
                        }
                        // Skipping a later step of a failed run leaves it failed.
                        let current = snap.run.current_step_id.as_ref()
                            == Some(&snap.steps[index].id)
                            || snap.steps[index].status == StepStatus::Failed;
                        if current {
                            park(
                                snap,
                                if matches!(status, RunStatus::WaitingInput | RunStatus::Failed) {
                                    RunStatus::Running
                                } else {
                                    status
                                },
                                None,
                            );
                            snap.run.finished_at = None;
                            for q in &mut snap.questions {
                                if q.status == QuestionStatus::Open
                                    && q.step_key.as_ref() == Some(&snap.steps[index].step_key)
                                {
                                    q.status = QuestionStatus::Dismissed;
                                    q.answered_at = Some(Utc::now());
                                }
                            }
                            restore_answered_tasks(snap);
                        }
                        // A plan change can send a review's open fix to Build: the
                        // review makes it again. A fix it is building now goes on.
                        let mut rows = snap.steps.iter().zip(&snap.run.config.steps);
                        let fixing = rows.any(|(row, spec)| {
                            spec.kind == StepKind::FixLoop && row.status == StepStatus::Running
                        });
                        if snap.run.config.steps[index].kind == StepKind::Implement && !fixing {
                            for task in (snap.tasks.iter_mut()).filter(|t| {
                                !matches!(t.status, TaskStatus::Done | TaskStatus::Skipped)
                            }) {
                                if crate::engine::stands_again(&mut snap.findings, &task.id) {
                                    task.status = TaskStatus::Skipped;
                                    task.updated_at = Utc::now();
                                }
                            }
                        }
                        let step = &mut snap.steps[index];
                        step.status = StepStatus::Skipped;
                        step.output_summary = req.reason;
                        step.finished_at = Some(Utc::now());
                        Ok((current, false))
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
        let status = self.store.run(id).await?.status;
        // For runs that were already Failed (no active job running inside the
        // worktrees), clean up immediately; cancelling a live run lets its
        // supervisor loop remove worktrees once agents finish stopping.
        if was_failed_cancel
            && status == RunStatus::Cancelled
            && let Err(error) = self.cleanup_worktrees(id).await
        {
            tracing::warn!(%id, %error, "cleaning up cancelled Thread Flow worktrees");
        }
        if matches!(status, RunStatus::Running | RunStatus::Cancelled) {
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
        let service = self.clone();
        let (id, qid, actor) = (id.to_string(), qid.to_string(), actor.to_string());
        tokio::spawn(async move { service.apply_answer(&id, &qid, &actor, req).await })
            .await
            .map_err(|error| Error::Internal(format!("answering Thread Flow question: {error}")))?
    }

    async fn apply_answer(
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
                let result = q.clone();
                restore_answered_tasks(snap);
                Ok((result, resume_waiting(snap)))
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
                    if status != task.status
                        && (matches!(
                            task.status,
                            TaskStatus::InProgress | TaskStatus::InReview | TaskStatus::Done
                        ) || !matches!(
                            status,
                            TaskStatus::Pending | TaskStatus::NeedsFixes | TaskStatus::Skipped
                        ))
                    {
                        return Err(Error::Conflict(
                            "the engine owns active task status and completion after integration"
                                .into(),
                        ));
                    }
                    task.status = status;
                }
                if matches!(task.status, TaskStatus::Done | TaskStatus::ReadyForReview)
                    && !skills_passed(task, snap.run.config.enforce_skill_evals)
                {
                    return Err(Error::Conflict(
                        "the task is missing required skill checks".into(),
                    ));
                }
                task.updated_at = Utc::now();
                Ok(task.clone())
            })
            .await
    }

    pub async fn add_check(&self, id: &str, mut req: AddFlowCheckReq) -> Result<ThreadFlowCheck> {
        req.command = self.homed(id, req.command).await?;
        self.store
            .change(id, |snap, _| {
                ensure_open(snap)?;
                let now = Utc::now();
                let check = ThreadFlowCheck {
                    id: new_id(),
                    run_id: snap.run.id.clone(),
                    seq: snap.checks.iter().map(|c| c.seq).max().unwrap_or(0) + 1,
                    title: req.title,
                    detail: req.detail,
                    kind: req.kind,
                    priority: req.priority,
                    command: req.command,
                    how: req.how,
                    expect: req.expect,
                    method: req.method.unwrap_or(CheckMethod::for_kind(req.kind)),
                    metric: req.metric,
                    requests: req.requests,
                    source: if req.by_agent { BY_AGENT } else { "user" }.into(),
                    task_ids: req.task_ids,
                    status: CheckStatus::Pending,
                    attempts: 0,
                    rounds_allowed: snap.run.config.verify_fix_rounds,
                    preexisting: false,
                    evidence: Vec::new(),
                    triage: None,
                    decision: None,
                    expected_secs: None,
                    expected_why: None,
                    created_at: now,
                    updated_at: now,
                };
                validate_check(snap, &check, true)?;
                snap.checks.push(check.clone());
                Ok(check)
            })
            .await
    }

    pub async fn update_check(
        self: &Arc<Self>,
        id: &str,
        cid: &str,
        actor: &str,
        req: UpdateFlowCheckReq,
    ) -> Result<ThreadFlowCheck> {
        // Like an answer: a decision that resumes the run must relaunch it
        // even if the HTTP caller disconnects after the commit.
        let service = self.clone();
        let (id, cid, actor) = (id.to_string(), cid.to_string(), actor.to_string());
        tokio::spawn(async move { service.apply_check_update(&id, &cid, &actor, req).await })
            .await
            .map_err(|error| Error::Internal(format!("updating Thread Flow check: {error}")))?
    }

    async fn apply_check_update(
        self: &Arc<Self>,
        id: &str,
        cid: &str,
        actor: &str,
        mut req: UpdateFlowCheckReq,
    ) -> Result<ThreadFlowCheck> {
        if let Some(command) = req.command.take() {
            req.command = Some(self.homed(id, command).await?);
        }
        let req_status = req.status.is_some();
        // Run again, even on the same code: Otto's earlier run is no answer.
        let again = req.status == Some(CheckStatus::Pending)
            || req.decision == Some(CheckDecisionKind::Fix);
        let (check, resume) = self
            .store
            .change(id, |snap, out| {
                ensure_open(snap)?;
                let config = &snap.run.config;
                let (rounds, explore) = (config.verify_fix_rounds, config.explore_rounds);
                let explores = config.explore_on_miss;
                let check = snap
                    .checks
                    .iter_mut()
                    .find(|c| c.id == cid)
                    .ok_or_else(|| Error::NotFound("flow check".into()))?;
                let now = Utc::now();
                let reset = |check: &mut ThreadFlowCheck| {
                    check.status = CheckStatus::Pending;
                    check.triage = None;
                    check.decision = None;
                };
                let edited = req.title.is_some()
                    || req.detail.is_some()
                    || req.kind.is_some()
                    || req.command.is_some()
                    || req.how.is_some()
                    || req.expect.is_some()
                    || req.metric.is_some()
                    || req.requests.is_some();
                // A check stored before the command rule still takes decisions.
                let commanded =
                    req.kind.is_some() || req.command.is_some() || req.requests.is_some();
                macro_rules! set {
                    ($($field:ident),+) => { $(if let Some(v) = req.$field { check.$field = v; })+ };
                }
                set!(title, detail, kind, priority, command, how, expect, metric, requests, method, task_ids);
                if edited {
                    reset(check);
                }
                // A replay check stays one: its verifier always runs it.
                if commanded && req.by_agent && check.source != "record" {
                    check.source = BY_AGENT.into();
                } else if commanded && check.source == BY_AGENT {
                    check.source = "user".into();
                }
                if again {
                    checkpoint(out, &crate::engine::asked_again_key(&check.id), now);
                }
                match req.status {
                    None => {}
                    Some(CheckStatus::NotRelevant) => check.status = CheckStatus::NotRelevant,
                    Some(CheckStatus::Pending) => reset(check),
                    Some(_) => {
                        return Err(Error::Invalid(
                            "a check's status can only be set to not_relevant, or pending to reopen"
                                .into(),
                        ));
                    }
                }
                let decided = req.decision.is_some();
                if let Some(decision) = req.decision {
                    let human = check.kind == CheckKind::Human;
                    let open = matches!(
                        check.status,
                        CheckStatus::Pending | CheckStatus::Failed | CheckStatus::NeedsDecision
                    );
                    if !(check.status == CheckStatus::NeedsDecision || human && open) {
                        return Err(Error::Conflict(
                            "only a check that needs a decision, or an open human check, takes one"
                                .into(),
                        ));
                    }
                    let note = req.note.unwrap_or_default();
                    let round = check.attempts;
                    let verdict = |passed: bool, summary: &str| CheckEvidence {
                        round,
                        kind: EvidenceKind::Note,
                        passed,
                        summary: summary.into(),
                        command: None,
                        exit_code: None,
                        output_tail: String::new(),
                        value: None,
                        files: Vec::new(),
                        session_id: None,
                        at: now,
                        api: None,
                        run_by: CheckRunBy::Agent,
                        duration_secs: None,
                        lock_wait_secs: None,
                        timed_out: false,
                        blocked: None,
                    };
                    match decision {
                        CheckDecisionKind::Passed | CheckDecisionKind::Fails if !human => {
                            return Err(Error::Invalid(
                                "only a person's own (human) check is passed or failed by decision"
                                    .into(),
                            ));
                        }
                        CheckDecisionKind::Fails if note.trim().is_empty() => {
                            return Err(Error::Invalid("say what fails in the note".into()));
                        }
                        CheckDecisionKind::Fix => {
                            check.status = CheckStatus::Failed;
                            // Continuing a Moonshot target grants explore rounds.
                            check.rounds_allowed += if explores && check.kind == CheckKind::Metric {
                                explore
                            } else {
                                rounds
                            };
                        }
                        CheckDecisionKind::Skip => check.status = CheckStatus::Skipped,
                        CheckDecisionKind::NotRelevant => check.status = CheckStatus::NotRelevant,
                        CheckDecisionKind::Passed => {
                            check.status = CheckStatus::Passed;
                            let summary = if note.trim().is_empty() { "Passed by a person" } else { &note };
                            record_evidence(check, verdict(true, summary));
                        }
                        CheckDecisionKind::Fails => {
                            check.status = CheckStatus::Failed;
                            record_evidence(check, verdict(false, &note));
                        }
                    }
                    check.decision = Some(CheckDecision {
                        decision,
                        note,
                        by: actor.into(),
                        at: now,
                    });
                }
                check.updated_at = now;
                let check = check.clone();
                validate_check(snap, &check, commanded)?;
                // A not-relevant mark or an edit that reopens the check can
                // release the wait as a decision does.
                Ok((check, (decided || req_status || edited) && resume_waiting(snap)))
            })
            .await?;
        if resume {
            self.launch(id).await;
        }
        Ok(check)
    }

    pub(crate) fn evidence_dir(&self, run: &str, check: &str, round: u32) -> PathBuf {
        self.evidence.join(run).join(check).join(round.to_string())
    }

    /// Write the request's attachments beside the run's evidence (removed
    /// with it): `<n>.<subtype>`, the person's name kept in the record.
    async fn save_attachments(
        &self,
        run: &str,
        decoded: Vec<(Option<String>, String, Vec<u8>)>,
    ) -> Result<Vec<FlowAttachment>> {
        use sha2::{Digest, Sha256};
        let dir = self.evidence.join(run).join("attachments");
        let io = |e: std::io::Error| Error::Internal(format!("storing a flow attachment: {e}"));
        if !decoded.is_empty() {
            tokio::fs::create_dir_all(&dir).await.map_err(io)?;
        }
        let mut out = Vec::with_capacity(decoded.len());
        for (n, (name, mime, bytes)) in decoded.into_iter().enumerate() {
            let ext = mime.rsplit('/').next().unwrap_or("bin");
            let path = dir.join(format!("{n}.{ext}"));
            otto_core::fs_atomic::write_atomic_async(&path, &bytes)
                .await
                .map_err(io)?;
            let digest = Sha256::digest(&bytes);
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut sha256 = String::with_capacity(64);
            for b in digest {
                sha256.push(HEX[(b >> 4) as usize] as char);
                sha256.push(HEX[(b & 0x0f) as usize] as char);
            }
            out.push(FlowAttachment {
                name: clip(&name.unwrap_or_default(), 255).to_string(),
                mime,
                bytes: bytes.len() as u64,
                sha256,
                path: path.to_string_lossy().into_owned(),
            });
        }
        Ok(out)
    }

    /// Attachment `n` of a run's request and its content type.
    pub async fn attachment(&self, id: &str, n: usize) -> Result<(Vec<u8>, String)> {
        let run = self.store.run(id).await?;
        let a = run
            .attachments
            .into_iter()
            .nth(n)
            .ok_or_else(|| Error::NotFound("flow attachment".into()))?;
        let bytes = tokio::fs::read(&a.path)
            .await
            .map_err(|_| Error::NotFound("flow attachment".into()))?;
        Ok((bytes, a.mime))
    }

    /// The Record step's kept folder (`cases.jsonl`, `recording/`): beside
    /// the run's evidence, readable by its threads and removed with it.
    pub(crate) fn recording(&self, run: &str) -> PathBuf {
        self.evidence.join(run).join("cases")
    }

    /// One copied evidence file of a check and its content type.
    pub async fn evidence_file(
        &self,
        id: &str,
        cid: &str,
        round: u32,
        name: &str,
    ) -> Result<(Vec<u8>, &'static str)> {
        let snap = self.store.snapshot(id).await?;
        let known = snap.checks.iter().any(|c| {
            c.id == cid
                && c.evidence
                    .iter()
                    .any(|e| e.round == round && e.files.iter().any(|f| f == name))
        });
        let kind = crate::engine::evidence_type(name);
        let (true, Some(kind)) = (known, kind) else {
            return Err(Error::NotFound("evidence file".into()));
        };
        let bytes = tokio::fs::read(self.evidence_dir(id, cid, round).join(name))
            .await
            .map_err(|_| Error::NotFound("evidence file".into()))?;
        Ok((bytes, kind))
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

    /// A person allows (once) or denies permission request `pid` of run `id`.
    /// The caller checks that they may act in the thread that asks.
    pub async fn answer_permission(
        &self,
        id: &str,
        pid: &str,
        by: &str,
        allow: bool,
        note: Option<&str>,
    ) -> Result<()> {
        let run = self.store.run(id).await?;
        let asked = (run.permissions.iter())
            .find(|p| p.id == pid)
            .ok_or_else(|| Error::NotFound("permission request".into()))?;
        if asked.status != PermissionStatus::Waiting {
            return Err(Error::Conflict("the request is already decided".into()));
        }
        if asked.elsewhere {
            return Err(Error::Conflict(
                "this request is answered in Otto's approvals".into(),
            ));
        }
        let why = match (allow, note) {
            (true, _) => None,
            (false, None) => Some("A person denied it. Go on without it.".to_string()),
            (false, Some(note)) => Some(format!("A person denied it: {note}")),
        };
        (self.executor)
            .answer_permission(&asked.thread_id, &asked.request_id, by, why.as_deref())
            .await?;
        let status = match allow {
            true => PermissionStatus::Allowed,
            false => PermissionStatus::Denied,
        };
        self.store
            .change(id, |snap, _| {
                if let Some(p) = snap.run.permissions.iter_mut().find(|p| p.id == pid) {
                    p.settle(status, Some(by), note.unwrap_or_default());
                }
                Ok(())
            })
            .await
    }

    /// A decision about wait `wid` of run `id`, by its lead or by a person,
    /// who may also decide before anybody asked. What runs is told by the
    /// engine that looks after it; the first decision that ends it counts.
    /// The caller checks that a person may act in the run.
    pub async fn answer_wait(&self, id: &str, wid: &str, answer: FlowWaitAnswer) -> Result<()> {
        if answer.reason.trim().is_empty() {
            return Err(Error::Invalid("a reason is required".into()));
        }
        self.store
            .change(id, |snap, _| {
                let wait = (snap.run.waits.iter_mut())
                    .find(|w| w.id == wid)
                    .ok_or_else(|| Error::NotFound("flow wait".into()))?;
                let by_lead = matches!(answer.by.as_str(), BY_AI | BY_RULE);
                if wait.ended_at.is_some()
                    || wait.stopped().is_some()
                    || (by_lead && wait.asked_at.is_none())
                {
                    return Err(Error::Conflict("this wait is already over".into()));
                }
                let now = Utc::now();
                let elapsed = now.signed_duration_since(wait.started_at).num_seconds();
                wait.answers.push(FlowWaitAnswer {
                    at: now,
                    elapsed_secs: elapsed.max(0) as u64,
                    last_line: wait.last_line.clone(),
                    ..answer
                });
                wait.asked_at = None;
                wait.asks_person = false;
                Ok(())
            })
            .await
    }

    /// Person `by` decides about wait `wid` of run `id`. The caller checks
    /// that they may act in the thread that waits.
    pub async fn decide_wait(
        &self,
        id: &str,
        wid: &str,
        by: &str,
        req: AnswerFlowWaitReq,
    ) -> Result<()> {
        let (reason, how) = (req.reason.trim(), req.how.trim());
        if reason.len() > 2_000 || how.len() > 2_000 {
            return Err(Error::Invalid("keep each text under 2000 bytes".into()));
        }
        if (req.look_again_minutes).is_some_and(|m| !m.is_finite() || m <= 0.0) {
            return Err(Error::Invalid(
                "`look_again_minutes` must be more than 0".into(),
            ));
        }
        let answer = FlowWaitAnswer {
            word: req.word,
            reason: match reason {
                "" => "A person decided it".into(),
                reason => reason.into(),
            },
            how: how.into(),
            look_again_minutes: req.look_again_minutes,
            by: by.into(),
            at: Utc::now(),
            elapsed_secs: 0,
            last_line: String::new(),
        };
        self.answer_wait(id, wid, answer).await
    }

    /// `by` accepts finding `fid` of run `id`, settled or not, as a known
    /// issue.
    pub async fn accept_finding(&self, id: &str, fid: &str, by: &str) -> Result<()> {
        self.store
            .change(id, |snap, _| {
                let finding = snap.findings.iter_mut().find(|f| f.id == fid);
                finding
                    .ok_or_else(|| Error::NotFound("flow finding".into()))?
                    .accept(Some(by));
                Ok(())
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
                if (f.status == FindingStatus::Deduped) != f.duplicate_of.is_some() {
                    return Err(Error::Invalid(
                        "duplicate_of is required for deduped findings and reserved for that status".into(),
                    ));
                }
                if f.status == FindingStatus::Assigned && f.assigned_task_id.is_none() {
                    return Err(Error::Invalid("an assigned finding needs assigned_task_id".into()));
                }
                f.updated_at = Utc::now();
                let updated = f.clone();
                if let Some(primary) = &updated.duplicate_of {
                    for duplicate in snap.findings.iter_mut().filter(|f| f.duplicate_of.as_deref() == Some(fid)) {
                        duplicate.duplicate_of = Some(primary.clone());
                        duplicate.updated_at = updated.updated_at;
                    }
                }
                if updated.status == FindingStatus::Refuted {
                    crate::engine::review::reopen(&mut snap.findings, &updated.id);
                }
                Ok(updated)
            })
            .await
    }

    pub fn heavy_status(&self) -> HeavyLockStatus {
        self.lock.status()
    }

    /// The HTTP route: a bounded wait and a lease that expires.
    pub async fn acquire(
        &self,
        req: AcquireHeavyLockReq,
        cancel: &CancelSignal,
    ) -> Result<HeavyLockLease> {
        let wait = Duration::from_secs(req.timeout_secs.unwrap_or(600).clamp(1, 86_400));
        self.admit_heavy(req, cancel, Some(wait), None).await
    }

    /// `wait: None` is the engine's own heavy turn: it waits as long as the
    /// run lives and holds a lease with no expiry until its agent settles
    /// (`remove_agent`), so a long build is never cut off. `step`: the
    /// agent's own, which may run beside the current one.
    pub(crate) async fn admit_heavy(
        &self,
        req: AcquireHeavyLockReq,
        cancel: &CancelSignal,
        wait: Option<Duration>,
        step: Option<Id>,
    ) -> Result<HeavyLockLease> {
        if req.command_label.trim().is_empty() || req.command_label.len() > 300 {
            return Err(Error::Invalid(
                "a command label of 1–300 bytes is required".into(),
            ));
        }
        let (run, agent) = (req.run_id.clone(), req.agent_id.clone());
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
        let lease_for = wait.map(|_| {
            if a.budget_secs == 0 {
                Duration::from_secs(3_600)
            } else {
                Duration::from_secs(a.budget_secs.saturating_add(30).min(86_430))
            }
        });
        let mut ticket = self.lock.enqueue(req)?;
        let step = step.or(snap.run.current_step_id);
        let base = a.lock_wait_secs;
        let mut admission = LockAdmission {
            service: self,
            run: run.clone(),
            agent,
            step,
            base,
            charged: 0,
        };
        if !admission.progress(0, true).await? {
            return Err(Error::Conflict(
                "the flow agent stopped before heavy lock admission".into(),
            ));
        }
        let deadline = wait.map(|wait| tokio::time::Instant::now() + wait);
        let result = loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break Err(Error::Conflict("heavy lock wait cancelled".into())),
                () = async {
                    match deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                } => break Err(Error::Conflict("heavy lock wait timed out".into())),
                result = ticket.acquire(lease_for) => break result,
                () = tokio::time::sleep(Duration::from_secs(1)) => {
                    if !admission.progress(ticket.wait_secs(), true).await? {
                        break Err(Error::Conflict("the flow agent stopped while waiting for the heavy lock".into()));
                    }
                }
            }
        };
        let waited = result
            .as_ref()
            .map(|l| l.wait_secs)
            .unwrap_or_else(|_| ticket.wait_secs());
        let active = admission.progress(waited, false).await?;
        if !active || cancel.is_cancelled() {
            return Err(Error::Conflict(
                "the flow agent stopped during heavy lock admission".into(),
            ));
        }
        if let Ok(lease) = &result {
            if !self.lock.holds(&lease.lease_id) {
                return Err(Error::Conflict(
                    "the heavy lock lease expired before delivery".into(),
                ));
            }
            ticket.deliver();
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
        self.store
            .change(run, |snap, _| {
                let state = self.lock.status();
                for agent in &mut snap.agents {
                    if agent.status == AgentStatus::WaitingLock
                        && agent.finished_at.is_none()
                        && !state
                            .waiting
                            .iter()
                            .any(|waiter| waiter.agent_id == agent.id)
                        && state
                            .holder
                            .as_ref()
                            .is_none_or(|holder| holder.agent_id != agent.id)
                    {
                        agent.status = AgentStatus::Running;
                        agent.activity = "Running".into();
                        agent.last_heartbeat_at = Utc::now();
                    }
                }
                snap.run.metrics.heavy_lock_holder = state
                    .holder
                    .filter(|h| h.run_id == snap.run.id)
                    .map(|h| h.agent_id);
                snap.run.metrics.heavy_lock_queue_depth = state
                    .waiting
                    .iter()
                    .filter(|waiter| waiter.run_id == snap.run.id)
                    .count();
                Ok(())
            })
            .await
    }

    /// A settled own-branch run's worktrees: commit what is left as "wip"
    /// on each branch, then remove each worktree once clean (the branches
    /// stay), and the run's copy of the flow folder once they are gone.
    async fn retire_branches(&self, id: &str, repo: &crate::engine::RepoCheckpoint) {
        let mut gone = true;
        let left = match crate::engine::left_behind(self, id).await {
            Ok(left) => left,
            Err(error) => {
                tracing::warn!(%id, %error, "reading what a plan change left");
                return;
            }
        };
        for state in repo.repos.values().chain(&left) {
            let (Some(branch), Some(checkout)) = (&state.branch, &state.checkout) else {
                continue;
            };
            let retired = crate::branch::retire(
                Path::new(checkout),
                Path::new(&state.root),
                branch,
                &self.worktrees,
            )
            .await;
            match retired {
                Ok(true) => {}
                Ok(false) => gone = false,
                Err(error) => {
                    gone = false;
                    tracing::warn!(%id, %error, "retiring a Thread Flow branch worktree");
                }
            }
        }
        let folder = self.worktrees.join(id).join(crate::engine::INTEGRATION_DIR);
        if gone {
            let _ = tokio::fs::remove_dir_all(&folder).await;
        }
        let (branches, removed) = (repo.branches(), !folder.exists());
        let _ = self
            .store
            .change(id, |snap, _| {
                if !snap.run.branches.is_empty() {
                    snap.run.branches = branches;
                    if removed {
                        snap.run.worktree_path = None;
                    }
                }
                Ok(())
            })
            .await;
    }

    /// `POST /thread-flows/{id}/apply`: bring the run's branch of repository
    /// `req.repo` into the person's checkout, only when that needs neither
    /// force nor reset (see [`crate::branch::apply`]). A real apply that is
    /// refused answers `409` with why; a dry run reports it in `blocked`.
    pub async fn apply_branch(&self, id: &str, req: &FlowApplyReq) -> Result<FlowApplyResult> {
        self.initialize().await?;
        let repo: crate::engine::RepoCheckpoint = match self.store.checkpoint(id, "repo").await? {
            Some(repo) => serde_json::from_value(repo)?,
            None => Default::default(),
        };
        if !repo.own_branch() {
            return Err(Error::Conflict(
                "this flow has no branch of its own: it worked in your checkout".into(),
            ));
        }
        let rel = (req.repo.clone().filter(|r| !r.is_empty()))
            .or_else(|| repo.only().map(str::to_string))
            .unwrap_or_default();
        let Some(state) = repo.repos.get(&rel) else {
            let names: Vec<&str> = repo.repos.keys().map(String::as_str).collect();
            return Err(Error::Invalid(format!(
                "name the repository to apply, one of: {}",
                names.join(", ")
            )));
        };
        let (Some(branch), Some(checkout)) = (&state.branch, &state.checkout) else {
            return Err(Error::Conflict("this repository has no flow branch".into()));
        };
        // The run's worktree may hold an integration not yet committed.
        let _integrating = self.integrate(&state.root).await;
        let applied = crate::branch::apply(Path::new(checkout), branch, req.dry_run).await?;
        if !req.dry_run
            && let Some(why) = &applied.blocked
        {
            return Err(Error::Conflict(why.clone()));
        }
        Ok(FlowApplyResult {
            repo: rel,
            branch: branch.clone(),
            checkout: checkout.clone(),
            checkout_branch: applied.checkout_branch,
            mode: applied.mode,
            files: applied.files,
            blocked: applied.blocked,
            applied: applied.applied,
            head: applied.head,
        })
    }
}

/// A start request's own-branch name and base for flow folder `cwd`: the
/// name checked as Git would, the base resolved to a commit now (with the
/// branch it names, if any). Ignored for read-only flows, which have no
/// branch. A base needs the flow folder inside one repository.
async fn own_branch_request(
    cwd: &Path,
    read_only: bool,
    branch: Option<String>,
    base: Option<String>,
) -> Result<(Option<String>, Option<String>, Option<String>)> {
    let branch = branch
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());
    let base = base.map(|b| b.trim().to_string()).filter(|b| !b.is_empty());
    if read_only || (branch.is_none() && base.is_none()) {
        return Ok((None, None, None));
    }
    if let Some(name) = &branch {
        crate::branch::valid_name(cwd, name).await?;
    }
    let Some(base) = base else {
        return Ok((branch, None, None));
    };
    let Some(root) = crate::token_opt::git_root(cwd).await? else {
        return Err(Error::Invalid(
            "a base commit needs the flow folder inside one Git repository".into(),
        ));
    };
    let (sha, base_branch) = crate::branch::resolve_base(Path::new(&root), Some(&base)).await?;
    // Only origin has it: the branch it names all the same.
    let origins = || {
        base.strip_prefix("refs/remotes/origin/")
            .or_else(|| base.strip_prefix("origin/"))
            .map(str::to_string)
    };
    Ok((branch, Some(sha), base_branch.or_else(origins)))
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
    async fn progress(&mut self, waited: u64, waiting: bool) -> Result<bool> {
        let waited = waited.max(self.charged);
        let increment = waited.saturating_sub(self.charged);
        let active = self
            .service
            .store
            .change(&self.run, |snap, _| {
                let state = self.service.lock.status();
                let current = live_step(snap, self.step.as_ref());
                let Some(agent) = snap.agents.iter_mut().find(|a| a.id == self.agent) else {
                    return Ok(false);
                };
                if !matches!(
                    snap.run.status,
                    RunStatus::Running | RunStatus::WaitingInput
                ) || agent.finished_at.is_some()
                    || !current
                {
                    return Ok(false);
                }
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
                agent.lock_wait_secs = self.base.saturating_add(waited);
                agent.last_heartbeat_at = Utc::now();
                if let Some(step) = snap
                    .steps
                    .iter_mut()
                    .find(|s| Some(&s.id) == self.step.as_ref())
                {
                    step.lock_wait_secs = step.lock_wait_secs.saturating_add(increment);
                }
                snap.run.metrics.lock_wait_secs =
                    snap.run.metrics.lock_wait_secs.saturating_add(increment);
                snap.run.metrics.heavy_lock_holder = state
                    .holder
                    .filter(|h| h.run_id == snap.run.id)
                    .map(|h| h.agent_id);
                snap.run.metrics.heavy_lock_queue_depth = state
                    .waiting
                    .iter()
                    .filter(|waiter| waiter.run_id == snap.run.id)
                    .count();
                Ok(true)
            })
            .await?;
        self.charged = waited;
        Ok(active)
    }
}

/// Whether `step` is the run's current one, or under way beside it.
fn live_step(snap: &FlowRunSnapshot, step: Option<&Id>) -> bool {
    snap.run.current_step_id.as_ref() == step
        || snap.steps.iter().any(|s| {
            Some(&s.id) == step
                && matches!(s.status, StepStatus::Running | StepStatus::WaitingInput)
        })
}

/// The root-thread note for a run that stopped driving, if any.
fn settled_notice(run: &ThreadFlowRun) -> Option<String> {
    let reason = run
        .error_message
        .as_deref()
        .map(|reason| clip(&crate::plain_reason(reason), 1_500).to_string())
        .filter(|reason| !reason.trim().is_empty());
    Some(match run.status {
        RunStatus::Completed => match run.summary_markdown.as_deref() {
            Some(summary) if !summary.trim().is_empty() => {
                format!("✓ Thread Flow completed.\n\n{}", clip(summary, 6_000))
            }
            _ => "✓ Thread Flow completed.".into(),
        },
        RunStatus::Failed => format!(
            "✗ Thread Flow failed: {}\nResume it from the flow when ready.",
            reason.as_deref().unwrap_or("unknown error")
        ),
        RunStatus::Paused => match reason {
            Some(reason) => format!("Thread Flow paused: {reason}"),
            None => "Thread Flow paused.".into(),
        },
        RunStatus::Cancelled => "Thread Flow cancelled.".into(),
        _ => return None,
    })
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

/// Move a waiting run back to running once nothing needs the person: no
/// blocking question open and no check waiting for a decision.
fn resume_waiting(snap: &mut FlowRunSnapshot) -> bool {
    // Summary waits until every human check has its verdict.
    let at_summary = snap
        .steps
        .iter()
        .find(|step| Some(&step.id) == snap.run.current_step_id.as_ref())
        .and_then(|step| snap.run.config.steps.get(step.step_order))
        .is_some_and(|spec| spec.kind == StepKind::FinalSummary);
    let resume = snap.run.status == RunStatus::WaitingInput
        && !blocking_questions(snap)
        && !snap.checks.iter().any(|c| {
            c.status == CheckStatus::NeedsDecision
                || (at_summary && c.kind == CheckKind::Human && c.status == CheckStatus::Pending)
        });
    if resume {
        snap.run.status = RunStatus::Running;
        for step in &mut snap.steps {
            if Some(&step.id) == snap.run.current_step_id.as_ref()
                || step.status == StepStatus::WaitingInput
            {
                step.status = StepStatus::Running;
            }
        }
    }
    resume
}

/// `commanded`: whether the command rule applies (a new check, or an edit
/// of its kind or command).
fn validate_check(snap: &FlowRunSnapshot, check: &ThreadFlowCheck, commanded: bool) -> Result<()> {
    check_fields(check, commanded)?;
    if !check.task_ids.is_empty() {
        let task_ids: std::collections::HashSet<&str> =
            snap.tasks.iter().map(|t| t.id.as_str()).collect();
        if check
            .task_ids
            .iter()
            .any(|id| !task_ids.contains(id.as_str()))
        {
            return Err(Error::Invalid("a linked task is outside this flow".into()));
        }
    }
    Ok(())
}

/// The rules on a check's own fields (also a preset's standing checks).
pub(crate) fn check_fields(check: &ThreadFlowCheck, commanded: bool) -> Result<()> {
    if check.title.trim().is_empty() {
        return Err(Error::Invalid("a check needs a title".into()));
    }
    if check.kind == CheckKind::Metric && check.metric.is_none() {
        return Err(Error::Invalid("a metric check needs its metric".into()));
    }
    if !check.requests.is_empty() {
        if check.kind != CheckKind::Api {
            return Err(Error::Invalid("only an api check carries requests".into()));
        }
        if check.requests.len() > 20 {
            return Err(Error::Invalid(
                "an api check runs at most 20 requests".into(),
            ));
        }
        let valid = |r: &CheckRequest| {
            !r.name.trim().is_empty()
                && crate::api_checks::on_base_url(&r.url)
                && !r.assertions.is_empty()
                && r.assertions.iter().all(|a| {
                    matches!(a.kind.as_str(), "status" | "duration_ms")
                        || a.kind == "json_path" && a.path.is_some()
                })
        };
        if !check.requests.iter().all(valid) {
            return Err(Error::Invalid(
                "each request needs a name, a url on {{base_url}} (followed by a path, query or \
                 fragment) and at least one assertion; \
                 assertions are status, duration_ms or json_path with a path"
                    .into(),
            ));
        }
    }
    if commanded
        && matches!(
            check.kind,
            CheckKind::Command | CheckKind::Api | CheckKind::Metric
        )
        && check.requests.is_empty()
        && check.command.as_deref().is_none_or(|c| c.trim().is_empty())
    {
        return Err(Error::Invalid(
            "a command or metric check needs the command that decides it; an api check its \
             command or its requests"
                .into(),
        ));
    }
    Ok(())
}

/// Append an evidence entry, keeping only the last three rounds.
pub(crate) fn record_evidence(check: &mut ThreadFlowCheck, entry: CheckEvidence) {
    check.evidence.push(entry);
    let newest = check.evidence.iter().map(|e| e.round).max().unwrap_or(0);
    // A task's own verification (round 0) is kept beside the last three rounds.
    check
        .evidence
        .retain(|e| e.round == 0 || e.round + 3 > newest);
}

fn restore_answered_tasks(snap: &mut FlowRunSnapshot) {
    for task in snap
        .tasks
        .iter_mut()
        .filter(|task| task.status == TaskStatus::NeedsInput)
    {
        let questions = snap
            .questions
            .iter()
            .filter(|q| q.task_id.as_ref() == Some(&task.id));
        if !questions
            .clone()
            .any(|q| q.blocking && q.status == QuestionStatus::Open)
            && let Some(worker) = snap
                .agents
                .iter()
                .rev()
                .find(|agent| agent.task_id.as_ref() == Some(&task.id))
        {
            task.status = match worker.role {
                AgentRole::TaskReviewer => TaskStatus::ReadyForReview,
                AgentRole::Fixer => TaskStatus::NeedsFixes,
                _ => TaskStatus::Pending,
            };
            task.updated_at = Utc::now();
        }
    }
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
            let current = snap.run.current_step_id.as_ref();
            // A step beside the one that failed did not fail.
            let beside = current.is_some_and(|id| id != &step.id);
            step.status = match status {
                RunStatus::Failed if beside => StepStatus::Pending,
                RunStatus::Failed => StepStatus::Failed,
                RunStatus::Cancelled => StepStatus::Skipped,
                _ => StepStatus::Pending,
            };
            step.finished_at =
                (status.terminal() && step.status != StepStatus::Pending).then_some(now);
        } else if status == RunStatus::Cancelled && step.status == StepStatus::Pending {
            step.status = StepStatus::Skipped;
            step.finished_at = Some(now);
        }
    }
    let kind = snap
        .steps
        .iter()
        .find(|step| Some(&step.id) == snap.run.current_step_id.as_ref())
        .and_then(|step| snap.run.config.steps.get(step.step_order))
        .map(|step| step.kind);
    for task in &mut snap.tasks {
        // A fix a review asked for, in its own step or beside the build.
        let retry_task_fix = match kind {
            Some(StepKind::TaskReview) => true,
            Some(StepKind::Implement) => task.fix_attempts > 0,
            _ => false,
        };
        if status == RunStatus::Cancelled
            && !matches!(task.status, TaskStatus::Done | TaskStatus::Skipped)
        {
            task.status = TaskStatus::Skipped;
            task.updated_at = now;
            continue;
        }
        // A builder that finished leaves its work in the task's worktree: the
        // task stays in progress (Build claims it again on Resume) instead of
        // reading as never started.
        let built = snap.agents.iter().any(|a| {
            a.task_id.as_ref() == Some(&task.id)
                && matches!(a.role, AgentRole::Implementer | AgentRole::Fixer)
                && a.status == AgentStatus::Done
        });
        let retry = match task.status {
            TaskStatus::InProgress if retry_task_fix => Some(TaskStatus::NeedsFixes),
            TaskStatus::InProgress if built => None,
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
    // The agents that asked are stopped: they ask again when they go on.
    for p in snap.run.permissions.iter_mut().filter(|p| p.open()) {
        p.settle(PermissionStatus::Withdrawn, None, "The run stopped first");
    }
    snap.run.waits.retain_mut(|w| {
        if w.ended_at.is_none() {
            crate::engine::end_wait(w);
        }
        !w.answers.is_empty()
    });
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
        let mut checks = task.skill_checks.iter().filter(|check| {
            check.skill == skill && check.kind.as_deref().unwrap_or("skill") == kind
        });
        checks.next().is_some_and(|check| {
            check.passed == Some(true)
                && check
                    .detail
                    .as_deref()
                    .is_some_and(|detail| !detail.trim().is_empty())
        }) && checks.next().is_none()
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
            f.round <= round
                && f.duplicate_of.is_none()
                && (f.round == round
                    || match f.status {
                        FindingStatus::Refuted => {
                            f.claim == req.claim && f.evidence == req.evidence
                        }
                        FindingStatus::Reverified => false,
                        _ => true,
                    })
                && (f.fingerprint == key || near_duplicate(f, &req))
                // Nobody fixes that one: what is worse is judged on its own.
                && !(f.left_alone() && (req.severity as u8) < f.severity as u8)
        })
        .map(|f| f.id.clone());
    // One finding stands for both: at the graver of the two severities.
    if let Some(first) = snap.findings.iter_mut().find(|f| {
        duplicate_of.as_ref() == Some(&f.id)
            && f.status == FindingStatus::Unverified
            && (req.severity as u8) < f.severity as u8
    }) {
        first.severity = req.severity;
        first.updated_at = now;
    }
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
        verdict: None,
        meta: serde_json::Map::new(),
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

impl FlowsService {
    /// Let Otto run command checks itself (`engine/check_runner.rs`).
    pub fn set_check_host(&self, host: Arc<dyn crate::engine::CheckHost>) {
        let _ = self.checks.set(host);
    }

    pub(crate) fn pace(&self) -> crate::engine::Pace {
        self.pace.get().copied().unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn set_pace(&self, pace: crate::engine::Pace) {
        let _ = self.pace.set(pace);
    }

    pub(crate) fn check_host(&self) -> Option<&Arc<dyn crate::engine::CheckHost>> {
        self.checks.get()
    }
}

/// After questions were answered outside a person's request (the run
/// governor): tasks waiting on them go on, and a waiting run resumes.
pub(crate) fn settle_answered(snap: &mut FlowRunSnapshot) -> bool {
    restore_answered_tasks(snap);
    resume_waiting(snap)
}
