//! The `check` node — "Check criteria" (goal.md §2.1): command and rule
//! criteria, one independent evaluator turn on a fresh thread for agent
//! criteria, a person's record for human ones (the step parks on the
//! criterion until `run::hold::verify`) and the optional completion review.
//! Every decision is `otto_workflows::{check_run, criteria}`.

use super::super::*;
use super::NodeCall;
use otto_workflows::check_run::{self, CheckParams};
use otto_workflows::criteria::{self, CheckOutput, Verdict};
use otto_workflows::step_util::StepNote;

pub(in crate::workflow_engine) async fn execute(
    call: NodeCall<'_>,
) -> Result<(Value, Vec<String>)> {
    let NodeCall {
        ctx,
        ws,
        user,
        node,
        input,
        env,
        scope,
        session_tx,
        log_tx,
        activity_tx,
        ..
    } = call;
    let cp = CheckParams::parse(&node.params).map_err(otto_core::Error::Invalid)?;
    let name = node_display_name(node);
    let base =
        crate::workflow_context::step_base_name(scope.step_no, name, scope.iter, scope.inner_idx);
    let (run_id, repo) = (&env.run_id, WorkflowsRepo::new(ctx.pool.clone()));
    let iteration = scope.iter.map(|i| i as u32);
    let top = node.id.split('#').next().unwrap_or(&node.id).to_string();
    let steps = input.get("_steps").cloned().unwrap_or_else(|| json!({}));
    let ictx =
        json!({"iteration": iteration, "steps": steps, "last": input, "input": env.run_input});
    otto_workflows::http::check_criteria(&cp, &ictx)?;
    // On a task of its own (a fresh stack): a check inside a loop sits deep
    // in the driver's poll stack, and its commands' frames overflowed a
    // 2 MiB worker on Resume. Dropping the step aborts the task (and so the
    // command's process group).
    let (cx, files, rid, cwd, b) = (
        ctx.clone(),
        env.files.clone(),
        run_id.to_string(),
        env.run_cwd.clone(),
        base.clone(),
    );
    let (criteria, ic) = (cp.criteria.clone(), ictx.clone());
    let task = tokio::spawn(async move {
        let at = otto_workflows::script_run::ScriptRun {
            files: &files,
            run_id: &rid,
            run_cwd: &cwd,
            step_base: &b,
        };
        check_run::decide_commands_and_rules(&super::script::Host(&cx), &at, &criteria, &ic).await
    });
    let guard = Abort(task.abort_handle());
    let decided = task
        .await
        .map_err(|e| otto_core::Error::Internal(e.to_string()))?;
    drop(guard);
    let decided = decided.map_err(otto_core::Error::Upstream)?;
    let handoff = |ext: &str| env.files.step_md_path(&base).map(|p| p.with_extension(ext));
    // One agent turn on a fresh thread — never the worker's: independence.
    let turn = async |label: &str, phase: &str, prompt: &str, h: Option<std::path::PathBuf>| {
        let mut n = node.clone();
        n.name = label.into();
        n.params = json!({"effort": cp.effort, "timeout_s": 1800, "check_phase": phase});
        if let Some(mode) = node.params.get("access_mode") {
            n.params["access_mode"] = mode.clone();
        }
        let provider = cp.provider.as_deref().unwrap_or(&env.default_provider);
        let (wf, model, cwd) = (&env.wf_name, cp.model.as_deref(), &env.run_cwd);
        let (reply, _) = Box::pin(run_node_agent(
            ctx,
            ws,
            user,
            &n,
            wf,
            run_id,
            provider,
            model,
            prompt,
            cwd,
            h.clone(),
            session_tx,
            log_tx,
            activity_tx,
        ))
        .await?;
        let text = match h {
            Some(p) => tokio::fs::read_to_string(p).await.ok(),
            None => None,
        };
        Ok::<_, otto_core::Error>((text, reply))
    };
    use otto_workflows::check_resume as cr;
    let resuming_final_review = match step_thread::peek_resume(run_id, &node.id) {
        Some((tid, _)) => ctx
            .agent_runtime
            .get(&tid)
            .await
            .ok()
            .is_some_and(|s| cr::is_completion_review_thread(s.meta.as_ref(), &s.title)),
        None => false,
    };
    let mut deferred_review_resume = None;
    let mut logs = vec![];
    let raw = if cp.needs_agent() {
        let h = handoff("output.json");
        let cached = if resuming_final_review {
            cr::load_accepted_evaluation(h.as_deref()).await
        } else {
            None
        };
        if cached.is_some() {
            cached
        } else {
            if resuming_final_review {
                deferred_review_resume = step_thread::take_resume(run_id, &node.id);
            }
            cr::clear_accepted_evaluation(h.as_deref()).await;
            let path = h
                .as_ref()
                .map_or(String::new(), |p| p.display().to_string());
            let ins = cp.instructions.as_deref();
            let prompt = criteria::evaluator_prompt(&cp.criteria, &decided, ins, &path);
            let (text, reply) =
                turn("Check criteria", cr::PHASE_CRITERIA, &prompt, h.clone()).await?;
            let ev = check_run::evaluation(text.as_deref(), &reply);
            if let Some(ref accepted) = ev {
                cr::save_accepted_evaluation(h.as_deref(), accepted).await;
            } else {
                logs.push(format!("⚠ {}", criteria::NO_VERDICT));
            }
            ev
        }
    } else {
        None
    };
    let mut records = repo.verification_records(run_id, &top).await?;
    let mut d = criteria::decide(raw.as_ref(), &cp.criteria, &decided, &records, iteration);
    let waits_on = |d: &criteria::Decision| {
        let id = d.park_on.as_ref()?;
        cp.criteria.iter().find(|c| &c.id == id).cloned()
    };
    while let Some(c) = waits_on(&d) {
        let (attention, mut rx, _parked) = check_run::park(run_id, &top, &c, iteration);
        let note = |n| {
            let _ = session_tx.send(AgentAssociation::Step(n));
        };
        note(StepNote::NeedsYou(attention));
        let Some(entry) = rx.recv().await else {
            return Err(otto_core::Error::Internal(
                "check: the wait for a person ended".into(),
            ));
        };
        note(StepNote::Human(entry.clone()));
        note(StepNote::Resumed {
            answer: None,
            by: None,
        });
        records.push(entry);
        d = criteria::decide(raw.as_ref(), &cp.criteria, &decided, &records, iteration);
    }
    let (mut eval, mut review) = (d.eval, None);
    if cp.final_review && eval.verdict == Verdict::Achieved {
        if let Some(entry) = deferred_review_resume.take() {
            step_thread::restore_resume(run_id, &node.id, entry);
        }
        let h = handoff("review.json");
        let path = h
            .as_ref()
            .map_or(String::new(), |p| p.display().to_string());
        let (text, reply) = turn(
            "Completion review",
            cr::PHASE_COMPLETION_REVIEW,
            &check_run::review_prompt(&cp, &path),
            h,
        )
        .await?;
        let (passed, r) = criteria::review_passes(&text.unwrap_or(reply));
        criteria::apply_review(&mut eval, passed, &r);
        review = Some(r);
    }
    let prev = match check_run::previous_iteration_id(&node.id) {
        Some(id) => repo
            .checkpoint(run_id, &id)
            .await
            .ok()
            .flatten()
            .and_then(|c| c.output),
        None => None,
    };
    let prev = check_run::previous_progress(prev.as_ref());
    let mut required = eval.clone();
    required
        .criteria
        .retain(|a| cp.criteria.iter().any(|c| !c.advisory && c.id == a.id));
    let mut progress =
        criteria::record_progress(prev.as_ref().map(|(s, n)| (s.as_str(), *n)), &required);
    // A, B, A is a cycle too. Read the persisted same-step checkpoint so
    // restarting between the two patches does not reset the detector.
    if progress.1 == 1 && prev.is_some() {
        if let Some(id) = check_run::previous_iteration_id(&node.id)
            .and_then(|id| check_run::previous_iteration_id(&id))
        {
            let prior = repo.checkpoint(run_id, &id).await?.and_then(|c| c.output);
            if let Some((sig, count)) = check_run::previous_progress(prior.as_ref()) {
                if progress.0 == sig {
                    progress.1 = count.saturating_add(1);
                    logs.push(format!("Failure repeated from {id}. Compare this check with the intervening attempt."));
                }
            }
        }
    }
    let out = CheckOutput::new(&cp.criteria, &eval, progress, review);
    env.files
        .write_named(&format!("{base}.md"), &out.step_file());
    // A running goal's overview reads these counts from this line (`otto_workflows::overview`).
    logs.push(format!("{} of {} criteria met", out.met, out.total));
    Ok((check_run::output(&out), logs))
}

/// Aborts the command task when the step is dropped (cancel, pause, skip).
struct Abort(tokio::task::AbortHandle);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}
