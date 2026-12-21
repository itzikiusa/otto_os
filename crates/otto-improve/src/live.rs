//! LiveEvolver — the in-loop skill evolver.
//!
//! Subscribes to the daemon event bus. When a *watched* agent session goes
//! `Idle` (the existing idle detector) it arms a debounce; if the session stays
//! idle (the interaction concluded) it runs a single-session `evolve_session`
//! pass. Re-armed when the session next goes `Working`. A session is watched
//! only while its workspace has self-improvement ENABLED, and then when the
//! workspace has `self_improvement.live_evolve == true` or the session itself
//! carries `meta.evolve == true`. Engine-owned background sessions (channel
//! tickets, workflow steps, reviewers, scheduled tasks, personal agents…) are
//! never watched: nobody interacts with them, and on 2026-11-12 they kept
//! starting Claude turns (31 runs in 5 hours) after the owner had switched
//! self-improvement off — `enabled` was never checked here.
//!
//! An idle notification with no new evidence since the last successful
//! analysis leaves the run history unchanged.
//!
//! Best-effort throughout: all errors are logged, never propagated.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use otto_core::agent_runtime::{
    ProviderTurnStatus, RuntimeEventBody, RuntimeSession, TurnTerminalStatus,
};
use otto_core::api::SelfImprovementConfig;
use otto_core::domain::{Session, SessionKind, SessionStatus};
use otto_core::event::Event;
use otto_core::Id;
use otto_state::improvements::is_run_in_progress;
#[cfg(test)]
use otto_state::ImprovementsRepo;
use otto_state::{AgentRuntimeRepo, SessionsRepo, WorkspacesRepo};
use tokio::sync::{broadcast, Mutex, Notify};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::config::effective_config;
use crate::engine::ImprovementEngine;

/// How long a watched session must stay idle before we evolve.
const IDLE_DEBOUNCE: Duration = Duration::from_secs(30);

/// Handle; dropping it stops the evolver (mirrors ChannelHandle/SchedulerHandle).
pub struct LiveEvolverHandle {
    cancel: Arc<AtomicBool>,
    /// Wakes the event loop on shutdown (it otherwise parks on the bus with no
    /// timer — the old 1 s poll existed only to notice `cancel`).
    wake: Arc<Notify>,
    _task: JoinHandle<()>,
}
impl LiveEvolverHandle {
    pub fn shutdown(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.wake.notify_one();
    }
}
impl Drop for LiveEvolverHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Default)]
struct EpisodeState {
    /// Bumped on every Working/Idle transition; a debounced fire only runs if
    /// the generation it captured is still current (no transition since).
    generation: u64,
    in_flight: bool,
}

type Episodes = Arc<Mutex<HashMap<Id, EpisodeState>>>;

pub struct LiveEvolver {
    engine: Arc<ImprovementEngine>,
    workspaces: WorkspacesRepo,
    sessions: SessionsRepo,
}

impl LiveEvolver {
    pub fn new(
        engine: Arc<ImprovementEngine>,
        workspaces: WorkspacesRepo,
        sessions: SessionsRepo,
    ) -> Self {
        Self {
            engine,
            workspaces,
            sessions,
        }
    }

    pub fn start(self, events: broadcast::Receiver<Event>) -> LiveEvolverHandle {
        let cancel = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(Notify::new());
        let task = tokio::spawn(self.run(events, Arc::clone(&cancel), Arc::clone(&wake)));
        LiveEvolverHandle {
            cancel,
            wake,
            _task: task,
        }
    }

    async fn run(
        self,
        mut events: broadcast::Receiver<Event>,
        cancel: Arc<AtomicBool>,
        wake: Arc<Notify>,
    ) {
        let episodes: Episodes = Arc::new(Mutex::new(HashMap::new()));
        loop {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let received = tokio::select! {
                event = events.recv() => event,
                _ = wake.notified() => continue, // re-checks `cancel` above
            };
            let evt = match received {
                Ok(e) => e,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            match evt {
                Event::SessionStatus {
                    session_id,
                    workspace_id,
                    status,
                } => match status {
                    // Activity (re)started — invalidate any pending fire.
                    SessionStatus::Working | SessionStatus::Running => {
                        let mut map = episodes.lock().await;
                        map.entry(session_id).or_default().generation += 1;
                    }
                    // Interaction paused — arm a debounced evolve if watched.
                    SessionStatus::Idle => {
                        if !self.is_watched(&workspace_id, &session_id).await {
                            continue;
                        }
                        let gen = {
                            let mut map = episodes.lock().await;
                            let e = map.entry(session_id.clone()).or_default();
                            e.generation += 1;
                            e.generation
                        };
                        self.arm_fire(session_id, gen, Arc::clone(&episodes), Arc::clone(&cancel));
                    }
                    // Exited / Reconnectable — drop tracking.
                    _ => {
                        episodes.lock().await.remove(&session_id);
                    }
                },
                Event::AgentRuntimeEvent { event, .. } => {
                    let thread_id = event.session_id.clone();
                    let episode_key = format!("thread:{thread_id}");
                    match &event.body {
                        RuntimeEventBody::ProviderTurnUpdated { provider_turn }
                            if matches!(
                                provider_turn.status,
                                ProviderTurnStatus::Pending | ProviderTurnStatus::Running
                            ) =>
                        {
                            let mut map = episodes.lock().await;
                            map.entry(episode_key).or_default().generation += 1;
                        }
                        RuntimeEventBody::TurnTerminal {
                            status: TurnTerminalStatus::Completed,
                            ..
                        } => {
                            if !self.is_watched_thread(&thread_id).await {
                                continue;
                            }
                            let gen = {
                                let mut map = episodes.lock().await;
                                let e = map.entry(episode_key).or_default();
                                e.generation += 1;
                                e.generation
                            };
                            self.arm_thread_fire(
                                thread_id,
                                gen,
                                Arc::clone(&episodes),
                                Arc::clone(&cancel),
                            );
                        }
                        RuntimeEventBody::SessionClosed | RuntimeEventBody::SessionDeleted => {
                            episodes.lock().await.remove(&episode_key);
                        }
                        _ => {}
                    }
                }
                _ => continue,
            }
        }
    }

    /// Spawn a debounced task that evolves `session_id` if it is still idle
    /// (same `gen`) and the transcript has grown since the last evolve.
    fn arm_fire(&self, session_id: Id, mut gen: u64, episodes: Episodes, cancel: Arc<AtomicBool>) {
        let engine = Arc::clone(&self.engine);
        let sessions = self.sessions.clone();
        let workspaces = self.workspaces.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(IDLE_DEBOUNCE).await;
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                // Recheck lifecycle and opt-in after the debounce, since either
                // may have changed while the timer was armed. Fetch the
                // workspace ONCE and pass it through to evidence + engine.
                let Ok(session) = sessions.get(&session_id).await else {
                    return;
                };
                if session.status != SessionStatus::Idle {
                    return;
                }
                let Some((ws, cfg)) = watched_workspace(&workspaces, &session).await else {
                    return;
                };
                {
                    let mut map = episodes.lock().await;
                    let Some(e) = map.get_mut(&session_id) else {
                        return;
                    };
                    if e.generation != gen || e.in_flight {
                        return;
                    }
                    e.in_flight = true;
                }
                // Claim + collect evidence ONCE and pass the batch + workspace
                // straight into the engine (no run row written if there is no
                // new evidence, and no second/third transcript re-read).
                let source = format!("session:{}", session.id);
                let outcome = match engine.improvements.claim_evidence(&source).await {
                    Ok(None) => None,
                    Err(e) => Some(Err(e)),
                    Ok(Some(claim)) => {
                        match crate::evidence::collect(
                            &session,
                            &engine.sessions,
                            &engine.improvements,
                            engine.library_root.parent().unwrap_or(Path::new(".")),
                            &claim.checkpoint,
                            cfg.lookback_hours,
                        )
                        .await
                        {
                            Ok(batch) => {
                                match engine
                                    .evolve_session_with_evidence(&session_id, &ws, claim, batch)
                                    .await
                                {
                                    Ok(Some(run_id)) => Some(Ok(run_id)),
                                    Ok(None) => None,
                                    Err(e) => Some(Err(e)),
                                }
                            }
                            Err(e) => {
                                let _ = engine
                                    .improvements
                                    .finish_evidence(&source, &claim.token, None)
                                    .await;
                                Some(Err(e))
                            }
                        }
                    }
                };
                match outcome {
                    None => debug!(session = %session_id, "live evolve skipped: no new evidence"),
                    Some(Ok(_)) => {}
                    // Another run (scheduled, manual, another session) holds
                    // the workspace: the normal outcome, answered from the
                    // read pool without touching the write lock.
                    Some(Err(e)) if is_run_in_progress(&e) => {
                        debug!(session = %session_id, "live evolve skipped: {e}");
                    }
                    Some(Err(e)) => warn!(session = %session_id, "live evolve failed: {e}"),
                }
                let mut map = episodes.lock().await;
                let Some(e) = map.get_mut(&session_id) else {
                    return;
                };
                e.in_flight = false;
                // If another interaction completed during analysis, give its
                // newest delta its own debounce instead of losing the wakeup.
                if e.generation == gen {
                    return;
                }
                gen = e.generation;
            }
        });
    }

    async fn is_watched(&self, _workspace_id: &Id, session_id: &Id) -> bool {
        match self.sessions.get(session_id).await {
            Ok(session) => watched(&self.workspaces, &session).await,
            Err(_) => false,
        }
    }

    async fn is_watched_thread(&self, thread_id: &Id) -> bool {
        let runtime = AgentRuntimeRepo::new(self.sessions.pool());
        match runtime.get(thread_id).await {
            Ok(record) if !record.closed => {
                watched_thread_workspace(&self.workspaces, &record.session)
                    .await
                    .is_some()
            }
            _ => false,
        }
    }

    /// Spawn a debounced task that evolves an opted-in structured Thread
    /// (`agent_runtime_sessions`) if no new turn started while waiting.
    fn arm_thread_fire(
        &self,
        thread_id: Id,
        mut gen: u64,
        episodes: Episodes,
        cancel: Arc<AtomicBool>,
    ) {
        let engine = Arc::clone(&self.engine);
        let sessions = self.sessions.clone();
        let workspaces = self.workspaces.clone();
        let episode_key = format!("thread:{thread_id}");
        tokio::spawn(async move {
            let runtime = AgentRuntimeRepo::new(sessions.pool());
            loop {
                tokio::time::sleep(IDLE_DEBOUNCE).await;
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(record) = runtime.get(&thread_id).await else {
                    return;
                };
                if record.closed {
                    return;
                }
                let Some((ws, _cfg)) = watched_thread_workspace(&workspaces, &record.session).await
                else {
                    return;
                };
                {
                    let mut map = episodes.lock().await;
                    let Some(e) = map.get_mut(&episode_key) else {
                        return;
                    };
                    if e.generation != gen || e.in_flight {
                        return;
                    }
                    e.in_flight = true;
                }
                let source = format!("thread:{thread_id}");
                let outcome = match engine.improvements.claim_evidence(&source).await {
                    Ok(None) => None,
                    Err(e) => Some(Err(e)),
                    Ok(Some(claim)) => {
                        match crate::evidence::collect_runtime_thread(
                            &record.session,
                            &runtime,
                            &claim.checkpoint,
                            None,
                        )
                        .await
                        {
                            Ok(batch) => match engine
                                .evolve_runtime_thread_with_evidence(&thread_id, &ws, claim, batch)
                                .await
                            {
                                Ok(Some(run_id)) => Some(Ok(run_id)),
                                Ok(None) => None,
                                Err(e) => Some(Err(e)),
                            },
                            Err(e) => {
                                let _ = engine
                                    .improvements
                                    .finish_evidence(&source, &claim.token, None)
                                    .await;
                                Some(Err(e))
                            }
                        }
                    }
                };
                match outcome {
                    None => {
                        debug!(thread = %thread_id, "live evolve thread skipped: no new evidence")
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) if is_run_in_progress(&e) => {
                        debug!(thread = %thread_id, "live evolve thread skipped: {e}");
                    }
                    Some(Err(e)) => warn!(thread = %thread_id, "live evolve thread failed: {e}"),
                }
                let mut map = episodes.lock().await;
                let Some(e) = map.get_mut(&episode_key) else {
                    return;
                };
                e.in_flight = false;
                if e.generation == gen {
                    return;
                }
                gen = e.generation;
            }
        });
    }
}

async fn watched_thread_workspace(
    workspaces: &WorkspacesRepo,
    thread: &RuntimeSession,
) -> Option<(otto_core::domain::Workspace, SelfImprovementConfig)> {
    if !crate::evidence::is_runtime_thread_eligible(thread) {
        return None;
    }
    let ws = workspaces.get(&thread.workspace_id).await.ok()?;
    let privacy = crate::governance::effective_privacy_config(&ws.settings);
    if crate::governance::is_project_excluded(&privacy, &ws.id, &ws.name, &ws.root_path)
        || crate::governance::is_project_excluded(&privacy, &ws.id, &ws.name, &thread.cwd)
    {
        return None;
    }
    if !crate::governance::is_runtime_thread_opted_in_for_workspace(thread, &ws.settings) {
        return None;
    }
    let cfg = effective_config(&ws.settings);
    cfg.enabled.then_some((ws, cfg))
}

/// Whether a structured Thread is watched under its workspace's `cfg`.
/// Requires BOTH workspace self-improvement `enabled` AND explicit thread opt-in.
#[cfg(test)]
fn watch_thread_decision(thread: &RuntimeSession, cfg: &SelfImprovementConfig) -> bool {
    cfg.enabled && crate::evidence::is_runtime_thread_opted_in(thread)
}

async fn watched_workspace(
    workspaces: &WorkspacesRepo,
    session: &Session,
) -> Option<(otto_core::domain::Workspace, SelfImprovementConfig)> {
    // Cheap, settings-free refusals first: most idle events are background.
    if !watchable(session) {
        return None;
    }
    let ws = workspaces.get(&session.workspace_id).await.ok()?;
    let privacy = crate::governance::effective_privacy_config(&ws.settings);
    if crate::governance::is_project_excluded(&privacy, &ws.id, &ws.name, &ws.root_path)
        || crate::governance::is_project_excluded(&privacy, &ws.id, &ws.name, &session.cwd)
    {
        return None;
    }
    let cfg = effective_config(&ws.settings);
    watch_decision(session, &cfg).then_some((ws, cfg))
}

async fn watched(workspaces: &WorkspacesRepo, session: &Session) -> bool {
    watched_workspace(workspaces, session).await.is_some()
}

/// A session the live evolver may ever look at: a live, foreground agent the
/// user drives. Background sessions (`BACKGROUND_SESSION_SOURCES`, e.g.
/// `channel`, `workflow`, `review`, `scheduled_task`) and the gated
/// unattended ones (`personal_agent`) are out — no person interacts with them.
fn watchable(session: &Session) -> bool {
    !session.archived
        && session.kind == SessionKind::Agent
        && session.provider != "shell"
        && session.is_foreground_agent()
        && !otto_sessions::admission::is_gated_session(session)
}

/// Whether `session` is watched under its workspace's `cfg`. `enabled` is the
/// master switch: neither `live_evolve` nor a session's own `meta.evolve`
/// opt-in starts a turn while self-improvement is off.
fn watch_decision(session: &Session, cfg: &SelfImprovementConfig) -> bool {
    if !watchable(session) || !cfg.enabled {
        return false;
    }
    cfg.live_evolve || session.meta.get("evolve").and_then(|v| v.as_bool()) == Some(true)
}

#[cfg(test)]
async fn has_new_evidence(
    sessions: &SessionsRepo,
    improvements: &ImprovementsRepo,
    data_dir: &Path,
    session: &Session,
    lookback_hours: u32,
) -> otto_core::Result<bool> {
    let source = format!("session:{}", session.id);
    let Some(claim) = improvements.claim_evidence(&source).await? else {
        return Ok(false);
    };
    let batch = crate::evidence::collect(
        session,
        sessions,
        improvements,
        data_dir,
        &claim.checkpoint,
        lookback_hours,
    )
    .await;
    improvements
        .finish_evidence(&source, &claim.token, None)
        .await?;
    Ok(batch?.digest.is_some())
}

#[cfg(test)]
mod tests {
    use otto_core::domain::ImprovementTrigger;

    /// The busy answer the live trigger logs quietly is exactly the one
    /// `create_run` returns; any other conflict still warns.
    #[test]
    fn busy_workspace_is_recognised_as_the_quiet_outcome() {
        use otto_core::Error;
        use otto_state::improvements::is_run_in_progress;
        assert!(is_run_in_progress(&Error::Conflict(
            "an improvement run is already in progress".into()
        )));
        assert!(!is_run_in_progress(&Error::Conflict("edit changed".into())));
        assert!(!is_run_in_progress(&Error::Internal(
            "an improvement run is already in progress".into()
        )));
    }

    fn session(meta: serde_json::Value) -> super::Session {
        super::Session {
            id: "s1".into(),
            workspace_id: "w1".into(),
            kind: super::SessionKind::Agent,
            provider: "claude".into(),
            title: "t".into(),
            status: super::SessionStatus::Idle,
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "u".into(),
            created_at: chrono::Utc::now(),
            last_active_at: chrono::Utc::now(),
            archived: false,
            meta,
        }
    }

    fn cfg(enabled: bool, live_evolve: bool) -> super::SelfImprovementConfig {
        super::SelfImprovementConfig {
            enabled,
            live_evolve,
            ..Default::default()
        }
    }

    /// `enabled` is the master switch: with it off neither the workspace's
    /// `live_evolve` nor a session's own `meta.evolve` starts a turn.
    #[test]
    fn live_evolve_requires_self_improvement_enabled() {
        use super::watch_decision;
        let plain = session(serde_json::json!({}));
        let opted = session(serde_json::json!({ "evolve": true }));
        assert!(!watch_decision(&plain, &cfg(false, true)));
        assert!(!watch_decision(&opted, &cfg(false, false)));
        assert!(!watch_decision(&opted, &cfg(false, true)));
        assert!(watch_decision(&plain, &cfg(true, true)));
        assert!(!watch_decision(&plain, &cfg(true, false)));
        assert!(watch_decision(&opted, &cfg(true, false)));
    }

    /// Engine-owned background sessions are never analysed, whatever the
    /// workspace or the session meta says.
    #[test]
    fn background_sessions_are_never_watched() {
        use super::watch_decision;
        for src in [
            "channel",
            "workflow",
            "review",
            "scheduled_task",
            "personal_agent",
        ] {
            let s = session(serde_json::json!({ "source": src, "evolve": true }));
            assert!(!watch_decision(&s, &cfg(true, true)), "{src}");
        }
        let mut archived = session(serde_json::json!({}));
        archived.archived = true;
        assert!(!watch_decision(&archived, &cfg(true, true)));
        let mut shell = session(serde_json::json!({}));
        shell.provider = "shell".into();
        assert!(!watch_decision(&shell, &cfg(true, true)));
    }

    /// The pre-check reports nothing new for a session with no transcript and
    /// no trail, sees a new user prompt, and never advances or keeps the lease
    /// (the engine's own pass must re-read the same delta).
    #[tokio::test]
    async fn new_evidence_is_peeked_without_consuming_it() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let uid = otto_state::UsersRepo::new(pool.clone())
            .create("root", "pw", "root", true)
            .await
            .unwrap()
            .id;
        let ws = otto_state::WorkspacesRepo::new(pool.clone())
            .create("t", dir.path().to_str().unwrap(), &uid)
            .await
            .unwrap();
        let sessions = otto_state::SessionsRepo::new(pool.clone());
        let improvements = otto_state::ImprovementsRepo::new(pool.clone());
        let s = sessions
            .create(otto_state::NewSession {
                workspace_id: ws.id.clone(),
                kind: super::SessionKind::Agent,
                // agy: trail-only evidence, never a transcript lookup.
                provider: "agy".into(),
                title: "live fixture".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                provider_session_id: None,
                connection_id: None,
                created_by: uid,
                meta: serde_json::json!({}),
            })
            .await
            .unwrap();
        let peek = || super::has_new_evidence(&sessions, &improvements, dir.path(), &s, 24);
        assert!(!peek().await.unwrap(), "nothing new yet");
        otto_state::ActivityRepo::new(pool.clone())
            .append_trail(otto_state::NewTrail {
                session_id: s.id.clone(),
                workspace_id: ws.id.clone(),
                source: otto_core::domain::TrailSource::User,
                kind: otto_core::domain::TrailKind::Prompt,
                level: otto_core::domain::TrailLevel::Info,
                summary: "Correction: keep the tests next to the code".into(),
                detail: None,
            })
            .await
            .unwrap();
        assert!(peek().await.unwrap());
        // Not consumed: a second peek still sees it, and the lease is free.
        assert!(peek().await.unwrap());
        let claim = improvements
            .claim_evidence(&format!("session:{}", s.id))
            .await
            .unwrap();
        assert!(claim.is_some(), "the peek released its lease");
    }

    #[test]
    fn live_trigger_round_trips() {
        assert_eq!(
            ImprovementTrigger::parse("live"),
            Some(ImprovementTrigger::Live)
        );
        assert_eq!(ImprovementTrigger::Live.as_str(), "live");
    }

    #[test]
    fn live_evolve_thread_requires_enabled_and_opt_in() {
        use otto_core::agent_runtime::{
            RuntimeAccessMode, RuntimeCapabilities, RuntimeProvider, RuntimeSessionStatus,
        };
        let mk = |meta: Option<serde_json::Value>| super::RuntimeSession {
            id: "t1".into(),
            workspace_id: "w1".into(),
            provider: RuntimeProvider::Claude,
            title: "t".into(),
            cwd: "/tmp".into(),
            model: None,
            effort: None,
            native_thread_id: None,
            status: RuntimeSessionStatus::Idle,
            access_mode: RuntimeAccessMode::default(),
            created_by: "u".into(),
            created_at: chrono::Utc::now(),
            last_active_at: chrono::Utc::now(),
            last_sequence: 0,
            parent_id: None,
            ui_control: None,
            background_tasks: vec![],
            capabilities: RuntimeCapabilities::default(),
            title_auto: false,
            meta,
            last_turn_status: None,
            last_error_class: None,
        };
        let opted = mk(Some(serde_json::json!({ "evolve": true })));
        let private = mk(Some(serde_json::json!({ "private": true, "evolve": true })));
        let plain = mk(None);

        assert!(!super::watch_thread_decision(&opted, &cfg(false, true)));
        assert!(super::watch_thread_decision(&opted, &cfg(true, false)));
        assert!(super::watch_thread_decision(&opted, &cfg(true, true)));
        assert!(!super::watch_thread_decision(&private, &cfg(true, true)));
        assert!(!super::watch_thread_decision(&plain, &cfg(true, true)));
    }
}
