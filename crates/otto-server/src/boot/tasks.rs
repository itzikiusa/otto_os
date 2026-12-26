//! Phase 4 — long-running background tasks: sweeps, retention, supervisors and
//! schedulers. Timer loops run under `otto_core::supervise::spawn`; handles
//! stay parked in [`Background`] until shutdown.

use std::sync::Arc;
use std::time::Duration;

use otto_core::supervise;
use otto_improve::{LiveEvolver, Scheduler};
use otto_state::{ImprovementsRepo, SessionsRepo, SettingsRepo};

use crate::monitor::{
    spawn_budget_sampler, spawn_metrics_sampler, spawn_session_event_listener,
    spawn_usage_recorder, CredentialMonitor,
};
use crate::state::ServerCtx;

/// Handles of the started supervisors. Several stop their task on drop, so
/// the daemon keeps this alive until it has shut down.
#[derive(Default)]
pub struct Background {
    handles: Vec<Box<dyn Send>>,
}

impl Background {
    /// Keep `handle` alive for as long as this value lives.
    pub fn keep<H: Send + 'static>(&mut self, handle: H) {
        self.handles.push(Box::new(handle));
    }

    /// Own the supervisors until stop is requested. Aborting and awaiting the
    /// returned task also drops every guard, for a server exit without a signal.
    pub fn stop_on(
        self,
        signal: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> tokio::task::JoinHandle<()> {
        otto_core::supervise::spawn_boxed(async move {
            signal.await;
            drop(self);
        })
    }
}

/// Cancellation signals do not cancel on drop by themselves. Keep an owning
/// guard so dropping Background stops admission before engine teardown.
struct CancelOnDrop(crate::cancel_signal::CancelSignal);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct StopFlagOnDrop(Arc<std::sync::atomic::AtomicBool>);

impl Drop for StopFlagOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct IdeShutdownOnDrop(Arc<otto_ide::IdeEngine>);

impl Drop for IdeShutdownOnDrop {
    fn drop(&mut self) {
        self.0.lsp_pool.shutdown();
    }
}

/// Start every background task, in boot order. `root_user_id` gates the
/// channel supervisor; `listen_ready` defers heavy non-critical warmups until
/// the loopback listener enters its accept loop.
pub async fn spawn_background(
    ctx: &ServerCtx,
    root_user_id: Option<String>,
    listen_ready: Arc<tokio::sync::Notify>,
) -> Background {
    let mut bg = Background::default();
    crate::host_guard::warm_own_mdns_names();

    // Idle-connection reapers + session sweeps (all tracked in `bg` so teardown
    // aborts every background SQLite writer before pool close / ClickHouse flush).
    bg.keep(AbortOnDrop(spawn_brokers_reaper(ctx)));
    bg.keep(AbortOnDrop(spawn_db_explorer_reaper(ctx)));
    bg.keep(AbortOnDrop(spawn_channel_session_archiver(ctx)));
    bg.keep(AbortOnDrop(spawn_archived_channel_session_purge(ctx)));
    bg.keep(AbortOnDrop(spawn_orphan_session_files_sweep(ctx)));
    bg.keep(AbortOnDrop(spawn_idle_session_suspender(ctx)));
    bg.keep(AbortOnDrop(spawn_nested_agent_capture(ctx)));
    // Sign-ins a connection uses are renewed before they end, silently.
    bg.keep(AbortOnDrop(ctx.signins.spawn_renewals()));
    bg.keep(AbortOnDrop(spawn_stale_session_archiver(ctx)));
    // Embedded threads (PR / connection pages) close after their idle hours.
    ctx.agent_runtime
        .spawn_embedded_auto_close(SettingsRepo::new(ctx.pool.clone()));
    // Closed workflow / review threads go once past their retain_until.
    bg.keep(AbortOnDrop(
        ctx.agent_runtime.spawn_retention_sweep(ctx.manager.clone()),
    ));
    // Hold off idle sleep while any agent turn runs.
    ctx.agent_runtime
        .spawn_keep_awake(otto_state::SessionsRepo::new(ctx.pool.clone()));
    bg.keep(AbortOnDrop(spawn_provider_title_namer(ctx)));
    bg.keep(AbortOnDrop(spawn_dead_session_pruner(ctx)));
    bg.keep(AbortOnDrop(spawn_activity_trail_pruner(ctx)));
    // Retention.
    bg.keep(AbortOnDrop(spawn_data_retention(ctx)));
    bg.keep(AbortOnDrop(spawn_workflow_run_retention(ctx)));
    bg.keep(AbortOnDrop(spawn_memory_fts_warmup(
        ctx,
        Arc::clone(&listen_ready),
    )));
    for h in spawn_boot_warmups(ctx, Arc::clone(&listen_ready)) {
        bg.keep(AbortOnDrop(h));
    }

    // Gated by OTTO_SELF_IMPROVE (enabled by default; 0/false/off disables it).
    // Computed here so the channel manager can decide whether to wire the
    // self-improvement-on-interaction hook.
    let self_improve_enabled = !matches!(
        std::env::var("OTTO_SELF_IMPROVE").as_deref(),
        Ok("0") | Ok("false") | Ok("off")
    );
    let (ch_handle, si_handles, sched_handle) = tokio::join!(
        start_channel_manager(ctx, root_user_id, self_improve_enabled),
        async {
            if self_improve_enabled {
                let scheduler =
                    Scheduler::new(Arc::clone(&ctx.improve_engine), ctx.workspaces.clone())
                        .start()
                        .await;
                tracing::info!("self-improvement scheduler started");
                let evolver = LiveEvolver::new(
                    Arc::clone(&ctx.improve_engine),
                    ctx.workspaces.clone(),
                    SessionsRepo::new(ctx.pool.clone()),
                )
                .start(ctx.events.subscribe());
                tracing::info!("live skill evolver started");
                Some((scheduler, evolver))
            } else {
                tracing::info!("self-improvement disabled (OTTO_SELF_IMPROVE=off)");
                None
            }
        },
        start_scheduled_tasks(ctx),
    );
    if let Some(h) = ch_handle {
        bg.keep(h);
    }
    bg.keep(start_story_watcher(ctx));
    if let Some((scheduler, evolver)) = si_handles {
        bg.keep(scheduler);
        bg.keep(evolver);
    }

    start_notices(ctx, Arc::clone(&listen_ready));
    bg.keep(start_conversation_view(ctx));
    start_design_hall(ctx, Arc::clone(&listen_ready));
    bg.keep(start_insights_scheduler(ctx));
    if let Some(h) = start_cli_update_scheduler(ctx) {
        bg.keep(h);
    }
    bg.keep(start_workflow_event_triggers(ctx));
    bg.keep(keep_cancel(
        "workflow schedule-trigger scheduler",
        crate::workflow_trigger_scheduler::start(ctx.clone()),
    ));
    bg.keep(keep_cancel(
        "k8s monitor scheduler",
        crate::k8s_monitor_scheduler::start(ctx.clone()),
    ));
    bg.keep(sched_handle);
    bg.keep(keep_cancel(
        "personal agents scheduler",
        crate::personal_agents_scheduler::start(ctx.clone()),
    ));
    start_model_catalog(ctx);
    bg.keep(AbortOnDrop(start_usage_tracking(
        ctx,
        Arc::clone(&listen_ready),
    )));
    bg.keep(AbortOnDrop(spawn_mcp_health_sweep(ctx)));
    bg.keep(AbortOnDrop(spawn_idle_cache_janitor(ctx)));
    // What other Macs run here and what runs on them goes on from where it was.
    bg.keep(AbortOnDrop(supervise::spawn_boxed(
        Arc::clone(&ctx.remote_work).run(),
    )));
    start_phone_tunnel(ctx, Arc::clone(&listen_ready));
    bg.keep(IdeShutdownOnDrop(Arc::clone(&ctx.ide)));
    bg
}

fn arm_ready(
    listen_ready: Arc<tokio::sync::Notify>,
) -> std::pin::Pin<Box<tokio::sync::futures::OwnedNotified>> {
    let mut ready = Box::pin(listen_ready.notified_owned());
    ready.as_mut().enable();
    ready
}

async fn settle_after_listen(
    ready: std::pin::Pin<Box<tokio::sync::futures::OwnedNotified>>,
    secs: u64,
) -> bool {
    ready.await;
    if std::env::var("OTTO_E2E_FAST_TIMERS").is_err() && secs > 0 {
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }
    !crate::shutdown::is_shutting_down()
}

fn spawn_after_listen(
    listen_ready: Arc<tokio::sync::Notify>,
    secs: u64,
    f: impl FnOnce() + Send + 'static,
) {
    let ready = arm_ready(listen_ready);
    otto_core::supervise::spawn_boxed(async move {
        if settle_after_listen(ready, secs).await {
            f();
        }
    });
}

fn spawn_memory_fts_warmup(
    ctx: &ServerCtx,
    listen_ready: Arc<tokio::sync::Notify>,
) -> tokio::task::JoinHandle<()> {
    let (memory, ready) = (ctx.memory.clone(), arm_ready(listen_ready));
    otto_core::supervise::spawn_boxed(async move {
        if settle_after_listen(ready, 4).await {
            let t = std::time::Instant::now();
            let ok = memory.warm_fts().await;
            tracing::debug!(
                fts = ok,
                ms = t.elapsed().as_millis() as u64,
                "memory: FTS warmed"
            );
        }
    })
}

/// Cold CLI probes (`/meta`, `/usage/limits`) deferred past the initial
/// interactive connect window so user agent connections get 100% CPU priority.
fn spawn_boot_warmups(
    ctx: &ServerCtx,
    listen_ready: Arc<tokio::sync::Notify>,
) -> Vec<tokio::task::JoinHandle<()>> {
    if std::env::var("OTTO_E2E_FAST_TIMERS").is_ok() {
        return Vec::new();
    }
    let (manager, limits_manager) = (Arc::clone(&ctx.manager), Arc::clone(&ctx.manager));
    let (limits_ready, ready) = (
        arm_ready(Arc::clone(&listen_ready)),
        arm_ready(listen_ready),
    );
    vec![
        tokio::spawn(async move {
            if !settle_after_listen(ready, 4).await {
                return;
            }
            let names = manager.providers().names();
            let specs = otto_sessions::tool_probe::tool_specs(
                names
                    .iter()
                    .map(|n| (n.as_str(), manager.providers().program_for(n))),
            );
            let probe =
                otto_sessions::provider_models::ModelProbe::for_registry(manager.providers());
            let _ = tokio::join!(
                otto_sessions::tool_probe::probe_tools_cached(specs),
                otto_sessions::provider_models::probe_provider_models_cached(&probe),
            );
        }),
        tokio::spawn(async move {
            if !settle_after_listen(limits_ready, 5).await {
                return;
            }
            let home = otto_transcript::roots::home_dir();
            let _ = otto_usage::limits::refresh_cli_limits(&home, |p| {
                limits_manager.providers().resolved_family_program(p)
            })
            .await;
        }),
    ]
}

// -- Idle-connection reapers ----------------------------------------------

fn spawn_brokers_reaper(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let brokers = Arc::clone(&ctx.brokers);
    let interval = Duration::from_secs(5 * 60); // every 5 min
    let idle = Duration::from_secs(30 * 60); // 30 min idle
    supervise::spawn("brokers-reaper", brokers, move |brokers| async move {
        loop {
            tokio::time::sleep(interval).await;
            let n = brokers.reap_idle(idle);
            if n > 0 {
                tracing::info!("brokers: reaped {n} idle cluster connection(s)");
            }
        }
    })
}

fn spawn_db_explorer_reaper(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let db = Arc::clone(&ctx.db_explorer);
    let interval = Duration::from_secs(5 * 60); // every 5 min
    supervise::spawn("db-reaper", db, move |db| async move {
        loop {
            tokio::time::sleep(interval).await;
            let n = db.reap_idle().await;
            if n > 0 {
                tracing::info!("db explorer: reaped {n} idle SSH tunnel(s)");
            }
            let n = db.reap_idle_handles().await;
            if n > 0 {
                tracing::info!("db explorer: dropped {n} idle client handle(s)");
            }
        }
    })
}

// -- Session sweeps -------------------------------------------------------

/// Periodically auto-archive idle channel (ticket/chat) sessions so they
/// don't accumulate in the sidebar. A later message respawns a fresh one.
/// At ticketing volume (100-200/day) a long window floods the sidebar, so
/// we archive after 1h idle and sweep every 10 min.
fn spawn_channel_session_archiver(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    let interval = Duration::from_secs(10 * 60); // every 10 min
    let max_idle = Duration::from_secs(60 * 60); // 1h idle
    supervise::spawn("channel-archiver", manager, move |manager| async move {
        loop {
            tokio::time::sleep(interval).await;
            let n = manager.reap_idle_channel_sessions(max_idle).await;
            if n > 0 {
                tracing::info!("auto-archived {n} idle channel session(s)");
            }
        }
    })
}

/// Retention: permanently delete archived channel (ticket/chat) sessions
/// whose last activity is older than 30 days, so the DB doesn't grow without
/// bound at ticketing volume. Runs at startup, then daily.
fn spawn_archived_channel_session_purge(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    let interval = Duration::from_secs(24 * 60 * 60); // daily
    let max_age = Duration::from_secs(30 * 24 * 60 * 60); // 30 days
    supervise::spawn("channel-purge", manager, move |manager| async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            let n = manager.purge_old_archived_channel_sessions(max_age).await;
            if n > 0 {
                tracing::info!("purged {n} archived channel session(s) older than 30 days");
            }
            tokio::time::sleep(interval).await;
        }
    })
}

/// At boot and then daily: remove `<data>/sessions/<id>/` folders (pasted
/// images) whose session row is gone — leaked before `remove` deleted them,
/// or by a removal whose folder delete failed (data-integrity-4-03). The
/// grace keeps a folder whose row is mid-create out of reach.
fn spawn_orphan_session_files_sweep(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    let interval = Duration::from_secs(24 * 60 * 60); // daily
    let grace = Duration::from_secs(60 * 60);
    supervise::spawn("orphan-files-sweep", manager, move |manager| async move {
        tokio::time::sleep(Duration::from_secs(25)).await;
        loop {
            let n = manager.sweep_orphan_session_files(grace).await;
            if n > 0 {
                tracing::info!("removed {n} orphaned session file folder(s)");
            }
            tokio::time::sleep(interval).await;
        }
    })
}

/// Idle+unattached suspend sweep: every ~60s, release the PTY of any LIVE
/// resumable session that has been idle past the grace window and has no
/// attached WS viewer. The session stays resumable (reopening auto-resumes
/// via --resume), so this frees RAM without ever losing a conversation.
fn spawn_idle_session_suspender(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    let interval = Duration::from_secs(60);
    supervise::spawn("idle-suspender", manager, move |manager| async move {
        loop {
            tokio::time::sleep(interval).await;
            let n = manager.suspend_idle_unattached().await;
            if n > 0 {
                tracing::info!("suspended {n} idle, unattached session(s)");
            }
        }
    })
}

/// Nested-agent & child-usage capture: every ~5s, link live/child provider
/// conversations into `session_usage_links`, and every ~30s capture nested
/// agents inside plain `shell` sessions so reopened shells resume them.
fn spawn_nested_agent_capture(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    let interval = Duration::from_secs(5);
    supervise::spawn("nested-agent-capture", manager, move |manager| async move {
        for tick in 1u64..=u64::MAX {
            tokio::time::sleep(interval).await;
            manager.run_nested_and_child_capture_tick(tick).await;
        }
    })
}

/// Opt-in auto-archive: hourly, archive agent sessions idle beyond the
/// `session_auto_archive_days` setting (0/absent = off). Archive keeps the
/// row + history and stays reversible via unarchive.
fn spawn_stale_session_archiver(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    let interval = Duration::from_secs(60 * 60);
    supervise::spawn("stale-archiver", manager, move |manager| async move {
        loop {
            tokio::time::sleep(interval).await;
            let n = manager.auto_archive_stale().await;
            if n > 0 {
                tracing::info!("auto-archived {n} stale session(s)");
            }
        }
    })
}

/// Provider-title auto-namer: every ~20s, rename any LIVE foreground agent
/// session the user hasn't named to the provider's own session title (the
/// first user prompt in claude's transcript / codex's rollout). Skips
/// user-named and already-adopted sessions with no disk work, so it stays
/// cheap; each rename broadcasts `SessionRenamed` for a live UI refresh.
fn spawn_provider_title_namer(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    let interval = Duration::from_secs(20);
    supervise::spawn("title-namer", manager, move |manager| async move {
        loop {
            tokio::time::sleep(interval).await;
            // Nothing live → no transcript is growing; skip the SQL
            // candidate scan (the first sweep after a session goes live
            // catches anything left unnamed).
            if manager.live_count() == 0 {
                continue;
            }
            let n = manager.refresh_provider_titles().await;
            if n > 0 {
                tracing::info!("auto-named {n} session(s) from provider title");
            }
        }
    })
}

/// Existence-check pruner: once at startup, then every ~6h. For non-live
/// resumable agent sessions, delete the row only when the provider's local
/// transcript is positively gone (un-resumable). Sessions whose transcript
/// still exists — or whose resumability can't be verified — are kept.
fn spawn_dead_session_pruner(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    let interval = Duration::from_secs(6 * 60 * 60); // every 6h
    supervise::spawn("dead-pruner", manager, move |manager| async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            let n = manager.prune_dead_sessions().await;
            if n > 0 {
                tracing::info!("pruned {n} un-resumable session(s)");
            }
            tokio::time::sleep(interval).await;
        }
    })
}

/// Activity-trail retention: cap each session's trail at the newest N rows so
/// long-lived sessions don't grow it unbounded. Runs at startup then hourly.
fn spawn_activity_trail_pruner(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let manager = Arc::clone(&ctx.manager);
    const KEEP_PER_SESSION: i64 = 1_000;
    let interval = Duration::from_secs(60 * 60); // hourly
    supervise::spawn("trail-pruner", manager, move |manager| async move {
        tokio::time::sleep(Duration::from_secs(35)).await;
        // First pass checks every session; later passes only the sessions
        // that received trail rows since the previous pass started (with
        // a margin for clock skew between writers), which is all that can
        // have grown past the cap.
        let mut since: Option<std::time::SystemTime> = None;
        loop {
            let started = std::time::SystemTime::now();
            let n = manager.prune_activity_trail(KEEP_PER_SESSION, since).await;
            if n > 0 {
                tracing::info!("pruned {n} old activity-trail row(s)");
            }
            since = started.checked_sub(Duration::from_secs(10 * 60));
            tokio::time::sleep(interval).await;
        }
    })
}

// -- Retention ------------------------------------------------------------

/// Audit/event-table retention (work_events, mcp_tool_calls, mcp_call_log,
/// audit_log — all append-only with no other delete path). Policy comes from
/// the `data_retention` setting, re-read each pass so a change applies
/// within the hour; windows are floored in otto-state (never deletes a row
/// younger than its window). See docs/features/backup-restore.md. The same
/// hourly pass purges expired credentials and runs SQLite housekeeping.
fn spawn_data_retention(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let interval = Duration::from_secs(60 * 60); // hourly
    supervise::spawn("retention", ctx.clone(), move |ctx| async move {
        let (pool, manager) = (ctx.pool.clone(), Arc::clone(&ctx.manager));
        let settings = SettingsRepo::new(pool.clone());
        let auth = otto_rbac::AuthRepo::with_cache(pool.clone(), ctx.auth_cache.clone());
        let runtime_repo = otto_state::AgentRuntimeRepo::new(pool.clone());
        let maint_pool = pool.clone();
        let repo = otto_state::RetentionRepo::new(pool);
        let (mut compaction_logged, mut deferred) = (false, None);
        tokio::time::sleep(Duration::from_secs(40)).await;
        loop {
            // Over the admission load / memory threshold: retry soon instead.
            if manager.defer_maintenance(&mut deferred).await {
                tokio::time::sleep(otto_sessions::admission::MAINTENANCE_RETRY).await;
                continue;
            }
            let raw = settings
                .get(otto_state::retention::SETTING_KEY)
                .await
                .ok()
                .flatten();
            let policy = otto_state::RetentionPolicy::from_setting(raw.as_ref());
            match repo.prune(&policy).await {
                Ok(r) if r.total() > 0 => tracing::info!(
                    "retention: pruned {} work_events, {} mcp_tool_calls, \
                     {} mcp_call_log, {} audit_log, {} review_agent_prompts, \
                     {} review_diffs, {} notifications, {} room_messages row(s); \
                     run history {:?}",
                    r.work_events,
                    r.mcp_tool_calls,
                    r.mcp_call_log,
                    r.audit_log,
                    r.review_agent_prompts,
                    r.review_diffs,
                    r.notifications,
                    r.room_messages,
                    r.run_history
                ),
                Ok(_) => {}
                Err(e) => tracing::warn!("retention prune failed: {e}"),
            }
            // Settings → Storage: the automatic retentions the person switched
            // on (none by default).
            otto_storage::run_retention(&ctx).await;
            // Expired credentials (14-daemon-perf P10): a week of grace
            // past expiry, then gone; the cache drops each hash too.
            match auth.purge_expired(7).await {
                Ok(n) if n > 0 => {
                    tracing::info!("retention: purged {n} expired auth session(s)")
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("expired auth-session purge failed: {e}"),
            }
            if let Err(e) = runtime_repo.expire_drafts().await {
                tracing::warn!("runtime composer draft expiry failed: {e}");
            }
            // SQLite housekeeping (P3): PASSIVE checkpoint during active use,
            // TRUNCATE only when idle (live_count == 0).
            match otto_state::maintenance::hourly_for_idle(&maint_pool, manager.live_count() == 0)
                .await
            {
                Ok(m) => {
                    if m.checkpoint_fell_back {
                        tracing::debug!("db maintenance: WAL busy, ran a PASSIVE checkpoint");
                    }
                    if m.vacuumed_pages > 0 {
                        tracing::info!(
                            "db maintenance: reclaimed {} free page(s)",
                            m.vacuumed_pages
                        );
                    }
                }
                Err(e) => tracing::warn!("db maintenance failed: {e}"),
            }
            // One-time auto-compaction (perf F1). A SMALL file (≤ the
            // boot-inline cap, ~1–2 s) is rewritten in place while no
            // session is live. A large one is never rewritten under a
            // running daemon — its write lock would stall every route for
            // the whole VACUUM; the next start compacts it offline before
            // the pool opens (perf2/03 N1, `offline_compact_at_boot`).
            if let Ok(s) = otto_state::maintenance::stats(&maint_pool).await {
                if otto_state::maintenance::needs_compaction(&s) {
                    let live = s.size_bytes() - s.free_bytes();
                    if live > otto_state::maintenance::BOOT_COMPACT_MAX_LIVE_BYTES {
                        if !compaction_logged {
                            compaction_logged = true;
                            tracing::info!(
                                "db maintenance: {} of {} bytes free — compacting offline at \
                                 the next start (≈{} ms, no write stall)",
                                s.free_bytes(),
                                s.size_bytes(),
                                otto_state::maintenance::estimate_offline_compact_ms(&s)
                            );
                        }
                    } else if manager.live_count() == 0 {
                        match otto_state::maintenance::compact(&maint_pool).await {
                            Ok(r) => tracing::info!(
                                "db maintenance: auto-compacted {} → {} bytes in {} ms",
                                r.before_bytes,
                                r.after_bytes,
                                r.duration_ms
                            ),
                            Err(e) => tracing::warn!("db auto-compaction failed: {e}"),
                        }
                    }
                }
            }
            tokio::time::sleep(interval).await;
        }
    })
}

/// Workflow run-history retention (08-workflows R1): daily, first pass at
/// startup. Per workflow keep the newest 200 terminal runs AND every run
/// younger than 30 days; never active/approval-parked runs or runs a
/// Proof Pack / scheduled-task run references (all enforced in
/// `WorkflowsRepo::prune_runs`). Each pruned run's
/// `workflow-context/<run_id>/` dir is removed, confined to that root.
fn spawn_workflow_run_retention(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let interval = Duration::from_secs(24 * 60 * 60);
    supervise::spawn("run-retention", ctx.clone(), move |ctx| async move {
        let ctx_root = ctx.data_dir.join("workflow-context");
        let repo = otto_state::WorkflowsRepo::new(ctx.pool.clone());
        tokio::time::sleep(Duration::from_secs(45)).await;
        loop {
            match repo
                .prune_runs(
                    otto_state::workflows::RUN_RETENTION_KEEP,
                    otto_state::workflows::RUN_RETENTION_DAYS,
                )
                .await
            {
                Ok(otto_state::workflows::PrunedRuns {
                    run_ids: ids,
                    thread_ids,
                }) if !ids.is_empty() => {
                    // A thread the retention sweep never got (no
                    // retain_until: an earlier crash) goes with its run.
                    for t in &thread_ids {
                        let _ = ctx.agent_runtime.delete(t).await;
                    }
                    let root = ctx_root.clone();
                    let n = ids.len();
                    // Runs inside spawn_blocking (std fs is fine there).
                    #[allow(clippy::disallowed_methods)]
                    let dirs = tokio::task::spawn_blocking(move || {
                        ids.iter()
                            .filter_map(|id| otto_core::paths::confine_join(&root, id))
                            .filter(|d| d.is_dir() && std::fs::remove_dir_all(d).is_ok())
                            .count()
                    })
                    .await
                    .unwrap_or(0);
                    tracing::info!(
                        "retention: pruned {n} workflow run(s), removed {dirs} context dir(s)"
                    );
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("workflow run retention failed: {e}"),
            }
            tokio::time::sleep(interval).await;
        }
    })
}

// -- Channels, product, self-improvement ----------------------------------

/// Channel Manager (Telegram-first, Slack-ready). Spawns agent sessions on
/// behalf of incoming channel messages as the root user (None when
/// onboarding hasn't created one yet → skip).
async fn start_channel_manager(
    ctx: &ServerCtx,
    root_user_id: Option<String>,
    self_improve_enabled: bool,
) -> Option<impl Send + 'static> {
    let Some(uid) = root_user_id else {
        tracing::info!("channel manager: skipping (no root user yet — run onboarding first)");
        return None;
    };
    let mut cm = otto_channels::ChannelManager::new(
        Arc::clone(&ctx.manager),
        ctx.workspaces.clone(),
        otto_state::IntegrationsRepo::new(ctx.pool.clone()),
        SettingsRepo::new(ctx.pool.clone()),
        ctx.secrets.clone(),
        uid.clone(),
        // Share the daemon event bus so the proactive self-improvement
        // notifier can mirror Improvement* events to the user's channels
        // (opt-in via the `channels.notify_self_improvement` setting).
        Some(ctx.events.clone()),
    )
    // Both bridge instances consume one daemon-owned admission budget;
    // independently constructed test contexts retain independent counters.
    .with_admission(
        ctx.channel_bridge
            .as_ref()
            .map(|bridge| bridge.admission.clone())
            .unwrap_or_default(),
    )
    // A structured `Action: Workflow` message starts a workflow run by name.
    .with_workflow_trigger(Arc::new(crate::workflow_chat::WorkflowChatTriggerImpl {
        ctx: ctx.clone(),
    }));
    // When self-improvement is on, learn from each finished channel
    // interaction and reply with the result in the same thread (per-workspace
    // `self_improvement.enabled` is re-checked inside the hook).
    if self_improve_enabled {
        cm = cm.with_improver(Arc::new(
            crate::improve_channels::InteractionImproverImpl::new(
                Arc::clone(&ctx.improve_engine),
                ctx.workspaces.clone(),
                SessionsRepo::new(ctx.pool.clone()),
                ImprovementsRepo::new(ctx.pool.clone()),
            ),
        ));
    }
    let handle = cm.start().await;
    tracing::info!("channel manager: supervisor started (adapters track config live)");
    Some(handle)
}

/// Story watcher (polls watched stories for new comments).
fn start_story_watcher(ctx: &ServerCtx) -> impl Send + 'static {
    let watcher = otto_product::watcher::WatcherManager::new(
        otto_state::ProductRepo::new(ctx.pool.clone()),
        Arc::clone(&ctx.product),
        Arc::clone(&ctx.orchestrator),
        Arc::clone(&ctx.improve_engine),
        ctx.events.clone(),
        "claude".to_string(),
    );
    let handle = watcher.start();
    tracing::info!("story watcher: supervisor started");
    handle
}

// -- Notices, conversation view, recovery tasks ---------------------------

/// Credential monitor + session-event notices (wave 2). Background loop:
/// token-expiry + agent-CLI health checks (startup, then every ~6h).
/// Event-bus listener: session-progress notices.
fn start_notices(ctx: &ServerCtx, listen_ready: Arc<tokio::sync::Notify>) {
    let mon_ctx = ctx.clone();
    spawn_after_listen(listen_ready, 5, move || {
        CredentialMonitor::new(mon_ctx).spawn()
    });
    spawn_session_event_listener(ctx.clone());
    crate::ui_bridge::spawn_session_watch(ctx.clone());
    tracing::info!("credential monitor + session-event notices started");
}

/// Phones without Tailscale come in through the person's own Cloudflare tunnel,
/// when they turned it on.
fn start_phone_tunnel(ctx: &ServerCtx, listen_ready: Arc<tokio::sync::Notify>) {
    let tunnel = Arc::clone(&ctx.phone_tunnel);
    spawn_after_listen(listen_ready, 1, move || {
        supervise::spawn_boxed(async move {
            if let Err(e) = tunnel.apply().await {
                tracing::error!(error = %e, "phone tunnel: could not start");
            }
        });
    });
}

fn start_conversation_view(ctx: &ServerCtx) -> impl Send + 'static {
    tracing::info!("conversation view: nudge sweep started");
    AbortOnDrop(crate::agent_tasks_nudge::spawn(ctx.clone()))
}

fn start_design_hall(ctx: &ServerCtx, listen_ready: Arc<tokio::sync::Notify>) {
    let ctx = ctx.clone();
    spawn_after_listen(listen_ready, 5, move || {
        crate::design_hall::spawn_startup_import(&ctx)
    });
}

fn start_insights_scheduler(ctx: &ServerCtx) -> impl Send + 'static {
    tracing::info!("insights scheduler started");
    otto_insights::InsightsScheduler::new(ctx.clone()).start()
}

/// Daily CLI auto-update: updates the agent CLIs (claude/codex/…) at a
/// user-configurable local time (default 07:00, opt-out via settings) and
/// force-reloads open agent sessions onto the new binary (resume-aware).
/// Catch-up on a missed window via a last-run cursor, like insights.
/// OTTO_CLI_UPDATE=0 disables the scheduler entirely — throwaway dev/E2E
/// daemons have no last-run cursor, so the catch-up fires at startup and
/// its session reload kills agent sessions seconds after they spawn.
fn start_cli_update_scheduler(ctx: &ServerCtx) -> Option<impl Send + 'static> {
    if std::env::var("OTTO_CLI_UPDATE").is_ok_and(|v| v == "0") {
        tracing::info!("cli auto-update scheduler disabled (OTTO_CLI_UPDATE=0)");
        return None;
    }
    let h = crate::cli_update::CliUpdateScheduler::new(ctx.clone()).start();
    tracing::info!("cli auto-update scheduler started");
    Some(h)
}

/// Workflow event-trigger listener (B8). Subscribes to the daemon event bus;
/// for each event whose kind matches an enabled `event`-kind trigger's
/// `event_kind` spec field, starts a workflow run via the same path as
/// schedule/webhook triggers. Best-effort: errors inside the listener are
/// logged and never propagate to the event producer. Also starts the
/// notification-center notices for failed / waiting workflow runs and goal
/// loops (review 08 · N1); scheduled tasks and personal agents notify inline.
fn start_workflow_event_triggers(ctx: &ServerCtx) -> impl Send + 'static {
    let h = crate::workflow_trigger_scheduler::spawn_workflow_event_trigger_listener(ctx.clone());
    crate::run_notices::spawn_listener(ctx.clone());
    tracing::info!("workflow event-trigger listener started");
    StopFlagOnDrop(h)
}

fn keep_cancel(name: &str, h: crate::cancel_signal::CancelSignal) -> CancelOnDrop {
    tracing::info!("{name} started");
    CancelOnDrop(h)
}

/// Scheduled Tasks. Reap runs a previous daemon life left `running` BEFORE
/// the router serves: reaping inside the spawned supervisor raced the first
/// "Run now" and marked that fresh run "interrupted by daemon restart" (like
/// the workflow recovery, this is awaited). Then fire due recurring
/// jobs (interval/daily/weekly/cron) with bounded concurrency.
async fn start_scheduled_tasks(ctx: &ServerCtx) -> impl Send + 'static {
    keep_cancel(
        "scheduled tasks scheduler",
        crate::scheduled_tasks_scheduler::start(ctx.clone()),
    )
}

/// Dynamic model catalog: hourly per-provider model discovery (CLI probe /
/// docs scrape / models.dev fallback); a failed chain keeps the last good
/// list.
fn start_model_catalog(ctx: &ServerCtx) {
    // A disposable UI test must not probe installed provider CLIs or fetch
    // the public catalog ten seconds into a navigation measurement.
    if otto_core::e2e::isolated() {
        tracing::info!("skipping scheduled model catalog refresh in isolated e2e mode");
        return;
    }
    crate::model_catalog::spawn_refresher(ctx.clone());
    tracing::info!("model-catalog refresher started");
}

/// Usage tracking + system metrics (embedded ClickHouse). The recorder mines
/// usage from the activity-trail event stream; the metrics sampler writes
/// CPU/RAM; the budget sampler rides the metrics tick to check spend-vs-cap
/// and emit BudgetExceeded events (with dedupe). All three are cheap no-ops
/// until ClickHouse is available.
fn start_usage_tracking(
    ctx: &ServerCtx,
    listen_ready: Arc<tokio::sync::Notify>,
) -> tokio::task::JoinHandle<()> {
    spawn_usage_recorder(ctx.clone());
    spawn_metrics_sampler(ctx.clone());
    spawn_budget_sampler(ctx.clone());
    // ClickHouse comes up in the background (UsageEngine::start returns at
    // once), so `available()` here is almost always still false — report the
    // outcome once the bring-up has actually resolved.
    let usage = Arc::clone(&ctx.usage);
    usage.spawn_health_notices(ctx.pool.clone(), ctx.events.clone());
    let ready = arm_ready(listen_ready);
    otto_core::supervise::spawn_boxed(async move {
        ready.await;
        if usage.wait_ready(Duration::from_secs(120)).await {
            tracing::info!("usage tracking started (embedded clickhouse)");
            tokio::time::sleep(Duration::from_secs(3)).await;
            if usage.clickhouse().is_some_and(|ch| !ch.is_parked()) {
                usage.warm_sidebar_session_totals().await;
            }
        } else {
            tracing::info!(
                "usage tracking idle (embedded clickhouse not available after 120 s — \
                 not installed, disabled, or still starting)"
            );
        }
    })
}

/// MCP Control Plane: periodic health sweep of managed servers
/// (ping/initialize → status+latency). Interval from
/// `mcp_health_interval_secs` (default 300; 0 disables). Best-effort;
/// failures only update a server's health row. Lazy for stdio servers: only
/// those used in the last 6 h are checked (see `McpService::health_sweep`),
/// so an idle daemon spawns no MCP processes.
fn spawn_mcp_health_sweep(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    tracing::info!("mcp control plane: health sweep started");
    supervise::spawn("mcp-health", ctx.clone(), |ctx| async move {
        let (mcp, settings) = (Arc::clone(&ctx.mcp), SettingsRepo::new(ctx.pool.clone()));
        loop {
            let secs = settings
                .get("mcp_health_interval_secs")
                .await
                .ok()
                .flatten()
                .and_then(|v| v.as_u64())
                .unwrap_or(300);
            if secs == 0 {
                tokio::time::sleep(Duration::from_secs(300)).await;
                continue;
            }
            tokio::time::sleep(Duration::from_secs(secs)).await;
            mcp.health_sweep().await;
        }
    })
}

/// 5-min idle-cache RSS janitor across IDE, Jenkins, transcript, Vault, refine & UI bridge.
fn spawn_idle_cache_janitor(ctx: &ServerCtx) -> tokio::task::JoinHandle<()> {
    let args = (
        Arc::clone(&ctx.vault),
        Arc::clone(&ctx.vault_docs_refine),
        Arc::clone(&ctx.ui_bridge),
    );
    supervise::spawn(
        "idle-cache-janitor",
        args,
        |(vault, refine, ui)| async move {
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
                let n = otto_ide::target::TargetManager::sweep_idle_search_cache()
                    + otto_jenkins::joblog::cache::sweep_idle()
                    + otto_transcript::window::sweep_idle()
                    + vault.sweep_idle()
                    + crate::vault_docs_agent::sweep_idle_refine(&refine)
                    + ui.sweep_idle();
                if n > 0 {
                    tracing::debug!(evicted = n, "idle-cache janitor evicted entries");
                }
            }
        },
    )
}

#[cfg(test)]
#[path = "tasks_tests.rs"]
mod background_shutdown_tests;
