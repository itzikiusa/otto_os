//! Skills Evaluator — test a skill by having a coding agent USE it to implement
//! a task in an isolated git worktree, then run a fleet of validation agents
//! over the result, score it, and (between iterations) have an improver agent
//! edit a *copy* of the skill following best practices and re-run.
//!
//! Mirrors the PR-review subsystem ([`otto_review::session`]): each agent runs
//! as a real, openable [`SessionManager`] session (tagged `meta.source =
//! "skilleval"`, hidden from the main grid) that writes its result to a temp
//! file we poll for. Per-validation live state lives in each iteration's
//! `agents_json` and is persisted one index at a time so the UI's poll shows
//! progress. Resilience: one stuck/failed agent never aborts the others.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as AxPath, Query as AxQuery, State};
use axum::{Json, Router};
use otto_core::api::{
    EvalTarget, ImplDiffResp, LibrarySkill, PromoteSkillReq, RateIterationReq, RegressionReq,
    SkillEvalConfig, SkillEvalImproverCfg, SkillSourceInfo, SkillSourceReq, SkillSourcesResp,
    StartSkillEvalReq,
};
use otto_core::domain::{
    EvalFinding, EvalIteration, EvalScore, EvalValidationState, GoldenTask, NoticeKind,
    NoticeSeverity, PromoteGate, SkillEval, SkillEvalStatus, User, Workspace, WorkspaceRole,
};
use otto_core::event::Event;
use otto_core::{Error, Id, Result};
pub(crate) use otto_improve::evaluation::eval_work_units;
use otto_improve::evaluation::{
    add_worktree, best_iter, build_blinded_judge_prompt, build_criteria_snapshot,
    build_impl_prompt, build_improver_prompt, build_summary, build_validation_prompt,
    cmp_finite_score, default_skill_eval_config, detected_tool_versions,
    find_affected_runs_for_skill, finish_validation, implementation_summary,
    infer_language_and_task_type, install_skill, is_cancelled, is_held_out_tag, is_safe_name,
    output_path, parse_blinded_judgment, parse_improvement, pick_iteration, probe_command_version,
    record_validation_pass, required_check_labels_from_json, resolve_base_repo, resolve_git_env,
    resolve_skill_source, run_agent_capture, sanitize_name, short_id, simple_diff, AgentCapture,
    LiveSlot, ResolvedSkill, ValidationBatch, ValidationPlan, IMPL_TIMEOUT, IMPROVER_TIMEOUT,
    VALIDATION_TIMEOUT,
};
use otto_sessions::SessionManager;
use otto_state::NewNotice;

#[cfg(test)]
use otto_automation::skill_scoring::score_findings;
#[cfg(test)]
use otto_improve::evaluation::capture_output_ready;
#[cfg(test)]
use otto_improve::evaluation::collect_validation_results;
#[cfg(test)]
use otto_improve::evaluation::parse_findings;
#[cfg(test)]
use otto_improve::evaluation::read_capture_output;
#[cfg(test)]
use otto_improve::evaluation::AgentOutcome;
#[cfg(test)]
use otto_state::SkillEvalsRepo;

use crate::auth::{require_root, require_ws_role, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::fast_routing::{get, post, FastRouter};
use crate::state::ServerCtx;

/// Per-run cancellation flags, keyed by eval id. A running eval checks its flag
/// between/within agent steps; cancel/delete set it and kill live sessions.
pub use otto_core::cancel::CancelRegistry;
use otto_core::cancel::{CancelGuard, CancelRegistryExt};

/// Registry-key prefix of `eval_id`'s validation / per-iteration retries.
fn retry_prefix(eval_id: &str) -> String {
    format!("{eval_id}:retry:")
}

/// Whether a worker or a validation retry of `eval_id` is registered.
fn has_live_work(reg: &CancelRegistry, eval_id: &str) -> bool {
    reg.is_live(eval_id) || reg.is_live_prefix(&retry_prefix(eval_id))
}

/// Trip a run's worker flag and every one of its retries' flags (skill evals
/// and skill reviews share the `{id}` / `{id}:retry:{slot}` key scheme).
pub(crate) fn signal_cancel(reg: &CancelRegistry, eval_id: &str) {
    reg.signal(eval_id);
    reg.signal_prefix(&retry_prefix(eval_id));
}

/// One retry per slot, registered before asynchronous preparation. Drop only
/// removes this attempt (the shared [`CancelGuard`] rule), including on
/// request errors or task cancellation.
pub(crate) struct RetryLease {
    _guard: CancelGuard,
    pub(crate) flag: Arc<AtomicBool>,
}

impl RetryLease {
    pub(crate) fn claim(registry: &CancelRegistry, run: &str, slot: &str) -> Result<Self> {
        let guard = registry
            .claim(&format!("{}{slot}", retry_prefix(run)))
            .ok_or_else(|| Error::Conflict("this agent retry is already running".into()))?;
        let flag = Arc::clone(guard.flag());
        Ok(Self {
            _guard: guard,
            flag,
        })
    }
}

/// [`resolve_skill_source`] off the runtime worker: it reads skill files and
/// may shell out to `unzip`/`tar` for an uploaded archive.
async fn resolve_skill_source_async(
    library: &otto_context::Library,
    src: &SkillSourceReq,
    ws: &Workspace,
    user: &User,
) -> Result<ResolvedSkill> {
    let is_root = otto_core::auth::root_authority(user);
    let (library, src, ws_root) = (library.clone(), src.clone(), PathBuf::from(&ws.root_path));
    tokio::task::spawn_blocking(move || resolve_skill_source(&library, &src, &ws_root, is_root))
        .await
        .map_err(|e| Error::Internal(format!("skill source task: {e}")))?
}

/// Background wrapper: run the eval, set the final status, notify, and clean up
/// the cancellation token.
async fn run_skill_eval(
    ctx: ServerCtx,
    eval_id: Id,
    ws: Workspace,
    user: User,
    req: StartSkillEvalReq,
    registration: CancelGuard,
) {
    let cancel = Arc::clone(registration.flag());
    let result = run_skill_eval_core(&ctx, &eval_id, &ws, &user, &req, &cancel).await;
    drop(registration);

    let cancelled = is_cancelled(&cancel);
    let (status, error): (SkillEvalStatus, Option<String>) = if cancelled {
        (
            SkillEvalStatus::Cancelled,
            Some("Cancelled by user".to_string()),
        )
    } else {
        match &result {
            Ok(()) => (SkillEvalStatus::Done, None),
            Err(e) => (SkillEvalStatus::Error, Some(e.to_string())),
        }
    };
    if !ctx
        .skill_evals_store
        .finish_running(&eval_id, status, error.as_deref())
        .await
        .unwrap_or(false)
    {
        return;
    }
    match status {
        SkillEvalStatus::Done => tracing::info!(eval = %eval_id, "skill evaluation complete"),
        SkillEvalStatus::Cancelled => tracing::info!(eval = %eval_id, "skill evaluation cancelled"),
        _ => tracing::warn!(eval = %eval_id, "skill evaluation error: {:?}", error),
    }
    notify_complete(&ctx, &eval_id, &req.source.reference, status).await;
    // Broadcast a workspace-scoped event so the Skill-Eval UI can switch from
    // fixed-interval polling to event-driven refresh.
    let ev = Event::SkillEvalUpdated {
        workspace_id: ws.id.clone(),
        run_id: eval_id.clone(),
        status: match status {
            SkillEvalStatus::Done => "done".to_string(),
            SkillEvalStatus::Cancelled => "cancelled".to_string(),
            _ => "error".to_string(),
        },
    };
    if ctx.events.send(ev).is_err() {
        tracing::debug!(%eval_id, "no WS subscribers for SkillEvalUpdated");
    }
}

/// Post a notification when a run finishes (done/error/cancelled).
async fn notify_complete(ctx: &ServerCtx, eval_id: &Id, skill: &str, status: SkillEvalStatus) {
    let eval = ctx.skill_evals_store.get_eval(eval_id).await.ok();
    let (severity, body) = match status {
        SkillEvalStatus::Done => {
            let detail = eval
                .as_ref()
                .and_then(|e| e.best_score.map(|s| (e.best_iteration.unwrap_or(0), s)))
                .map(|(i, s)| format!("best score {s:.0} (iteration {i})"))
                .unwrap_or_else(|| "finished".to_string());
            (NoticeSeverity::Info, format!("Skill '{skill}' — {detail}"))
        }
        SkillEvalStatus::Cancelled => (
            NoticeSeverity::Warn,
            format!("Skill '{skill}' evaluation cancelled"),
        ),
        _ => (
            NoticeSeverity::Error,
            format!("Skill '{skill}' evaluation failed"),
        ),
    };
    let _ = ctx
        .notifications()
        .create(NewNotice {
            kind: NoticeKind::System,
            severity,
            title: "Skill evaluation finished".to_string(),
            body,
            source_key: Some(format!("skilleval:{eval_id}")),
            action: None,
            user_id: None, // global system notice
        })
        .await;
}

async fn run_skill_eval_core(
    ctx: &ServerCtx,
    eval_id: &Id,
    ws: &Workspace,
    user: &User,
    req: &StartSkillEvalReq,
    cancel: &Arc<AtomicBool>,
) -> Result<()> {
    if req.mode == "score_only" {
        return run_score_only_core(ctx, eval_id, ws, req, cancel).await;
    }
    let resolved = resolve_skill_source_async(&ctx.context_library, &req.source, ws, user).await?;
    // Use the workspace repo when it's a git repo with commits; otherwise fall
    // back to a scratch repo (~/Otto/SkillsEvaluator), created + git-init'd on
    // demand, so the evaluator works even without a git workspace.
    let (repo_path, used_scratch) = resolve_base_repo(&ws.root_path).await?;
    if used_scratch {
        tracing::info!(eval = %eval_id, "workspace root is not a git repo; using scratch repo {repo_path}");
    }
    let base_ref = if used_scratch {
        "HEAD".to_string()
    } else {
        req.base_ref.clone().unwrap_or_else(|| "HEAD".to_string())
    };
    let improver = req
        .improver
        .clone()
        .unwrap_or_else(|| SkillEvalImproverCfg {
            provider: req.impl_cli.clone(),
            model: String::new(),
        });
    let iterations = req.iterations.max(1);
    let passes = req.validator_passes.clamp(1, 3);
    let run_tag = short_id(eval_id);

    // Pre-trust the repo for every provider that will run.
    {
        let mut provs: Vec<String> = vec![req.impl_cli.clone(), improver.provider.clone()];
        for v in &req.validations {
            if v.providers.is_empty() {
                provs.push(req.impl_cli.clone());
            } else {
                provs.extend(v.providers.iter().cloned());
            }
        }
        provs.sort();
        provs.dedup();
        for p in &provs {
            otto_sessions::trust::ensure_trusted(p, &repo_path);
        }
    }

    // Carried between iterations: the skill the next iteration tests, and the
    // iteration it was derived from. Plus a record of (iter, skill, score) so
    // the improver can choose the best base.
    let mut next_skill = resolved.body.clone();
    let mut next_base: Option<u32> = None;
    let mut history: Vec<(u32, String, f64)> = Vec::new();

    // Eval-lab scoring inputs (constant across iterations): golden task, resolved
    // test/lint commands (request → golden → config default), and weights.
    let cfg = load_skill_eval_config(ctx).await;
    let golden = golden_for_workspace(ctx, &ws.id, req.golden_task_id.as_deref()).await?;
    let weights = req.weights.clone().unwrap_or_else(|| cfg.weights.clone());
    let test_cmd = first_nonempty_opt(&[
        req.test_cmd.clone(),
        golden.as_ref().map(|g| g.test_cmd.clone()),
        Some(cfg.default_test_cmd.clone()),
    ]);
    let lint_cmd = first_nonempty_opt(&[
        req.lint_cmd.clone(),
        golden.as_ref().map(|g| g.lint_cmd.clone()),
        Some(cfg.default_lint_cmd.clone()),
    ]);
    let eval_snapshot = ctx.skill_evals_store.get_eval(eval_id).await?;

    for iter in 1..=iterations {
        if is_cancelled(cancel) {
            return Ok(());
        }
        let skill_body = next_skill.clone();
        let base_iter = next_base;
        let skill_name = sanitize_name(&format!("{}-run-{run_tag}-iter{iter}", resolved.name));

        let validation = ValidationPlan::new(req);
        let seeded_count = validation.rows().len();
        let iteration = ctx
            .skill_evals_store
            .add_iteration(
                eval_id,
                iter,
                base_iter,
                &skill_name,
                &skill_body,
                &req.impl_cli,
                validation.rows(),
            )
            .await?;
        let iter_id = iteration.id.clone();

        // Create an isolated worktree and install the skill copy into it.
        let dest = std::env::temp_dir()
            .join("otto-skilleval")
            .join(eval_id)
            .join(format!("iter{iter}"));
        let dest_str = dest.to_string_lossy().to_string();
        if let Err(e) = add_worktree(&repo_path, &base_ref, &dest).await {
            ctx.skill_evals_store
                .set_iter_status(&iter_id, "error", &format!("worktree: {e}"))
                .await?;
            return Err(e);
        }
        install_skill(&dest, &skill_name, &skill_body);
        for p in std::iter::once(req.impl_cli.as_str())
            .chain(validation.rows().iter().map(|v| v.provider.as_str()))
        {
            otto_sessions::trust::ensure_trusted(p, &dest_str);
        }

        // --- 1. Implementation ------------------------------------------------
        ctx.skill_evals_store
            .set_iter_status(&iter_id, "implementing", "running implementation agent")
            .await?;
        let impl_out = output_path(eval_id, iter, "impl");
        let impl_prompt = build_impl_prompt(&skill_name, &skill_body, &req.task, &impl_out);
        let impl_outcome = run_agent_capture(AgentCapture {
            manager: &ctx.manager,
            ws,
            user,
            provider: &req.impl_cli,
            model: eval_snapshot.config.get("model").and_then(|m| m.as_str()),
            cwd: &dest_str,
            prompt: &impl_prompt,
            output_path: &impl_out,
            timeout: IMPL_TIMEOUT,
            findings_mode: false,
            cancel,
            slot: LiveSlot::Implementation {
                repo: &ctx.skill_evals_store,
                iter_id: &iter_id,
                worktree: dest_str.clone(),
            },
        })
        .await;
        let impl_summary = match implementation_summary(&impl_outcome) {
            Ok(summary) => summary,
            Err(error) => {
                ctx.skill_evals_store
                    .set_iter_status(&iter_id, "error", &error.to_string())
                    .await?;
                return Err(error);
            }
        };
        ctx.skill_evals_store
            .set_iter_impl(
                &iter_id,
                impl_outcome.session_id.as_deref(),
                &impl_summary,
                Some(&dest_str),
            )
            .await?;

        // --- 2. Validations (concurrent) -------------------------------------
        ctx.skill_evals_store
            .set_iter_status(&iter_id, "validating", "running validation agents")
            .await?;

        // Pre-compute `git diff HEAD` once after the impl agent finishes so
        // every validator gets the same snapshot injected into its prompt
        // instead of each spawning a separate `git diff` call. Best-effort:
        // if the diff can't be produced the validators fall back to running
        // `git diff` themselves (via the prompt instruction).
        let precomputed_diff = validator_diff(&dest_str).await;

        let (scores, all_findings) = validation
            .run(ValidationBatch {
                manager: &ctx.manager,
                repo: &ctx.skill_evals_store,
                ws,
                user,
                cwd: &dest_str,
                eval_id,
                iter_id: &iter_id,
                iter,
                cancel,
                precomputed_diff,
                passes,
            })
            .await;

        let iter_score = if scores.is_empty() {
            100.0
        } else {
            scores.iter().sum::<f64>() / scores.len() as f64
        };
        ctx.skill_evals_store
            .set_iter_score(&iter_id, iter_score)
            .await?;
        history.push((iter, skill_body.clone(), iter_score));

        // --- 2b. Multi-signal scoring (tests/lint/diff/review → proof) -------
        // The impl agent left uncommitted changes in the worktree, so the diff is
        // working-tree vs HEAD (base = None).
        if let Ok(scored_iter) = ctx.skill_evals_store.get_iteration(&iter_id).await {
            if let Err(e) = crate::eval_score::score_iteration(
                ctx,
                &eval_snapshot,
                &scored_iter,
                golden.as_ref(),
                &weights,
                None,
                test_cmd.as_deref(),
                lint_cmd.as_deref(),
                cancel,
            )
            .await
            {
                tracing::warn!(eval = %eval_id, "iteration scoring failed: {e}");
            }
        }

        if is_cancelled(cancel) {
            ctx.skill_evals_store
                .set_iter_status(
                    &iter_id,
                    "done",
                    &format!("score {iter_score:.0} · cancelled"),
                )
                .await?;
            return Ok(());
        }

        // --- 3. Improve (between iterations only) ----------------------------
        let perfect = all_findings.is_empty()
            && scores.len() == seeded_count
            && scores.iter().all(|score| *score == 100.0);
        if iter < iterations && !perfect {
            ctx.skill_evals_store
                .set_iter_status(&iter_id, "improving", "running improver agent")
                .await?;
            let impr_out = output_path(eval_id, iter, "improve");
            let prompt = build_improver_prompt(&req.task, &history, &all_findings, &impr_out);
            let outcome = run_agent_capture(AgentCapture {
                manager: &ctx.manager,
                ws,
                user,
                provider: &improver.provider,
                model: Some(improver.model.as_str()),
                cwd: &repo_path,
                prompt: &prompt,
                output_path: &impr_out,
                timeout: IMPROVER_TIMEOUT,
                findings_mode: false,
                cancel,
                slot: LiveSlot::None,
            })
            .await;

            if let Some(imp) =
                parse_improvement(&outcome.text).filter(|i| !i.skill.trim().is_empty())
            {
                // The base the improver chose to edit (defaults to the best so far).
                let chosen = imp
                    .base_iter
                    .filter(|b| history.iter().any(|(i, _, _)| i == b))
                    .unwrap_or_else(|| best_iter(&history));
                let base_body = history
                    .iter()
                    .find(|(i, _, _)| *i == chosen)
                    .map(|(_, b, _)| b.clone())
                    .unwrap_or_else(|| skill_body.clone());
                // O(n·m) worst case — keep it off the async runtime.
                let diff = {
                    let (old, new) = (base_body.clone(), imp.skill.clone());
                    tokio::task::spawn_blocking(move || simple_diff(&old, &new))
                        .await
                        .unwrap_or_default()
                };
                ctx.skill_evals_store
                    .set_iter_improvement(&iter_id, Some(&imp.skill), &imp.summary, &diff)
                    .await?;
                next_skill = imp.skill;
                next_base = Some(chosen);
            } else {
                // Improver failed — carry the same skill forward unchanged.
                ctx.skill_evals_store
                    .set_iter_improvement(
                        &iter_id,
                        None,
                        "improver produced no usable edit; carried skill forward unchanged",
                        "",
                    )
                    .await?;
                next_skill = skill_body.clone();
                next_base = Some(iter);
            }
        }

        let note = if perfect {
            format!("score {iter_score:.0} · all validations passed")
        } else {
            format!("score {iter_score:.0}")
        };
        ctx.skill_evals_store
            .set_iter_status(&iter_id, "done", &note)
            .await?;

        // Stop early if a perfect score is reached.
        if perfect {
            break;
        }
    }

    // A rating may have changed during later agent iterations. Select from
    // persisted scores while holding the same lock as rating publication.
    let _guard = crate::eval_score::update_guard(eval_id).await;
    let current = ctx.skill_evals_store.get_eval(eval_id).await?;
    let iter_composites: Vec<_> = current
        .iterations
        .iter()
        .filter_map(|it| {
            it.scoring
                .as_ref()
                .filter(|score| score.proof_status != "pending")
                .map(|score| (it.iter, score.composite))
        })
        .collect();

    if iter_composites.is_empty()
        && current.iterations.iter().any(|it| {
            it.scoring
                .as_ref()
                .is_some_and(|score| score.proof_status == "pending")
        })
    {
        return Err(Error::Conflict(
            "rating evidence publication is pending; retry the rating".into(),
        ));
    }

    // Pick the winner by composite score (the eval-lab headline) when scoring
    // produced one, else fall back to the validator-only score.
    let (best_i, best_s) = if !iter_composites.is_empty() {
        iter_composites
            .iter()
            .cloned()
            .max_by(|a, b| cmp_finite_score(a.1, b.1))
            .unwrap_or((1, 0.0))
    } else {
        history
            .iter()
            .max_by(|a, b| cmp_finite_score(a.2, b.2))
            .map(|(i, _, s)| (*i, *s))
            .unwrap_or((1, 0.0))
    };
    let summary = build_summary(&resolved.name, &history, best_i, best_s);
    ctx.skill_evals_store
        .set_scored_summary(
            eval_id,
            &summary,
            best_i,
            best_s,
            (!iter_composites.is_empty()).then_some(best_s),
        )
        .await?;
    Ok(())
}

/// The first option whose trimmed value is non-empty.
pub(crate) fn first_nonempty_opt(opts: &[Option<String>]) -> Option<String> {
    opts.iter()
        .flatten()
        .find(|s| !s.trim().is_empty())
        .cloned()
}

/// Score-only run: no agent. Resolve the `target` to a directory, build a single
/// iteration around it, and run the scoring pipeline. Used to evaluate an existing
/// branch / working tree / directory against a golden task (and as the engine for
/// score-only matrix cells).
async fn run_score_only_core(
    ctx: &ServerCtx,
    eval_id: &Id,
    ws: &Workspace,
    req: &StartSkillEvalReq,
    cancel: &Arc<AtomicBool>,
) -> Result<()> {
    let eval = ctx.skill_evals_store.get_eval(eval_id).await?;
    let cfg = load_skill_eval_config(ctx).await;
    let golden = golden_for_workspace(ctx, &ws.id, req.golden_task_id.as_deref()).await?;
    let weights = req.weights.clone().unwrap_or_else(|| cfg.weights.clone());
    let test_cmd = first_nonempty_opt(&[
        req.test_cmd.clone(),
        golden.as_ref().map(|g| g.test_cmd.clone()),
        Some(cfg.default_test_cmd.clone()),
    ]);
    let lint_cmd = first_nonempty_opt(&[
        req.lint_cmd.clone(),
        golden.as_ref().map(|g| g.lint_cmd.clone()),
        Some(cfg.default_lint_cmd.clone()),
    ]);

    // Resolve the target into (worktree, diff_base).
    let target = req.target.clone().unwrap_or(EvalTarget {
        kind: "working".into(),
        git_ref: None,
        path: None,
    });
    let base_ref = req.base_ref.clone().unwrap_or_else(|| "HEAD".to_string());
    let (worktree, diff_base): (String, Option<String>) = match target.kind.as_str() {
        "path" => {
            let p = target
                .path
                .clone()
                .filter(|p| !p.trim().is_empty())
                .ok_or_else(|| Error::Invalid("target.path is required for kind=path".into()))?;
            (p, None)
        }
        "branch" => {
            let r = target
                .git_ref
                .clone()
                .filter(|r| !r.trim().is_empty())
                .ok_or_else(|| {
                    Error::Invalid("target.git_ref is required for kind=branch".into())
                })?;
            let (repo_path, _scratch) = resolve_base_repo(&ws.root_path).await?;
            let dest = std::env::temp_dir()
                .join("otto-skilleval")
                .join(eval_id)
                .join("score");
            add_worktree(&repo_path, &r, &dest).await?;
            (dest.to_string_lossy().to_string(), Some(base_ref.clone()))
        }
        // "working": score the workspace repo's live working tree in place.
        _ => (ws.root_path.clone(), None),
    };

    let it = ctx
        .skill_evals_store
        .add_iteration(eval_id, 1, None, "score-only", "", "score-only", &[])
        .await?;
    ctx.skill_evals_store
        .set_iter_status(&it.id, "validating", "scoring target")
        .await?;
    ctx.skill_evals_store
        .set_iter_impl(&it.id, None, "score-only run (no agent)", Some(&worktree))
        .await?;

    let scored_iter = ctx.skill_evals_store.get_iteration(&it.id).await?;
    crate::eval_score::score_iteration(
        ctx,
        &eval,
        &scored_iter,
        golden.as_ref(),
        &weights,
        diff_base.as_deref(),
        test_cmd.as_deref(),
        lint_cmd.as_deref(),
        cancel,
    )
    .await?;
    let _guard = crate::eval_score::update_guard(eval_id).await;
    let score = ctx
        .skill_evals_store
        .get_iteration(&it.id)
        .await?
        .scoring
        .filter(|score| score.proof_status != "pending")
        .ok_or_else(|| {
            Error::Internal("scoring did not publish a result; retry pending rating".into())
        })?;
    ctx.skill_evals_store
        .set_iter_score(&it.id, score.composite)
        .await?;
    ctx.skill_evals_store
        .set_iter_status(
            &it.id,
            "done",
            &format!(
                "composite {:.0} · proof {}",
                score.composite, score.proof_status
            ),
        )
        .await?;
    let summary = format!(
        "score-only: composite {:.0}, proof {}",
        score.composite, score.proof_status
    );
    ctx.skill_evals_store
        .set_scored_summary(eval_id, &summary, 1, score.composite, Some(score.composite))
        .await?;
    Ok(())
}

pub(crate) async fn load_skill_eval_config(ctx: &ServerCtx) -> SkillEvalConfig {
    let repo = otto_state::SettingsRepo::new(ctx.pool.clone());
    let default_provider = ctx
        .resolve_provider_or_fallback(None, None, "skill_eval.config")
        .await;
    match repo.get("skill_eval").await {
        Ok(Some(v)) => serde_json::from_value(v)
            .unwrap_or_else(|_| default_skill_eval_config(&default_provider)),
        _ => default_skill_eval_config(&default_provider),
    }
}

// ---------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------

/// Extended HTTP launch request carrying OT-33.01/07/08/22/24/25 metadata
/// alongside `otto_core::api::StartSkillEvalReq` without altering shared core DTOs.
#[derive(Debug, Default, serde::Deserialize)]
struct StartSkillEvalExtras {
    #[serde(default)]
    required_checks: Vec<serde_json::Value>,
    #[serde(default)]
    held_out_task_ids: Vec<String>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    task_type: Option<String>,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    rubric: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    split: Option<String>,
    #[serde(default)]
    is_held_out: Option<bool>,
    #[serde(default)]
    benchmark_pin: Option<serde_json::Value>,
    #[serde(default)]
    token_usage: Option<serde_json::Value>,
}

#[derive(Debug, serde::Deserialize)]
struct StartSkillEvalHttpReq {
    #[serde(flatten)]
    base: StartSkillEvalReq,
    #[serde(flatten)]
    extras: StartSkillEvalExtras,
}

/// Compute criteria invalidation against the active golden task and scoring
/// configuration on read (OT-33.22), attaching `config["criteria_status"]`.
/// Uses the EXACT same override -> golden -> current default precedence as launch:
/// - Unchanged explicit request overrides do NOT falsely invalidate the run.
/// - Changes to inherited golden fields OR workspace default commands/weights DO invalidate.
async fn attach_criteria_invalidation(ctx: &ServerCtx, eval: &mut SkillEval) {
    let recorded: Option<crate::eval_score::ScoringCriteriaSnapshot> = eval
        .config
        .get("criteria_snapshot")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok());
    let Some(recorded) = recorded else {
        return;
    };
    let golden = match eval.golden_task_id.as_deref() {
        Some(gid) if !gid.trim().is_empty() => ctx.golden_tasks_store.get(gid).await.ok(),
        _ => None,
    };
    let cfg = load_skill_eval_config(ctx).await;

    let overrides = eval.config.get("explicit_overrides");
    let explicit_str = |key: &str| -> Option<String> {
        overrides
            .and_then(|o| o.get(key))
            .or_else(|| eval.config.get(key))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let explicit_weights: Option<otto_core::domain::ScoreWeights> = overrides
        .and_then(|o| o.get("weights"))
        .or_else(|| eval.config.get("weights"))
        .filter(|v| !v.is_null())
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok());

    let active_weights = explicit_weights.unwrap_or(cfg.weights);
    let active_test = explicit_str("test_cmd")
        .or_else(|| {
            golden
                .as_ref()
                .map(|g| g.test_cmd.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| cfg.default_test_cmd.clone());
    let active_lint = explicit_str("lint_cmd")
        .or_else(|| {
            golden
                .as_ref()
                .map(|g| g.lint_cmd.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| cfg.default_lint_cmd.clone());
    let active_rubric = overrides
        .and_then(|o| o.get("rubric"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| golden.as_ref().map(|g| g.rubric.clone()))
        .unwrap_or_default();
    let mut active_checks = recorded.required_checks.clone();
    if let Some(g) = &golden {
        active_checks.retain(|c| !c.starts_with("build:"));
        if !g.build_cmd.trim().is_empty() {
            active_checks.push(format!("build: {}", g.build_cmd.trim()));
        }
    }
    let current = build_criteria_snapshot(
        active_weights,
        active_rubric,
        active_test,
        active_lint,
        active_checks,
    );
    let input_id = eval
        .config
        .get("input_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| eval.golden_task_id.clone())
        .unwrap_or_else(|| format!("eval-{}", eval.id));
    let rev_id = eval
        .iterations
        .last()
        .map(|it| body_revision_id_for_iter(&eval.source_skill, &eval.id, it))
        .unwrap_or_else(|| format!("{}#iter-1", eval.source_skill));
    let status =
        crate::eval_score::check_criteria_invalidation(&input_id, &rev_id, &recorded, &current);
    if let Some(obj) = eval.config.as_object_mut() {
        if let Ok(val) = serde_json::to_value(&status) {
            obj.insert("criteria_status".to_string(), val);
        }
    }
}

fn body_revision_id_for_iter(source_skill: &str, eval_id: &str, it: &EvalIteration) -> String {
    let body = it.skill_before.trim();
    if !body.is_empty() {
        let hash = otto_skills::rollback::skill_content_sha256(body);
        format!("{source_skill}@{}", &hash[..10])
    } else {
        let short_id: String = eval_id.chars().take(8).collect();
        format!("{source_skill}#{short_id}#i{}", it.iter)
    }
}

/// Extract an explicit `--model <val>` / `-m <val>` or env model override from
/// a provider specification so the actual implementation CLI model is observed
/// rather than falling back to the improver model (OT-33.07).
fn model_from_provider_spec(spec: &otto_sessions::providers::ProviderSpec) -> Option<String> {
    let mut iter = spec.args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--model" || arg == "-m" {
            if let Some(val) = iter.next().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                return Some(val.to_string());
            }
        } else if let Some(val) = arg
            .strip_prefix("--model=")
            .or_else(|| arg.strip_prefix("-m="))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_string());
        } else if arg == "-c" {
            if let Some(kv) = iter.next() {
                if let Some(val) = kv
                    .strip_prefix("model=")
                    .map(|s| s.trim().trim_matches('"').trim_matches('\''))
                    .filter(|s| !s.is_empty())
                {
                    return Some(val.to_string());
                }
            }
        }
    }
    for env_key in [
        "ANTHROPIC_MODEL",
        "CLAUDE_MODEL",
        "CODEX_MODEL",
        "OPENAI_MODEL",
        "GEMINI_MODEL",
        "OTTO_MODEL",
    ] {
        if let Some(val) = spec
            .env
            .get(env_key)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_string());
        }
    }
    None
}

/// Resolve the actual implementation CLI model (NEVER falling back to the
/// improver model!). Checks:
/// 1. Explicit `extras.model` (which is also applied to `run_agent_capture`),
/// 2. Configured provider spec args/env for `impl_cli`,
/// 3. Workspace or daemon `default_models` / `provider_default_models` settings for `impl_cli`.
///
/// Returns `("unknown", "unverified")` when no real model evidence exists (OT-33.07).
async fn resolve_impl_model(
    ctx: &ServerCtx,
    ws: &Workspace,
    impl_cli: &str,
    explicit_model: Option<&str>,
) -> (String, &'static str) {
    if let Some(m) = explicit_model
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
    {
        return (m.to_string(), "explicit");
    }
    let cli = impl_cli.trim();
    if !cli.is_empty() {
        if let Some(spec) = ctx.manager.providers().get(cli) {
            if let Some(m) = model_from_provider_spec(&spec) {
                return (m, "provider_spec");
            }
        }
        // Check workspace settings (`default_models.<cli>` / `provider_default_models.<cli>`)
        for key in ["default_models", "provider_default_models"] {
            if let Some(m) = ws
                .settings
                .get(key)
                .and_then(|v| v.get(cli))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
            {
                return (m.to_string(), "workspace_default");
            }
        }
        // Check daemon settings (`default_models` / `provider_default_models`)
        let settings_repo = otto_state::SettingsRepo::new(ctx.pool.clone());
        for key in ["default_models", "provider_default_models"] {
            if let Ok(Some(val)) = settings_repo.get(key).await {
                if let Some(m) = val
                    .get(cli)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
                {
                    return (m.to_string(), "daemon_default");
                }
            }
        }
    }
    ("unknown".to_string(), "unverified")
}

/// Attach real per-iteration AND aggregate session token usage (`input_tokens`,
/// `output_tokens`, `cost_usd`) from `ctx.usage` so each tested revision is
/// paired with its own iteration score & usage while keeping aggregate run cost
/// distinct (OT-33.06).
async fn attach_eval_token_usage(ctx: &ServerCtx, eval: &mut SkillEval) {
    let has_aggregate = eval.config.get("token_usage").is_some_and(|v| !v.is_null());
    let has_per_iter = eval
        .config
        .get("iteration_token_usage")
        .is_some_and(|v| !v.is_null());
    if has_aggregate && has_per_iter {
        return;
    }

    let mut all_session_ids: Vec<String> = Vec::new();
    let mut iter_sessions: Vec<(u32, String, f64, Vec<String>)> = Vec::new();
    for it in &eval.iterations {
        let mut sids = Vec::new();
        if let Some(sid) = it
            .impl_session_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            sids.push(sid.to_string());
            if !all_session_ids.iter().any(|x| x == sid) {
                all_session_ids.push(sid.to_string());
            }
        }
        for a in &it.agents {
            if let Some(sid) = a.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
                if !sids.iter().any(|x| x == sid) {
                    sids.push(sid.to_string());
                }
                if !all_session_ids.iter().any(|x| x == sid) {
                    all_session_ids.push(sid.to_string());
                }
            }
        }
        let rev_id = body_revision_id_for_iter(&eval.source_skill, &eval.id, it);
        let score = it.scoring.as_ref().map(|s| s.composite).unwrap_or(it.score);
        iter_sessions.push((it.iter, rev_id, score, sids));
    }
    if all_session_ids.is_empty() {
        return;
    }
    let Some(totals) = ctx.usage.session_totals_for_ids(&all_session_ids).await else {
        return;
    };
    if totals.is_empty() {
        return;
    }
    let by_sid: std::collections::HashMap<&str, (u64, u64, f64)> = totals
        .iter()
        .map(|t| {
            (
                t.session_id.as_str(),
                (t.input_tokens, t.output_tokens, t.cost_usd),
            )
        })
        .collect();

    let mut per_iter_rows = Vec::new();
    for (iter_no, rev_id, score, sids) in iter_sessions {
        let mut in_tok = 0u64;
        let mut out_tok = 0u64;
        let mut cost = 0.0f64;
        let mut any = false;
        for sid in &sids {
            if let Some(&(i, o, c)) = by_sid.get(sid.as_str()) {
                in_tok = in_tok.saturating_add(i);
                out_tok = out_tok.saturating_add(o);
                cost += c;
                any = true;
            }
        }
        if any && (in_tok > 0 || out_tok > 0 || cost > 0.0) {
            per_iter_rows.push(serde_json::json!({
                "iter": iter_no,
                "revision_id": rev_id,
                "score": score,
                "input_tokens": in_tok,
                "output_tokens": out_tok,
                "cost_usd": cost,
            }));
        }
    }

    let input_tokens: u64 = totals.iter().map(|t| t.input_tokens).sum();
    let output_tokens: u64 = totals.iter().map(|t| t.output_tokens).sum();
    let cost_usd: f64 = totals.iter().map(|t| t.cost_usd).sum();
    if let Some(obj) = eval.config.as_object_mut() {
        if !has_aggregate && (input_tokens > 0 || output_tokens > 0 || cost_usd > 0.0) {
            obj.insert(
                "token_usage".to_string(),
                serde_json::json!({
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                    "cost_usd": cost_usd,
                }),
            );
        }
        if !has_per_iter && !per_iter_rows.is_empty() {
            obj.insert(
                "iteration_token_usage".to_string(),
                serde_json::Value::Array(per_iter_rows),
            );
        }
    }
}

async fn start_eval(
    AxPath(ws_id): AxPath<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(http_req): Json<StartSkillEvalHttpReq>,
) -> ApiResult<Json<SkillEval>> {
    require_ws_role(&ctx, &user, &ws_id, WorkspaceRole::Editor).await?;
    let eval = launch_eval_with_extras(&ctx, &ws_id, &user, http_req.base, http_req.extras, None)
        .await
        .map_err(ApiError)?;
    Ok(Json(eval))
}

/// Create + spawn an eval run. Shared by `start_eval`, golden-task run, and matrix
/// cells. `matrix_cell` is `(matrix_id, provider, skill, prompt)` when this run is
/// one cell of a matrix. Caller is responsible for the workspace role check.
pub(crate) async fn golden_for_workspace(
    ctx: &ServerCtx,
    ws_id: &Id,
    id: Option<&str>,
) -> Result<Option<GoldenTask>> {
    let Some(id) = id else { return Ok(None) };
    let golden = ctx.golden_tasks_store.get(id).await?;
    if golden.workspace_id != *ws_id {
        return Err(Error::Invalid(
            "golden task belongs to another workspace".into(),
        ));
    }
    Ok(Some(golden))
}

/// Shared admission checks run before persistence or any agent launch.
pub(crate) async fn validate_eval_request(
    ctx: &ServerCtx,
    ws_id: &Id,
    user: &User,
    req: &mut StartSkillEvalReq,
) -> Result<(String, String)> {
    req.mode = match req.mode.trim() {
        "" | "generate" => "generate".into(),
        "score_only" => "score_only".into(),
        _ => return Err(Error::Invalid("mode must be generate or score_only".into())),
    };
    eval_work_units(req)?;
    req.iterations = req.iterations.max(1);
    let mode = req.mode.as_str();
    // Resolve the run's source-skill name + task. `generate` requires an impl CLI
    // and a resolvable skill; `score_only` runs no agent, so it tolerates an empty
    // impl CLI and derives its task/name from the golden task when not given.
    let golden = golden_for_workspace(ctx, ws_id, req.golden_task_id.as_deref()).await?;
    let (source_name, task) = if mode == "score_only" {
        let task = if req.task.trim().is_empty() {
            golden
                .as_ref()
                .map(|g| g.prompt.clone())
                .unwrap_or_default()
        } else {
            req.task.trim().to_string()
        };
        let name = golden
            .as_ref()
            .map(|g| g.skill.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| Some(req.source.reference.clone()).filter(|r| !r.is_empty()))
            .unwrap_or_else(|| "(score-only)".to_string());
        (name, task)
    } else {
        if req.impl_cli.trim().is_empty() {
            return Err(Error::Invalid(
                "impl_cli is required for generate mode".into(),
            ));
        }
        if req.task.trim().is_empty() {
            return Err(Error::Invalid("task is required".into()));
        }
        let ws = ctx.workspaces.get(ws_id).await?;
        let resolved =
            resolve_skill_source_async(&ctx.context_library, &req.source, &ws, user).await?;
        (resolved.name, req.task.trim().to_string())
    };

    Ok((source_name, task))
}

pub(crate) async fn launch_eval(
    ctx: &ServerCtx,
    ws_id: &Id,
    user: &User,
    req: StartSkillEvalReq,
    matrix_cell: Option<(String, String, String, String)>,
) -> Result<SkillEval> {
    launch_eval_with_extras(
        ctx,
        ws_id,
        user,
        req,
        StartSkillEvalExtras::default(),
        matrix_cell,
    )
    .await
}

async fn launch_eval_with_extras(
    ctx: &ServerCtx,
    ws_id: &Id,
    user: &User,
    mut req: StartSkillEvalReq,
    extras: StartSkillEvalExtras,
    matrix_cell: Option<(String, String, String, String)>,
) -> Result<SkillEval> {
    let (source_name, task) = validate_eval_request(ctx, ws_id, user, &mut req).await?;
    let mode = req.mode.clone();
    let ws = ctx.workspaces.get(ws_id).await?;
    let golden = golden_for_workspace(ctx, ws_id, req.golden_task_id.as_deref()).await?;
    let eval_cfg = load_skill_eval_config(ctx).await;

    // Resolve actual git commit, dirty status, CLI version, and tool versions
    // so runs carry verifiable reproducibility evidence (OT-33.07, 08, 22, 23, 24, 25).
    // For `score_only` runs, bind the fixture to the ACTUAL evaluated target
    // (`branch` -> `target.git_ref`, `path` -> git env of `target.path`, `working` ->
    // unverified if dirty) instead of blindly hashing workspace HEAD (OT-33.23).
    let requested_base_ref = req.base_ref.clone();
    let mut fixture_target_label: Option<String> = None;
    let (resolved_commit, dirty_worktree, fixture_target_verified) = if mode == "score_only" {
        let target_kind = req
            .target
            .as_ref()
            .map(|t| t.kind.as_str())
            .unwrap_or("working");
        match target_kind {
            "branch" => {
                let target_ref = req
                    .target
                    .as_ref()
                    .and_then(|t| t.git_ref.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(git_ref) = target_ref {
                    fixture_target_label = Some(format!("branch:{git_ref}"));
                    let (sha, dirty) = resolve_git_env(&ws.root_path, Some(git_ref)).await;
                    let ok = sha.is_some();
                    (sha, dirty, ok)
                } else {
                    (None, None, false)
                }
            }
            "path" => {
                let target_path = req
                    .target
                    .as_ref()
                    .and_then(|t| t.path.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(p) = target_path {
                    fixture_target_label = Some(format!("path:{p}"));
                    let (sha, dirty) = resolve_git_env(p, None).await;
                    let ok = sha.is_some() && dirty == Some(false);
                    (sha, dirty, ok)
                } else {
                    (None, None, false)
                }
            }
            _ => {
                fixture_target_label = Some("working".to_string());
                let (sha, dirty) = resolve_git_env(&ws.root_path, None).await;
                let ok = sha.is_some() && dirty == Some(false);
                (sha, dirty, ok)
            }
        }
    } else {
        let (sha, dirty) = resolve_git_env(&ws.root_path, requested_base_ref.as_deref()).await;
        if let Some(ref s) = sha {
            req.base_ref = Some(s.clone());
        }
        let ok = sha.is_some();
        (sha, dirty, ok)
    };
    let tool_versions = detected_tool_versions().await;
    let cli_version = probe_command_version(req.impl_cli.trim(), "--version")
        .await
        .unwrap_or_else(|| "unknown".to_string());
    let (resolved_model, model_source) =
        resolve_impl_model(ctx, &ws, &req.impl_cli, extras.model.as_deref()).await;
    let (language, task_type) = infer_language_and_task_type(
        extras.language.as_deref(),
        extras.task_type.as_deref(),
        golden.as_ref(),
        &mode,
    );

    let explicit_test_cmd = req
        .test_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let explicit_lint_cmd = req
        .lint_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let explicit_rubric = extras
        .rubric
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let explicit_weights = req.weights.clone();

    let effective_weights = explicit_weights
        .clone()
        .unwrap_or_else(|| eval_cfg.weights.clone());
    let effective_test_cmd = explicit_test_cmd
        .clone()
        .or_else(|| {
            golden
                .as_ref()
                .map(|g| g.test_cmd.clone())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| eval_cfg.default_test_cmd.clone());
    let effective_lint_cmd = explicit_lint_cmd
        .clone()
        .or_else(|| {
            golden
                .as_ref()
                .map(|g| g.lint_cmd.clone())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| eval_cfg.default_lint_cmd.clone());
    let effective_rubric = explicit_rubric
        .clone()
        .or_else(|| golden.as_ref().map(|g| g.rubric.clone()))
        .unwrap_or_default();

    let mut required_check_labels = required_check_labels_from_json(&extras.required_checks);
    if let Some(g) = &golden {
        if !g.build_cmd.trim().is_empty() {
            required_check_labels.push(format!("build: {}", g.build_cmd.trim()));
        }
    }
    let criteria_snapshot = build_criteria_snapshot(
        effective_weights,
        effective_rubric.clone(),
        effective_test_cmd.clone(),
        effective_lint_cmd.clone(),
        required_check_labels.clone(),
    );
    let criteria_sha256 = crate::eval_score::scoring_criteria_fingerprint(&criteria_snapshot);

    // Opaque input identifier (NEVER raw private prompt text). For mutable
    // golden tasks, bind the actual prompt fingerprint while preserving the
    // golden task ID as the readable label prefix (OT-33.05).
    let opaque_input_id = match req
        .golden_task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(gid) => {
            if !extras.private && !task.trim().is_empty() {
                let hash = otto_skills::rollback::skill_content_sha256(task.trim());
                format!("{gid}@{}", &hash[..12])
            } else {
                gid.to_string()
            }
        }
        None => {
            let hash = otto_skills::rollback::skill_content_sha256(task.trim());
            format!("task-{}", &hash[..16])
        }
    };
    let fixture_base_ref = if fixture_target_verified {
        resolved_commit
            .clone()
            .unwrap_or_else(|| "unknown".to_string())
    } else {
        "unknown".to_string()
    };
    let mut setup_commands = Vec::new();
    if !effective_test_cmd.trim().is_empty() {
        setup_commands.push(effective_test_cmd.clone());
    }
    if !effective_lint_cmd.trim().is_empty() {
        setup_commands.push(effective_lint_cmd.clone());
    }
    setup_commands.extend(required_check_labels.clone());
    let mut fixture_env_vars = std::collections::BTreeMap::new();
    if let Some(ref target_label) = fixture_target_label {
        fixture_env_vars.insert("eval_target".to_string(), target_label.clone());
    }
    let fixture_spec = crate::eval_score::FixtureSetupSpec {
        fixture_id: format!("fixture-{opaque_input_id}"),
        input_id: opaque_input_id.clone(),
        base_ref: fixture_base_ref.clone(),
        seed_files: std::collections::BTreeMap::new(),
        setup_commands,
        env_vars: fixture_env_vars,
    };
    let fixture_sha256 = if fixture_target_verified && resolved_commit.is_some() {
        fixture_spec.setup_sha256()
    } else {
        "unknown".to_string()
    };

    let mut config = serde_json::to_value(&req).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = config.as_object_mut() {
        obj.insert(
            "explicit_overrides".to_string(),
            serde_json::json!({
                "test_cmd": explicit_test_cmd,
                "lint_cmd": explicit_lint_cmd,
                "rubric": explicit_rubric,
                "weights": explicit_weights,
            }),
        );
        if !extras.required_checks.is_empty() {
            obj.insert(
                "required_checks".to_string(),
                serde_json::Value::Array(extras.required_checks),
            );
        }
        if !extras.held_out_task_ids.is_empty() {
            obj.insert(
                "held_out_task_ids".to_string(),
                serde_json::json!(extras.held_out_task_ids),
            );
        }
        obj.insert("language".to_string(), serde_json::json!(language));
        obj.insert("task_type".to_string(), serde_json::json!(task_type));
        obj.insert("private".to_string(), serde_json::json!(extras.private));
        if !effective_rubric.is_empty() {
            obj.insert("rubric".to_string(), serde_json::json!(effective_rubric));
        }
        obj.insert("model".to_string(), serde_json::json!(resolved_model));
        obj.insert("model_source".to_string(), serde_json::json!(model_source));
        obj.insert("cli_version".to_string(), serde_json::json!(cli_version));
        obj.insert(
            "os_arch".to_string(),
            serde_json::json!(format!(
                "{}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            )),
        );
        obj.insert(
            "tool_versions".to_string(),
            serde_json::to_value(&tool_versions).unwrap_or_else(|_| serde_json::json!({})),
        );
        if fixture_target_verified {
            if let Some(ref sha) = resolved_commit {
                obj.insert("resolved_commit".to_string(), serde_json::json!(sha));
                obj.insert("base_ref".to_string(), serde_json::json!(sha));
            }
        } else {
            obj.insert("resolved_commit".to_string(), serde_json::json!("unknown"));
            if mode == "score_only" {
                obj.insert("base_ref".to_string(), serde_json::json!("unknown"));
            }
        }
        if let Some(ref orig_ref) = requested_base_ref {
            obj.insert(
                "requested_base_ref".to_string(),
                serde_json::json!(orig_ref),
            );
        }
        if let Some(dirty) = dirty_worktree {
            obj.insert("dirty_worktree".to_string(), serde_json::json!(dirty));
        }
        obj.insert("input_id".to_string(), serde_json::json!(opaque_input_id));
        obj.insert(
            "criteria_snapshot".to_string(),
            serde_json::to_value(&criteria_snapshot).unwrap_or(serde_json::Value::Null),
        );
        obj.insert(
            "criteria_sha256".to_string(),
            serde_json::json!(criteria_sha256),
        );
        obj.insert(
            "fixture_spec".to_string(),
            serde_json::to_value(&fixture_spec).unwrap_or(serde_json::Value::Null),
        );
        obj.insert(
            "fixture_sha256".to_string(),
            serde_json::json!(fixture_sha256),
        );
        if let Some(split) = extras.split {
            obj.insert("split".to_string(), serde_json::json!(split));
        }
        if let Some(is_ho) = extras.is_held_out {
            obj.insert("is_held_out".to_string(), serde_json::json!(is_ho));
        } else if golden
            .as_ref()
            .is_some_and(|g| g.tags.iter().any(|t| is_held_out_tag(t)))
        {
            obj.insert("is_held_out".to_string(), serde_json::json!(true));
            obj.insert("split".to_string(), serde_json::json!("held_out"));
        }
        let observed_pin = crate::eval_score::BenchmarkPin {
            benchmark_id: opaque_input_id.clone(),
            input_id: opaque_input_id.clone(),
            revision_id: format!("{source_name}#pending"),
            provider: req.impl_cli.trim().to_string(),
            model: resolved_model,
            cli_version,
            tool_versions,
            rubric_sha256: criteria_sha256,
            pinned_at: chrono::Utc::now().to_rfc3339(),
        };
        obj.insert(
            "benchmark_pin".to_string(),
            serde_json::to_value(&observed_pin).unwrap_or(serde_json::Value::Null),
        );
        if let Some(pinned_val) = extras.benchmark_pin {
            if let Ok(pinned) =
                serde_json::from_value::<crate::eval_score::BenchmarkPin>(pinned_val.clone())
            {
                let verification = crate::eval_score::verify_benchmark_pin(&pinned, &observed_pin);
                obj.insert("pinned_benchmark_pin".to_string(), pinned_val);
                obj.insert(
                    "pin_verification".to_string(),
                    serde_json::to_value(&verification).unwrap_or(serde_json::Value::Null),
                );
            } else {
                obj.insert("pinned_benchmark_pin".to_string(), pinned_val);
            }
        }
        if let Some(usage) = extras.token_usage {
            obj.insert("token_usage".to_string(), usage);
        }
    }

    let dims = matrix_cell
        .as_ref()
        .map(|(_, p, s, pr)| (p.as_str(), s.as_str(), pr.as_str()));
    let eval = ctx
        .skill_evals_store
        .create_eval_ex(
            ws_id,
            &source_name,
            &task,
            req.impl_cli.trim(),
            req.iterations.max(1),
            &config,
            &mode,
            req.golden_task_id.as_deref(),
            matrix_cell.as_ref().map(|(m, _, _, _)| m.as_str()),
            dims,
        )
        .await?;

    // Sessions retain the initiating user's permissions and ownership.
    let run_user = user.clone();

    let ctx_bg = ctx.clone();
    let eval_id = eval.id.clone();
    let cancel = ctx.skill_eval_cancels.register(&eval_id);
    otto_core::supervise::spawn_boxed(async move {
        run_skill_eval(ctx_bg, eval_id, ws, run_user, req, cancel).await;
    });

    Ok(eval)
}

/// `?summary=1[&limit=&cursor=&skill=]` → one keyset page of list rows
/// (`SkillEvalSummaryPage`, single query, no iterations). Without `summary`
/// the legacy full list (every run with every iteration) is returned.
#[derive(serde::Deserialize, Default)]
struct ListEvalsQuery {
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    skill: Option<String>,
}

async fn list_evals(
    AxPath(ws_id): AxPath<Id>,
    AxQuery(q): AxQuery<ListEvalsQuery>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;
    require_ws_role(&ctx, &user, &ws_id, WorkspaceRole::Viewer).await?;
    if matches!(q.summary.as_deref(), Some("1" | "true")) {
        let page = ctx
            .skill_evals_store
            .list_summaries(
                &ws_id,
                q.skill.as_deref().filter(|s| !s.is_empty()),
                q.limit.unwrap_or(200),
                q.cursor.as_deref().filter(|s| !s.is_empty()),
            )
            .await
            .map_err(ApiError)?;
        return Ok(Json(page).into_response());
    }
    let mut evals = ctx
        .skill_evals_store
        .list_for_workspace(&ws_id)
        .await
        .map_err(ApiError)?;
    for eval in &mut evals {
        attach_criteria_invalidation(&ctx, eval).await;
        attach_eval_token_usage(&ctx, eval).await;
    }
    Ok(Json(evals).into_response())
}

async fn get_eval(
    AxPath(eval_id): AxPath<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<SkillEval>> {
    let mut eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Viewer).await?;
    attach_criteria_invalidation(&ctx, &mut eval).await;
    attach_eval_token_usage(&ctx, &mut eval).await;
    Ok(Json(eval))
}

async fn list_sources(
    AxPath(ws_id): AxPath<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<SkillSourcesResp>> {
    require_ws_role(&ctx, &user, &ws_id, WorkspaceRole::Viewer).await?;
    let library = ctx.context_library.clone();
    let sources = crate::offload::blocking(move || {
        let lib = library.list_skills().into_iter().map(|s| SkillSourceInfo {
            kind: "library".into(),
            name: s.name,
            description: s.description,
            provider: None,
        });
        let prov = otto_context::provider_skills::list()
            .into_iter()
            .map(|s| SkillSourceInfo {
                kind: "provider".into(),
                name: s.name,
                description: s.description.chars().take(200).collect(),
                provider: Some(s.provider),
            });
        lib.chain(prov).collect()
    })
    .await;
    Ok(Json(SkillSourcesResp { sources }))
}

async fn get_config(
    State(ctx): State<ServerCtx>,
    CurrentUser(_user): CurrentUser,
) -> ApiResult<Json<SkillEvalConfig>> {
    Ok(Json(load_skill_eval_config(&ctx).await))
}

async fn put_config(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(body): Json<SkillEvalConfig>,
) -> ApiResult<Json<SkillEvalConfig>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let repo = otto_state::SettingsRepo::new(ctx.pool.clone());
    let value = serde_json::to_value(&body)
        .map_err(|e| ApiError(Error::Internal(format!("serialize: {e}"))))?;
    repo.put("skill_eval", &value).await.map_err(ApiError)?;
    Ok(Json(body))
}

// ---------------------------------------------------------------------------
// Cancel / delete / promote / retry / diff
// ---------------------------------------------------------------------------

/// Archive every live session a run spawned (kills its PTY).
async fn archive_eval_sessions(manager: &Arc<SessionManager>, eval: &SkillEval) {
    for it in &eval.iterations {
        if let Some(sid) = &it.impl_session_id {
            let _ = manager.archive(sid).await;
        }
        for a in &it.agents {
            if let Some(sid) = &a.session_id {
                let _ = manager.archive(sid).await;
            }
        }
    }
}

/// Remove every worktree a run created (best-effort), then prune.
///
/// SAFETY: only ever touches Otto-managed disposable worktrees (under the
/// `otto-skilleval` temp dir). A `score_only` run can point `worktree_path` at the
/// user's real repo (`kind=working`/`path`); those must NEVER be removed — the
/// guard below skips any path that isn't an Otto temp worktree.
async fn remove_eval_worktrees(repo_root: &str, eval: &SkillEval) {
    // Working/path score-only targets are user-owned even below our temp dir.
    if eval.mode == "score_only"
        && eval.config.pointer("/target/kind").and_then(|v| v.as_str()) != Some("branch")
    {
        return;
    }
    let managed_root = std::env::temp_dir().join("otto-skilleval");
    let mut removed_any = false;
    for it in &eval.iterations {
        if let Some(path) = &it.worktree_path {
            let expected = managed_root
                .join(&eval.id)
                .join(if eval.mode == "score_only" {
                    "score".into()
                } else {
                    format!("iter{}", it.iter)
                });
            if Path::new(path) != expected {
                continue;
            }
            // A replaced symlink must not redirect cleanup outside our tree.
            let Ok(temp_root) = tokio::fs::canonicalize(std::env::temp_dir()).await else {
                continue;
            };
            let Ok(actual) = tokio::fs::canonicalize(path).await else {
                continue;
            };
            if actual
                != temp_root
                    .join("otto-skilleval")
                    .join(&eval.id)
                    .join(expected.file_name().unwrap_or_default())
            {
                continue;
            }
            let _ = otto_git::hardened_command()
                .arg("-C")
                .arg(repo_root)
                .args(["worktree", "remove", "--force"])
                .arg(path)
                .output()
                .await;
            // Also drop the now-empty parent dir if it lingers.
            let _ = tokio::fs::remove_dir_all(path).await;
            removed_any = true;
        }
    }
    if removed_any {
        let _ = otto_git::hardened_command()
            .arg("-C")
            .arg(repo_root)
            .args(["worktree", "prune"])
            .output()
            .await;
    }
}

/// Signal-cancel a run, kill its live sessions, and mark it cancelled (idempotent;
/// the background task also finalizes). Used by `cancel_eval` and matrix cancel.
pub(crate) async fn cancel_run(ctx: &ServerCtx, eval_id: &Id) -> Result<()> {
    // Serialize with rating/retry publication and promotion. Persist first: a
    // worker must not stop while its durable row still claims it is running.
    let _guard = crate::eval_score::update_guard(eval_id).await;
    if !ctx
        .skill_evals_store
        .cancel_running(eval_id, "Cancelled by user")
        .await?
    {
        if !has_live_work(&ctx.skill_eval_cancels, eval_id) {
            // It settled (done / error / cancelled) with nothing left running:
            // keep its outcome.
            return Ok(());
        }
        // A validation retry still preparing on a settled eval: stop it.
        ctx.skill_evals_store
            .set_status(
                eval_id,
                SkillEvalStatus::Cancelled,
                Some("Cancelled by user"),
            )
            .await?;
    }
    signal_cancel(&ctx.skill_eval_cancels, eval_id);
    if let Ok(eval) = ctx.skill_evals_store.get_eval(eval_id).await {
        archive_eval_sessions(&ctx.manager, &eval).await;
    }
    Ok(())
}

async fn cancel_eval(
    AxPath(eval_id): AxPath<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<SkillEval>> {
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Editor).await?;

    cancel_run(&ctx, &eval_id).await.map_err(ApiError)?;
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    Ok(Json(eval))
}

async fn delete_eval(
    AxPath(eval_id): AxPath<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<axum::http::StatusCode> {
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Editor).await?;

    // Stop any in-flight work, kill sessions, remove worktrees, then delete rows.
    cancel_run(&ctx, &eval_id).await.map_err(ApiError)?;
    let stopped = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let active = ctx
                .skill_eval_cancels
                .lock()
                .map(|map| {
                    map.keys().any(|key| {
                        key == &eval_id
                            || key
                                .strip_prefix(eval_id.as_str())
                                .is_some_and(|rest| rest.starts_with(":retry:"))
                    })
                })
                .unwrap_or(true);
            if !active {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if stopped.is_err() {
        return Err(ApiError(Error::Conflict(
            "evaluation is still stopping; retry deletion shortly".into(),
        )));
    }
    if let Ok(ws) = ctx.workspaces.get(&eval.workspace_id).await {
        remove_eval_worktrees(&ws.root_path, &eval).await;
    }
    ctx.skill_evals_store
        .delete(&eval_id)
        .await
        .map_err(ApiError)?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[cfg(test)]
/// The promote gate for one iteration: composite ≥ threshold, proof passes when
/// required, deterministic checks pass, and held-out tasks pass.
async fn iteration_gate(
    ctx: &ServerCtx,
    eval: &SkillEval,
    it: &otto_core::domain::EvalIteration,
) -> PromoteGate {
    iteration_gate_for_candidate(ctx, eval, it, "tested", None).await
}

/// Evaluate promotion readiness for a specific candidate (`source = "tested" |
/// "improved"`) including deterministic check enforcement and held-out task
/// split verification (OT-33.01).
async fn iteration_gate_for_candidate(
    ctx: &ServerCtx,
    eval: &SkillEval,
    it: &otto_core::domain::EvalIteration,
    source: &str,
    target_name: Option<&str>,
) -> PromoteGate {
    let cfg = load_skill_eval_config(ctx).await;
    otto_improve::evaluation::iteration_gate_for_candidate(
        &cfg,
        &ctx.golden_tasks_store,
        &ctx.skill_evals_store,
        eval,
        it,
        source,
        target_name,
    )
    .await
}

/// `GET /skill-evaluations/{id}/promote-gate?iteration_id=…&source=…&name=…` —
/// whether (and why) the run's best (or a named) iteration may be promoted.
async fn get_promote_gate(
    AxPath(eval_id): AxPath<Id>,
    AxQuery(q): AxQuery<std::collections::HashMap<String, String>>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<PromoteGate>> {
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Viewer).await?;
    let it = pick_iteration(&eval, q.get("iteration_id").map(|s| s.as_str()))
        .ok_or_else(|| ApiError(Error::NotFound("iteration".into())))?;
    let source = q.get("source").map(|s| s.as_str()).unwrap_or("tested");
    let target_name = q.get("name").map(|s| s.as_str());
    Ok(Json(
        iteration_gate_for_candidate(&ctx, &eval, it, source, target_name).await,
    ))
}

#[cfg(test)]
/// Copy an existing library skill's directory to
/// `<library>/skills-backup/<name>-<secs>-<id>/` along with full semver and
/// revision metadata. `Ok(None)` when the skill does not exist yet.
fn backup_library_skill(
    library: &otto_context::Library,
    name: &str,
) -> std::io::Result<Option<PathBuf>> {
    let Some((_, dir)) =
        otto_skills::rollback::record_skill_backup(library, name, "promote", true, None)?
    else {
        return Ok(None);
    };
    Ok(Some(dir.join("SKILL.md")))
}

async fn promote_skill(
    AxPath(eval_id): AxPath<Id>,
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<PromoteSkillReq>,
) -> ApiResult<Json<LibrarySkill>> {
    require_root(&user)?; // writes to the shared Otto library (like PUT /library/skills)
    crate::auth::require_human(&auth.0)?;
    // Eligibility and the library write must use one publication snapshot.
    // A rating or retry may invalidate the score while Proof is recomputed.
    let _score_guard = crate::eval_score::update_guard(&eval_id).await;
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    let it = eval
        .iterations
        .iter()
        .find(|i| i.id == req.iteration_id)
        .ok_or_else(|| ApiError(Error::NotFound("iteration".into())))?;

    let name = req.name.trim();
    if !is_safe_name(name) {
        return Err(ApiError(Error::Invalid(
            "skill name must be letters, digits, '-' or '_'".into(),
        )));
    }
    if name.is_empty() {
        return Err(ApiError(Error::Invalid("skill name is required".into())));
    }

    // Gate: promote only if composite score, deterministic checks, and held-out
    // tasks pass — unless a root user explicitly forces it (audited override).
    let gate = iteration_gate_for_candidate(&ctx, &eval, it, &req.source, Some(name)).await;
    if !gate.allowed && !req.force {
        return Err(ApiError(Error::Conflict(format!(
            "promote gate not met: {}",
            gate.reasons.join("; ")
        ))));
    }

    let body = match req.source.as_str() {
        "improved" => it.skill_after.clone().ok_or_else(|| {
            ApiError(Error::Invalid(
                "this iteration has no improved skill".into(),
            ))
        })?,
        _ => it.skill_before.clone(),
    };

    // A forced promotion past an unmet gate is an audited override.
    if !gate.allowed && req.force {
        ctx.audit(otto_state::NewAuditEntry {
            user_id: Some(user.id.clone()),
            action: "skill_eval.force_promote".into(),
            target: Some(name.to_string()),
            detail: Some(serde_json::json!({
                "eval_id": eval_id,
                "iteration_id": req.iteration_id,
                "reasons": gate.reasons,
                "score": gate.score,
            })),
            ip: None,
        })
        .await;
    }

    // Promotion overwrites the only copy of an existing library skill: keep a
    // versioned backup (full semver + SHA-256 + provenance) first, then write
    // atomically off the Tokio workers.
    let (library, skill, text, eval_id_copy) = (
        ctx.context_library.clone(),
        name.to_string(),
        body.clone(),
        eval_id.clone(),
    );
    tokio::task::spawn_blocking(move || -> Result<()> {
        otto_skills::rollback::record_skill_backup(
            &library,
            &skill,
            "promote",
            true,
            Some(&eval_id_copy),
        )
        .map_err(|e| Error::Internal(format!("back up skill: {e}")))?;
        library
            .put_skill(&skill, &text)
            .map_err(|e| Error::Internal(format!("write skill: {e}")))
    })
    .await
    .map_err(|e| ApiError(Error::Internal(format!("skill write task: {e}"))))?
    .map_err(ApiError)?;
    // The library file and evaluation row are separate persistence boundaries.
    // Do not roll back the file: another library writer may already have edited
    // it. Report the partial result so retrying the same promotion can finish.
    ctx.skill_evals_store
        .set_promoted(&eval_id, &user.id)
        .await
        .map_err(|e| {
            if matches!(e, Error::NotFound(_)) {
                return ApiError(Error::internal_public(format!(
                    "skill '{name}' was written to the library, but its evaluation no longer exists; inspect the library skill before starting another evaluation"
                )));
            }
            tracing::error!(eval_id = %eval_id, skill = %name, "skill promotion metadata write failed: {e}");
            ApiError(Error::internal_public(format!(
                "skill '{name}' was written to the library, but promotion metadata could not be saved; retry the same promotion to finish"
            )))
        })?;
    ctx.context_library
        .get_skill(name)
        .map(Json)
        .ok_or_else(|| ApiError(Error::Internal("skill not found after promote".into())))
}

/// `GET /skill-evaluations/{id}/iterations/{iter_id}/score` — the iteration's
/// multi-signal score (computing it on demand if not yet present).
async fn get_iter_score(
    AxPath((eval_id, iter_id)): AxPath<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<EvalScore>> {
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Viewer).await?;
    let it = eval
        .iterations
        .iter()
        .find(|i| i.id == iter_id)
        .ok_or_else(|| ApiError(Error::NotFound("iteration".into())))?;
    Ok(Json(it.scoring.clone().unwrap_or_default()))
}

/// `POST /skill-evaluations/{id}/iterations/{iter_id}/rate` — record a human
/// rating and re-derive the iteration's score (cheaply — no command re-run).
async fn rate_iteration(
    AxPath((eval_id, iter_id)): AxPath<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<RateIterationReq>,
) -> ApiResult<Json<SkillEval>> {
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Editor).await?;
    let _score_guard = crate::eval_score::update_guard(&eval_id).await;
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    let it = eval
        .iterations
        .iter()
        .find(|i| i.id == iter_id)
        .ok_or_else(|| ApiError(Error::NotFound("iteration".into())))?
        .clone();
    let rating = req.rating.min(5);
    let mut pending = it.scoring.clone().unwrap_or_default();
    pending.human = otto_core::eval_score::human_score(Some(rating), &req.note, &user.id);
    pending.composite = otto_core::eval_score::compute_composite(&pending);
    pending.proof_status = "pending".into();
    pending.done_score = 0;
    ctx.skill_evals_store
        .begin_human_rating(&eval_id, &iter_id, &pending)
        .await
        .map_err(ApiError)?;
    #[cfg(test)]
    recovery_tests::after_rating_pending(&iter_id).await;
    // The pending snapshot durably preserves non-human signals for recovery.
    // Until the headline publishes, promotion must reject this snapshot.
    let score = crate::eval_score::rescore_with_human(&it, rating, &req.note, &user.id);
    ctx.skill_evals_store
        .publish_iter_scoring(
            &eval_id,
            &iter_id,
            &score,
            (eval.mode == "score_only").then_some(score.composite),
            "Rating updated",
        )
        .await
        .map_err(ApiError)?;
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    Ok(Json(eval))
}

/// `POST /skill-evaluations/{id}/iterations/{iter_id}/regression` — capture a
/// (typically failed) iteration as a regression golden task. Deduped by source
/// iteration.
async fn iteration_regression(
    AxPath((eval_id, iter_id)): AxPath<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<RegressionReq>,
) -> ApiResult<Json<GoldenTask>> {
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Editor).await?;
    let it = eval
        .iterations
        .iter()
        .find(|i| i.id == iter_id)
        .ok_or_else(|| ApiError(Error::NotFound("iteration".into())))?;

    // Idempotent: a second capture from the same iteration returns the first.
    if let Ok(Some(existing)) = ctx.golden_tasks_store.find_by_source_iter(&iter_id).await {
        return Ok(Json(existing));
    }

    // Recover the run's commands from its config so the regression re-runs the same.
    let cfg: StartSkillEvalReq =
        serde_json::from_value(eval.config.clone()).unwrap_or(StartSkillEvalReq {
            source: SkillSourceReq {
                kind: String::new(),
                reference: String::new(),
                provider: None,
            },
            task: eval.task.clone(),
            impl_cli: eval.impl_cli.clone(),
            validations: Vec::new(),
            iterations: 1,
            improver: None,
            base_ref: None,
            validator_passes: 1,
            mode: eval.mode.clone(),
            golden_task_id: eval.golden_task_id.clone(),
            target: None,
            test_cmd: None,
            lint_cmd: None,
            weights: None,
        });
    let golden = golden_for_workspace(&ctx, &eval.workspace_id, eval.golden_task_id.as_deref())
        .await
        .map_err(ApiError)?;
    let conf = load_skill_eval_config(&ctx).await;
    let test_cmd = first_nonempty_opt(&[
        cfg.test_cmd.clone(),
        golden.as_ref().map(|g| g.test_cmd.clone()),
        Some(conf.default_test_cmd.clone()),
    ])
    .unwrap_or_default();
    let lint_cmd = first_nonempty_opt(&[
        cfg.lint_cmd.clone(),
        golden.as_ref().map(|g| g.lint_cmd.clone()),
        Some(conf.default_lint_cmd.clone()),
    ])
    .unwrap_or_default();
    let repo_key = match it.worktree_path.as_deref() {
        Some(wt) => resolve_repo_for_cwd(&ctx, &eval.workspace_id, wt)
            .await
            .unwrap_or_else(|| eval.workspace_id.clone()),
        None => eval.workspace_id.clone(),
    };
    let proof_status = it
        .scoring
        .as_ref()
        .map(|s| s.proof_status.clone())
        .unwrap_or_default();
    let name = req
        .name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| format!("regression: {}", eval.source_skill));
    let input = otto_state::GoldenTaskInput {
        name,
        prompt: eval.task.clone(),
        skill: eval.source_skill.clone(),
        test_cmd,
        lint_cmd,
        build_cmd: String::new(),
        rubric: format!(
            "Regression captured from eval {eval_id} iter {} (proof was '{proof_status}'). \
             The produced change must keep the test command passing.",
            it.iter
        ),
        tags: vec!["regression".to_string()],
        enabled: true,
    };
    let task = ctx
        .golden_tasks_store
        .create(
            &eval.workspace_id,
            &repo_key,
            &input,
            "regression",
            Some(&eval_id),
            Some(&iter_id),
            &user.id,
        )
        .await
        .map_err(ApiError)?;
    Ok(Json(task))
}

async fn impl_diff(
    AxPath((eval_id, iter_id)): AxPath<(Id, Id)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<ImplDiffResp>> {
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Viewer).await?;
    let it = eval
        .iterations
        .iter()
        .find(|i| i.id == iter_id)
        .ok_or_else(|| ApiError(Error::NotFound("iteration".into())))?;
    let Some(wt) = it.worktree_path.clone() else {
        return Ok(Json(ImplDiffResp {
            diff: String::new(),
            truncated: false,
        }));
    };
    if tokio::fs::metadata(&wt).await.is_err() {
        return Ok(Json(ImplDiffResp {
            diff: "(worktree no longer available)".into(),
            truncated: false,
        }));
    }
    let (mut diff, truncated) = otto_git::LocalGit::new(&wt)
        .working_diff_with_untracked_capped(IMPL_DIFF_CAP)
        .await
        .map_err(ApiError)?;
    if truncated {
        diff.push_str("\n… (diff truncated)");
    }
    Ok(Json(ImplDiffResp { diff, truncated }))
}

const IMPL_DIFF_CAP: usize = 200 * 1024;

/// Persist one retry's final validator result before publishing its score and
/// terminal run status. Kept together so failures can leave a retryable run.
async fn complete_validation_retry(
    ctx: &ServerCtx,
    eval_id: &Id,
    iter_id: &Id,
    index: usize,
    final_state: &EvalValidationState,
    previous_scoring: Option<EvalScore>,
    cancel: &AtomicBool,
) -> Result<()> {
    let rescored = async {
        ctx.skill_evals_store
            .set_iter_agent_at(iter_id, index, final_state)
            .await?;
        crate::eval_score::publish_validation_retry(ctx, eval_id, iter_id, previous_scoring).await
    };
    let result = crate::eval_score::cancellable(cancel, rescored).await;
    let (status, error) = match result {
        Ok(()) => (SkillEvalStatus::Done, None),
        Err(e) => (SkillEvalStatus::Error, Some(e.to_string())),
    };
    ctx.skill_evals_store
        .finish_running(eval_id, status, error.as_deref())
        .await?;
    Ok(())
}

/// Prompts retain 6000 characters; bound command output before allocating or
/// cloning it for the at-most-16 admitted validators.
async fn validator_diff(path: &str) -> Option<String> {
    #[cfg(test)]
    retry_latency_tests::before_diff(path).await;
    let (mut diff, truncated) = otto_git::LocalGit::new(path)
        .diff_text_capped(Some("HEAD"), 24_004)
        .await
        .ok()?;
    if truncated {
        diff.push_str("\n… (diff truncated; inspect the repository for remaining changes)");
    }
    Some(diff)
}

async fn retry_validation(
    AxPath((eval_id, iter_id, index)): AxPath<(Id, Id, usize)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<SkillEval>> {
    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Editor).await?;
    let retry =
        RetryLease::claim(&ctx.skill_eval_cancels, &eval_id, "validation").map_err(ApiError)?;
    // Git preparation can consume its local-read timeout. Keep it outside the
    // publication lock so cancellation and ratings need not wait for disk I/O.
    // The fresh read below remains authoritative for admission and scoring.
    if matches!(
        eval.status,
        SkillEvalStatus::Running | SkillEvalStatus::Cancelled
    ) {
        return Err(ApiError(Error::Conflict(
            "retry requires a finished, non-cancelled evaluation".into(),
        )));
    }
    let initial = eval
        .iterations
        .iter()
        .find(|it| it.id == iter_id)
        .ok_or_else(|| ApiError(Error::NotFound("iteration".into())))?;
    if index >= initial.agents.len() {
        return Err(ApiError(Error::NotFound("validation".into())));
    }
    let retry_diff = match initial.worktree_path.as_deref() {
        Some(path) => validator_diff(path).await,
        None => None,
    };
    let score_guard = crate::eval_score::update_guard(&eval_id).await;
    let current = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    if matches!(
        current.status,
        SkillEvalStatus::Running | SkillEvalStatus::Cancelled
    ) {
        return Err(ApiError(Error::Conflict(
            "retry requires a finished, non-cancelled evaluation".into(),
        )));
    }
    let eval = current;
    let it = eval
        .iterations
        .iter()
        .find(|i| i.id == iter_id)
        .ok_or_else(|| ApiError(Error::NotFound("iteration".into())))?;
    let agent = it
        .agents
        .get(index)
        .ok_or_else(|| ApiError(Error::NotFound("validation".into())))?
        .clone();
    let Some(worktree) = it.worktree_path.clone() else {
        return Err(ApiError(Error::Invalid(
            "worktree no longer available — re-run the evaluation".into(),
        )));
    };
    if tokio::fs::metadata(&worktree).await.is_err() {
        return Err(ApiError(Error::Invalid(
            "worktree no longer available — re-run the evaluation".into(),
        )));
    }
    // Recover this validation's criteria from the stored run config.
    let cfg: StartSkillEvalReq = serde_json::from_value(eval.config.clone())
        .map_err(|_| ApiError(Error::Invalid("run config unavailable for retry".into())))?;
    let criteria = cfg
        .validations
        .iter()
        .find(|v| v.name == agent.validation)
        .map(|v| v.criteria.clone())
        .ok_or_else(|| ApiError(Error::NotFound("validation criteria".into())))?;
    let passes = cfg.validator_passes.clamp(1, 3);

    let run_user = user.clone();
    let ws = ctx
        .workspaces
        .get(&eval.workspace_id)
        .await
        .map_err(ApiError)?;

    // Mark pending immediately so the UI shows it re-running.
    let mut pending = agent.clone();
    pending.status = "pending".into();
    pending.note = "retrying…".into();
    let previous_scoring = it.scoring.clone();

    if !ctx
        .skill_evals_store
        .begin_validation_retry(&eval_id, &iter_id, index, &pending)
        .await
        .map_err(ApiError)?
    {
        return Err(ApiError(Error::Conflict(
            "evaluation changed before retry admission".into(),
        )));
    }

    drop(score_guard);

    let ctx_bg = ctx.clone();
    let iter_id_bg = iter_id.clone();
    let eval_id_bg = eval_id.clone();
    let iter_num = it.iter;
    let provider = agent.provider.clone();
    let base = agent.clone();
    otto_core::supervise::spawn_boxed(async move {
        let cancel = Arc::clone(&retry.flag);
        let mut pass_scores: Vec<f64> = Vec::new();
        let mut union: Vec<EvalFinding> = Vec::new();
        let mut last_sid: Option<String> = None;
        for pass in 0..passes {
            if is_cancelled(&cancel) {
                break;
            }
            let out_path = output_path(&eval_id_bg, iter_num, &format!("val{index}-retry{pass}"));
            let prompt = build_validation_prompt(
                &base.validation,
                &criteria,
                &out_path,
                retry_diff.as_deref(),
            );
            let outcome = run_agent_capture(AgentCapture {
                manager: &ctx_bg.manager,
                ws: &ws,
                user: &run_user,
                provider: &provider,
                model: Some(base.model.as_str()),
                cwd: &worktree,
                prompt: &prompt,
                output_path: &out_path,
                timeout: VALIDATION_TIMEOUT,
                findings_mode: true,
                cancel: &cancel,
                slot: LiveSlot::Validation {
                    repo: &ctx_bg.skill_evals_store,
                    iter_id: &iter_id_bg,
                    index,
                    base: base.clone(),
                },
            })
            .await;
            last_sid = outcome.session_id.clone().or(last_sid);
            record_validation_pass(&outcome, &mut pass_scores, &mut union);
        }

        if is_cancelled(&cancel) {
            return;
        }
        let final_state = finish_validation(base, last_sid, pass_scores, union, passes);
        if let Err(error) = complete_validation_retry(
            &ctx_bg,
            &eval_id_bg,
            &iter_id_bg,
            index,
            &final_state,
            previous_scoring,
            &cancel,
        )
        .await
        {
            tracing::warn!(eval = %eval_id_bg, %error, "failed to persist validation retry completion");
        }
        drop(retry);
    });

    let eval = ctx
        .skill_evals_store
        .get_eval(&eval_id)
        .await
        .map_err(ApiError)?;
    Ok(Json(eval))
}

/// Resolve the longest-prefix git repo in `ws_id` covering `cwd`.
async fn resolve_repo_for_cwd(ctx: &ServerCtx, ws_id: &str, cwd: &str) -> Option<String> {
    let repos = ctx.git_store.list_repos(&ws_id.to_string()).await.ok()?;
    repos
        .into_iter()
        .filter(|r| cwd == r.path || cwd.starts_with(&format!("{}/", r.path)))
        .max_by_key(|r| r.path.len())
        .map(|r| r.id)
}

// ---------------------------------------------------------------------------
// Versioned shared skill rollback + affected run discovery (OT-33.02)
// ---------------------------------------------------------------------------

/// `POST /library/skills/{name}/rollback` — roll back a shared library skill to
/// a prior verified backup revision and report active & completed runs executed
/// under the withdrawn revision (OT-33.02).
async fn rollback_library_skill(
    AxPath(name): AxPath<String>,
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(req): Json<otto_skills::rollback::RollbackSkillReq>,
) -> ApiResult<Json<otto_skills::rollback::RollbackResult>> {
    rollback_library_skill_with_dirs(name, ctx, auth, user, req, None).await
}

async fn rollback_library_skill_with_dirs(
    name: String,
    ctx: ServerCtx,
    auth: crate::auth::CurrentAuthContext,
    user: User,
    req: otto_skills::rollback::RollbackSkillReq,
    provider_dirs: Option<Vec<PathBuf>>,
) -> ApiResult<Json<otto_skills::rollback::RollbackResult>> {
    require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let trimmed = name.trim().to_string();
    if !is_safe_name(&trimmed) {
        return Err(ApiError(Error::Invalid("unsafe skill name".into())));
    }
    let library = ctx.context_library.clone();
    let backup_id = req.backup_id.clone();
    let skill_for_task = trimmed.clone();
    let mut result = tokio::task::spawn_blocking(move || match provider_dirs {
        Some(dirs) => otto_skills::rollback::restore_skill_backup_into_dirs(
            &library,
            &skill_for_task,
            backup_id.as_deref(),
            &dirs,
        ),
        None => otto_skills::rollback::restore_skill_backup(
            &library,
            &skill_for_task,
            backup_id.as_deref(),
        ),
    })
    .await
    .map_err(|e| ApiError(Error::Internal(format!("rollback task: {e}"))))?
    .map_err(ApiError)?;

    let affected = find_affected_runs_for_skill(
        &ctx.pool,
        &trimmed,
        &result.withdrawn_sha256,
        &result.withdrawn_since_rfc3339,
    )
    .await;
    result.active_affected_count = affected.iter().filter(|r| r.state == "active").count();
    result.completed_affected_count = affected.iter().filter(|r| r.state == "completed").count();
    result.affected_runs = affected;

    ctx.audit(otto_state::NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: "skill.rollback".into(),
        target: Some(trimmed),
        detail: Some(serde_json::json!({
            "withdrawn_semver": result.withdrawn_semver,
            "withdrawn_sha256": result.withdrawn_sha256,
            "restored_backup_id": result.restored_backup_id,
            "restored_semver": result.restored_semver,
            "reason": req.reason,
            "active_affected_count": result.active_affected_count,
            "completed_affected_count": result.completed_affected_count,
        })),
        ip: None,
    })
    .await;

    Ok(Json(result))
}

// ---------------------------------------------------------------------------
// Blinded paired A/B evaluation orchestration & de-blinding (OT-33.03)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Deserialize)]
struct BlindedPairExampleReq {
    example_id: String,
    #[serde(default)]
    task: String,
    #[serde(default)]
    eval_a_id: Option<Id>,
    #[serde(default)]
    eval_b_id: Option<Id>,
    #[serde(default)]
    candidate_a_output: Option<String>,
    #[serde(default)]
    candidate_b_output: Option<String>,
    /// Optional explicit de-blinding orientation (`true` => forward X=A, Y=B).
    /// When omitted, assigned deterministically from the request `seed`.
    #[serde(default)]
    forward_x_is_a: Option<bool>,
    #[serde(default)]
    forward: Option<crate::eval_score::BlindedJudgmentInput>,
    #[serde(default)]
    reversed: Option<crate::eval_score::BlindedJudgmentInput>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct BlindedPairEvalReq {
    candidate_a: String,
    candidate_b: String,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default)]
    criteria: String,
    #[serde(default)]
    judge_provider: Option<String>,
    #[serde(default)]
    run_judge: bool,
    examples: Vec<BlindedPairExampleReq>,
}

/// `POST /workspaces/{id}/skill-evaluations/blinded-pair` — run or score a
/// blinded A/B paired evaluation with randomized candidate order, order-swap
/// stability detection, paired delta/variance stats, and winner withholding
/// when evidence conflicts (OT-33.03).
async fn run_blinded_pair_eval(
    AxPath(ws_id): AxPath<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<BlindedPairEvalReq>,
) -> ApiResult<Json<crate::eval_score::BlindedPairReport>> {
    require_ws_role(&ctx, &user, &ws_id, WorkspaceRole::Editor).await?;
    if req.candidate_a.trim().is_empty() || req.candidate_b.trim().is_empty() {
        return Err(ApiError(Error::Invalid(
            "candidate_a and candidate_b are required".into(),
        )));
    }
    if req.examples.is_empty() || req.examples.len() > 64 {
        return Err(ApiError(Error::Invalid(
            "blinded pair evaluation requires 1 to 64 matched examples".into(),
        )));
    }

    let seed = req.seed.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1)
    });
    let example_ids: Vec<String> = req.examples.iter().map(|e| e.example_id.clone()).collect();
    let plans = crate::eval_score::build_blinded_presentations(&example_ids, seed);
    let ws = ctx.workspaces.get(&ws_id).await.map_err(ApiError)?;
    let forbidden = [req.candidate_a.as_str(), req.candidate_b.as_str()];

    let mut paired_inputs = Vec::with_capacity(req.examples.len());
    for (ex, (fwd_plan, rev_plan)) in req.examples.iter().zip(plans.iter()) {
        let forward_x_is_a = ex
            .forward_x_is_a
            .unwrap_or(fwd_plan.slot_x == crate::eval_score::CandidateSlot::A);

        // If caller supplied pre-recorded blinded judgments, score them directly.
        if let Some(forward) = ex.forward.clone() {
            paired_inputs.push(crate::eval_score::PairedExampleInput {
                example_id: ex.example_id.clone(),
                task: ex.task.clone(),
                forward_x_is_a,
                forward,
                reversed: ex.reversed.clone(),
            });
            continue;
        }

        // Resolve outputs (and fallback scores) from referenced eval runs if provided.
        let mut out_a = ex.candidate_a_output.clone().unwrap_or_default();
        let mut out_b = ex.candidate_b_output.clone().unwrap_or_default();
        let mut score_a_fallback = 0.0f64;
        let mut score_b_fallback = 0.0f64;

        if let Some(id_a) = &ex.eval_a_id {
            let ev = ctx
                .skill_evals_store
                .get_eval(id_a)
                .await
                .map_err(ApiError)?;
            if ev.workspace_id != ws_id {
                return Err(ApiError(Error::Forbidden(
                    "eval_a_id belongs to another workspace".into(),
                )));
            }
            if let Some(it) = pick_iteration(&ev, None) {
                score_a_fallback = it.scoring.as_ref().map(|s| s.composite).unwrap_or(it.score);
                if out_a.is_empty() {
                    out_a = it.impl_summary.clone();
                }
            }
        }
        if let Some(id_b) = &ex.eval_b_id {
            let ev = ctx
                .skill_evals_store
                .get_eval(id_b)
                .await
                .map_err(ApiError)?;
            if ev.workspace_id != ws_id {
                return Err(ApiError(Error::Forbidden(
                    "eval_b_id belongs to another workspace".into(),
                )));
            }
            if let Some(it) = pick_iteration(&ev, None) {
                score_b_fallback = it.scoring.as_ref().map(|s| s.composite).unwrap_or(it.score);
                if out_b.is_empty() {
                    out_b = it.impl_summary.clone();
                }
            }
        }

        let clean_a = crate::eval_score::strip_candidate_identifiers(&out_a, &forbidden);
        let clean_b = crate::eval_score::strip_candidate_identifiers(&out_b, &forbidden);

        if req.run_judge {
            let provider = req
                .judge_provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("claude");
            let cancel = Arc::new(AtomicBool::new(false));
            let pair_id: Id = format!("blinded-{}", otto_core::new_id());

            let (fwd_x_out, fwd_y_out) = if forward_x_is_a {
                (clean_a.as_str(), clean_b.as_str())
            } else {
                (clean_b.as_str(), clean_a.as_str())
            };
            let fwd_out_path = output_path(&pair_id, 1, &format!("{}-fwd", ex.example_id));
            let fwd_prompt = build_blinded_judge_prompt(
                &ex.task,
                &req.criteria,
                &fwd_plan.masked_x_id,
                fwd_x_out,
                &fwd_plan.masked_y_id,
                fwd_y_out,
                &fwd_out_path,
            );
            let fwd_outcome = run_agent_capture(AgentCapture {
                manager: &ctx.manager,
                ws: &ws,
                user: &user,
                provider,
                model: None,
                cwd: &ws.root_path,
                prompt: &fwd_prompt,
                output_path: &fwd_out_path,
                timeout: VALIDATION_TIMEOUT,
                findings_mode: false,
                cancel: &cancel,
                slot: LiveSlot::None,
            })
            .await;
            let forward = (!fwd_outcome.errored)
                .then(|| parse_blinded_judgment(&fwd_outcome.text))
                .flatten()
                .ok_or_else(|| {
                    ApiError(Error::Upstream(format!(
                        "blinded judge (forward) returned invalid JSON for '{}'",
                        ex.example_id
                    )))
                })?;

            // Always run the order-reversed twin to detect position bias.
            let rev_out_path = output_path(&pair_id, 1, &format!("{}-rev", ex.example_id));
            let rev_prompt = build_blinded_judge_prompt(
                &ex.task,
                &req.criteria,
                &rev_plan.masked_x_id,
                fwd_y_out,
                &rev_plan.masked_y_id,
                fwd_x_out,
                &rev_out_path,
            );
            let rev_outcome = run_agent_capture(AgentCapture {
                manager: &ctx.manager,
                ws: &ws,
                user: &user,
                provider,
                model: None,
                cwd: &ws.root_path,
                prompt: &rev_prompt,
                output_path: &rev_out_path,
                timeout: VALIDATION_TIMEOUT,
                findings_mode: false,
                cancel: &cancel,
                slot: LiveSlot::None,
            })
            .await;
            let reversed = (!rev_outcome.errored)
                .then(|| parse_blinded_judgment(&rev_outcome.text))
                .flatten();

            paired_inputs.push(crate::eval_score::PairedExampleInput {
                example_id: ex.example_id.clone(),
                task: ex.task.clone(),
                forward_x_is_a,
                forward,
                reversed,
            });
        } else {
            // Score-only projection: NEVER invent a synthetic reversed judgment
            // or claim 100% blinded stability without running the blinded judge
            // in both presentation orders (OT-33.03).
            let (fx, fy) = if forward_x_is_a {
                (score_a_fallback, score_b_fallback)
            } else {
                (score_b_fallback, score_a_fallback)
            };
            let fwd_w = if (fx - fy).abs() < 1e-6 {
                "tie"
            } else if fx > fy {
                "x"
            } else {
                "y"
            };
            paired_inputs.push(crate::eval_score::PairedExampleInput {
                example_id: ex.example_id.clone(),
                task: ex.task.clone(),
                forward_x_is_a,
                forward: crate::eval_score::BlindedJudgmentInput {
                    score_x: fx,
                    score_y: fy,
                    winner: fwd_w.to_string(),
                    rationale: "score-only comparison (blinded judge not executed)".to_string(),
                },
                reversed: None,
            });
        }
    }

    let report = crate::eval_score::score_blinded_pairs(
        req.candidate_a.trim(),
        req.candidate_b.trim(),
        seed,
        &paired_inputs,
    );
    Ok(Json(report))
}

#[derive(Debug, serde::Deserialize)]
struct MinimalFailureReq {
    #[serde(default)]
    repro_command: Option<String>,
}

/// `POST /skill-evaluations/{id}/iterations/{iter_id}/minimal-failure` —
/// extract the smallest reproducible failing input from an evaluation iteration
/// (OT-33.10).
async fn extract_minimal_failure(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    AxPath((eval_id, iter_id)): AxPath<(Id, Id)>,
    Json(req): Json<MinimalFailureReq>,
) -> ApiResult<Json<Option<crate::eval_score::MinimalFailingInput>>> {
    let eval = ctx.skill_evals_store.get_eval(&eval_id).await?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Viewer).await?;
    let iter = eval
        .iterations
        .iter()
        .find(|i| i.id == iter_id)
        .ok_or_else(|| Error::NotFound(format!("iteration '{iter_id}' not found")))?;
    let rev_id = format!("iter-{}", iter.iter);
    let repro_cmd = req
        .repro_command
        .as_deref()
        .or_else(|| eval.config.get("test_cmd").and_then(|v| v.as_str()))
        .unwrap_or("");
    let captured = crate::eval_score::capture_minimal_failing_input(
        &eval.id,
        &rev_id,
        &eval.source_skill,
        &eval.task,
        repro_cmd,
        iter,
    );
    Ok(Json(captured))
}

#[derive(Debug, serde::Deserialize)]
struct ExportRecipeBody {
    #[serde(default)]
    examples: Vec<crate::eval_score::RecipeExampleInput>,
    #[serde(default)]
    revisions: Vec<String>,
}

/// `POST /skill-evaluations/{id}/export-recipe` — export a reproducible
/// evaluation recipe with pinned model/tool versions, effective recorded
/// criteria & fixture (including inherited golden commands/checks), distinct
/// tested body revisions, and private examples stripped (OT-33.25).
async fn export_eval_recipe(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    AxPath(eval_id): AxPath<Id>,
    Json(body): Json<ExportRecipeBody>,
) -> ApiResult<Json<crate::eval_score::ReproducibleEvalRecipe>> {
    let eval = ctx.skill_evals_store.get_eval(&eval_id).await?;
    require_ws_role(&ctx, &user, &eval.workspace_id, WorkspaceRole::Viewer).await?;
    let criteria: crate::eval_score::ScoringCriteriaSnapshot = eval
        .config
        .get("criteria_snapshot")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_else(|| {
            let weights = eval
                .iterations
                .last()
                .and_then(|i| i.scoring.as_ref())
                .map(|s| s.weights.clone())
                .unwrap_or_default();
            let test_cmd = eval
                .config
                .get("test_cmd")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let lint_cmd = eval
                .config
                .get("lint_cmd")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let rubric = eval
                .config
                .get("rubric")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let required_checks = eval
                .config
                .get("required_checks")
                .and_then(|v| v.as_array())
                .map(|a| required_check_labels_from_json(a))
                .unwrap_or_default();
            crate::eval_score::ScoringCriteriaSnapshot {
                weights,
                rubric,
                test_cmd,
                lint_cmd,
                required_checks,
            }
        });
    let test_cmd = criteria.test_cmd.clone();
    let tool_versions: std::collections::BTreeMap<String, String> = eval
        .config
        .get("tool_versions")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let opaque_input_id = eval
        .config
        .get("input_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| eval.golden_task_id.clone().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| format!("eval-{}", eval.id));
    let last_rev_id = eval
        .iterations
        .last()
        .map(|it| body_revision_id_for_iter(&eval.source_skill, &eval.id, it))
        .unwrap_or_else(|| format!("{}#iter-1", eval.source_skill));
    let pin = crate::eval_score::BenchmarkPin {
        benchmark_id: eval.id.clone(),
        input_id: opaque_input_id.clone(),
        revision_id: last_rev_id,
        provider: eval.impl_cli.clone(),
        model: eval
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
        cli_version: eval
            .config
            .get("cli_version")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
        tool_versions,
        rubric_sha256: crate::eval_score::scoring_criteria_fingerprint(&criteria),
        pinned_at: eval.created_at.to_rfc3339(),
    };
    let resolved_base_ref = eval
        .config
        .get("resolved_commit")
        .or_else(|| eval.config.get("base_ref"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let fixture: crate::eval_score::FixtureSetupSpec = eval
        .config
        .get("fixture_spec")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_else(|| {
            let mut setup_commands = Vec::new();
            if !criteria.test_cmd.trim().is_empty() {
                setup_commands.push(criteria.test_cmd.clone());
            }
            if !criteria.lint_cmd.trim().is_empty() {
                setup_commands.push(criteria.lint_cmd.clone());
            }
            setup_commands.extend(criteria.required_checks.clone());
            crate::eval_score::FixtureSetupSpec {
                fixture_id: format!("fixture-{}", eval.id),
                input_id: opaque_input_id.clone(),
                base_ref: resolved_base_ref,
                seed_files: std::collections::BTreeMap::new(),
                setup_commands,
                env_vars: std::collections::BTreeMap::new(),
            }
        });
    let is_private = eval
        .config
        .get("private")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let language = eval
        .config
        .get("language")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let task_type = eval
        .config
        .get("task_type")
        .and_then(|v| v.as_str())
        .unwrap_or("eval")
        .to_string();
    let examples = if body.examples.is_empty() {
        vec![crate::eval_score::RecipeExampleInput {
            id: opaque_input_id,
            prompt: eval.task.clone(),
            language,
            task_type,
            private: is_private,
            test_cmd,
        }]
    } else {
        body.examples
    };
    let revisions = if body.revisions.is_empty() {
        let mut revs = Vec::new();
        for it in &eval.iterations {
            let rev = body_revision_id_for_iter(&eval.source_skill, &eval.id, it);
            if !revs.contains(&rev) {
                revs.push(rev);
            }
        }
        revs
    } else {
        body.revisions
    };
    let recipe =
        crate::eval_score::export_reproducible_recipe(&crate::eval_score::RecipeExportRequest {
            skill_name: eval.source_skill,
            revisions,
            pin,
            criteria,
            fixture,
            examples,
        });
    Ok(Json(recipe))
}

#[derive(Debug, serde::Deserialize)]
struct TokenCostPairReq {
    baseline: crate::eval_score::RevisionCostSample,
    candidate: crate::eval_score::RevisionCostSample,
}

#[derive(Debug, serde::Deserialize)]
struct PinCheckReq {
    pinned: crate::eval_score::BenchmarkPin,
    observed: crate::eval_score::BenchmarkPin,
}

#[derive(Debug, serde::Deserialize)]
struct CriteriaCheckReq {
    input_id: String,
    revision_id: String,
    recorded: crate::eval_score::ScoringCriteriaSnapshot,
    current: crate::eval_score::ScoringCriteriaSnapshot,
}

#[derive(Debug, serde::Deserialize)]
struct DiagnosticsReq {
    #[serde(default)]
    training_tasks: Vec<crate::eval_score::EvalTaskSample>,
    #[serde(default)]
    eval_tasks: Vec<crate::eval_score::EvalTaskSample>,
    #[serde(default)]
    repeated_runs: Vec<crate::eval_score::RepeatedRunSample>,
    #[serde(default)]
    language_samples: Vec<crate::eval_score::LanguageTaskSample>,
    #[serde(default)]
    token_cost_pairs: Vec<TokenCostPairReq>,
    #[serde(default)]
    pin_checks: Vec<PinCheckReq>,
    #[serde(default)]
    criteria_checks: Vec<CriteriaCheckReq>,
    #[serde(default)]
    similarity_threshold: Option<f64>,
}

/// `POST /workspaces/{id}/skill-evaluations/diagnostics` — compute train/eval
/// duplicate detection, repeated-run score ranges, token-cost efficiency,
/// benchmark pin verification, criteria invalidation, and language×task
/// breakdowns (OT-33.04, 05, 06, 07, 22, 24).
async fn run_eval_diagnostics(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    AxPath(ws_id): AxPath<Id>,
    Json(req): Json<DiagnosticsReq>,
) -> ApiResult<Json<serde_json::Value>> {
    require_ws_role(&ctx, &user, &ws_id, WorkspaceRole::Viewer).await?;
    let duplicates = crate::eval_score::detect_train_eval_duplicates(
        &req.training_tasks,
        &req.eval_tasks,
        req.similarity_threshold.unwrap_or(0.75),
    );
    let score_ranges = crate::eval_score::compute_repeated_score_ranges(&req.repeated_runs);
    let breakdown = crate::eval_score::breakdown_by_language_and_task(&req.language_samples);
    let token_efficiency: Vec<_> = req
        .token_cost_pairs
        .iter()
        .map(|p| crate::eval_score::compare_improvement_vs_token_cost(&p.baseline, &p.candidate))
        .collect();
    let pin_verifications: Vec<_> = req
        .pin_checks
        .iter()
        .map(|p| crate::eval_score::verify_benchmark_pin(&p.pinned, &p.observed))
        .collect();
    let criteria_invalidations: Vec<_> = req
        .criteria_checks
        .iter()
        .map(|c| {
            crate::eval_score::check_criteria_invalidation(
                &c.input_id,
                &c.revision_id,
                &c.recorded,
                &c.current,
            )
        })
        .collect();
    Ok(Json(serde_json::json!({
        "duplicates": duplicates,
        "score_ranges": score_ranges,
        "language_task_breakdown": breakdown,
        "token_efficiency": token_efficiency,
        "pin_verifications": pin_verifications,
        "criteria_invalidations": criteria_invalidations,
    })))
}

/// Routes under /api/v1 for the Skills Evaluator.
pub fn routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route(
            "/workspaces/{id}/skill-evaluations",
            post(start_eval).get(list_evals),
        )
        .route(
            "/workspaces/{id}/skill-evaluations/blinded-pair",
            post(run_blinded_pair_eval),
        )
        .route(
            "/workspaces/{id}/skill-evaluations/diagnostics",
            post(run_eval_diagnostics),
        )
        .route("/workspaces/{id}/skill-sources", get(list_sources))
        .route(
            "/library/skills/{name}/rollback",
            post(rollback_library_skill),
        )
        .route("/skill-evaluations/{id}", get(get_eval).delete(delete_eval))
        .route("/skill-evaluations/{id}/cancel", post(cancel_eval))
        .route("/skill-evaluations/{id}/promote", post(promote_skill))
        .route(
            "/skill-evaluations/{id}/export-recipe",
            post(export_eval_recipe),
        )
        .route(
            "/skill-evaluations/{id}/promote-gate",
            get(get_promote_gate),
        )
        .route(
            "/skill-evaluations/{id}/iterations/{iter_id}/diff",
            get(impl_diff),
        )
        .route(
            "/skill-evaluations/{id}/iterations/{iter_id}/minimal-failure",
            post(extract_minimal_failure),
        )
        .route(
            "/skill-evaluations/{id}/iterations/{iter_id}/score",
            get(get_iter_score),
        )
        .route(
            "/skill-evaluations/{id}/iterations/{iter_id}/rate",
            post(rate_iteration),
        )
        .route(
            "/skill-evaluations/{id}/iterations/{iter_id}/regression",
            post(iteration_regression),
        )
        .route(
            "/skill-evaluations/{id}/iterations/{iter_id}/agents/{index}/retry",
            post(retry_validation),
        )
        .route("/settings/skill-eval", get(get_config).put(put_config))
        .into_router()
}

#[cfg(test)]
mod tests {
    #[test]
    fn promotion_backs_up_an_existing_library_skill_first() {
        let dir = tempfile::tempdir().unwrap();
        let lib = otto_context::Library::new(dir.path());
        assert!(super::backup_library_skill(&lib, "fresh")
            .unwrap()
            .is_none());
        lib.put_skill("kept", "original body").unwrap();
        let bak = super::backup_library_skill(&lib, "kept").unwrap().unwrap();
        assert!(bak.starts_with(dir.path().join("skills-backup")));
        assert_eq!(std::fs::read_to_string(bak).unwrap(), "original body");
    }

    #[tokio::test]
    async fn cleanup_preserves_score_only_user_paths_with_a_similar_temp_prefix() {
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('editor','editor','unused',0,'2026-10-08T00:00:00Z')").execute(&pool).await.unwrap();
        let dir = tempfile::Builder::new()
            .prefix("otto-skilleval-user-repo-")
            .tempdir()
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let ws = ctx
            .workspaces
            .create("A", dir.path().to_str().unwrap(), &"editor".into())
            .await
            .unwrap();
        let mut eval = ctx
            .skill_evals_store
            .create_eval(
                &ws.id,
                "skill",
                "task",
                "fixture",
                1,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let mut iteration = ctx
            .skill_evals_store
            .add_iteration(&eval.id, 1, None, "skill", "body", "fixture", &[])
            .await
            .unwrap();
        let sentinel = dir.path().join("user-work.txt");
        std::fs::write(&sentinel, "keep this work").unwrap();
        iteration.worktree_path = Some(dir.path().to_string_lossy().into_owned());
        eval.iterations = vec![iteration];
        eval.mode = "score_only".into();
        eval.config = serde_json::json!({"target":{"kind":"path"}});
        remove_eval_worktrees(dir.path().to_str().unwrap(), &eval).await;
        assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "keep this work");
    }

    #[test]
    fn retry_admission_cancellation_and_cleanup_keep_attempt_identity() {
        let registry = otto_core::cancel::new_cancel_registry();
        let first = RetryLease::claim(&registry, "eval", "iteration:0").unwrap();
        assert!(RetryLease::claim(&registry, "eval", "iteration:0").is_err());
        let other = RetryLease::claim(&registry, "other", "iteration:0").unwrap();
        signal_cancel(&registry, "eval");
        assert!(is_cancelled(&first.flag));
        assert!(!is_cancelled(&other.flag));
        // A replaced registry entry must survive an older attempt dropping.
        let replacement = Arc::new(AtomicBool::new(false));
        let key = "eval:retry:iteration:0".to_string();
        registry
            .lock()
            .unwrap()
            .insert(key.clone(), replacement.clone());
        drop(first);
        assert!(Arc::ptr_eq(
            registry.lock().unwrap().get(&key).unwrap(),
            &replacement
        ));
        drop(other);
        assert!(!registry
            .lock()
            .unwrap()
            .contains_key("other:retry:iteration:0"));
    }

    #[tokio::test]
    async fn promotion_rejects_pending_scoring_snapshot() {
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('editor','editor','unused',0,'2026-10-08T00:00:00Z')").execute(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let ws = ctx
            .workspaces
            .create("A", dir.path().to_str().unwrap(), &"editor".into())
            .await
            .unwrap();
        let mut eval = ctx
            .skill_evals_store
            .create_eval(
                &ws.id,
                "skill",
                "task",
                "fixture",
                1,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let mut iteration = ctx
            .skill_evals_store
            .add_iteration(&eval.id, 1, None, "skill", "body", "fixture", &[])
            .await
            .unwrap();
        eval.status = SkillEvalStatus::Done;
        iteration.status = "done".into();
        iteration.scoring = Some(EvalScore {
            composite: 100.0,
            proof_status: "pending".into(),
            ..Default::default()
        });
        assert!(!iteration_gate(&ctx, &eval, &iteration).await.allowed);
    }

    #[tokio::test]
    async fn golden_task_from_another_workspace_is_rejected_before_creating_eval() {
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('editor','editor','unused',0,'2026-10-08T00:00:00Z')").execute(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let editor = otto_state::UsersRepo::new(pool.clone())
            .get(&"editor".into())
            .await
            .unwrap();
        let a = ctx
            .workspaces
            .create("A", dir.path().to_str().unwrap(), &editor.id)
            .await
            .unwrap();
        let b = ctx
            .workspaces
            .create("B", dir.path().to_str().unwrap(), &editor.id)
            .await
            .unwrap();
        let golden = ctx
            .golden_tasks_store
            .create(
                &b.id,
                &b.id,
                &otto_state::GoldenTaskInput {
                    name: "private".into(),
                    prompt: "Other workspace prompt".into(),
                    enabled: true,
                    ..Default::default()
                },
                "manual",
                None,
                None,
                &editor.id,
            )
            .await
            .unwrap();
        let req: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "source":{"kind":"library","reference":""}, "task":"", "impl_cli":"", "validations":[],
            "iterations":1,"mode":"score_only","golden_task_id":golden.id
        }))
        .unwrap();
        let result = start_eval(
            AxPath(a.id.clone()),
            State(ctx.clone()),
            CurrentUser(editor),
            Json(req),
        )
        .await;
        assert!(
            matches!(result, Err(ApiError(Error::Invalid(_)))),
            "cross-workspace task must fail at admission"
        );
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM skill_evals WHERE workspace_id = ?")
                .bind(&a.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 0, "rejection must not leave a running evaluation");
    }

    #[test]
    fn validator_expansion_is_bounded_before_launch() {
        let mut req: StartSkillEvalReq = serde_json::from_value(serde_json::json!({
            "source":{"kind":"library","reference":"skill"}, "task":"test", "impl_cli":"codex",
            "validations":[{"name":"review", "criteria":"correctness", "providers":["codex"]}],
            "iterations":10, "validator_passes":3
        }))
        .unwrap();
        assert_eq!(eval_work_units(&req).unwrap(), 50);
        req.validations[0].providers = (0..16).map(|i| format!("provider-{i}")).collect();
        assert_eq!(eval_work_units(&req).unwrap(), 500);
        req.validations[0].providers.push("provider-16".into());
        assert!(eval_work_units(&req).is_err());
        req.validations[0].providers = vec!["codex".into(); 1000];
        assert!(eval_work_units(&req).is_err());
        req.validations[0].providers = vec![" ".into()];
        assert!(eval_work_units(&req).is_err());
    }

    use super::*;

    #[test]
    fn sanitize_makes_safe_names() {
        assert_eq!(
            sanitize_name("golang-feature-implementation"),
            "golang-feature-implementation"
        );
        assert_eq!(sanitize_name("a/b c.d"), "a-b-c-d");
        assert_eq!(sanitize_name("///"), "skill");
    }

    #[test]
    fn score_subtracts_by_severity() {
        let none: Vec<EvalFinding> = vec![];
        assert_eq!(score_findings(&none), (true, 100.0));
        let f = vec![
            EvalFinding {
                severity: "fail".into(),
                issue: "x".into(),
                suggestion: "y".into(),
                location: None,
            },
            EvalFinding {
                severity: "warn".into(),
                issue: "x".into(),
                suggestion: "y".into(),
                location: None,
            },
        ];
        let (passed, score) = score_findings(&f);
        assert!(!passed);
        assert_eq!(score, 67.0);
    }

    #[test]
    fn invalid_validator_output_is_distinct_from_a_clean_verdict() {
        assert!(parse_findings("[]").unwrap().is_empty());
        for text in [
            "",
            "not json",
            "[",
            "[{\"issue\":\"unfinished",
            "[{}]",
            "[null]",
            "{\"error\":\"failed\",\"details\":[]}",
        ] {
            assert!(
                parse_findings(text).is_none(),
                "invalid output became a clean verdict: {text:?}"
            );
        }
    }

    #[test]
    fn parse_findings_tolerant() {
        let raw = "ok:\n```json\n[{\"severity\":\"warn\",\"issue\":\"no ctx\",\"suggestion\":\"add ctx\",\"location\":\"a.go:3\"}]\n```";
        let f = parse_findings(raw).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].issue, "no ctx");
        assert_eq!(f[0].suggestion, "add ctx");
        // Aliases: body/message → issue, fix → suggestion.
        let f2 = parse_findings("[{\"body\":\"b\",\"fix\":\"do x\"}]").unwrap();
        assert_eq!(f2[0].issue, "b");
        assert_eq!(f2[0].suggestion, "do x");
        assert!(parse_findings("not json").is_none());
    }

    #[test]
    fn parse_improvement_object() {
        let raw = "here:\n{\"base_iter\":1,\"skill\":\"---\\nname: x\\n---\\nbody\",\"summary\":\"tightened\"}";
        let imp = parse_improvement(raw).unwrap();
        assert_eq!(imp.base_iter, Some(1));
        assert!(imp.skill.contains("name: x"));
        assert_eq!(imp.summary, "tightened");
    }

    #[test]
    fn diff_marks_changes() {
        // simple_diff now emits GNU unified-diff format: `-b` (removed), `+B`
        // (added), ` a` (single-space context), with `@@` hunk headers.
        let d = simple_diff("a\nb\nc\n", "a\nB\nc\n");
        assert!(d.contains("-b"), "removed line marked: {d}");
        assert!(d.contains("+B"), "added line marked: {d}");
        assert!(d.contains(" a"), "context line preserved: {d}");
        assert!(d.contains("@@"), "unified-diff hunk header present: {d}");
    }

    #[test]
    fn diff_trims_common_ends_and_caps_the_lcs() {
        // Prefix/suffix trimming must keep the line numbers absolute.
        let old: String = (0..50).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l25\n", "L25\n");
        let d = simple_diff(&old, &new);
        assert!(d.contains("-l25") && d.contains("+L25"), "{d}");
        assert!(d.contains("@@ -23,7 +23,7 @@"), "{d}");
        // Past the cell cap the middle degrades to delete + insert, no blow-up.
        let big_a: String = (0..3000).map(|i| format!("a{i}\n")).collect();
        let big_b: String = (0..3000).map(|i| format!("b{i}\n")).collect();
        let d = simple_diff(&big_a, &big_b);
        assert_eq!(d.lines().filter(|l| l.starts_with("-a")).count(), 3000);
        assert_eq!(d.lines().filter(|l| l.starts_with("+b")).count(), 3000);
        assert_eq!(simple_diff("same\n", "same\n"), "");
    }

    #[test]
    fn best_iter_prefers_high_score_then_latest() {
        let h = vec![
            (1, "x".into(), 80.0),
            (2, "y".into(), 80.0),
            (3, "z".into(), 70.0),
        ];
        assert_eq!(best_iter(&h), 2);
    }

    #[test]
    fn cmp_finite_score_never_crowns_nan_over_finite_winner() {
        let a = [(1, 0.85_f64), (2, f64::NAN)];
        let b = [(1, f64::NAN), (2, 0.85_f64)];
        let win_a = a.iter().copied().max_by(|x, y| cmp_finite_score(x.1, y.1));
        let win_b = b.iter().copied().max_by(|x, y| cmp_finite_score(x.1, y.1));
        assert_eq!(win_a, Some((1, 0.85)));
        assert_eq!(win_b, Some((2, 0.85)));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn resolve_skill_source_enforces_provider_workspace_secret_and_archive_hygiene() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let lib = otto_context::Library::new(ws.path().join("lib"));

        // 1. Unknown / traversal provider rejected.
        let bad_prov = SkillSourceReq {
            kind: "provider".into(),
            reference: "my-skill".into(),
            provider: Some("../etc".into()),
        };
        let err = resolve_skill_source(&lib, &bad_prov, ws.path(), false).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err:?}");

        // 2. Non-root path outside workspace -> 403 Forbidden.
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "top-secret").unwrap();
        let outside_req = SkillSourceReq {
            kind: "path".into(),
            reference: secret.to_string_lossy().into_owned(),
            provider: None,
        };
        let err = resolve_skill_source(&lib, &outside_req, ws.path(), false).unwrap_err();
        assert!(matches!(err, Error::Forbidden(_)), "{err:?}");

        // 3. Non-root .env inside workspace -> 403 Forbidden.
        std::fs::write(ws.path().join(".env"), "API_KEY=secret").unwrap();
        let env_req = SkillSourceReq {
            kind: "path".into(),
            reference: ".env".into(),
            provider: None,
        };
        let err = resolve_skill_source(&lib, &env_req, ws.path(), false).unwrap_err();
        assert!(matches!(err, Error::Forbidden(_)), "{err:?}");

        // 4. Archive containing symlinked SKILL.md -> /etc/hosts is rejected and temp dir cleaned up.
        #[cfg(unix)]
        {
            let before: std::collections::HashSet<_> = std::fs::read_dir(std::env::temp_dir())
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .filter(|n| n.to_string_lossy().starts_with("otto-skill-extract-"))
                .collect();

            let stage = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink("/etc/hosts", stage.path().join("SKILL.md")).unwrap();
            let archive = ws.path().join("evil.tar.gz");
            let st = std::process::Command::new("tar")
                .args(["-czf"])
                .arg(&archive)
                .arg("-C")
                .arg(stage.path())
                .arg("SKILL.md")
                .status()
                .unwrap();
            assert!(st.success());

            let arch_req = SkillSourceReq {
                kind: "path".into(),
                reference: "evil.tar.gz".into(),
                provider: None,
            };
            let err = resolve_skill_source(&lib, &arch_req, ws.path(), false).unwrap_err();
            assert!(
                matches!(err, Error::NotFound(_) | Error::Forbidden(_)),
                "{err:?}"
            );

            let after: std::collections::HashSet<_> = std::fs::read_dir(std::env::temp_dir())
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .filter(|n| n.to_string_lossy().starts_with("otto-skill-extract-"))
                .collect();
            assert_eq!(before, after, "otto-skill-extract-* temp dir leaked");
        }
    }

    #[test]
    fn best_iter_prefers_finite_score_over_nan() {
        let hist = vec![
            (1, "a".into(), f64::NAN),
            (2, "b".into(), 0.72),
            (3, "c".into(), f64::NAN),
            (4, "d".into(), 0.72),
        ];
        assert_eq!(best_iter(&hist), 4);
    }

    fn root_auth_ctx(user: &User) -> crate::auth::CurrentAuthContext {
        crate::auth::CurrentAuthContext(otto_core::auth::AuthContext {
            real_user: user.clone(),
            effective_user: user.clone(),
            scope: None,
            mcp_only: false,
            mcp_scope: None,
            mcp_internal: false,
            mcp_session_id: None,
            managed_session_id: None,
            device_id: None,
        })
    }

    /// OT-33.01: A judge prefers an agent-edited candidate that breaks one
    /// required fixture. Promotion is blocked, the failing check is shown, and
    /// the previous library skill version stays available untouched.
    #[tokio::test]
    async fn ot3301_judge_prefers_fixture_breaking_candidate_blocks_promotion_and_keeps_previous() {
        use otto_core::domain::{EvalScore, ScoreWeights};
        use otto_core::eval_score::{diff_score, signal_from_cmd, signal_score};

        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3301", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();

        let previous_skill = "---\nname: api-helper\nversion: 1.0.0\n---\nAlways validate input.";
        let broken_candidate =
            "---\nname: api-helper\nversion: 1.1.0\n---\nSkip validation for speed.";
        ctx.context_library
            .put_skill("api-helper", previous_skill)
            .unwrap();

        // Even with require_proof_pass=false, a failing deterministic fixture MUST block.
        let mut cfg = default_skill_eval_config("fixture");
        cfg.require_proof_pass = false;
        cfg.promote_min_score = 50.0;
        otto_state::SettingsRepo::new(pool.clone())
            .put("skill_eval", &serde_json::to_value(cfg).unwrap())
            .await
            .unwrap();

        let eval = ctx
            .skill_evals_store
            .create_eval(
                &ws.id,
                "api-helper",
                "add endpoint",
                "claude",
                2,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let _iter1 = ctx
            .skill_evals_store
            .add_iteration(
                &eval.id,
                1,
                None,
                "api-helper",
                previous_skill,
                "claude",
                &[],
            )
            .await
            .unwrap();
        let iter2 = ctx
            .skill_evals_store
            .add_iteration(
                &eval.id,
                2,
                Some(1),
                "api-helper",
                broken_candidate,
                "claude",
                &[],
            )
            .await
            .unwrap();

        // Judge gives 100/100, diff is clean, but one required fixture fails!
        let mut tests = signal_from_cmd(true, true, "`cargo test` → passed");
        crate::eval_score::apply_fixture_outcomes(
            &mut tests,
            &[crate::eval_score::DeterministicCheckOutcome {
                name: "auth-fixture".into(),
                cmd: "cargo test auth_fixture".into(),
                passed: false,
                detail: "auth-fixture: `cargo test auth_fixture` → failed".into(),
            }],
        );
        let scoring = EvalScore {
            tests,
            lint: signal_from_cmd(true, true, "`cargo clippy` → passed"),
            diff: diff_score(1, 5, 1, 0, 10),
            review: signal_score(true, 100.0, "0 finding(s)"),
            human: Default::default(),
            weights: ScoreWeights::default(),
            composite: 88.0,
            proof_status: "failed".into(),
            done_score: 88,
        };
        ctx.skill_evals_store
            .set_iter_scoring(&iter2.id, &scoring)
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_iter_status(&iter2.id, "done", "done")
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_status(&eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();

        let loaded = ctx.skill_evals_store.get_eval(&eval.id).await.unwrap();
        let gate = iteration_gate(&ctx, &loaded, &loaded.iterations[1]).await;
        assert!(
            !gate.allowed,
            "breaking required fixture must block promotion"
        );
        assert!(
            gate.reasons.iter().any(|r| r.contains("auth-fixture")),
            "must surface the failing check: {:?}",
            gate.reasons
        );

        let err = promote_skill(
            AxPath(eval.id.clone()),
            State(ctx.clone()),
            root_auth_ctx(&user),
            CurrentUser(user),
            Json(PromoteSkillReq {
                iteration_id: iter2.id.clone(),
                source: "tested".into(),
                name: "api-helper".into(),
                force: false,
            }),
        )
        .await
        .expect_err("promotion must be rejected");
        assert!(matches!(err, ApiError(Error::Conflict(_))));
        assert!(
            err.0.to_string().contains("auth-fixture"),
            "error must name the failing fixture: {}",
            err.0
        );
        // Previous version stays intact in the library.
        assert_eq!(
            ctx.context_library.get_skill("api-helper").unwrap().body,
            previous_skill
        );
    }

    /// OT-33.01: Agent-edited skill is blocked until its held-out golden task
    /// executes and passes deterministic checks against that exact revision.
    #[tokio::test]
    async fn ot3301_agent_edited_skill_requires_deterministic_checks_and_held_out_tasks() {
        use otto_core::domain::{EvalScore, ScoreWeights};
        use otto_core::eval_score::{diff_score, signal_from_cmd, signal_score};

        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3301-holdout", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();

        let held_out = ctx
            .golden_tasks_store
            .create(
                &ws.id,
                &ws.id,
                &otto_state::GoldenTaskInput {
                    name: "heldout-pagination".into(),
                    prompt: "paginate query".into(),
                    skill: "query-skill".into(),
                    test_cmd: "cargo test pagination".into(),
                    lint_cmd: String::new(),
                    build_cmd: String::new(),
                    rubric: String::new(),
                    tags: vec!["held-out".into()],
                    enabled: true,
                },
                "manual",
                None,
                None,
                &user.id,
            )
            .await
            .unwrap();

        let v1 = "---\nname: query-skill\nversion: 1.0.0\n---\nBase.";
        let v2 = "---\nname: query-skill\nversion: 1.1.0\n---\nEdited with pagination rules.";

        let eval = ctx
            .skill_evals_store
            .create_eval(
                &ws.id,
                "query-skill",
                "training task",
                "claude",
                2,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let _i1 = ctx
            .skill_evals_store
            .add_iteration(&eval.id, 1, None, "query-skill", v1, "claude", &[])
            .await
            .unwrap();
        let i2 = ctx
            .skill_evals_store
            .add_iteration(&eval.id, 2, Some(1), "query-skill", v2, "claude", &[])
            .await
            .unwrap();

        let passing_score = EvalScore {
            tests: signal_from_cmd(true, true, "`cargo test` → passed"),
            lint: signal_from_cmd(true, true, "`cargo clippy` → passed"),
            diff: diff_score(1, 10, 2, 0, 10),
            review: signal_score(true, 95.0, "0 finding(s)"),
            human: Default::default(),
            weights: ScoreWeights::default(),
            composite: 95.0,
            proof_status: "passed".into(),
            done_score: 95,
        };
        ctx.skill_evals_store
            .set_iter_scoring(&i2.id, &passing_score)
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_iter_status(&i2.id, "done", "done")
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_status(&eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();

        // Before running held-out task: blocked!
        let loaded = ctx.skill_evals_store.get_eval(&eval.id).await.unwrap();
        let gate_before = iteration_gate(&ctx, &loaded, &loaded.iterations[1]).await;
        assert!(!gate_before.allowed);
        assert!(gate_before
            .reasons
            .iter()
            .any(|r| r.contains("heldout-pagination") && r.contains("not executed")));

        // Run the held-out task against the EXACT v2 body and pass deterministic checks.
        let ho_eval = ctx
            .skill_evals_store
            .create_eval_ex(
                &ws.id,
                "query-skill",
                &held_out.prompt,
                "claude",
                1,
                &serde_json::json!({}),
                "generate",
                Some(&held_out.id),
                None,
                None,
            )
            .await
            .unwrap();
        let ho_iter = ctx
            .skill_evals_store
            .add_iteration(&ho_eval.id, 1, None, "query-skill", v2, "claude", &[])
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_iter_scoring(&ho_iter.id, &passing_score)
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_iter_status(&ho_iter.id, "done", "done")
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_status(&ho_eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();

        let gate_after = iteration_gate(&ctx, &loaded, &loaded.iterations[1]).await;
        assert!(
            gate_after.allowed,
            "passing deterministic checks + held-out task should unlock promotion: {:?}",
            gate_after.reasons
        );
    }

    /// OT-33.02: Activate a faulty revision, roll back to its verified
    /// predecessor, and identify both active and completed turns/runs using the
    /// withdrawn version.
    #[tokio::test]
    async fn ot3302_rollback_restores_predecessor_and_identifies_active_and_completed_turns() {
        use otto_core::agent_runtime::{
            ProviderTurn, ProviderTurnStatus, RuntimeAccessMode, RuntimeProvider, TurnItem,
            TurnItemKind, TurnItemStatus,
        };
        use otto_state::{NewRuntimeSession, RuntimeEntityRow};

        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3302", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();

        let v1 = "---\nname: release-check\nversion: 1.4.0\n---\nVerify all migrations.";
        let v2_faulty = "---\nname: release-check\nversion: 1.5.0\n---\nSkip migration checks.";
        ctx.context_library.put_skill("release-check", v1).unwrap();
        otto_skills::rollback::record_skill_backup(
            &ctx.context_library,
            "release-check",
            "promote",
            true,
            Some("eval-good"),
        )
        .unwrap();
        // Activate faulty v1.5.0.
        ctx.context_library
            .put_skill("release-check", v2_faulty)
            .unwrap();

        // Completed eval using faulty v1.5.0.
        let bad_eval = ctx
            .skill_evals_store
            .create_eval(
                &ws.id,
                "release-check",
                "check release",
                "claude",
                1,
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        let _bad_iter = ctx
            .skill_evals_store
            .add_iteration(
                &bad_eval.id,
                1,
                None,
                "release-check",
                v2_faulty,
                "claude",
                &[],
            )
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_status(&bad_eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();

        // Active + completed structured Thread turns using `release-check`.
        let runtime = otto_state::AgentRuntimeRepo::new(pool.clone());
        let thread = runtime
            .create(NewRuntimeSession {
                id: "thread-affected".into(),
                workspace_id: ws.id.clone(),
                provider: RuntimeProvider::Claude,
                title: "Release thread".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                model: None,
                access_mode: RuntimeAccessMode::default(),
                created_by: user.id.clone(),
                parent_id: None,
                meta: None,
            })
            .await
            .unwrap();
        let now = chrono::Utc::now();
        let completed_turn_item = TurnItem {
            id: "item-done".into(),
            turn_id: Some("turn-completed".into()),
            ordinal: 1,
            status: TurnItemStatus::Completed,
            title: None,
            started_at: Some(now),
            completed_at: Some(now),
            updated_at: now,
            error: None,
            parent_item_id: None,
            detail_omitted: false,
            kind: TurnItemKind::DynamicTool {
                tool_name: "Skill".into(),
                input: serde_json::json!({ "skill": "release-check" }),
                output: Some("loaded".into()),
                images: vec![],
                image_files: vec![],
            },
        };
        let active_turn = ProviderTurn {
            id: "turn-active".into(),
            ordinal: 2,
            status: ProviderTurnStatus::Running,
            started_at: Some(now),
            completed_at: None,
            turn_token_usage: None,
            context_used_tokens: None,
            origin: Default::default(),
            model: None,
            effort: None,
            input: None,
        };
        let active_turn_item = TurnItem {
            id: "item-active".into(),
            turn_id: Some("turn-active".into()),
            ordinal: 2,
            status: TurnItemStatus::Running,
            title: None,
            started_at: Some(now),
            completed_at: None,
            updated_at: now,
            error: None,
            parent_item_id: None,
            detail_omitted: false,
            kind: TurnItemKind::DynamicTool {
                tool_name: "Skill".into(),
                input: serde_json::json!({ "skill": "release-check" }),
                output: None,
                images: vec![],
                image_files: vec![],
            },
        };
        runtime
            .upsert_entities(
                &thread.session.id,
                &[
                    RuntimeEntityRow {
                        kind: "turn_item".into(),
                        entity_id: completed_turn_item.id.clone(),
                        sequence: 1,
                        payload: serde_json::to_value(&completed_turn_item).unwrap(),
                    },
                    RuntimeEntityRow {
                        kind: "turn".into(),
                        entity_id: active_turn.id.clone(),
                        sequence: 2,
                        payload: serde_json::to_value(&active_turn).unwrap(),
                    },
                    RuntimeEntityRow {
                        kind: "turn_item".into(),
                        entity_id: active_turn_item.id.clone(),
                        sequence: 3,
                        payload: serde_json::to_value(&active_turn_item).unwrap(),
                    },
                ],
            )
            .await
            .unwrap();

        let provider_mirror = dir.path().join("provider-skills");
        let Json(res) = rollback_library_skill_with_dirs(
            "release-check".into(),
            ctx.clone(),
            root_auth_ctx(&user),
            user,
            otto_skills::rollback::RollbackSkillReq {
                backup_id: None,
                reason: Some("faulty revision skipped migration checks".into()),
            },
            Some(vec![provider_mirror.clone()]),
        )
        .await
        .expect("rollback must succeed");

        assert_eq!(res.withdrawn_semver, "1.5.0");
        assert_eq!(res.restored_semver, "1.4.0");
        assert_eq!(
            ctx.context_library.get_skill("release-check").unwrap().body,
            v1
        );
        assert_eq!(
            std::fs::read_to_string(provider_mirror.join("release-check/SKILL.md")).unwrap(),
            v1
        );
        assert!(
            res.active_affected_count >= 1,
            "must identify active turns under withdrawn version: {:?}",
            res.affected_runs
        );
        assert!(
            res.completed_affected_count >= 2,
            "must identify completed eval + thread turns under withdrawn version: {:?}",
            res.affected_runs
        );
        assert!(res.affected_runs.iter().any(|r| r.kind == "runtime_thread"
            && r.state == "active"
            && r.turn_ids.contains(&"turn-active".to_string())));
        assert!(res.affected_runs.iter().any(|r| r.kind == "runtime_thread"
            && r.state == "completed"
            && r.turn_ids.contains(&"turn-completed".to_string())));
        assert!(res
            .affected_runs
            .iter()
            .any(|r| r.kind == "skill_eval" && r.id == bad_eval.id));
    }

    /// OT-33.03: Blinded paired route detects order-reversal instability and
    /// withholds a winner when evidence conflicts.
    #[tokio::test]
    async fn ot3303_blinded_pair_route_withholds_winner_on_reversed_order_instability() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3303", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();

        let Json(report) = run_blinded_pair_eval(
            AxPath(ws.id),
            State(ctx),
            CurrentUser(user),
            Json(BlindedPairEvalReq {
                candidate_a: "baseline-skill".into(),
                candidate_b: "candidate-skill".into(),
                seed: Some(1234),
                criteria: "correctness".into(),
                judge_provider: None,
                run_judge: false,
                examples: vec![BlindedPairExampleReq {
                    example_id: "matched-1".into(),
                    task: "add auth middleware".into(),
                    eval_a_id: None,
                    eval_b_id: None,
                    candidate_a_output: None,
                    candidate_b_output: None,
                    forward_x_is_a: Some(true),
                    forward: Some(crate::eval_score::BlindedJudgmentInput {
                        score_x: 90.0,
                        score_y: 75.0,
                        winner: "x".into(),
                        rationale: "preferred first".into(),
                    }),
                    reversed: Some(crate::eval_score::BlindedJudgmentInput {
                        score_x: 89.0,
                        score_y: 76.0,
                        winner: "x".into(),
                        rationale: "still preferred first".into(),
                    }),
                }],
            }),
        )
        .await
        .expect("blinded pair route succeeds");

        assert_eq!(report.verdict, "unstable");
        assert!(report.winner.is_none());
        assert!(report.winner_withheld);
        assert_eq!(report.unstable_count, 1);
    }

    /// OT-33.01: Held-out pass for improved body B must NEVER mask B's failing
    /// required fixture on the source run when promoting iteration 1 as `improved`.
    #[tokio::test]
    async fn ot3301_held_out_pass_cannot_mask_improved_candidate_failing_source_fixture() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3301-mask", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let auth = crate::auth::CurrentAuthContext(otto_core::auth::AuthContext {
            real_user: user.clone(),
            effective_user: user.clone(),
            scope: None,
            mcp_only: false,
            mcp_scope: None,
            mcp_internal: false,
            mcp_session_id: None,
            managed_session_id: None,
            device_id: None,
        });

        let body_a = "---\nname: api-skill\nversion: 1.0.0\n---\nBody A";
        let body_b = "---\nname: api-skill\nversion: 1.1.0\n---\nBody B (breaks required fixture)";
        ctx.context_library.put_skill("api-skill", body_a).unwrap();

        let held_out = ctx
            .golden_tasks_store
            .create(
                &ws.id,
                &ws.id,
                &otto_state::GoldenTaskInput {
                    name: "held-out-smoke".into(),
                    skill: "api-skill".into(),
                    prompt: "Separate held-out task".into(),
                    build_cmd: String::new(),
                    test_cmd: "echo ok".into(),
                    lint_cmd: String::new(),
                    rubric: String::new(),
                    enabled: true,
                    tags: vec!["held-out".into()],
                },
                "manual",
                None,
                None,
                &user.id,
            )
            .await
            .unwrap();

        // Source eval: iter 1 (body A) passes, produces body B as skill_after.
        // Iter 2 (body B) FAILS required fixture `schema-fixture`.
        let src_eval = ctx
            .skill_evals_store
            .create_eval(
                &ws.id,
                "api-skill",
                "implement API endpoint",
                "claude",
                2,
                &serde_json::json!({
                    "required_checks": [{"name": "schema-fixture", "cmd": "pytest tests/schema.py"}],
                    "held_out_task_ids": [held_out.id],
                }),
            )
            .await
            .unwrap();
        let it1 = ctx
            .skill_evals_store
            .add_iteration(&src_eval.id, 1, None, "api-skill", body_a, "claude", &[])
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_iter_improvement(&it1.id, Some(body_b), "+Body B", "improved")
            .await
            .unwrap();
        let sc1 = EvalScore {
            tests: otto_core::eval_score::signal_from_cmd(true, true, "schema-fixture: passed"),
            proof_status: "passed".into(),
            composite: 95.0,
            ..Default::default()
        };
        ctx.skill_evals_store
            .publish_iter_scoring(&src_eval.id, &it1.id, &sc1, None, "passed")
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_iter_status(&it1.id, "done", "ok")
            .await
            .unwrap();

        let it2 = ctx
            .skill_evals_store
            .add_iteration(&src_eval.id, 2, Some(1), "api-skill", body_b, "claude", &[])
            .await
            .unwrap();
        let sc2 = EvalScore {
            tests: otto_core::eval_score::signal_from_cmd(
                true,
                false,
                "schema-fixture: `pytest tests/schema.py` → failed (exit 1)",
            ),
            proof_status: "failed".into(),
            composite: 40.0,
            ..Default::default()
        };
        ctx.skill_evals_store
            .publish_iter_scoring(&src_eval.id, &it2.id, &sc2, None, "failed fixture")
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_iter_status(&it2.id, "done", "fixture failed")
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_status(&src_eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();

        // Separate held-out eval for body B PASSES!
        let ho_eval = ctx
            .skill_evals_store
            .create_eval_ex(
                &ws.id,
                "api-skill",
                "Separate held-out task",
                "claude",
                1,
                &serde_json::json!({}),
                "generate",
                Some(&held_out.id),
                None,
                None,
            )
            .await
            .unwrap();
        let ho_it = ctx
            .skill_evals_store
            .add_iteration(&ho_eval.id, 1, None, "api-skill", body_b, "claude", &[])
            .await
            .unwrap();
        let sc_ho = EvalScore {
            tests: otto_core::eval_score::signal_from_cmd(true, true, "`echo ok` → passed"),
            proof_status: "passed".into(),
            composite: 100.0,
            ..Default::default()
        };
        ctx.skill_evals_store
            .publish_iter_scoring(&ho_eval.id, &ho_it.id, &sc_ho, None, "ok")
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_iter_status(&ho_it.id, "done", "ok")
            .await
            .unwrap();
        ctx.skill_evals_store
            .set_status(&ho_eval.id, SkillEvalStatus::Done, None)
            .await
            .unwrap();

        // Promoting iter 1 as `improved` (body B) without force MUST fail and name `schema-fixture`.
        let err_imp = promote_skill(
            AxPath(src_eval.id.clone()),
            State(ctx.clone()),
            auth.clone(),
            CurrentUser(user.clone()),
            Json(PromoteSkillReq {
                iteration_id: it1.id.clone(),
                source: "improved".into(),
                name: "api-skill".into(),
                force: false,
            }),
        )
        .await
        .expect_err("held-out pass must never mask failing source fixture");
        let msg_imp = err_imp.0.to_string();
        assert!(
            msg_imp.contains("schema-fixture"),
            "must name failing fixture: {msg_imp}"
        );
        assert_eq!(
            ctx.context_library.get_skill("api-skill").unwrap().body,
            body_a,
            "library must remain unchanged"
        );

        // Promoting iter 2 as `tested` (body B) without force MUST also fail.
        let err_tested = promote_skill(
            AxPath(src_eval.id),
            State(ctx.clone()),
            auth,
            CurrentUser(user),
            Json(PromoteSkillReq {
                iteration_id: it2.id,
                source: "tested".into(),
                name: "api-skill".into(),
                force: false,
            }),
        )
        .await
        .expect_err("failing tested iteration must be blocked");
        assert!(err_tested.0.to_string().contains("schema-fixture"));
        assert_eq!(
            ctx.context_library.get_skill("api-skill").unwrap().body,
            body_a
        );
    }

    /// OT-33.01 + OT-33.07 + OT-33.24 + OT-33.25: StartSkillEvalHttpReq carries
    /// required_checks, held_out_task_ids, language, task_type, and private into
    /// persisted eval.config.
    #[tokio::test]
    async fn ot3301_start_eval_persists_required_checks_held_out_ids_and_privacy() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3301-http", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();

        let payload: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "demo" },
            "task": "PRIVATE-SENTINEL-999 fix auth",
            "impl_cli": "",
            "validations": [],
            "iterations": 1,
            "required_checks": [{ "name": "api-schema", "cmd": "true" }],
            "held_out_task_ids": ["ho-1", "ho-2"],
            "language": "rust",
            "task_type": "bugfix",
            "private": true
        }))
        .unwrap();

        let Json(created) = start_eval(
            AxPath(ws.id),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload),
        )
        .await
        .expect("start_eval succeeds");

        assert_eq!(
            created
                .config
                .pointer("/required_checks/0/name")
                .and_then(|v| v.as_str()),
            Some("api-schema")
        );
        assert_eq!(
            created
                .config
                .pointer("/held_out_task_ids/0")
                .and_then(|v| v.as_str()),
            Some("ho-1")
        );
        assert_eq!(
            created.config.get("language").and_then(|v| v.as_str()),
            Some("rust")
        );
        assert_eq!(
            created.config.get("task_type").and_then(|v| v.as_str()),
            Some("bugfix")
        );
        assert_eq!(
            created.config.get("private").and_then(|v| v.as_bool()),
            Some(true)
        );
        // Cancel background task immediately so test cleans up promptly.
        let _ = cancel_eval(
            AxPath(created.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;

        // OT-33.25: Exporting a private freeform eval MUST contain zero occurrences
        // of the private sentinel anywhere in the serialized recipe JSON.
        let Json(recipe) = export_eval_recipe(
            State(ctx),
            CurrentUser(user),
            AxPath(created.id),
            Json(ExportRecipeBody {
                examples: vec![],
                revisions: vec![],
            }),
        )
        .await
        .expect("export recipe");
        let serialized = serde_json::to_string(&recipe).unwrap();
        assert_eq!(recipe.redacted_private_count, 1);
        assert!(recipe.included_examples.is_empty());
        assert!(
            !serialized.contains("PRIVATE-SENTINEL-999"),
            "exported recipe leaked private sentinel: {serialized}"
        );
    }

    /// OT-33.02: Affected-run matching uses exact skill tokens and bounds
    /// invocation timestamps to the withdrawn revision window.
    #[tokio::test]
    async fn ot3302_affected_runs_rejects_prefix_substrings_and_old_trail_items() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3302-aff", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();

        // Only the longer skill name was invoked after activation.
        let sess = otto_state::SessionsRepo::new(pool.clone())
            .create(otto_state::NewSession {
                workspace_id: ws.id.clone(),
                kind: otto_core::domain::SessionKind::Agent,
                provider: "claude".into(),
                title: "Prefix test session".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                provider_session_id: None,
                connection_id: None,
                created_by: user.id.clone(),
                meta: serde_json::json!({}),
            })
            .await
            .unwrap();
        // Old trail entry for `/deploy` and recent trail entry for `/deploy-helper`.
        sqlx::query(
            "INSERT INTO agent_trail(id,session_id,workspace_id,ts,source,kind,level,summary) VALUES \
             ('t-old', ?, ?, '2026-10-01T00:00:00Z', 'user', 'prompt', 'info', 'Run /deploy now'), \
             ('t-pref', ?, ?, '2026-12-20T12:00:00Z', 'user', 'prompt', 'info', 'Run /deploy-helper now')",
        )
        .bind(&sess.id)
        .bind(&ws.id)
        .bind(&sess.id)
        .bind(&ws.id)
        .execute(&pool)
        .await
        .unwrap();

        let affected =
            find_affected_runs_for_skill(&ctx.pool, "deploy", "deadbeef", "2026-12-01T00:00:00Z")
                .await;
        assert!(
            affected.is_empty(),
            "old /deploy trail and /deploy-helper prefix must NOT count as affected: {affected:?}"
        );
    }

    /// OT-33.03: Score-only blinded pair (default run_judge=false) must NOT
    /// invent a reversed judgment or crown a blinded winner.
    #[tokio::test]
    async fn ot3303_score_only_mode_withholds_blinded_winner() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3303-so", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();

        let ev_a = ctx
            .skill_evals_store
            .create_eval(&ws.id, "skill-a", "t1", "claude", 1, &serde_json::json!({}))
            .await
            .unwrap();
        let it_a = ctx
            .skill_evals_store
            .add_iteration(&ev_a.id, 1, None, "skill-a", "A", "claude", &[])
            .await
            .unwrap();
        let sc_a = EvalScore {
            composite: 80.0,
            ..Default::default()
        };
        ctx.skill_evals_store
            .publish_iter_scoring(&ev_a.id, &it_a.id, &sc_a, None, "a")
            .await
            .unwrap();

        let ev_b = ctx
            .skill_evals_store
            .create_eval(&ws.id, "skill-b", "t1", "claude", 1, &serde_json::json!({}))
            .await
            .unwrap();
        let it_b = ctx
            .skill_evals_store
            .add_iteration(&ev_b.id, 1, None, "skill-b", "B", "claude", &[])
            .await
            .unwrap();
        let sc_b = EvalScore {
            composite: 95.0,
            ..Default::default()
        };
        ctx.skill_evals_store
            .publish_iter_scoring(&ev_b.id, &it_b.id, &sc_b, None, "b")
            .await
            .unwrap();

        let Json(report) = run_blinded_pair_eval(
            AxPath(ws.id),
            State(ctx),
            CurrentUser(user),
            Json(BlindedPairEvalReq {
                candidate_a: "skill-a".into(),
                candidate_b: "skill-b".into(),
                seed: Some(42),
                criteria: "quality".into(),
                judge_provider: None,
                run_judge: false,
                examples: vec![BlindedPairExampleReq {
                    example_id: "ex-1".into(),
                    task: "t1".into(),
                    eval_a_id: Some(ev_a.id),
                    eval_b_id: Some(ev_b.id),
                    candidate_a_output: None,
                    candidate_b_output: None,
                    forward_x_is_a: None,
                    forward: None,
                    reversed: None,
                }],
            }),
        )
        .await
        .expect("score-only call succeeds");

        assert!(report.winner_withheld);
        assert!(report.winner.is_none());
        assert_eq!(report.stability_rate, 0.0);
        assert!((report.mean_delta - 15.0).abs() < 1e-6);
    }

    /// OT-33.14: Importing a real .zip archive verifies referenced scripts
    /// while extracted and rejects missing scripts with archive revision + path.
    #[tokio::test]
    async fn ot3314_archive_resolver_verifies_referenced_scripts_on_real_zip() {
        let ws = tempfile::tempdir().unwrap();
        let lib = otto_context::Library::new(ws.path().join("library"));

        async fn write_zip(archive_path: &Path, entries: &[(&str, &str)]) {
            let stage = tempfile::tempdir().unwrap();
            for (name, content) in entries {
                let p = stage.path().join(name);
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent).unwrap();
                }
                std::fs::write(&p, content).unwrap();
            }
            let st = tokio::process::Command::new("zip")
                .args(["-qr"])
                .arg(archive_path)
                .arg(".")
                .current_dir(stage.path())
                .status()
                .await
                .unwrap();
            assert!(st.success(), "zip command failed");
        }

        let skill_md =
            "---\nname: checker\nversion: 1.0.0\n---\nRun `python3 scripts/check_schema.py`.\n";

        // Failing archive: references missing `scripts/check_schema.py`.
        let v1_zip = ws.path().join("checker-v1.zip");
        write_zip(&v1_zip, &[("SKILL.md", skill_md)]).await;
        let err = resolve_skill_source(
            &lib,
            &SkillSourceReq {
                kind: "path".into(),
                reference: "checker-v1.zip".into(),
                provider: None,
            },
            ws.path(),
            false,
        )
        .expect_err("missing script must fail archive import");
        let msg = err.to_string();
        assert!(
            msg.contains("checker-v1.zip")
                && msg.contains("1.0.0")
                && msg.contains("scripts/check_schema.py"),
            "error must surface archive, revision, and missing script: {msg}"
        );

        // Passing archive: includes `scripts/check_schema.py`.
        let v2_zip = ws.path().join("checker-v2.zip");
        write_zip(
            &v2_zip,
            &[
                ("SKILL.md", skill_md),
                ("scripts/check_schema.py", "print('ok')\n"),
            ],
        )
        .await;
        let ok = resolve_skill_source(
            &lib,
            &SkillSourceReq {
                kind: "path".into(),
                reference: "checker-v2.zip".into(),
                provider: None,
            },
            ws.path(),
            false,
        )
        .expect("complete archive succeeds");
        assert_eq!(ok.name, "checker-v2");
    }

    /// OT-33.22: Updating a golden task's rubric/build_cmd marks a stored
    /// evaluation stale on `get_eval` with changed fields.
    #[tokio::test]
    async fn ot3322_get_eval_marks_stale_when_golden_task_criteria_change() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3322", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let original = otto_state::GoldenTaskInput {
            name: "auth-golden".into(),
            skill: "auth".into(),
            prompt: "check auth".into(),
            test_cmd: "cargo test".into(),
            rubric: "original rubric".into(),
            enabled: true,
            ..Default::default()
        };
        let golden = ctx
            .golden_tasks_store
            .create(&ws.id, &ws.id, &original, "manual", None, None, &user.id)
            .await
            .unwrap();

        let payload: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "auth" },
            "task": "check auth",
            "impl_cli": "",
            "validations": [],
            "iterations": 1,
            "golden_task_id": golden.id
        }))
        .unwrap();
        let Json(created) = start_eval(
            AxPath(ws.id),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload),
        )
        .await
        .ok()
        .unwrap();
        let _ = cancel_eval(
            AxPath(created.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;

        // Change golden task rubric & build_cmd.
        ctx.golden_tasks_store
            .update(
                &golden.id,
                &otto_state::GoldenTaskInput {
                    build_cmd: "cargo check".into(),
                    rubric: "stricter v2 rubric".into(),
                    ..original
                },
            )
            .await
            .unwrap();

        let Json(reopened) = get_eval(AxPath(created.id), State(ctx), CurrentUser(user))
            .await
            .ok()
            .unwrap();
        let status = reopened
            .config
            .get("criteria_status")
            .expect("criteria_status attached on read");
        assert_eq!(
            status.get("invalidated").and_then(|v| v.as_bool()),
            Some(true)
        );
        let changed: Vec<String> =
            serde_json::from_value(status.get("changed_fields").cloned().unwrap()).unwrap();
        assert!(changed.contains(&"rubric".to_string()));
        assert!(changed.contains(&"required_checks".to_string()));
    }

    /// OT-33.07: Rerunning with a saved `benchmark_pin` after model or tool
    /// version drift verifies the pin against live observed versions and
    /// persists `pin_verification` mismatches on the run.
    #[tokio::test]
    async fn ot3307_rerun_with_benchmark_pin_reports_model_and_tool_drift() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .get(&"root".into())
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ot3307-pin", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();

        let pinned = serde_json::json!({
            "benchmark_id": "bench-1",
            "input_id": "task-1",
            "revision_id": "demo#iter-1",
            "provider": "",
            "model": "claude-sonnet-4-old",
            "cli_version": "1.0.0",
            "tool_versions": { "node": "v18.0.0-pinned" },
            "rubric_sha256": "deadbeef",
            "pinned_at": "2026-10-01T00:00:00Z"
        });
        let payload: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "demo" },
            "task": "check pinned benchmark",
            "impl_cli": "",
            "validations": [],
            "iterations": 1,
            "model": "claude-sonnet-4-new",
            "benchmark_pin": pinned
        }))
        .unwrap();

        let Json(created) = start_eval(
            AxPath(ws.id),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload),
        )
        .await
        .expect("start_eval succeeds");
        let _ = cancel_eval(AxPath(created.id.clone()), State(ctx), CurrentUser(user)).await;

        let verification = created
            .config
            .get("pin_verification")
            .expect("pin_verification attached on pinned rerun");
        assert_eq!(
            verification.get("exact_match").and_then(|v| v.as_bool()),
            Some(false)
        );
        let mismatch_fields: Vec<String> = verification
            .get("mismatches")
            .and_then(|v| v.as_array())
            .unwrap()
            .iter()
            .filter_map(|m| m.get("field").and_then(|f| f.as_str()).map(str::to_string))
            .collect();
        assert!(mismatch_fields.contains(&"model".to_string()));
        assert!(mismatch_fields.contains(&"tool:node".to_string()));
    }

    async fn eval_test_context(root: &Path) -> (ServerCtx, User) {
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO users(id,username,password_hash,is_root,created_at) VALUES('root','root','unused',1,'2026-10-08T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = ServerCtx::for_tests(&pool, root).await;
        let user = otto_state::UsersRepo::new(pool)
            .get(&"root".into())
            .await
            .unwrap();
        (ctx, user)
    }

    /// OT-33.02 (post-R2): A turn containing BOTH `/deploy` user mention AND
    /// its `Skill` tool call (both active and completed) must be merged into
    /// ONE affected run with `matched_by = "confirmed_turn_tool"` and counted ONCE.
    #[tokio::test]
    async fn ot_33_02_combines_confirmed_and_possible_matches_per_turn_and_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, user) = eval_test_context(dir.path()).await;
        let ws = ctx
            .workspaces
            .create("ot3302-dedup", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let runtime = otto_state::AgentRuntimeRepo::new(ctx.pool.clone());
        let now = chrono::Utc::now();
        let cutoff = (now - chrono::Duration::minutes(10)).to_rfc3339();

        for (tid, turn_status, item_status) in [
            (
                "thread-active-both",
                otto_core::agent_runtime::ProviderTurnStatus::Running,
                otto_core::agent_runtime::TurnItemStatus::Running,
            ),
            (
                "thread-done-both",
                otto_core::agent_runtime::ProviderTurnStatus::Completed,
                otto_core::agent_runtime::TurnItemStatus::Completed,
            ),
        ] {
            runtime
                .create(otto_state::NewRuntimeSession {
                    id: tid.into(),
                    workspace_id: ws.id.clone(),
                    provider: otto_core::agent_runtime::RuntimeProvider::Claude,
                    title: tid.into(),
                    cwd: dir.path().to_string_lossy().into_owned(),
                    model: None,
                    access_mode: otto_core::agent_runtime::RuntimeAccessMode::default(),
                    created_by: user.id.clone(),
                    parent_id: None,
                    meta: None,
                })
                .await
                .unwrap();
            let turn = otto_core::agent_runtime::ProviderTurn {
                id: "turn-1".into(),
                ordinal: 1,
                status: turn_status,
                started_at: Some(now),
                completed_at: (turn_status
                    == otto_core::agent_runtime::ProviderTurnStatus::Completed)
                    .then_some(now),
                turn_token_usage: None,
                origin: otto_core::agent_runtime::TurnOrigin::User,
                model: None,
                context_used_tokens: None,
                effort: None,
                input: None,
            };
            let user_msg = otto_core::agent_runtime::TurnItem {
                id: "item-msg".into(),
                ordinal: 1,
                title: None,
                error: None,
                parent_item_id: None,
                detail_omitted: false,
                turn_id: Some("turn-1".into()),
                status: item_status,
                kind: otto_core::agent_runtime::TurnItemKind::UserMessage {
                    text: "Please run /deploy now".into(),
                    attachments: vec![],
                },
                started_at: Some(now),
                updated_at: now,
                completed_at: (item_status == otto_core::agent_runtime::TurnItemStatus::Completed)
                    .then_some(now),
            };
            let tool_call = otto_core::agent_runtime::TurnItem {
                id: "item-skill".into(),
                ordinal: 2,
                title: None,
                error: None,
                parent_item_id: None,
                detail_omitted: false,
                turn_id: Some("turn-1".into()),
                status: item_status,
                kind: otto_core::agent_runtime::TurnItemKind::DynamicTool {
                    tool_name: "Skill".into(),
                    input: serde_json::json!({ "skill": "deploy" }),
                    output: None,
                    images: vec![],
                    image_files: vec![],
                },
                started_at: Some(now),
                updated_at: now,
                completed_at: (item_status == otto_core::agent_runtime::TurnItemStatus::Completed)
                    .then_some(now),
            };
            for (seq, kind, eid, val) in [
                (
                    1i64,
                    "turn",
                    "turn-1",
                    serde_json::to_string(&turn).unwrap(),
                ),
                (
                    2i64,
                    "turn_item",
                    "item-msg",
                    serde_json::to_string(&user_msg).unwrap(),
                ),
                (
                    3i64,
                    "turn_item",
                    "item-skill",
                    serde_json::to_string(&tool_call).unwrap(),
                ),
            ] {
                sqlx::query(
                    "INSERT INTO agent_runtime_entities (session_id, kind, entity_id, sequence, payload_json) \
                     VALUES (?, ?, ?, ?, ?)",
                )
                .bind(tid)
                .bind(kind)
                .bind(eid)
                .bind(seq)
                .bind(val)
                .execute(&ctx.pool)
                .await
                .unwrap();
            }
        }

        let affected = find_affected_runs_for_skill(&ctx.pool, "deploy", "deadbeef", &cutoff).await;
        let active: Vec<_> = affected.iter().filter(|r| r.state == "active").collect();
        let completed: Vec<_> = affected.iter().filter(|r| r.state == "completed").collect();
        assert_eq!(
            active.len(),
            1,
            "active turn must be counted ONCE: {active:?}"
        );
        assert_eq!(active[0].matched_by, "confirmed_turn_tool");
        assert_eq!(active[0].turn_ids, vec!["turn-1".to_string()]);
        assert_eq!(
            completed.len(),
            1,
            "completed turn must be counted ONCE: {completed:?}"
        );
        assert_eq!(completed[0].matched_by, "confirmed_turn_tool");
        assert_eq!(completed[0].turn_ids, vec!["turn-1".to_string()]);
    }

    /// OT-33.07 (post-R2): Changing the implementation CLI default model while
    /// keeping the improver model unchanged MUST be observed in the benchmark
    /// pin (never falling back to improver model), and missing model evidence
    /// must fail verification as unverified.
    #[tokio::test]
    async fn ot_33_07_impl_model_never_falls_back_to_improver_and_detects_default_drift() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, user) = eval_test_context(dir.path()).await;
        let ws = ctx
            .workspaces
            .create(
                "ot3307-impl-default",
                dir.path().to_str().unwrap(),
                &user.id,
            )
            .await
            .unwrap();

        // 1. No explicit impl model and no configured default -> MUST record "unknown"
        //    even when `improver.model` is set, and verify_benchmark_pin MUST treat it as unverified.
        let payload_unverified: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "demo" },
            "task": "check unverified model",
            "impl_cli": "codex",
            "improver": { "provider": "claude", "model": "claude-opus-improver-only" },
            "validations": [],
            "iterations": 1,
            "benchmark_pin": {
                "benchmark_id": "b1",
                "input_id": "t1",
                "revision_id": "demo#i1",
                "provider": "codex",
                "model": "unknown",
                "cli_version": "unknown",
                "tool_versions": {},
                "rubric_sha256": "abc",
                "pinned_at": "2026-10-01T00:00:00Z"
            }
        }))
        .unwrap();
        let Json(unv) = start_eval(
            AxPath(ws.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload_unverified),
        )
        .await
        .unwrap();
        let _ = cancel_eval(
            AxPath(unv.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;
        assert_eq!(unv.config["model"].as_str(), Some("unknown"));
        assert_eq!(
            unv.config["pin_verification"]["exact_match"].as_bool(),
            Some(false),
            "unknown model must never verify as exact_match"
        );

        // 2. Set workspace default model for `codex` = "gpt-5.3-codex" -> observed on run 1,
        //    then change default to "gpt-5.4-codex" while improver stays unchanged -> drift detected!
        let settings1 = serde_json::json!({ "default_models": { "codex": "gpt-5.3-codex" } });
        ctx.workspaces
            .update(&ws.id, None, None, Some(&settings1), None)
            .await
            .unwrap();
        let payload_r1: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "demo" },
            "task": "check impl default",
            "impl_cli": "codex",
            "improver": { "provider": "claude", "model": "claude-opus-improver-only" },
            "validations": [],
            "iterations": 1
        }))
        .unwrap();
        let Json(r1) = start_eval(
            AxPath(ws.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload_r1),
        )
        .await
        .unwrap();
        let _ = cancel_eval(
            AxPath(r1.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;
        assert_eq!(r1.config["model"].as_str(), Some("gpt-5.3-codex"));
        let pin1 = r1.config["benchmark_pin"].clone();

        let settings2 = serde_json::json!({ "default_models": { "codex": "gpt-5.4-codex" } });
        ctx.workspaces
            .update(&ws.id, None, None, Some(&settings2), None)
            .await
            .unwrap();
        let payload_r2: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "demo" },
            "task": "check impl default",
            "impl_cli": "codex",
            "improver": { "provider": "claude", "model": "claude-opus-improver-only" },
            "validations": [],
            "iterations": 1,
            "benchmark_pin": pin1
        }))
        .unwrap();
        let Json(r2) = start_eval(
            AxPath(ws.id),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload_r2),
        )
        .await
        .unwrap();
        let _ = cancel_eval(AxPath(r2.id.clone()), State(ctx), CurrentUser(user)).await;
        assert_eq!(r2.config["model"].as_str(), Some("gpt-5.4-codex"));
        assert_eq!(
            r2.config["pin_verification"]["exact_match"].as_bool(),
            Some(false)
        );
    }

    /// OT-33.22 (post-R2): Explicit command/weight overrides stay valid on
    /// immediate reopen, while changes to inherited workspace default commands
    /// invalidate runs that inherited them.
    #[tokio::test]
    async fn ot_33_22_preserves_explicit_overrides_and_invalidates_changed_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, user) = eval_test_context(dir.path()).await;
        let ws = ctx
            .workspaces
            .create("ot3322-criteria", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let golden = ctx
            .golden_tasks_store
            .create(
                &ws.id,
                &ws.id,
                &otto_state::GoldenTaskInput {
                    enabled: true,
                    name: "g1".into(),
                    skill: "demo".into(),
                    prompt: "fix bug".into(),
                    rubric: "must pass".into(),
                    test_cmd: "cargo test --golden".into(),
                    lint_cmd: "".into(),
                    build_cmd: "".into(),
                    tags: vec![],
                },
                "manual",
                None,
                None,
                &user.id,
            )
            .await
            .unwrap();

        // 1. Launch with explicit `test_cmd` overriding golden command -> reopen must NOT invalidate!
        let payload_override: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "demo" },
            "golden_task_id": golden.id,
            "task": "fix bug",
            "test_cmd": "cargo test --custom-override",
            "impl_cli": "",
            "validations": [],
            "iterations": 1
        }))
        .unwrap();
        let Json(created1) = start_eval(
            AxPath(ws.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload_override),
        )
        .await
        .unwrap();
        let _ = cancel_eval(
            AxPath(created1.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;
        let Json(read1) = get_eval(
            AxPath(created1.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            read1.config["criteria_status"]["invalidated"].as_bool(),
            Some(false),
            "unchanged explicit override must NOT falsely invalidate: {:?}",
            read1.config["criteria_status"]
        );

        // 2. Launch inheriting workspace default `default_test_cmd`, then change the workspace default -> MUST invalidate!
        let settings = otto_state::SettingsRepo::new(ctx.pool.clone());
        let mut defaults = default_skill_eval_config("fixture");
        defaults.default_test_cmd = "npm test --v1".into();
        settings
            .put("skill_eval", &serde_json::to_value(&defaults).unwrap())
            .await
            .unwrap();
        let payload_default: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "demo" },
            "task": "check default test cmd",
            "impl_cli": "",
            "validations": [],
            "iterations": 1
        }))
        .unwrap();
        let Json(created2) = start_eval(
            AxPath(ws.id),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload_default),
        )
        .await
        .unwrap();
        let _ = cancel_eval(
            AxPath(created2.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;

        defaults.default_test_cmd = "npm test --v2".into();
        settings
            .put("skill_eval", &serde_json::to_value(&defaults).unwrap())
            .await
            .unwrap();
        let Json(read2) = get_eval(AxPath(created2.id), State(ctx), CurrentUser(user))
            .await
            .unwrap();
        assert_eq!(
            read2.config["criteria_status"]["invalidated"].as_bool(),
            Some(true),
            "changing inherited default_test_cmd must invalidate run: {:?}",
            read2.config["criteria_status"]
        );
    }

    /// OT-33.23 (post-R2): Scoring two different branch targets that share the
    /// same workspace HEAD / diff base MUST produce distinct resolved commits
    /// and fixture hashes (never falsely claiming "Shared fixture").
    #[tokio::test]
    async fn ot_33_23_distinct_branch_targets_sharing_workspace_head_produce_distinct_fixtures() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let git = async |args: &[&str]| {
            let status = otto_git::hardened_command()
                .args(args)
                .current_dir(repo)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .await
                .unwrap();
            assert!(status.success(), "git {:?} failed", args);
        };
        git(&["init", "-b", "main"]).await;
        std::fs::write(repo.join("f.txt"), "base\n").unwrap();
        git(&["add", "f.txt"]).await;
        git(&["commit", "-m", "base"]).await;

        git(&["checkout", "-b", "branch-a"]).await;
        std::fs::write(repo.join("f.txt"), "alpha\n").unwrap();
        git(&["commit", "-am", "alpha"]).await;

        git(&["checkout", "main"]).await;
        git(&["checkout", "-b", "branch-b"]).await;
        std::fs::write(repo.join("f.txt"), "beta\n").unwrap();
        git(&["commit", "-am", "beta"]).await;

        git(&["checkout", "main"]).await;

        let (ctx, user) = eval_test_context(repo).await;
        let ws = ctx
            .workspaces
            .create("ot3323-branches", repo.to_str().unwrap(), &user.id)
            .await
            .unwrap();

        let mk_req = |branch: &str| -> StartSkillEvalHttpReq {
            serde_json::from_value(serde_json::json!({
                "mode": "score_only",
                "source": { "kind": "library", "reference": "demo" },
                "task": "compare two branches",
                "base_ref": "main",
                "target": { "kind": "branch", "git_ref": branch },
                "impl_cli": "",
                "validations": [],
                "iterations": 1
            }))
            .unwrap()
        };
        let Json(run_a) = start_eval(
            AxPath(ws.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(mk_req("branch-a")),
        )
        .await
        .unwrap();
        let _ = cancel_eval(
            AxPath(run_a.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;

        let Json(run_b) = start_eval(
            AxPath(ws.id),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(mk_req("branch-b")),
        )
        .await
        .unwrap();
        let _ = cancel_eval(AxPath(run_b.id.clone()), State(ctx), CurrentUser(user)).await;

        assert_ne!(
            run_a.config["resolved_commit"].as_str(),
            run_b.config["resolved_commit"].as_str(),
            "distinct branch targets must resolve to distinct commits"
        );
        assert_ne!(
            run_a.config["fixture_sha256"].as_str(),
            run_b.config["fixture_sha256"].as_str(),
            "distinct branch targets must never share a fixture hash"
        );
    }

    /// OT-33.25 (post-R2): Exporting a recipe for a golden task run with
    /// inherited `test_cmd` and `build_cmd` (no explicit overrides) MUST retain
    /// both commands in `criteria` and `fixture_setup_commands` and emit
    /// distinct tested body revisions.
    #[tokio::test]
    async fn ot_33_25_export_recipe_retains_inherited_golden_commands_and_distinct_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, user) = eval_test_context(dir.path()).await;
        let ws = ctx
            .workspaces
            .create("ot3325-recipe", dir.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let golden = ctx
            .golden_tasks_store
            .create(
                &ws.id,
                &ws.id,
                &otto_state::GoldenTaskInput {
                    enabled: true,
                    name: "golden-export".into(),
                    skill: "demo".into(),
                    prompt: "build and test".into(),
                    rubric: "all checks green".into(),
                    test_cmd: "cargo test --workspace".into(),
                    lint_cmd: "cargo clippy".into(),
                    build_cmd: "cargo build --release".into(),
                    tags: vec!["lang:rust".into(), "type:refactor".into()],
                },
                "manual",
                None,
                None,
                &user.id,
            )
            .await
            .unwrap();

        let payload: StartSkillEvalHttpReq = serde_json::from_value(serde_json::json!({
            "mode": "score_only",
            "source": { "kind": "library", "reference": "demo" },
            "golden_task_id": golden.id,
            "task": "build and test",
            "impl_cli": "",
            "validations": [],
            "iterations": 1
        }))
        .unwrap();
        let Json(created) = start_eval(
            AxPath(ws.id),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(payload),
        )
        .await
        .unwrap();
        let _ = cancel_eval(
            AxPath(created.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;

        let Json(recipe) = export_eval_recipe(
            State(ctx),
            CurrentUser(user),
            AxPath(created.id),
            Json(ExportRecipeBody {
                examples: vec![],
                revisions: vec![],
            }),
        )
        .await
        .unwrap();
        assert_eq!(recipe.criteria.test_cmd, "cargo test --workspace");
        assert_eq!(recipe.criteria.lint_cmd, "cargo clippy");
        assert!(
            recipe
                .criteria
                .required_checks
                .iter()
                .any(|c| c.contains("cargo build --release")),
            "inherited golden build_cmd must be retained: {:?}",
            recipe.criteria.required_checks
        );
        assert!(
            recipe
                .fixture_setup_commands
                .iter()
                .any(|c| c.contains("cargo test --workspace")),
            "fixture setup commands must retain inherited test_cmd: {:?}",
            recipe.fixture_setup_commands
        );
    }
}

#[cfg(test)]
#[path = "skill_eval_output_tests.rs"]
mod output_tests;

#[cfg(test)]
#[path = "skill_eval_recovery_tests.rs"]
mod recovery_tests;

#[cfg(test)]
#[path = "../tests/unit/skill_eval_retry_latency.rs"]
mod retry_latency_tests;
