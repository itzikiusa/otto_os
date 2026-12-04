//! Phase 3 — settle what the previous daemon life left behind, BEFORE the
//! router serves (every step here is awaited) — plus the post-listen sweep
//! task that is spawned between them.

use std::path::PathBuf;

use otto_state::SkillEvalsRepo;

use super::BootPhases;
use crate::state::ServerCtx;

/// Restore sessions, fail orphaned reviews / skill evals / 3D jobs, settle
/// interrupted API runs and recover workflow runs. Marks the `restore` boot phase.
pub async fn recover_before_serve(ctx: &ServerCtx, boot: &mut BootPhases) -> Result<(), String> {
    // Overlap independent old-life status flips with structured-runtime and
    // PTY holder adoption; credential/session reconciliation still waits for
    // `adopted.live_ids` before sweeping tokens or marking rows dormant.
    let (restore_res, _, _, _, _, api_res, _, _, _) = tokio::join!(
        async {
            let adopted = match ctx.agent_runtime.recover_and_adopt().await {
                Ok(adopted) => adopted,
                Err(e) => {
                    tracing::warn!("agent-runtime recovery: {e}");
                    Default::default()
                }
            };
            let (sess_res, settled_reviews, _, _) = tokio::join!(
                restore_sessions(ctx, &adopted.live_ids),
                settle_orphaned_reviews(ctx, &adopted),
                async {
                    warn_on_err(
                        "personal-agent delegation recovery",
                        otto_assistant::personal_agent_team::recover_delegations(
                            ctx,
                            &adopted.handled_ids,
                        )
                        .await,
                    );
                },
                async {
                    let reaped = match otto_state::PersonalAgentsRepo::new(ctx.pool.clone())
                        .reap_running_ids()
                        .await
                    {
                        Ok(ids) => ids,
                        Err(e) => {
                            tracing::warn!("personal-agent recovery: {e}");
                            Vec::new()
                        }
                    };
                    otto_assistant::personal_agent_team::close_reaped_run_threads(
                        ctx,
                        &adopted.handled_ids,
                        &reaped,
                    )
                    .await;
                },
            );
            sess_res?;
            spawn_resumed_reviews(ctx, settled_reviews);
            recover_goal_loops(ctx).await;
            // Run stale Thread Flow worker teardown & worktree cleanup AFTER
            // session adoption completes, in the background so boot never
            // waits on per-worker stop timeouts.
            let flows = ctx.flows.clone();
            tokio::spawn(async move {
                warn_on_err("thread-flows recovery", flows.recover_stale_runs().await);
            });
            Ok::<_, String>(())
        },
        fail_orphaned_skill_evals(ctx),
        async {
            warn_on_err(
                "3D job and production recovery",
                ctx.media.recover_interrupted().await,
            )
        },
        async {
            warn_on_err(
                "skill-review recovery",
                otto_state::SkillReviewsRepo::new(ctx.pool.clone())
                    .fail_running()
                    .await,
            );
        },
        async {
            warn_on_err(
                "vault-docs recovery",
                crate::vault_docs_agent::recover_interrupted(ctx.clone()).await,
            );
        },
        async {
            otto_state::api_runs::ApiRunsRepo(ctx.pool.clone())
                .recover_interrupted()
                .await
        },
        crate::scheduled_tasks_scheduler::reap_interrupted(ctx),
        otto_product::run::reap_orphaned_agents_on_startup(ctx.clone()),
        async {
            warn_on_err(
                "thread-flows preset seeding",
                ctx.flows.seed_presets().await,
            );
        },
    );
    boot.mark("restore");
    restore_res?;
    api_res.map_err(|e| e.to_string())?;
    recover_workflow_runs(ctx).await;
    Ok(())
}

/// Log a non-critical recovery step's failure (S-6: these used to abort boot).
fn warn_on_err<T>(step: &str, result: otto_core::Result<T>) {
    if let Err(e) = result {
        tracing::warn!("{step}: {e}");
    }
}

/// Restore sessions from the previous daemon run: resumable agent
/// sessions respawn, everything else becomes reconnectable.
async fn restore_sessions(
    ctx: &ServerCtx,
    adopted_runtime: &std::collections::HashSet<otto_core::Id>,
) -> Result<(), String> {
    let extra_keep: Vec<otto_core::Id> = adopted_runtime.iter().cloned().collect();
    match ctx
        .manager
        .restore_all_with_kept(&|_| None, &extra_keep)
        .await
    {
        Ok(summary) => {
            tracing::info!(
                kept_running = summary.kept_running,
                suspended = summary.suspended,
                "session restore"
            );
            crate::transport::set_boot_restore(crate::transport::BootRestore {
                kept_running: summary.kept_running,
                suspended: summary.suspended,
            });
        }
        Err(e) => tracing::warn!("session restore: {e}"),
    }
    // Holders whose adoption hit a transient DB error: retry shortly.
    ctx.manager.spawn_deferred_adoption_retries();
    Ok(())
}

/// Settle reviews orphaned by the previous process exit without spawning new
/// sessions until `restore_sessions` finishes its dormant sweep.
async fn settle_orphaned_reviews(
    ctx: &ServerCtx,
    adopted: &otto_agent_protocol::Adopted,
) -> otto_review::restart::Settled {
    let held = ctx.agent_runtime.held_reviews(adopted).await;
    let settled = otto_review::restart::settle_after_restart_with_threads(
        &ctx.reviews_store,
        &held,
        Some(&adopted.handled_ids),
    )
    .await
    .inspect_err(|e| tracing::warn!("review recovery: {e}"))
    .unwrap_or_default();
    // An adopted thread of a review that does not resume stops now (CR1-027).
    let rt = &ctx.agent_runtime;
    for id in &adopted.handled_ids {
        let meta = rt.get(id).await.ok().and_then(|s| s.meta);
        let review = meta.as_ref().and_then(|m| m.get("review_id")?.as_str());
        if review.is_some_and(|r| !settled.resume_held.iter().any(|h| h == r)) {
            let until = chrono::Utc::now() + chrono::Duration::hours(168);
            let _ = rt.close_retained(id, until).await;
        }
    }
    settled
}

fn spawn_resumed_reviews(ctx: &ServerCtx, settled: otto_review::restart::Settled) {
    use otto_core::cancel::CancelRegistryExt as _;
    for id in settled.resume_held {
        let live = ctx.review_cancels.register(&id);
        otto_core::supervise::spawn_boxed(crate::modules::review::resume_held_review(
            ctx.clone(),
            id,
            live,
        ));
    }
    for id in settled.summarizer_resume {
        let ctx = ctx.clone();
        otto_core::supervise::spawn_boxed(async move {
            let users = otto_state::UsersRepo::new(ctx.pool.clone());
            let resumed = async {
                let user = otto_review::restart::review_user(&users).await?;
                crate::modules::review::rerun_summarizer(&ctx, &id, user, None).await
            };
            match resumed.await {
                Ok(()) => tracing::info!(review = %id, "review recovery: resumed the summarizer"),
                Err(e) => tracing::warn!(review = %id, "review recovery: summarizer resume: {e}"),
            }
        });
    }
}

/// Same recovery for orphaned skill-evaluation runs.
async fn fail_orphaned_skill_evals(ctx: &ServerCtx) {
    match SkillEvalsRepo::new(ctx.pool.clone())
        .fail_running("Interrupted by a daemon restart — re-run the evaluation.")
        .await
    {
        Ok(n) if n > 0 => {
            tracing::info!("skill-eval recovery: marked {n} orphaned run(s) as error")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("skill-eval recovery: {e}"),
    }
}

/// Workflow recovery: runs a dead daemon left EXECUTING are RESUMED from
/// their persisted per-node progress (adopting finished steps, re-entering
/// at the interrupted one) unless the workflow opts out via
/// `on_restart = 'fail'`, the resume cap is hit, or the interrupted step
/// has external side effects (unknown outcome → failed with a pointer at
/// the manual retry-a-step flow). QUEUED runs (fresh `pending`, parked
/// behind the parallel-run gate) re-enqueue in order so the persistent run
/// queue survives the restart. Order matters: reconcile flips resumable
/// rows back to `pending` BEFORE the worktree sweep in
/// [`spawn_post_listen_work`], so their provisioned worktrees survive for the
/// resumed steps.
async fn recover_workflow_runs(ctx: &ServerCtx) {
    let (resumed, settled) = crate::workflow_engine::reconcile_interrupted_runs(ctx).await;
    if resumed > 0 || settled > 0 {
        tracing::info!(
            "workflow recovery: resumed {resumed} interrupted run(s), settled {settled}"
        );
    }
    let n = crate::workflow_engine::resume_queued_runs(ctx).await;
    if n > 0 {
        tracing::info!("workflow recovery: re-enqueued {n} queued run(s)");
    }
}

/// Post-listen work gated behind `listen_ready` so first `/health` + `/meta`
/// requests get full CPU and SQLite priority: plugin sidecars, IDE environment
/// hydration, deferred SQLite maintenance, blocking housekeeping, and workflow
/// worktree cleanup.
pub fn spawn_post_listen_work<F>(
    ctx: &ServerCtx,
    listen_ready: std::sync::Arc<tokio::sync::Notify>,
    housekeeping: F,
) where
    F: FnOnce(PathBuf) + Send + 'static,
{
    let ctx = ctx.clone();
    let mut ready = Box::pin(listen_ready.notified_owned());
    ready.as_mut().enable();
    otto_core::supervise::spawn_boxed(async move {
        ready.await;
        ctx.agent_runtime.arm_resumes();
        let t = std::time::Instant::now();
        tokio::join!(
            ctx.plugins.start_enabled(),
            ctx.ide.environments.ensure_hydrated(&ctx.pool),
            async {
                let lib = ctx.context_library.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(e) = otto_product::seed_skills(&lib) {
                        tracing::warn!("failed to seed product skills: {e}");
                    }
                })
                .await;
            },
            async {
                // Let the UI's initial post-restart HTTP/WS burst complete
                // before `PRAGMA optimize` / inline compaction takes the sole
                // SQLite writer connection.
                if std::env::var("OTTO_E2E_FAST_TIMERS").is_err() {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
                if !crate::shutdown::is_shutting_down() {
                    super::open::boot_maintenance(&ctx.pool).await;
                }
            }
        );
        let plugins_ms = t.elapsed().as_millis();
        let data_dir = ctx.data_dir.clone();
        tokio::join!(
            async {
                let _ = tokio::task::spawn_blocking(move || housekeeping(data_dir)).await;
            },
            crate::workflow_engine::sweep_stale_run_worktrees(&ctx),
            otto_review::restart::sweep_orphaned_worktrees_after_restart(&ctx.reviews_store),
        );
        crate::workflow_engine::start_orphan_run_sweep(&ctx);
        tracing::info!(
            "boot: post-listen work done in {} ms (plugins={plugins_ms})",
            t.elapsed().as_millis()
        );
    });
}

/// Older goal loops (goal.md §5.4): a loop still running when this build
/// boots has no controller any more. Pause it (its time banked), keep every
/// working file, kill its surviving executor sessions and post one notice
/// offering Continue as a goal. Nothing is started.
pub async fn recover_goal_loops(ctx: &ServerCtx) {
    match ctx
        .goal_loops_repo
        .fail_running(otto_automation::goal_loop_history::RESTART_PAUSE_NOTE)
        .await
    {
        Ok(loops) => {
            if !loops.is_empty() {
                tracing::info!(
                    "goal-loop recovery: preserved {} interrupted loop(s)",
                    loops.len()
                );
            }
            otto_automation::goal_loop_history::announce_restart_pause(ctx, &loops).await;
        }
        Err(e) => tracing::warn!("goal-loop recovery: {e}"),
    }
}
