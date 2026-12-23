//! The end of a workflow run, after the node loop: stop a canceled / timed-out
//! run's agents, drain the chat progress pump, then write the terminal status
//! (CAS on in-flight), deliver the result, emit the final event and reap the
//! run's worktrees. Moved verbatim out of `run_workflow_with_budget`.

use super::super::*;

/// Finish a run whose node loop has exited. Takes ownership of the driver's
/// state: nothing runs after it.
#[allow(clippy::too_many_arguments)]
pub(in crate::workflow_engine) async fn finish(
    ctx: ServerCtx,
    repo: WorkflowsRepo,
    workflow: Workflow,
    run_id: Id,
    mut states: Vec<NodeRunState>,
    input: Value,
    files: std::sync::Arc<crate::workflow_context::RunContextFiles>,
    progress: ProgressSink,
    mut progress_pump: Option<tokio::task::JoinHandle<()>>,
    canceled: bool,
    timed_out: bool,
) {
    step_thread::forget(&run_id);
    otto_workflows::checkpoint::flush_abandoned_time(&run_id).await;
    drop(progress);
    if canceled {
        finalize_canceled_run(
            &ctx,
            &repo,
            &workflow,
            &run_id,
            &mut states,
            &input,
            &mut progress_pump,
        )
        .await;
        return;
    }

    if timed_out {
        kill_run_sessions(&ctx, &states).await;
        stop_run_reviews(&ctx, &repo, &workflow.workspace_id, &run_id, &states).await;
        step_thread::retain_run(&ctx, &mut states, false).await;
    }
    if super::hold::settle_held(
        &ctx,
        &repo,
        &workflow,
        &run_id,
        &mut states,
        &input,
        &mut progress_pump,
    )
    .await
    {
        return;
    }

    if timed_out {
        // Keep the interrupted step retryable; only unreached work is skipped.
        for s in states.iter_mut() {
            if s.status == NodeStatus::Running {
                s.status = NodeStatus::Error;
                s.error = Some("workflow active time budget exhausted".into());
            } else if s.status == NodeStatus::Pending {
                s.status = NodeStatus::Skipped;
            }
        }
        let msg = format!(
            "run exceeded the {}-hour time limit",
            RUN_WALL_CLOCK_TIMEOUT.as_secs() / 3600
        );
        // Terminal writes are CAS on in-flight: a cancel that landed after the
        // last boundary check wins, and is finalized as a cancel.
        let rev = match write_terminal(
            &repo,
            &run_id,
            &[RunStatus::Pending, RunStatus::Running],
            RunStatus::Error,
            &states,
            Some(&msg),
        )
        .await
        {
            Ok(Some(rev)) => rev,
            Ok(None) => {
                finalize_canceled_run(
                    &ctx,
                    &repo,
                    &workflow,
                    &run_id,
                    &mut states,
                    &input,
                    &mut progress_pump,
                )
                .await;
                return;
            }
            // The row is still live: delivering a result now would disagree
            // with the `error` the orphan sweep writes once this driver exits
            // — the sweep delivers and cleans up instead (S3-305).
            Err(e) => {
                tracing::warn!(%run_id, "workflow run finalize write failed (left to the orphan sweep): {e}");
                return;
            }
        };
        let ov = store_overview(&repo, &workflow, &run_id, rev).await;
        let at = (&workflow.workspace_id, &run_id, "error", rev);
        emit_run_updated_with(&ctx, at, None, None, &states, false, ov.as_ref());
        release_run_permit();
        super::chat::drain(&mut progress_pump).await;
        deliver_run_result(
            &ctx,
            &workflow,
            &run_id,
            &states,
            RunStatus::Error,
            &input,
            None,
        )
        .await;
        clear_skip_markers(&ctx, &run_id);
        reap_run_worktrees(&ctx, &run_id).await;
        return;
    }

    let any_error = states.iter().any(|s| s.status == NodeStatus::Error);
    let final_status = if any_error {
        RunStatus::Error
    } else {
        RunStatus::Success
    };
    let err_msg = if any_error {
        Some("one or more nodes failed".to_string())
    } else {
        None
    };
    let final_output = if final_status == RunStatus::Success {
        let files = files.clone();
        crate::offload::blocking(move || files.write_final_output()).await
    } else {
        None
    };
    let rev = match write_terminal(
        &repo,
        &run_id,
        &[RunStatus::Pending, RunStatus::Running],
        final_status,
        &states,
        err_msg.as_deref(),
    )
    .await
    {
        Ok(Some(rev)) => rev,
        // Canceled after the last node boundary: the cancel wins (it used to
        // be silently overwritten with success).
        Ok(None) => {
            finalize_canceled_run(
                &ctx,
                &repo,
                &workflow,
                &run_id,
                &mut states,
                &input,
                &mut progress_pump,
            )
            .await;
            return;
        }
        // The row is still live: delivering a result now would disagree with
        // the `error` the orphan sweep writes once this driver exits — the
        // sweep delivers and cleans up instead (S3-305).
        Err(e) => {
            tracing::warn!(%run_id, "workflow run finalize write failed (left to the orphan sweep): {e}");
            return;
        }
    };
    // The run's deliverable: a copy of the last content-bearing step's handoff
    // file, only on outright success — an errored run has no coherent "answer"
    // to hand back, so delivery falls back to the per-step summary.md instead.
    let ov = store_overview(&repo, &workflow, &run_id, rev).await;
    step_thread::retain_run(&ctx, &mut states, final_status == RunStatus::Success).await;
    // Final event: run complete.
    let at = (&workflow.workspace_id, &run_id, final_status.as_str(), rev);
    emit_run_updated_with(&ctx, at, None, None, &states, false, ov.as_ref());
    release_run_permit();
    super::chat::drain(&mut progress_pump).await;
    // Report the result back to wherever the run was triggered from (Slack
    // thread / webhook): a brief status + the run's deliverable (final-output.md
    // when the run produced one, else the generated summary.md). Best-effort.
    deliver_run_result(
        &ctx,
        &workflow,
        &run_id,
        &states,
        final_status,
        &input,
        final_output.as_deref(),
    )
    .await;
    // Free the run's provisioned worktrees (+ safe branch cleanup) — repeat
    // automations must not accumulate one worktree/branch per run.
    clear_skip_markers(&ctx, &run_id);
    reap_run_worktrees(&ctx, &run_id).await;
    // Reap earlier runs whose worktrees were kept for a reopenable session
    // that has since gone (or aged past the reopen TTL).
    sweep_stale_run_worktrees(&ctx).await;
}

/// Rebuild the same deliverable if a restart settled the run before finalization.
pub(in crate::workflow_engine) async fn recover_final_output(
    ctx: &ServerCtx,
    workflow: &Workflow,
    run_id: &Id,
    nodes: &[NodeRunState],
) -> Option<Vec<u8>> {
    let files = crate::workflow_context::RunContextFiles::create_async(&ctx.data_dir, run_id).await;
    let adopted: Vec<(String, String)> = nodes
        .iter()
        .filter(|node| node.status == NodeStatus::Success)
        .filter_map(|node| {
            let def = workflow.graph.nodes.iter().find(|n| n.id == node.node_id)?;
            let base = node.step_file.clone().or_else(|| {
                node.step_no.map(|step| {
                    crate::workflow_context::step_base_name(
                        step as usize,
                        node_display_name(def),
                        None,
                        None,
                    )
                })
            })?;
            Some((base, def.kind.clone()))
        })
        .collect();
    crate::offload::blocking(move || {
        for (base, kind) in &adopted {
            files.adopt_step(base, kind);
        }
        files.write_final_output()
    })
    .await
}

/// A terminal write cleared the overview: store the settled run's (CAS on
/// `rev`, engine.md §2.3).
pub(in crate::workflow_engine) async fn store_overview(
    repo: &WorkflowsRepo,
    workflow: &Workflow,
    run_id: &Id,
    rev: i64,
) -> Option<otto_core::workflows::RunOverview> {
    let mut run = repo.get_run(run_id).await.ok()?;
    if otto_workflows::goal_progress::has_goal_checks(&workflow.graph) {
        run.checkpoints = repo.goal_checkpoints(run_id).await.unwrap_or_default();
    }
    let mut ov = otto_workflows::overview::run_overview(
        &run,
        &workflow.graph,
        None,
        None,
        chrono::Utc::now(),
    );
    ov.rev = rev;
    otto_workflows::reach::fill_typical(repo.pool(), &run.workflow_id, &mut ov).await;
    let _ = repo.set_overview(run_id, rev, &ov).await;
    Some(ov)
}
