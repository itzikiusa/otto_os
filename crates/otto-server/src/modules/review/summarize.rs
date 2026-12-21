//! The review summarizer: `summarize_and_persist`, a thin adapter over the
//! shared summarizer step (`otto_agent_run::fanout::summarize`) — it builds
//! the managed summarizer turn ([`SummarizerTurn`]) and the deterministic
//! fallback, then persists the result: the summarizer row, the draft comments
//! and promoted findings ([`persist_comments`]), and the prior findings this
//! run confirmed fixed (`otto_review::resolution` — never by absence).

use super::*;
use otto_review::prompts::*;
use otto_review::summarizer::DEADLINE_EXCEEDED;
use tokio::time::Instant;

/// The draft loop reads the durable review status once per this many parsed
/// comments; the in-memory cancel flag is checked for every one.
const CANCEL_CHECK_BATCH: usize = 25;

/// Independently verify every raw claim before promoting comments. Incomplete
/// evidence or provider failure keeps the review retryable, never clean.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn summarize_and_persist(
    ctx: &ServerCtx,
    review_id: &Id,
    repo_path: &str,
    workspace: &Workspace,
    user: &otto_core::domain::User,
    repo_id: &Id,
    pr_number: u64,
    cfg: &ReviewConfig,
    review_deadline: Option<std::time::Instant>,
    agent_findings: &[Vec<otto_core::domain::ReviewFinding>],
    // What the caller already knew about the change (ticket + prior-step
    // briefs), pre-rendered. The summarizer is the step that applies the scope
    // gate and decides what survives, so it needs this MORE than the reviewers
    // do: without it, "documented, intentional, already-ticketed behavior" is
    // indistinguishable from a defect this change introduced, and it keeps it.
    context: &str,
    // `Some(reason)` ⇒ this run cannot vouch for what it did NOT see (partial
    // diff, wrong checkout, a retry anchoring outside the reviewed tree), so
    // absent findings are left alone. See [`resolve_blocker`].
    resolve_blocked: Option<&str>,
) -> Result<()> {
    // Reclaim the live states (updated by the reviewer tasks) and mark the
    // summarizer (always the LAST row) running.
    if review_is_cancelled(ctx, review_id).await {
        return Ok(());
    }
    let cancel_guard = ctx.review_cancels.join(review_id);
    let cancel_flag = Some(Arc::clone(cancel_guard.flag()));
    let flag_tripped = || {
        cancel_flag
            .as_ref()
            .is_some_and(|f| f.load(std::sync::atomic::Ordering::SeqCst))
    };
    let is_cancelled = || async { flag_tripped() || review_is_cancelled(ctx, review_id).await };
    let (summarizer_cfg, threads) = (&cfg.summarizer, review_threads(ctx, Some(cfg)).await);
    if summarizer_cfg.provider.trim().is_empty() {
        return Err(Error::Invalid(
            "summarizer provider is not configured".into(),
        ));
    }
    let mut agent_states = ctx.reviews_store.get_review(review_id).await?.agents;
    let summarizer_idx = agent_states
        .len()
        .checked_sub(1)
        .ok_or_else(|| Error::Invalid("review has no summarizer row".into()))?;
    let held_summarizer =
        held_summarizer_thread(ctx, threads.is_some(), &agent_states[summarizer_idx]).await;
    if held_summarizer.is_none() {
        mark_summarizer_starting(&mut agent_states[summarizer_idx], summarizer_cfg);
        ctx.reviews_store
            .set_agent_at(review_id, summarizer_idx, &agent_states[summarizer_idx])
            .await?;
    }

    // A finding with an empty body carries nothing reviewable — feeding husks
    // to the summarizer just teaches it to answer `[]`. Drop them up front.
    let mut agent_findings: Vec<Vec<otto_core::domain::ReviewFinding>> = agent_findings
        .iter()
        .map(|fs| {
            fs.iter()
                .filter(|f| !f.body.trim().is_empty())
                .cloned()
                .collect()
        })
        .collect();
    // Prior findings go in LAST, one claim each (`resolution::confirmed_fixed`).
    let (plan, prior_batch) = (
        ctx.reviews_store.get_review(review_id).await?.scope_plan,
        agent_findings.len(),
    );
    if let Some(plan) = &plan {
        let prior =
            otto_review::history::prior_claims(review_id, plan, &ctx.findings_store).await?;
        if !prior.is_empty() {
            agent_findings.push(prior);
        }
    }
    let agent_findings = agent_findings.as_slice();
    let total_findings: usize = agent_findings.iter().map(|f| f.len()).sum();
    // The verifier may be a retry after a reboot. Restore the same diff,
    // including for a large PR or a fallback scope assessment.
    let mut context = context.to_string() + &lens_scores_block(&agent_states[..summarizer_idx]);
    if let Some(plan) = &plan {
        if !plan.base_sha.is_empty() {
            otto_review::restart::ensure_review_diff(&ctx.reviews_store, review_id).await?;
            let path = std::env::temp_dir().join(format!("otto-review-{review_id}.diff"));
            use std::fmt::Write as _;
            let _ = write!(
                context,
                "\nRead the full current diff at {}.",
                path.display()
            );
        }
    }
    let summarizer_prompt = summarizer_prompt(&context, summarizer_cfg, agent_findings);

    ctx.reviews_store
        .set_agent_prompt(review_id, summarizer_idx, &summarizer_prompt)
        .await?;
    let now = Instant::now();
    let remaining = review_deadline.map(|at| Instant::from_std(at).saturating_duration_since(now));
    let budget = summarizer_budget(total_findings, remaining);
    tracing::info!(
        review = %review_id,
        "running summarizer agent ({total_findings} input findings, {}s shared budget)",
        budget.as_secs()
    );
    // The shared summarizer step (`otto_agent_run::fanout::summarize`): the
    // managed turn, else the deterministic floor (design 2026-07-04 §C: dedupe
    // + rank the raw per-agent batches Rust-side, and badge the run so the UI
    // can say so). Reviewer slots are the agent rows before the summarizer's.
    let batches_in: Vec<(usize, &[_])> = agent_findings
        .iter()
        .map(Vec::as_slice)
        .enumerate()
        .collect();
    let turn = SummarizerTurn {
        ctx,
        review_id,
        repo_path,
        workspace,
        user,
        cfg: summarizer_cfg,
        prompt: &summarizer_prompt,
        deadline: now + budget,
        total_findings,
        cancel_flag: cancel_flag.as_ref(),
        row: summarizer_idx,
        threads: threads.as_ref(),
    };
    // A start/delivery failure gets a fresh attempt (fresh handoff dir) within
    // the same overall budget; the verifier used to get exactly one.
    let states = &mut agent_states;
    let summary = otto_agent_run::fanout::summarize(
        &batches_in,
        |_| async move {
            let mut result = if let Some((sid, path)) = held_summarizer {
                match turn.resume_held(&mut *states, &sid, &path).await {
                    Ok(comments) => return Ok(comments),
                    Err(e) if flag_tripped() || Instant::now() >= turn.deadline => return Err(e),
                    Err(e) => {
                        tracing::warn!(review = %review_id, "held summarizer failed ({e}); starting fresh");
                        mark_summarizer_starting(&mut states[summarizer_idx], summarizer_cfg);
                        let _ = ctx
                            .reviews_store
                            .set_agent_at(review_id, summarizer_idx, &states[summarizer_idx])
                            .await;
                        turn.run(&mut *states).await
                    }
                }
            } else {
                turn.run(&mut *states).await
            };
            for _ in 1..otto_review::verification::SUMMARIZER_ATTEMPTS {
                match &result {
                    Err(e) if otto_review::verification::summarizer_retryable(e) && !flag_tripped() => {
                        let retry_at = Instant::now() + otto_review::verification::SUMMARIZER_RETRY_BACKOFF;
                        if retry_at >= turn.deadline {
                            break;
                        }
                        tracing::warn!(review = %review_id, "summarizer did not start ({e}); retrying");
                        tokio::time::sleep_until(retry_at).await;
                        mark_summarizer_starting(&mut states[summarizer_idx], summarizer_cfg);
                        result = turn.run(&mut *states).await;
                    }
                    _ => break,
                }
            }
            result
        },
        |_| deterministic_comments(review_id, agent_findings),
        |_, _| std::future::ready(()),
    )
    .await;
    // A cancellation is terminal, not a provider failure eligible for fallback.
    if is_cancelled().await {
        return Ok(());
    }
    let fallback_cause = summary.error;
    if let Some(e) = &fallback_cause {
        tracing::warn!(review = %review_id, "summarizer failed: {e}; reviewer findings kept unverified");
    }
    // Verified comments plus every claim the verifier did not account for,
    // stored marked unverified — never dropped (see `otto_review::verification`).
    let (cause, blocked) = (fallback_cause.as_deref(), resolve_blocked);
    let fixed = otto_review::resolution::confirmed_fixed(
        plan.as_ref(),
        prior_batch,
        &summary.value,
        cause,
        blocked,
    );
    let run_ctx = ctx
        .reviews_store
        .get_run_context(review_id)
        .await
        .ok()
        .flatten();
    let reviewed_head = run_ctx
        .as_ref()
        .and_then(|rc| rc.head_sha.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            plan.as_ref()
                .map(|p| p.head_sha.trim())
                .filter(|s| !s.is_empty())
        })
        .map(str::to_string);
    let reviewed_base = plan
        .as_ref()
        .map(|p| p.base_sha.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let persisted_claim_meta = super::run::load_agent_claim_meta(ctx, review_id).await;
    let batch_meta: Vec<otto_review::verification::BatchAttribution> = agent_states
        [..summarizer_idx]
        .iter()
        .enumerate()
        .map(|(idx, a)| {
            let reviewer = if !a.name.trim().is_empty() {
                a.name.trim().to_string()
            } else if !a.provider.trim().is_empty() {
                a.provider.trim().to_string()
            } else {
                "reviewer".to_string()
            };
            let lens = (!a.lens.trim().is_empty()).then(|| a.lens.trim().to_string());
            let saved = persisted_claim_meta.get(&idx);
            let claim_meta = saved
                .map(|m| m.claims.clone())
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| super::run::read_agent_raw_claim_meta(review_id, idx));
            otto_review::verification::BatchAttribution {
                reviewer,
                lens,
                default_side: None,
                reviewed_revision: reviewed_head.clone(),
                base_revision: reviewed_base.clone(),
                reported_at: saved.map(|m| m.reported_at.clone()),
                ingestion_seq: saved.map(|m| m.ingestion_seq),
                claim_meta,
            }
        })
        .collect();
    let reviewer_names: Vec<String> = batch_meta.iter().map(|b| b.reviewer.clone()).collect();

    let mut settled = otto_review::verification::settle_with_context(
        summary.value,
        agent_findings,
        &batch_meta,
        cause,
    );

    // OT-15.03: Evaluate contradictory claims and apply the reproducible-evidence
    // blocker gate BEFORE persistence and blocker counting.
    let gate_notes = otto_review::evidence_gate::apply_evidence_gate_to_settled(
        &mut settled.comments,
        agent_findings,
        &reviewer_names,
    );
    settled.notes.extend(gate_notes);

    if let Some(mut plan) = ctx.reviews_store.get_review(review_id).await?.scope_plan {
        otto_review::verification::set_notes(&mut plan, &settled.notes);
        ctx.reviews_store.set_scope_plan(review_id, &plan).await?;
    }
    let incomplete = otto_review::verification::incomplete_reason(
        &settled,
        fallback_cause.as_deref(),
        resolve_blocked,
        &otto_review::restart::with_failure_reasons(&agent_states[..summarizer_idx]),
    );
    let (parsed, verified) = (settled.comments, cause.is_none() && !settled.incomplete);
    mark_summarizer_done(
        &mut agent_states[summarizer_idx],
        fallback_cause.as_deref(),
        parsed.len(),
    );
    ctx.reviews_store
        .set_agent_at(review_id, summarizer_idx, &agent_states[summarizer_idx])
        .await?;

    // Refresh persisted coverage snapshot with finalized reviewer states & plan.
    if let Ok(Some(diff_text)) = ctx.reviews_store.get_diff(review_id).await {
        let updated_plan = ctx
            .reviews_store
            .get_review(review_id)
            .await
            .ok()
            .and_then(|r| r.scope_plan);
        let _ = super::run::persist_review_coverage_snapshot(
            ctx,
            review_id,
            &diff_text,
            &agent_states[..summarizer_idx],
            updated_plan.as_ref(),
            &[],
        )
        .await;
    }

    let Some(seen) = persist_comments(
        ctx,
        review_id,
        repo_path,
        workspace,
        repo_id,
        pr_number,
        parsed,
        (plan.as_ref(), prior_batch),
        &flag_tripped,
    )
    .await?
    else {
        return Ok(());
    };
    if is_cancelled().await {
        return Ok(());
    }
    if verified && incomplete.is_none() {
        otto_review::resolution::resolve_confirmed(&ctx.findings_store, review_id, &fixed).await;
    }
    let stores = (
        &ctx.reviews_store,
        &ctx.findings_store,
        &ctx.finding_events_store,
    );
    otto_review::resolution::close_superseded_unverified(stores, review_id, &seen, verified).await;
    // Not a verdict (status `error`, the findings stay stored): the message
    // names the failed step for the review panel and the workflow step.
    incomplete.map_or(Ok(()), |why| Err(Error::Invalid(why)))
}

/// Persist the summary's draft comments AND promote each into a tracked
/// workflow Finding. Runs lineage carryover + selective reopening on prior
/// scope findings BEFORE promotion (OT-15.01). Returns the fingerprints seen,
/// or `None` when the review was cancelled mid-way.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn persist_comments(
    ctx: &ServerCtx,
    review_id: &Id,
    repo_path: &str,
    workspace: &Workspace,
    repo_id: &Id,
    pr_number: u64,
    parsed: Vec<otto_review::engine::DraftComment>,
    (plan, prior_batch): (Option<&otto_core::domain::ReviewScopePlan>, usize),
    flag_tripped: &(dyn Fn() -> bool + Sync),
) -> Result<Option<Vec<String>>> {
    // 6. Persist draft comments AND promote each into a tracked workflow Finding
    //    (the board + Proof Pack read these). The summarized comment is the
    //    PR-posting artifact; the Finding is the canonical workflow record. A
    //    finding absent from this run is NOT resolved (`otto_review::resolution`
    //    says why); seen fingerprints disambiguate same-line findings and tell
    //    a re-run which earlier unverified findings it superseded.
    tracing::info!(review = %review_id, "storing {} draft comments", parsed.len());
    let mut seen_fingerprints: Vec<String> = Vec::new();
    // Comments the user already decided on (or that are on the PR) — a re-run
    // must not re-draft them. Empty on a first run.
    // A failed read fails the run (retryable), never "nothing kept": that
    // re-drafted every approved / posted comment (error-handling-5-10).
    let kept_comments: Vec<ReviewComment> = (ctx.reviews_store.get_review(review_id).await?)
        .comments
        .into_iter()
        .filter(|k| k.state != CommentState::Draft || k.posted)
        .collect();
    let frozen = ctx
        .findings_store
        .frozen_prior(review_id)
        .await?
        .unwrap_or_default();

    // OT-15.01: Compute lineage from the PREVIOUSLY REVIEWED HEAD to the
    // CURRENT HEAD whenever both commits are available in the repository, so
    // consecutive cumulative PR diffs (where Git still detects an earlier
    // `old.rs -> new.rs` rename) evaluate exact per-increment edits on `new.rs`
    // and selectively reopen only affected findings. Fall back to the stored
    // diff when this is the first review or the incremental diff is unavailable.
    let stored_diff = ctx
        .reviews_store
        .get_diff(review_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let lineage_diff =
        resolve_incremental_lineage_diff(ctx, review_id, repo_path, repo_id, pr_number, plan)
            .await
            .unwrap_or(stored_diff);
    let (_lineage_report, scope_findings) = otto_review::lineage::apply_review_lineage_from_diff(
        &ctx.findings_store,
        &ctx.finding_events_store,
        workspace.id.as_str(),
        repo_id.as_str(),
        pr_number,
        review_id.as_str(),
        &lineage_diff,
        "review-lineage",
    )
    .await?;

    for (n, c) in parsed.into_iter().enumerate() {
        // The flag per comment, the durable status once per batch: the loop
        // inserts comments, so a full review load per comment was O(N²).
        let cancelled = if n % CANCEL_CHECK_BATCH == 0 {
            flag_tripped() || review_is_cancelled(ctx, review_id).await
        } else {
            flag_tripped()
        };
        if cancelled {
            return Ok(None);
        }
        let sev = CommentSeverity::normalize(&c.severity);
        // A summarizer RE-RUN (retry_summarizer) replaces only the drafts; a
        // comment the user already approved/declined (or that is on the PR)
        // must not come back as a fresh draft — approving that copy posted a
        // duplicate. Reuse the decided comment instead.
        let comment_id = match kept_comments.iter().find(|k| same_draft_comment(k, &c)) {
            Some(k) => k.id.clone(),
            None => {
                ctx.reviews_store
                    .add_comment(review_id, c.path.as_deref(), c.line, sev, &c.body)
                    .await?
                    .id
            }
        };

        let stores = (&ctx.findings_store, &ctx.finding_events_store);
        let at = (
            review_id,
            workspace.id.as_str(),
            repo_id,
            pr_number,
            repo_path,
        );
        let explicit_prior = plan
            .filter(|_| !c.suppressed() && !otto_review::verification::is_unverified(&c.body))
            .and_then(|plan| {
                let mut matched = plan.prior_findings.iter().enumerate().filter(|(i, _)| {
                    c.source_ids
                        .contains(&otto_review::engine::raw_claim_id(prior_batch, *i))
                });
                let (_, first) = matched.next()?;
                if matched.next().is_some() {
                    return None;
                }
                frozen
                    .iter()
                    .find(|f| f.id == first.finding_id)
                    .or_else(|| scope_findings.iter().find(|f| f.id == first.finding_id))
            });
        // Fall back to lineage-carried-over / reopened scope finding match
        // when the verifier omitted explicit prior source IDs (OT-15.01).
        let prior = explicit_prior.or_else(|| {
            otto_review::promote::match_carried_over_prior(&scope_findings, &c, &seen_fingerprints)
        });
        let fp = otto_review::promote::promote_finding(
            stores,
            at,
            &c,
            &comment_id,
            &seen_fingerprints,
            prior,
        )
        .await?;
        seen_fingerprints.push(fp);
    }
    Ok(Some(seen_fingerprints))
}

async fn held_summarizer_thread(
    ctx: &ServerCtx,
    has_threads: bool,
    row: &otto_core::domain::ReviewAgentState,
) -> Option<(Id, std::path::PathBuf)> {
    if !has_threads || !row.thread || row.status != "running" {
        return None;
    }
    let tid: Id = row.session_id.as_deref()?.into();
    let s = ctx.agent_runtime.get(&tid).await.ok()?;
    if s.status == otto_core::agent_runtime::RuntimeSessionStatus::Closed {
        return None;
    }
    otto_review::summarizer::held_result_path(s.meta.as_ref()).map(|p| (tid, p))
}

/// One managed summarizer turn — the `summarizer` step [`summarize_and_persist`]
/// hands to `otto_agent_run::fanout::summarize`. It fails (so the runner
/// takes the deterministic fallback) on a provider error AND on a reply that
/// parses to ZERO comments while the reviewers produced findings.
struct SummarizerTurn<'a> {
    ctx: &'a ServerCtx,
    review_id: &'a Id,
    repo_path: &'a str,
    workspace: &'a Workspace,
    user: &'a otto_core::domain::User,
    cfg: &'a ReviewAgentCfg,
    prompt: &'a str,
    deadline: Instant,
    total_findings: usize,
    cancel_flag: Option<&'a Arc<std::sync::atomic::AtomicBool>>,
    /// The summarizer's agent row (always the last).
    row: usize,
    threads: Option<&'a otto_review::thread_run::Threads>,
}

impl SummarizerTurn<'_> {
    async fn run(
        &self,
        agent_states: &mut [otto_core::domain::ReviewAgentState],
    ) -> std::result::Result<Vec<otto_review::engine::DraftComment>, String> {
        let started = Instant::now();
        let result = self.drive(agent_states).await;
        tracing::info!(review=%self.review_id,elapsed_ms=started.elapsed().as_millis() as u64,remaining_ms=self.deadline.saturating_duration_since(Instant::now()).as_millis() as u64,success=result.is_ok(),"verifier attempt ended");
        let text = result.map_err(|e| otto_core::text::clip_chars(e.trim(), 200))?;
        otto_review::summarizer::parse_summarizer_comments(
            self.review_id,
            &mut agent_states[self.row],
            self.total_findings,
            &text,
        )
    }

    /// Await a summarizer thread that survived a daemon restart in its holder.
    async fn resume_held(
        &self,
        agent_states: &mut [otto_core::domain::ReviewAgentState],
        thread_id: &Id,
        result_path: &std::path::Path,
    ) -> std::result::Result<Vec<otto_review::engine::DraftComment>, String> {
        let Some(threads) = self.threads else {
            return Err("thread runner unavailable".into());
        };
        let flag_tripped = || {
            self.cancel_flag
                .is_some_and(|f| f.load(std::sync::atomic::Ordering::SeqCst))
        };
        let cancelled = otto_review::summarizer::until_cancelled(
            self.ctx.events.subscribe(),
            self.review_id,
            flag_tripped,
            || review_is_cancelled(self.ctx, self.review_id),
        );
        let brief = (
            self.prompt,
            self.cfg,
            self.workspace,
            self.user,
            self.repo_path,
        );
        let res = threads
            .drive_held_summarizer(
                thread_id,
                result_path,
                brief,
                self.deadline,
                cancelled,
                self.cancel_flag,
            )
            .await;
        let text = res.map_err(|e| otto_core::text::clip_chars(e.trim(), 200))?;
        otto_review::summarizer::parse_summarizer_comments(
            self.review_id,
            &mut agent_states[self.row],
            self.total_findings,
            &text,
        )
    }

    /// Every provider uses a managed session. A fresh attempt owns its output
    /// directory, so retries cannot observe an earlier attempt's completion.
    async fn drive(
        &self,
        agent_states: &mut [otto_core::domain::ReviewAgentState],
    ) -> std::result::Result<String, String> {
        let (ctx, review_id, workspace, user, repo_path) = (
            self.ctx,
            self.review_id,
            self.workspace,
            self.user,
            self.repo_path,
        );
        let (summarizer_cfg, summarizer_prompt, deadline, summarizer_idx) =
            (self.cfg, self.prompt, self.deadline, self.row);
        if Instant::now() >= deadline {
            return Err(DEADLINE_EXCEEDED.into());
        }
        let flag_tripped = || {
            self.cancel_flag
                .is_some_and(|f| f.load(std::sync::atomic::Ordering::SeqCst))
        };
        let mut attempt = crate::review_summarizer::Attempt::new(
            &summarizer_cfg.provider,
            &summarizer_cfg.model,
        )?;
        attempt.meta["review_id"] = serde_json::json!(review_id);
        // Event- and flag-driven (no 100 ms DB poll of the whole review).
        let cancelled = otto_review::summarizer::until_cancelled(
            ctx.events.subscribe(),
            review_id,
            flag_tripped,
            || review_is_cancelled(ctx, review_id),
        );
        let requested = Instant::now();
        let publish = move |sid: String| async move {
            tracing::info!(review=%review_id,session=%sid,wait_and_start_ms=requested.elapsed().as_millis() as u64,"verifier ready");
            let row = &mut agent_states[summarizer_idx];
            (row.session_id, row.thread) = (Some(sid.clone()), self.threads.is_some());
            ctx.reviews_store
                .set_agent_at(review_id, summarizer_idx, &agent_states[summarizer_idx])
                .await
                .map_err(|e| e.to_string())?;
            let _ = ctx.events.send(Event::ReviewChanged {
                workspace_id: workspace.id.clone(),
                session_id: Some(sid),
                review_id: review_id.clone(),
                status: "running".into(),
            });
            Ok(())
        };
        if let Some(threads) = self.threads {
            let brief = (
                summarizer_prompt,
                summarizer_cfg,
                workspace,
                user,
                repo_path,
            );
            return threads
                .drive_fresh_summarizer(
                    &mut attempt,
                    brief,
                    deadline,
                    cancelled,
                    publish,
                    self.cancel_flag,
                )
                .await;
        }
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        // Admission shares the verifier's deadline, just as on threads.
        tokio::pin!(cancelled);
        let admission = tokio::select! {
            biased;
            _ = &mut cancelled => return Err("review cancelled".into()),
            _ = tokio::time::sleep_until(deadline) => return Err(DEADLINE_EXCEEDED.into()),
            a = ctx.manager.admit_background("review_summarizer") => a,
        };
        tracing::info!(review=%review_id,admission_ms=requested.elapsed().as_millis() as u64,"verifier admitted");
        admission.stamp(&mut attempt.meta);
        let prompt = attempt.prompt(summarizer_prompt);
        let turn = crate::agent_session::run_session_turn_with(
            ctx,
            workspace,
            user,
            None,
            "Review summarizer",
            repo_path,
            &attempt.provider,
            attempt.meta.clone(),
            &prompt,
            deadline.saturating_duration_since(Instant::now()),
            crate::agent_session::TurnOpts {
                cancel: self.cancel_flag.cloned(),
                done_file: Some(attempt.temporary_path()),
                done_file_validator: Some(crate::review_summarizer::valid_result),
                ..Default::default()
            },
            |id| {
                let _ = ready_tx.send(id.clone());
            },
        );
        crate::review_summarizer::drive(
            async {
                let (text, _) = turn.await.map_err(|e| e.0.to_string())?;
                crate::review_summarizer::finalize_result(&attempt.temporary_path(), text)
            },
            ready_rx,
            deadline,
            cancelled,
            publish,
            |sid| async move {
                otto_review::session::stop_review_sessions(&ctx.manager, &[sid]).await;
            },
        )
        .await
    }
}

/// Compute the incremental unified diff from the most recently reviewed head
/// for `(repo_id, pr_number)` to the current review's head SHA (OT-15.01).
///
/// Using `prev_head..curr_head` instead of the cumulative `merge-base..curr_head`
/// PR diff ensures that after a file rename (`old.rs -> new.rs`) has already
/// carried findings over to `new.rs`, a subsequent edit in `new.rs` is diffed
/// directly as `new.rs -> new.rs` even though `merge-base..curr_head` still
/// detects the rename from `old.rs`.
pub(crate) async fn resolve_incremental_lineage_diff(
    ctx: &ServerCtx,
    review_id: &Id,
    repo_path: &str,
    repo_id: &Id,
    pr_number: u64,
    plan: Option<&otto_core::domain::ReviewScopePlan>,
) -> Option<String> {
    if repo_path.trim().is_empty() {
        return None;
    }
    let curr_head = ctx
        .reviews_store
        .get_run_context(review_id)
        .await
        .ok()
        .flatten()
        .and_then(|rc| rc.head_sha)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            plan.map(|p| p.head_sha.trim().to_string())
                .filter(|s| !s.is_empty())
        })?;

    let prior_reviews = ctx
        .reviews_store
        .list_for_pr(repo_id, pr_number as i64)
        .await
        .ok()?;
    let mut prev_head: Option<String> = None;
    for r in prior_reviews {
        if r.id == *review_id {
            continue;
        }
        let candidate = ctx
            .reviews_store
            .get_run_context(&r.id)
            .await
            .ok()
            .flatten()
            .and_then(|rc| rc.head_sha)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                r.scope_plan
                    .as_ref()
                    .map(|p| p.head_sha.trim().to_string())
                    .filter(|s| !s.is_empty())
            });
        if let Some(h) = candidate {
            let same = otto_git::causal_diff::sha_matches(&h, &curr_head)
                || otto_git::causal_diff::sha_matches(&curr_head, &h);
            if !same {
                prev_head = Some(h);
                break;
            }
        }
    }
    let prev_head = prev_head?;
    let git = otto_git::LocalGit::new(repo_path);
    git.run(&["diff", "-M", "--no-color", &prev_head, &curr_head])
        .await
        .ok()
}

#[cfg(test)]
mod note_tests {
    /// error-handling-5-05: the cause reaches the stored note.
    #[test]
    fn fallback_note_carries_the_cause() {
        assert_eq!(super::fallback_note(None, 1), "1 final comment");
        let n = super::fallback_note(Some("returned no comments for 4 findings"), 4);
        assert!(n.starts_with("deterministic fallback (summarizer: returned no comments"));
        assert!(n.ends_with("— 4 final comments"), "{n}");
    }
}
