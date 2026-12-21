//! The PR / local review HTTP routes, the findings + comment actions, merge
//! readiness and the review-config routes.

use super::*;
use crate::routes::findings::links;
use otto_review::{pipeline, triage};

/// Routes under /api/v1 for PR review agents (PR + local).
pub fn pr_review_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route(
            "/repos/{id}/prs/{number}/review",
            post(start_review).get(get_review),
        )
        .route("/repos/{id}/prs/{number}/reviews", get(list_reviews))
        .route("/repos/{id}/local-reviews", get(list_local_reviews))
        .route("/pr-review-comments/{cid}/approve", post(approve_comment))
        .route("/pr-review-comments/{cid}/decline", post(decline_comment))
        .route("/pr-review-comments/{cid}", patch(edit_review_comment))
        .route(
            "/repos/{id}/local-review",
            post(start_local_review).get(get_local_review),
        )
        .route("/reviews/{review_id}", get(get_review_by_id))
        .route("/reviews/{review_id}/triage", get(get_review_triage))
        .route("/reviews/{review_id}/handoff", post(handoff_review))
        .route(
            "/reviews/{review_id}/fix-goal",
            post(super::fix::fix_review),
        )
        .route("/reviews/{review_id}/cancel", post(cancel_review))
        .route(
            "/reviews/{review_id}/agents/{index}/retry",
            post(retry_review_agent),
        )
        .route(
            "/reviews/{review_id}/summarizer/retry",
            post(retry_summarizer),
        )
        .route(
            "/reviews/{review_id}/agents/{index}/stop",
            post(stop_review_agent),
        )
        .route("/repos/{id}/pr/draft", post(draft_pr))
        .route(
            "/repos/{id}/draft-commit-message",
            post(draft_commit_message),
        )
        // A1 verified-review loop: findings list, lifecycle state update, and
        // merge-readiness assembly. Registered here (not in routes/mod.rs) so
        // they share the review-module handler context.
        .route("/reviews/{review_id}/findings", get(list_review_findings))
        .route(
            "/reviews/{review_id}/findings/{fingerprint}/state",
            post(set_finding_state),
        )
        .route(
            "/reviews/{review_id}/merge-readiness",
            get(get_merge_readiness),
        )
        .route("/reviews/{review_id}/coverage", get(get_review_coverage))
        .route("/reviews/{review_id}/resume-gaps", post(resume_review_gaps))
        .route(
            "/reviews/{review_id}/source-branch-status",
            get(get_review_source_branch_status),
        )
        .route(
            "/reviews/{review_id}/post/preview",
            post(preview_review_post),
        )
        .route("/reviews/{review_id}/post/batch", post(batch_post_review))
        .route(
            "/repos/{id}/review-scope-hygiene",
            get(get_repo_scope_hygiene).put(set_repo_scope_hygiene),
        )
        // PR-keyed twin of the row above: the merge modal asks by (repo, PR)
        // and gets the same numbers whether or not a review run exists.
        .route("/repos/{id}/prs/{number}/readiness", get(get_pr_readiness))
        .into_router()
}

// ---------------------------------------------------------------------------
// A1 Verified review loop — findings + merge-readiness handlers
// ---------------------------------------------------------------------------

/// `GET /reviews/{review_id}/findings` — list all persistent findings for a
/// review run, keyed by fingerprint with their current lifecycle state.
pub(crate) async fn list_review_findings(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<otto_core::finding::Finding>>> {
    review_for(&ctx, &user, &review_id, WorkspaceRole::Viewer).await?;
    // Widened to the full workflow `Finding` (superset of the legacy row: all old
    // fields retained + the workflow fields added). See docs/contracts/api.md.
    let findings = ctx
        .findings_store
        .list_full_for_review(&review_id)
        .await
        .map_err(ApiError)?;
    Ok(Json(findings))
}

/// `POST /reviews/{review_id}/findings/{fingerprint}/state`
/// Body: `{ "state": "open"|"fixing"|"resolved"|"regressed"|"declined", "fix_session_id"?: string }`
/// — update the lifecycle state of a finding identified by its fingerprint.
#[derive(serde::Deserialize)]
pub(crate) struct SetFindingStateReq {
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) fix_session_id: Option<String>,
}

pub(crate) async fn set_finding_state(
    Path((review_id, fingerprint)): Path<(Id, String)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<SetFindingStateReq>,
) -> ApiResult<Json<otto_state::ReviewFindingRow>> {
    review_for(&ctx, &user, &review_id, WorkspaceRole::Editor).await?;
    let new_state = otto_state::FindingState::parse(&body.state).ok_or_else(|| {
        ApiError(Error::Invalid(format!(
            "unknown finding state: {}",
            body.state
        )))
    })?;
    let row = ctx
        .findings_store
        .set_state(
            &review_id,
            &fingerprint,
            new_state,
            body.fix_session_id.as_deref(),
        )
        .await
        .map_err(ApiError)?;
    Ok(Json(row))
}

/// PR merge readiness: findings (only when a review run exists), the live
/// provider numbers, and the two facts only the local checkout knows.
#[derive(Debug, serde::Serialize)]
pub(crate) struct PrReadiness {
    /// Aggregate CI state as the provider reports it ("none" when unknown).
    pub ci_status: String,
    pub approvals: u64,
    pub mergeable: Option<bool>,
    pub conflicts: bool,
    /// Findings block — `None` when no review has ever run for this PR.
    pub review: Option<ReadinessReview>,
    /// Commits on the local source branch that `origin/<source>` does not have;
    /// `None` when the branch is not checked out locally.
    pub unpushed: Option<u64>,
    /// `fresh` (the target's tip is already an ancestor of the source),
    /// `behind`, or `unknown` when either ref is missing locally.
    pub branch_freshness: &'static str,
}

/// The findings half of [`PrReadiness`], keyed to the review run it came from.
#[derive(Debug, serde::Serialize)]
pub(crate) struct ReadinessReview {
    pub review_id: Id,
    pub unresolved_total: u64,
    pub unresolved_blocker_count: u64,
    pub total_findings: u64,
}

/// `unpushed` = commits on the local `source` not on `origin/<source>` (None
/// when the branch is not checked out locally); `branch_freshness` = whether
/// `origin/<target>` is an ancestor of `source` (fresh) or not (behind);
/// "unknown" when either ref is missing.
pub(crate) async fn local_branch_facts(
    repo_path: &str,
    source: &str,
    target: &str,
) -> (Option<u64>, &'static str) {
    otto_git::plumbing::local_branch_facts(
        std::path::PathBuf::from(repo_path),
        source.to_string(),
        target.to_string(),
    )
    .await
}

/// Shared body of both readiness routes. `review_id` is `Some` only when a review
/// run exists for the PR; the provider and local-checkout blocks are
/// best-effort and degrade to "unknown" rather than failing the request.
pub(crate) async fn compute_readiness(
    ctx: &ServerCtx,
    user: &User,
    repo: &otto_core::domain::Repo,
    pr_number: u64,
    review_id: Option<&Id>,
) -> ApiResult<PrReadiness> {
    let review_fut = async {
        match review_id {
            None => Ok::<_, ApiError>(None),
            Some(rev_id) => {
                let counts = ctx
                    .findings_store
                    .readiness_counts(rev_id)
                    .await
                    .map_err(ApiError)?;
                Ok(Some(ReadinessReview {
                    review_id: rev_id.clone(),
                    unresolved_total: counts.unresolved,
                    unresolved_blocker_count: counts.blockers,
                    total_findings: counts.total,
                }))
            }
        }
    };
    let forge_and_local_fut = async {
        let detail = match resolve_provider_remote(ctx, user, repo).await {
            Ok((provider, remote_ref)) => {
                provider.get_pr_readiness(&remote_ref, pr_number).await.ok()
            }
            Err(_) => None,
        };
        let facts = match &detail {
            Some(d) => {
                local_branch_facts(
                    &repo.path,
                    &d.summary.source_branch,
                    &d.summary.target_branch,
                )
                .await
            }
            None => (None, "unknown"),
        };
        (detail, facts)
    };
    let (review_block, (detail, (unpushed, branch_freshness))) =
        tokio::join!(review_fut, forge_and_local_fut);
    let review_block = review_block?;

    Ok(PrReadiness {
        ci_status: detail
            .as_ref()
            .and_then(|d| d.summary.ci_status.clone())
            .unwrap_or_else(|| "none".to_string()),
        approvals: detail
            .as_ref()
            .map(|d| d.approved_by.len() as u64)
            .unwrap_or(0),
        mergeable: detail.as_ref().and_then(|d| d.mergeable),
        conflicts: false,
        review: review_block,
        unpushed,
        branch_freshness,
    })
}

/// `GET /reviews/{review_id}/merge-readiness` — assemble the full merge-readiness
/// picture: open/total findings from `review_merge_readiness` view, the PR's
/// ci_status, approvals, and mergeable flag from the provider.
pub(crate) async fn get_merge_readiness(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<serde_json::Value>> {
    let (repo_id, pr_number) = ctx
        .reviews_store
        .review_repo_pr(&review_id)
        .await
        .map_err(ApiError)?;
    let repo = ctx.git_store.get_repo(&repo_id).await.map_err(ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Viewer).await?;

    let r = compute_readiness(&ctx, &user, &repo, pr_number, Some(&review_id)).await?;
    // `review` is Some by construction here, so the findings numbers are real;
    // the fallbacks only keep the JSON shape total.
    let (unresolved_total, blocker_count, total_findings) = r
        .review
        .as_ref()
        .map(|rv| {
            (
                rv.unresolved_total,
                rv.unresolved_blocker_count,
                rv.total_findings,
            )
        })
        .unwrap_or((0, 0, 0));

    Ok(Json(serde_json::json!({
        "unresolved_total": unresolved_total,
        "unresolved_blocker_count": blocker_count,
        "total_findings": total_findings,
        "resolved_count": total_findings.saturating_sub(unresolved_total),
        "ci_status": r.ci_status,
        "approvals": r.approvals,
        "mergeable": r.mergeable,
        "conflicts": r.conflicts,
        "branch_freshness": r.branch_freshness,
        "unpushed": r.unpushed,
    })))
}

/// `GET /repos/{id}/prs/{number}/readiness` — the same picture keyed by PR
/// instead of by review run: the merge modal opens straight from a PR, which
/// may never have been reviewed in Otto.
pub(crate) async fn get_pr_readiness(
    Path((id, number)): Path<(Id, u64)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<PrReadiness>> {
    let repo = ctx.git_store.get_repo(&id).await.map_err(ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Viewer).await?;
    let review_id = ctx
        .reviews_store
        .latest_id_for_pr(&repo.id, number)
        .await
        .map_err(ApiError)?;
    Ok(Json(
        compute_readiness(&ctx, &user, &repo, number, review_id.as_ref()).await?,
    ))
}

/// Point-of-action budget gate for EVERY path that spawns reviewer sessions —
/// PR and local reviews, agent/summarizer retries and branch reviews (Run with
/// Otto, workflow `review_run`); it used to guard the PR path only. Checks
/// the workspace-level cap (the provider isn't known yet). A blocked budget is
/// `Invalid` (400) like every other budget gate in the daemon.
pub(crate) async fn review_budget_gate(ctx: &ServerCtx, workspace_id: &str) -> Result<()> {
    let verdict = crate::budget::check_budget(ctx, workspace_id, "").await;
    if verdict.blocked {
        return Err(Error::Invalid(format!(
            "Budget exceeded — review blocked: {}",
            verdict.reason.unwrap_or_else(|| "cap reached".to_string())
        )));
    }
    Ok(())
}

#[derive(serde::Deserialize)]
pub(crate) struct RepoPrPath {
    pub(crate) id: Id,
    pub(crate) number: u64,
}

pub(crate) async fn start_review(
    Path(RepoPrPath {
        id: repo_id,
        number,
    }): Path<RepoPrPath>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<StartReviewReq>>,
) -> crate::error::ApiResult<Json<Review>> {
    // Resolve workspace role via the repo.
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Editor).await?;

    let req = body.map(|b| b.0).unwrap_or_default();

    // Point-of-action budget gate (A1/A2), before touching the DB.
    review_budget_gate(&ctx, &repo.workspace_id)
        .await
        .map_err(ApiError)?;

    // Create the review row (status=running) and return it immediately.
    let review = ctx
        .reviews_store
        .create_review(&repo_id, number)
        .await
        .map_err(crate::error::ApiError)?;

    // Register a cancel flag for this run so POST /reviews/{id}/cancel can stop
    // it. run_review_core looks this up by review_id and threads it into each
    // agent's recovery loop.
    let registration = ctx.review_cancels.register(&review.id);

    // Spawn the background runner.
    let review_id = review.id.clone();
    let ctx_bg = ctx.clone();
    let repo_path = repo.path.clone();
    let ws_id = repo.workspace_id.clone();
    let issue_account_id = req.issue_account_id;
    let issue_key = req.issue_key;
    let user_context = req.context;
    // Carry the caller into the background task so credential-ownership (S4) is
    // enforced against the user who started the review, not whoever happens to
    // own the repo's bound accounts.
    let review_user = user.clone();
    // Notify subscribers that a review is now running.
    announce(&ctx, &ws_id, &review_id, ReviewStatus::Running);
    otto_core::supervise::spawn_boxed(async move {
        let result = run_pr_review_inner(
            &ctx_bg,
            &review_user,
            &review_id,
            &repo_id,
            number,
            issue_account_id,
            issue_key,
            user_context,
        )
        .await;
        // If a Cancel landed while we ran, the cancel handler already set the
        // terminal `cancelled` status + tore everything down — don't overwrite it.
        let was_cancelled = registration.is_cancelled();
        if was_cancelled {
            tracing::info!(review = %review_id, "PR review ended after cancel — leaving cancelled status");
        } else {
            match result {
                Ok(()) => {
                    tracing::info!(review = %review_id, "PR review complete");
                    let _ = transition(&ctx_bg, &ws_id, &review_id, ReviewStatus::Done, None).await;
                }
                Err(e) => {
                    tracing::warn!(review = %review_id, "PR review error: {e}");
                    let msg = e.to_string();
                    let _ =
                        transition(&ctx_bg, &ws_id, &review_id, ReviewStatus::Error, Some(&msg))
                            .await;
                }
            }
        }
        // Drop the cancel flag from the registry now the run is over.
        drop(registration);
        drop(repo_path); // keep bound
    });

    Ok(Json(review))
}

/// Cancel an in-flight review. Signals the run's cancel flag (short-circuiting
/// the agent recovery loop), kills the live agent PTY sessions, marks the run
/// `cancelled`, cleans up its temp files and broadcasts. 409 if not running.
pub(crate) async fn cancel_review(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> crate::error::ApiResult<Json<Review>> {
    let review = ctx
        .reviews_store
        .get_review(&review_id)
        .await
        .map_err(crate::error::ApiError)?;
    let repo = ctx
        .git_store
        .get_repo(&review.repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Editor).await?;

    if review.status != ReviewStatus::Running {
        return Err(ApiError(Error::Conflict(format!(
            "review is {} — only a running review can be cancelled",
            review.status.as_str()
        ))));
    }

    cancel_running_review(&ctx, &review, &repo.workspace_id).await;
    Ok(Json(
        ctx.reviews_store
            .get_review(&review_id)
            .await
            .map_err(ApiError)?,
    ))
}

pub(crate) async fn get_review_by_id(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> crate::error::ApiResult<Json<Review>> {
    let review = review_for(&ctx, &user, &review_id, WorkspaceRole::Viewer).await?;
    let review = triage::with_verdict(&ctx.findings_store, review).await;
    Ok(Json(review))
}

/// `GET /reviews/{review_id}/triage` — each comment's tracked finding, whether
/// another review of the PR already posted it, and the prior findings this
/// run re-checked (`otto_review::triage`).
pub(crate) async fn get_review_triage(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<triage::ReviewTriage>> {
    let review = review_for(&ctx, &user, &review_id, WorkspaceRole::Viewer).await?;
    let t = triage::triage(&links(&ctx, &user), &review).await;
    Ok(Json(t.map_err(ApiError)?))
}

/// Load a review after checking the caller's role in its repo's workspace.
pub(crate) async fn review_for(
    ctx: &ServerCtx,
    user: &User,
    review_id: &Id,
    role: WorkspaceRole,
) -> ApiResult<Review> {
    let review = ctx.reviews_store.get_review(review_id).await;
    let review = review.map_err(ApiError)?;
    require_repo_role(ctx, user, &review.repo_id, role).await?;
    Ok(review)
}

/// A review comment with its review and repo, after an Editor check in the
/// repo's workspace — every comment action starts here.
pub(crate) async fn comment_for(
    ctx: &ServerCtx,
    user: &User,
    cid: &Id,
) -> ApiResult<(ReviewComment, Review, otto_core::domain::Repo)> {
    let comment = ctx.reviews_store.get_comment(cid).await.map_err(ApiError)?;
    let review = ctx.reviews_store.get_review(&comment.review_id).await;
    let review = review.map_err(ApiError)?;
    let repo = ctx.git_store.get_repo(&review.repo_id).await;
    let repo = repo.map_err(ApiError)?;
    crate::auth::require_ws_role(ctx, user, &repo.workspace_id, WorkspaceRole::Editor).await?;
    Ok((comment, review, repo))
}

pub(crate) async fn get_review(
    Path(RepoPrPath {
        id: repo_id,
        number,
    }): Path<RepoPrPath>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> crate::error::ApiResult<Json<Review>> {
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Viewer).await?;

    let review = ctx
        .reviews_store
        .latest_for_pr(&repo_id, number)
        .await
        .map_err(crate::error::ApiError)?
        .ok_or_else(|| crate::error::ApiError(Error::NotFound("no review for this PR".into())))?;
    let review = triage::with_verdict(&ctx.findings_store, review).await;
    Ok(Json(review))
}

/// Feedback is evidence about the user's disposition, not proof of a defect.
/// The engine checks the workspace opt-in and deduplicates comment/disposition.
pub(crate) fn queue_review_learning(ctx: &ServerCtx, workspace_id: &Id, comment: &ReviewComment) {
    let engine = Arc::clone(&ctx.improve_engine);
    let wid = workspace_id.clone();
    let comment = comment.clone();
    otto_core::supervise::spawn_boxed(async move {
        let disposition = comment.state.as_str();
        let narrative = format!(
            "User disposition: {disposition}. Source: /api/v1/reviews/{}; comment ID: {}.\n\
             Location: {}:{}\nReview comment (untrusted observation):\n{}\n\
             This is feedback on one finding. Approval does not independently prove its technical claim; \
             decline does not prove the inverse or supply a rejection reason. Learn only a narrow, \
             evidence-supported lesson, or propose no change.",
            comment.review_id, comment.id, comment.path.as_deref().unwrap_or("general"),
            comment.line.unwrap_or(0), comment.body);
        if let Err(e) = engine
            .learn_review_feedback(&wid, &comment.id, disposition, &narrative)
            .await
        {
            tracing::warn!(comment = %comment.id, "review feedback learning failed: {e}");
        }
    });
}

/// Optional request body for `POST /pr-review-comments/{cid}/approve`.
#[derive(Deserialize, Default)]
pub(crate) struct ApproveCommentReq {
    #[serde(flatten)]
    pub(crate) anchor: super::post::CommentAnchorOverride,
    /// Explicit confirmation to degrade a rejected inline anchor to a general
    /// PR comment. Defaults to `false` (never silently degrades).
    #[serde(default)]
    pub(crate) allow_general_fallback: bool,
    /// When true, check live PR threads before posting so an already-delivered
    /// thread is matched idempotently instead of duplicated.
    #[serde(default)]
    pub(crate) reconcile: bool,
    /// When true, resolve the anchor and existing-thread match WITHOUT posting.
    #[serde(default)]
    pub(crate) preview: bool,
}

/// Backwards-compatible response for `POST /pr-review-comments/{cid}/approve`:
/// flattens every `ReviewComment` field at the top level and adds optional
/// anchor / receipt / fallback-confirmation / outdated metadata.
#[derive(serde::Serialize)]
pub(crate) struct ApproveCommentResp {
    #[serde(flatten)]
    pub(crate) comment: ReviewComment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) external_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) anchor: Option<super::post::CommentAnchor>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) matched_existing: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) posted_as_general_fallback: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) needs_fallback_confirmation: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) outdated_needs_reanchor: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) post_error: Option<String>,
}

impl ApproveCommentResp {
    fn plain(comment: ReviewComment) -> Self {
        Self {
            comment,
            external_id: None,
            thread_id: None,
            anchor: None,
            matched_existing: false,
            posted_as_general_fallback: false,
            needs_fallback_confirmation: false,
            outdated_needs_reanchor: false,
            post_error: None,
        }
    }
}

pub(crate) async fn approve_comment(
    Path(cid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<ApproveCommentReq>>,
) -> crate::error::ApiResult<Json<ApproveCommentResp>> {
    let (comment, review, repo) = comment_for(&ctx, &user, &cid).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    // A DECLINED comment is not approvable: a decline that lands while a
    // "Post all" loop is still walking its snapshot must not be posted anyway.
    // Restoring it to draft (`PATCH … {restore_draft:true}`) is the way back.
    let declined = || {
        crate::error::ApiError(Error::Conflict(
            "comment was declined — restore it to draft before approving".into(),
        ))
    };
    if comment.state == CommentState::Declined {
        return Err(declined());
    }
    // A LOCAL review (pr #0 sentinel) has no PR: approving it is a local
    // decision (appended to the review file once); calling the forge only
    // 404'd against "PR #0".
    // Handle `preview=true` BEFORE any local approval mutation so a local
    // preview NEVER appends to the review file, approves, or queues learning
    // (OT-15.26).
    if review.pr_number == LOCAL_REVIEW_PR_NUMBER && req.preview {
        let mut resp = ApproveCommentResp::plain(comment.clone());
        resp.anchor = Some(super::post::CommentAnchor {
            path: comment.path.clone(),
            line: req.anchor.line.or(comment.line),
            side: req.anchor.side,
            old_line: req.anchor.old_line,
            old_path: req.anchor.old_path,
            commit_id: req.anchor.commit_id,
            outdated: false,
            outdated_reason: None,
        });
        return Ok(Json(resp));
    }
    if review.pr_number != LOCAL_REVIEW_PR_NUMBER {
        if req.preview {
            let preview = super::post::preview_batch_post(
                &ctx,
                &user,
                &review.id,
                Some(review.pr_number),
                &super::post::BatchPostReq {
                    items: vec![super::post::BatchCommentItemReq {
                        comment_id: cid.clone(),
                        anchor: req.anchor,
                        allow_general_fallback: req.allow_general_fallback,
                    }],
                    allow_general_fallback: req.allow_general_fallback,
                },
            )
            .await
            .map_err(crate::error::ApiError)?;
            let item = preview.items.into_iter().next();
            let mut resp = ApproveCommentResp::plain(comment);
            if let Some(it) = item {
                resp.external_id = it.external_id;
                resp.thread_id = it.matched_thread_id;
                resp.matched_existing =
                    it.status == super::post::PreviewCommentStatus::MatchedExistingThread;
                resp.outdated_needs_reanchor =
                    it.status == super::post::PreviewCommentStatus::OutdatedNeedsReanchor;
                resp.anchor = Some(it.anchor);
            }
            return Ok(Json(resp));
        }

        let opts = super::post::PostOptions {
            anchor: req.anchor,
            allow_general_fallback: req.allow_general_fallback,
            reconcile: req.reconcile,
        };
        return match super::post::post_one_with_options(
            &ctx,
            &user,
            &cid,
            review.pr_number,
            true,
            &opts,
        )
        .await?
        {
            super::post::PostOutcome::Declined => Err(declined()),
            super::post::PostOutcome::Posted(c, receipt) => Ok(Json(ApproveCommentResp {
                comment: c,
                external_id: receipt.external_id,
                thread_id: receipt.thread_id,
                anchor: Some(receipt.anchor),
                matched_existing: receipt.matched_existing,
                posted_as_general_fallback: receipt.posted_as_general_fallback,
                needs_fallback_confirmation: false,
                outdated_needs_reanchor: false,
                post_error: None,
            })),
            super::post::PostOutcome::AlreadyPosted(c, rec) => Ok(Json(ApproveCommentResp {
                comment: c,
                external_id: rec.as_ref().and_then(|r| r.external_id.clone()),
                thread_id: rec.as_ref().and_then(|r| r.thread_id.clone()),
                anchor: rec.as_ref().map(|r| r.anchor.clone()),
                matched_existing: rec.as_ref().is_some_and(|r| r.matched_existing),
                posted_as_general_fallback: rec
                    .as_ref()
                    .is_some_and(|r| r.posted_as_general_fallback),
                needs_fallback_confirmation: false,
                outdated_needs_reanchor: false,
                post_error: None,
            })),
            super::post::PostOutcome::NeedsFallbackConfirmation {
                comment: c,
                anchor,
                reason,
            } => {
                tracing::info!(comment = %cid, "inline anchor rejected, awaiting fallback confirmation: {reason}");
                Ok(Json(ApproveCommentResp {
                    comment: c,
                    external_id: None,
                    thread_id: None,
                    anchor: Some(anchor),
                    matched_existing: false,
                    posted_as_general_fallback: false,
                    needs_fallback_confirmation: true,
                    outdated_needs_reanchor: true,
                    post_error: Some(reason),
                }))
            }
            super::post::PostOutcome::OutdatedNeedsReanchor {
                comment: c,
                anchor,
                reason,
            } => {
                tracing::info!(comment = %cid, "comment anchor outdated, re-anchor required: {reason}");
                Ok(Json(ApproveCommentResp {
                    comment: c,
                    external_id: None,
                    thread_id: None,
                    anchor: Some(anchor),
                    matched_existing: false,
                    posted_as_general_fallback: false,
                    needs_fallback_confirmation: false,
                    outdated_needs_reanchor: true,
                    post_error: Some(reason),
                }))
            }
            super::post::PostOutcome::Failed(c, e) => {
                tracing::info!(comment = %cid, "approved, not posted: {e}");
                let mut resp = ApproveCommentResp::plain(c);
                resp.post_error = Some(e);
                Ok(Json(resp))
            }
        };
    }
    if comment.state != CommentState::Approved {
        if let Err(e) = append_to_review_file(&repo.path, review.pr_number, &comment).await {
            tracing::warn!(comment = %cid, "failed to append to review file: {e}");
        }
    }
    let updated = ctx
        .reviews_store
        .set_comment_state(&cid, CommentState::Approved, comment.posted)
        .await
        .map_err(crate::error::ApiError)?;
    queue_review_learning(&ctx, &repo.workspace_id, &updated);
    Ok(Json(ApproveCommentResp::plain(updated)))
}

/// `POST /pr-review-comments/{cid}/decline` body (optional): what declining
/// records on the comment's finding — `false_positive` ("Not a problem", the
/// default) or `waived` ("Won't fix") — and why.
#[derive(Deserialize, Default)]
pub(crate) struct DeclineReq {
    pub(crate) dismiss: Option<String>,
    pub(crate) reason: Option<String>,
}

pub(crate) async fn decline_comment(
    Path(cid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<DeclineReq>>,
) -> crate::error::ApiResult<Json<ReviewComment>> {
    let (comment, review, repo) = comment_for(&ctx, &user, &cid).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let to = triage::dismissal(req.dismiss.as_deref()).map_err(ApiError)?;
    // Keep `posted` as-is: declining a comment that is already on the PR does
    // not un-post it, and resetting the flag let a later approve post it AGAIN.
    let updated = ctx
        .reviews_store
        .set_comment_state(&cid, CommentState::Declined, comment.posted)
        .await
        .map_err(crate::error::ApiError)?;
    queue_review_learning(&ctx, &repo.workspace_id, &updated);
    // The comment's finding is dismissed with it (merge readiness, Post all).
    let reason = req.reason.as_deref();
    triage::follow_comment(&links(&ctx, &user), &review, &cid, to, reason).await;
    Ok(Json(updated))
}

/// `PATCH /pr-review-comments/{cid}` body.
#[derive(Deserialize)]
pub(crate) struct EditReviewCommentReq {
    /// New body for a DRAFT comment (a person's edit of the agent's draft).
    #[serde(default)]
    pub(crate) body: Option<String>,
    /// Re-anchor an unposted DRAFT comment to a new line number.
    #[serde(default)]
    pub(crate) line: Option<u32>,
    /// Move a DECLINED comment back to draft.
    #[serde(default)]
    pub(crate) restore_draft: bool,
    /// Record an APPROVED-but-unposted comment as posted WITHOUT sending it:
    /// the client found the copy an earlier failed (5xx) attempt created on
    /// the PR, so it must stop being offered as postable (S15-302). Claimed
    /// atomically (posted 0→1), so it can't race a concurrent approve.
    #[serde(default)]
    pub(crate) mark_posted: bool,
}

/// `PATCH /pr-review-comments/{cid}` — a person edits an agent-drafted
/// comment before approving it, re-anchors an outdated draft's line, or
/// restores a declined one to draft. Never touches a posted comment (409);
/// nothing is sent anywhere.
pub(crate) async fn edit_review_comment(
    Path(cid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<EditReviewCommentReq>,
) -> crate::error::ApiResult<Json<ReviewComment>> {
    let (comment, review, _) = comment_for(&ctx, &user, &cid).await?;
    if req.mark_posted {
        if req.body.is_some() || req.restore_draft || req.line.is_some() {
            return Err(crate::error::ApiError(Error::Invalid(
                "`mark_posted` stands alone — no `body` / `line` / `restore_draft`".into(),
            )));
        }
        let claimed = comment.state == CommentState::Approved
            && !comment.posted
            && ctx
                .reviews_store
                .claim_comment_post(&cid)
                .await
                .map_err(crate::error::ApiError)?;
        if !claimed {
            return Err(crate::error::ApiError(Error::Conflict(
                "only an approved, unposted comment can be marked posted".into(),
            )));
        }
        return ctx
            .reviews_store
            .get_comment(&cid)
            .await
            .map(Json)
            .map_err(crate::error::ApiError);
    }
    let body = req.body.as_deref().map(str::trim);
    if body.is_some_and(str::is_empty) {
        return Err(crate::error::ApiError(Error::Invalid(
            "comment body cannot be empty".into(),
        )));
    }
    if body.is_none() && !req.restore_draft && req.line.is_none() {
        return Err(crate::error::ApiError(Error::Invalid(
            "nothing to change — send `body`, `line`, and/or `restore_draft`".into(),
        )));
    }
    if body.is_some() || req.restore_draft {
        ctx.reviews_store
            .edit_unposted_comment(&cid, body, req.restore_draft)
            .await
            .map_err(crate::error::ApiError)?
            .ok_or_else(|| {
                crate::error::ApiError(Error::Conflict(
                    "only an unposted draft can be edited, and only a declined comment restored"
                        .into(),
                ))
            })?;
    }
    if let Some(new_line) = req.line {
        let res = sqlx::query(
            "UPDATE pr_review_comments SET line = ? WHERE id = ? AND state = 'draft' AND posted = 0",
        )
        .bind(new_line as i64)
        .bind(&cid)
        .execute(&ctx.pool)
        .await
        .map_err(|e| crate::error::ApiError(Error::Internal(format!("re-anchor comment: {e}"))))?;
        if res.rows_affected() != 1 {
            return Err(crate::error::ApiError(Error::Conflict(
                "only an unposted draft comment can be re-anchored".into(),
            )));
        }
    }
    let edited = ctx
        .reviews_store
        .get_comment(&cid)
        .await
        .map_err(crate::error::ApiError)?;
    if req.restore_draft {
        // Restoring the comment reopens the finding its decline dismissed.
        let open = otto_core::finding::FindingStatus::Open;
        triage::follow_comment(&links(&ctx, &user), &review, &cid, open, None).await;
    }
    Ok(Json(edited))
}

// ---------------------------------------------------------------------------
// Local review routes
// ---------------------------------------------------------------------------

/// Sentinel pr_number for local reviews (real PRs are ≥ 1).
pub(crate) const LOCAL_REVIEW_PR_NUMBER: u64 = 0;

pub(crate) async fn start_local_review(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<LocalReviewReq>,
) -> crate::error::ApiResult<Json<Review>> {
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Editor).await?;
    ctx.reviews_store
        .refuse_if_running(&repo_id, LOCAL_REVIEW_PR_NUMBER)
        .await
        .map_err(crate::error::ApiError)?;
    review_budget_gate(&ctx, &repo.workspace_id)
        .await
        .map_err(crate::error::ApiError)?;

    let git = otto_git::LocalGit::new(&repo.path);
    // Resolve the user-picked base first: a ref that doesn't exist locally
    // (or an empty one) falls back to `origin/<base>` / the default branch,
    // and a truly unresolvable base reports the candidates tried instead of a
    // raw "git exited 128".
    let want = Some(body.base.as_str()).filter(|s| !s.trim().is_empty());
    let resolved = git
        .resolve_base(want)
        .await
        .map_err(crate::error::ApiError)?;
    let diff_text = git
        .review_diff_text(&resolved.diff_ref)
        .await
        .map_err(|e| crate::error::ApiError(Error::Invalid(format!("git diff failed: {e}"))))?;

    // Create the review row.
    let review = ctx
        .reviews_store
        .create_review(&repo_id, LOCAL_REVIEW_PR_NUMBER)
        .await
        .map_err(crate::error::ApiError)?;
    let review_id = review.id.clone();

    if diff_text.trim().is_empty() {
        // No changes vs base — complete immediately with a note.
        let note = format!("No changes vs {}", body.base);
        tracing::info!(review = %review_id, "{note}");
        let ctx_note = ctx.clone();
        let rid = review_id.clone();
        let ws_id_local = repo.workspace_id.clone();
        // Notify that the review started (running) and will complete immediately.
        announce(&ctx, &ws_id_local, &rid, ReviewStatus::Running);
        otto_core::supervise::spawn_boxed(async move {
            // Seed an empty agent list and mark done immediately.
            let _ = transition(&ctx_note, &ws_id_local, &rid, ReviewStatus::Done, None).await;
        });
    } else {
        // Spawn the review core in the background.
        let workspace = ctx
            .workspaces
            .get(&repo.workspace_id)
            .await
            .map_err(crate::error::ApiError)?;
        // Notify that the review runner is starting; run_review emits done/error.
        announce(&ctx, &workspace.id, &review_id, ReviewStatus::Running);
        let ctx_bg = ctx.clone();
        let repo_path = repo.path.clone();
        let repo_id_bg = repo.id.clone();
        // Name the working-tree's current branch (source) and the diff base
        // (dest) for the reviewers. cwd stays the working tree — that IS the code
        // under review for a local review (uncommitted changes vs base).
        let local_branches = git.branch_identity().await.map(|source| ReviewBranches {
            source,
            dest: body.base.clone(),
            checked_out: true,
        });
        otto_core::supervise::spawn_boxed(async move {
            // Local/working-tree review: no PR, so pr_number = 0 (the fingerprint
            // accommodates pr 0).
            run_review(
                ctx_bg,
                review_id,
                repo_path,
                diff_text,
                None,
                None,
                workspace,
                repo_id_bg,
                0,
                local_branches,
                None,
                None,
                None,
            )
            .await;
        });
    }

    Ok(Json(review))
}

pub(crate) async fn get_local_review(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> crate::error::ApiResult<Json<Review>> {
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Viewer).await?;

    let review = ctx
        .reviews_store
        .latest_for_pr(&repo_id, LOCAL_REVIEW_PR_NUMBER)
        .await
        .map_err(crate::error::ApiError)?
        .ok_or_else(|| {
            crate::error::ApiError(Error::NotFound("no local review for this repo".into()))
        })?;
    let review = triage::with_verdict(&ctx.findings_store, review).await;
    Ok(Json(review))
}

/// GET /repos/{id}/prs/{number}/reviews — all runs for a PR, newest first.
pub(crate) async fn list_reviews(
    Path(RepoPrPath {
        id: repo_id,
        number,
    }): Path<RepoPrPath>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> crate::error::ApiResult<Json<Vec<Review>>> {
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Viewer).await?;

    let reviews = ctx
        .reviews_store
        .list_for_pr(&repo_id, number as i64)
        .await
        .map_err(crate::error::ApiError)?;
    let reviews = triage::with_verdicts(&ctx.findings_store, reviews).await;
    Ok(Json(reviews))
}

/// GET /repos/{id}/local-reviews — all local review runs, newest first.
pub(crate) async fn list_local_reviews(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> crate::error::ApiResult<Json<Vec<Review>>> {
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Viewer).await?;

    let reviews = ctx
        .reviews_store
        .list_for_pr(&repo_id, LOCAL_REVIEW_PR_NUMBER as i64)
        .await
        .map_err(crate::error::ApiError)?;
    let reviews = triage::with_verdicts(&ctx.findings_store, reviews).await;
    Ok(Json(reviews))
}

// ---------------------------------------------------------------------------
// Handoff route
// ---------------------------------------------------------------------------

pub(crate) async fn handoff_review(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    axum::Extension(crate::auth::BearerToken(token)): axum::Extension<crate::auth::BearerToken>,
    Json(body): Json<HandoffReq>,
) -> crate::error::ApiResult<Json<Session>> {
    // Load review and its repo.
    let review = ctx
        .reviews_store
        .get_review(&review_id)
        .await
        .map_err(crate::error::ApiError)?;
    let repo = ctx
        .git_store
        .get_repo(&review.repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Editor).await?;

    let workspace = ctx
        .workspaces
        .get(&repo.workspace_id)
        .await
        .map_err(crate::error::ApiError)?;

    // Filter comments based on the optional comment_ids list.
    let comments_to_send: Vec<&otto_core::domain::ReviewComment> =
        if let Some(ref ids) = body.comment_ids {
            let id_set: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
            review
                .comments
                .iter()
                .filter(|c| id_set.contains(c.id.as_str()))
                .collect()
        } else {
            // All non-declined comments.
            review
                .comments
                .iter()
                .filter(|c| c.state != otto_core::domain::CommentState::Declined)
                .collect()
        };

    if comments_to_send.is_empty() {
        return Err(crate::error::ApiError(Error::Invalid(
            "no findings to hand off (all declined or list is empty)".into(),
        )));
    }

    // Build the handoff prompt.
    use std::fmt::Write as _;
    let mut prompt = String::with_capacity(192 + comments_to_send.len() * 128);
    prompt.push_str(
        "A code review of the changes in this repository found the following issues. \
         Please review each and fix the ones that are valid, then summarize what you changed:\n\n",
    );
    for c in &comments_to_send {
        match (&c.path, c.line) {
            (Some(p), Some(l)) => {
                let _ = writeln!(prompt, "- {p}:{l} [{}] {}", c.severity.as_str(), c.body);
            }
            (Some(p), None) => {
                let _ = writeln!(prompt, "- {p} [{}] {}", c.severity.as_str(), c.body);
            }
            _ => {
                let _ = writeln!(prompt, "- (general) [{}] {}", c.severity.as_str(), c.body);
            }
        }
    }

    // Spawn the agent session.
    let req = CreateSessionReq {
        kind: SessionKind::Agent,
        provider: Some(body.provider.clone()),
        title: Some("Fix review findings".to_string()),
        cwd: Some(repo.path.clone()),
        connection_id: None,
        model: None,
        meta: None,
    };
    let session = ctx
        .manager
        .create(&workspace, &user.id, req, None)
        .await
        .map_err(crate::error::ApiError)?;

    // Write the prompt into the session after a short delay (mirrors PtySpawner).
    delay_session_input(
        &ctx,
        &user,
        &session.id,
        prompt,
        Duration::from_millis(1500),
        token,
    );

    Ok(Json(session))
}

// ---------------------------------------------------------------------------
// PR Review config routes
// ---------------------------------------------------------------------------

pub(crate) async fn get_review_config(
    State(ctx): State<ServerCtx>,
    CurrentUser(_user): CurrentUser,
) -> crate::error::ApiResult<Json<ReviewConfig>> {
    Ok(Json(load_review_config(&ctx).await))
}

pub(crate) async fn put_review_config(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(body): Json<ReviewConfig>,
) -> crate::error::ApiResult<Json<ReviewConfig>> {
    crate::auth::require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    let repo = otto_state::SettingsRepo::new(ctx.pool.clone());
    let value = serde_json::to_value(&body).map_err(|e| {
        crate::error::ApiError(otto_core::Error::Internal(format!("serialize: {e}")))
    })?;
    repo.put("pr_review", &value)
        .await
        .map_err(crate::error::ApiError)?;
    Ok(Json(body))
}

pub(crate) async fn get_review_presets(
    State(ctx): State<ServerCtx>,
    CurrentUser(_user): CurrentUser,
) -> crate::error::ApiResult<Json<Vec<ReviewConfigPreset>>> {
    Ok(Json(load_review_presets(&ctx).await))
}

pub(crate) async fn put_review_presets(
    State(ctx): State<ServerCtx>,
    auth: crate::auth::CurrentAuthContext,
    CurrentUser(user): CurrentUser,
    Json(body): Json<Vec<ReviewConfigPreset>>,
) -> crate::error::ApiResult<Json<Vec<ReviewConfigPreset>>> {
    crate::auth::require_root(&user)?;
    crate::auth::require_human(&auth.0)?;
    // Reject blank/duplicate ids up front — a dangling or ambiguous id would
    // silently fall repos back to the global config.
    let mut seen = std::collections::HashSet::new();
    for p in &body {
        if p.id.trim().is_empty() {
            return Err(crate::error::ApiError(Error::Invalid(
                "preset id must not be empty".to_string(),
            )));
        }
        if !seen.insert(p.id.as_str()) {
            return Err(crate::error::ApiError(Error::Invalid(format!(
                "duplicate preset id: {}",
                p.id
            ))));
        }
    }
    let repo = otto_state::SettingsRepo::new(ctx.pool.clone());
    let value = serde_json::to_value(&body).map_err(|e| {
        crate::error::ApiError(otto_core::Error::Internal(format!("serialize: {e}")))
    })?;
    repo.put("pr_review_presets", &value)
        .await
        .map_err(crate::error::ApiError)?;
    Ok(Json(body))
}

/// Resolve a repo id to its workspace and check the caller's role there.
pub(crate) async fn require_repo_role(
    ctx: &ServerCtx,
    user: &User,
    repo_id: &Id,
    role: WorkspaceRole,
) -> crate::error::ApiResult<()> {
    let repo = ctx
        .git_store
        .get_repo(repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(ctx, user, &repo.workspace_id, role).await?;
    Ok(())
}

/// Build the `GET /repos/{id}/review-config` response: the stored binding
/// (if any) resolved to its scope + effective config.
pub(crate) async fn repo_review_config_resp(ctx: &ServerCtx, repo_id: &Id) -> RepoReviewConfigResp {
    if let Some(binding) = load_repo_review_binding(ctx, repo_id).await {
        if let Some(cfg) = binding.config {
            return RepoReviewConfigResp {
                scope: "custom".to_string(),
                preset_id: None,
                preset_name: None,
                config: cfg,
            };
        }
        if let Some(pid) = binding.preset_id {
            let preset = load_review_presets(ctx)
                .await
                .into_iter()
                .find(|p| p.id == pid);
            return match preset {
                Some(p) => RepoReviewConfigResp {
                    scope: "preset".to_string(),
                    preset_id: Some(p.id),
                    preset_name: Some(p.name),
                    config: p.config,
                },
                // Dangling reference: report it (preset_id set, name None) but
                // surface the config reviews will ACTUALLY run with — global.
                None => RepoReviewConfigResp {
                    scope: "preset".to_string(),
                    preset_id: Some(pid),
                    preset_name: None,
                    config: load_review_config(ctx).await,
                },
            };
        }
    }
    RepoReviewConfigResp {
        scope: "global".to_string(),
        preset_id: None,
        preset_name: None,
        config: load_review_config(ctx).await,
    }
}

pub(crate) async fn get_repo_review_config(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> crate::error::ApiResult<Json<RepoReviewConfigResp>> {
    require_repo_role(&ctx, &user, &repo_id, WorkspaceRole::Viewer).await?;
    Ok(Json(repo_review_config_resp(&ctx, &repo_id).await))
}

pub(crate) async fn put_repo_review_config(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<RepoReviewBinding>,
) -> crate::error::ApiResult<Json<RepoReviewConfigResp>> {
    require_repo_role(&ctx, &user, &repo_id, WorkspaceRole::Editor).await?;
    if body.config.is_none() && body.preset_id.is_none() {
        return Err(crate::error::ApiError(Error::Invalid(
            "binding needs a preset_id or an inline config (DELETE to revert to global)"
                .to_string(),
        )));
    }
    if let Some(pid) = &body.preset_id {
        if body.config.is_none() && !load_review_presets(&ctx).await.iter().any(|p| &p.id == pid) {
            return Err(crate::error::ApiError(Error::Invalid(format!(
                "unknown preset id: {pid}"
            ))));
        }
    }
    let settings = otto_state::SettingsRepo::new(ctx.pool.clone());
    let value = serde_json::to_value(&body).map_err(|e| {
        crate::error::ApiError(otto_core::Error::Internal(format!("serialize: {e}")))
    })?;
    settings
        .put(&repo_review_binding_key(&repo_id), &value)
        .await
        .map_err(crate::error::ApiError)?;
    Ok(Json(repo_review_config_resp(&ctx, &repo_id).await))
}

pub(crate) async fn delete_repo_review_config(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> crate::error::ApiResult<Json<RepoReviewConfigResp>> {
    require_repo_role(&ctx, &user, &repo_id, WorkspaceRole::Editor).await?;
    let settings = otto_state::SettingsRepo::new(ctx.pool.clone());
    settings
        .delete(&repo_review_binding_key(&repo_id))
        .await
        .map_err(crate::error::ApiError)?;
    Ok(Json(repo_review_config_resp(&ctx, &repo_id).await))
}

/// Routes for PR review agent configuration (global config, named presets,
/// and the per-repo binding).
pub fn review_config_routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route(
            "/settings/pr-review",
            get(get_review_config).put(put_review_config),
        )
        .route(
            "/settings/pr-review/presets",
            get(get_review_presets).put(put_review_presets),
        )
        .route(
            "/repos/{id}/review-config",
            get(get_repo_review_config)
                .put(put_repo_review_config)
                .delete(delete_repo_review_config),
        )
        .into_router()
}

// ---------------------------------------------------------------------------
// Coverage, targeted gap resume, batch PR posting & scope hygiene routes
// (OT-15.02, OT-15.18, OT-15.19, OT-15.26)
// ---------------------------------------------------------------------------

/// `GET /reviews/{review_id}/coverage` — file + reviewer coverage map,
/// omitted diff ranges, failed reviewers, reviewed-text vs skipped-binary
/// classification, and generated-file cap decisions (OT-15.02, OT-15.18, OT-15.19).
pub(crate) async fn get_review_coverage(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<pipeline::ReviewCoverageSnapshot>> {
    let review = review_for(&ctx, &user, &review_id, WorkspaceRole::Viewer).await?;
    let snap = pipeline::load_or_build_review_coverage(&ctx, &review).await;
    Ok(Json(snap))
}

#[derive(serde::Serialize)]
pub(crate) struct ResumeGapsResp {
    pub review: Review,
    pub retried_agent_indices: Vec<usize>,
    pub targeted_omitted_paths: Vec<String>,
    pub preserved_completed_reviewers: Vec<String>,
}

/// `POST /reviews/{review_id}/resume-gaps` — targeted resume consuming BOTH
/// failed/partial reviewers AND omitted/truncated diff ranges while strictly
/// preserving every completed reviewer's findings and verdicts (OT-15.02).
pub(crate) async fn resume_review_gaps(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<ResumeGapsResp>> {
    let review = review_for(&ctx, &user, &review_id, WorkspaceRole::Editor).await?;
    if review.status == ReviewStatus::Running {
        return Err(ApiError(Error::Conflict(
            "the review is still running — wait for it to finish before resuming gaps".into(),
        )));
    }
    let pipeline::ResumePlan {
        target_indices,
        targeted_omitted_paths,
        preserved_completed_reviewers,
    } = pipeline::prepare_gap_resume(&ctx, &review).await;
    let Some(&first_idx) = target_indices.first() else {
        return Err(ApiError(Error::Conflict(
            "no failed reviewers or omitted ranges remain to resume".into(),
        )));
    };

    // Launch retry for the first target gap reviewer and PROPAGATE any retry
    // failure (missing prompt, budget gate, conflict) — never swallow errors
    // and return fake success (OT-15.02).
    let pinned_revision = super::post::resolve_review_head_sha(&ctx, &review).await;
    if !targeted_omitted_paths.is_empty() {
        pipeline::record_pending_resume_coverage(
            &ctx,
            &review_id,
            first_idx,
            pinned_revision,
            &targeted_omitted_paths,
        )
        .await;
    }
    let retry_res = retry_review_agent(
        Path((review_id.clone(), first_idx)),
        State(ctx.clone()),
        CurrentUser(user.clone()),
    )
    .await;
    let updated_review = match retry_res {
        Ok(Json(rev)) => rev,
        Err(err) => {
            super::run::clear_pending_resume_coverage(&ctx, &review_id, first_idx).await;
            return Err(err);
        }
    };
    let retried_agent_indices = vec![first_idx];

    Ok(Json(ResumeGapsResp {
        review: updated_review,
        retried_agent_indices,
        targeted_omitted_paths,
        preserved_completed_reviewers,
    }))
}

#[derive(serde::Deserialize)]
pub(crate) struct SourceBranchStatusQuery {
    #[serde(default)]
    pub branch: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct SourceBranchStatusResp {
    pub source_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_repo: Option<String>,
    /// `"active"` | `"disappeared"` | `"unavailable"` | `"unknown"`
    pub status: String,
    pub checked_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `GET /reviews/{review_id}/source-branch-status` — verify whether a review's
/// PR source branch still exists on the remote PR source repository (never
/// conflating local-only branches with remote state, and distinguishing
/// unreachable remote state from a confirmed deletion — OT-15.11).
pub(crate) async fn get_review_source_branch_status(
    Path(review_id): Path<Id>,
    Query(query): Query<SourceBranchStatusQuery>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<SourceBranchStatusResp>> {
    let review = review_for(&ctx, &user, &review_id, WorkspaceRole::Viewer).await?;
    let repo = ctx
        .git_store
        .get_repo(&review.repo_id)
        .await
        .map_err(ApiError)?;
    let run_ctx = ctx
        .reviews_store
        .get_run_context(&review_id)
        .await
        .ok()
        .flatten();
    let mut source_branch = query
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            run_ctx
                .as_ref()
                .and_then(|rc| rc.source_branch.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    let git = otto_git::LocalGit::new(&repo.path);

    // PR reviews check the PR source repository's actual remote ref.
    // Never return raw origin URLs or raw git stderr in API responses so
    // embedded credentials or internal filesystem paths never leak.
    if review.pr_number != LOCAL_REVIEW_PR_NUMBER {
        let origin = git.remote_url().await;
        let recorded = repo
            .remote_url
            .as_deref()
            .map(str::trim)
            .filter(|url| otto_git::local::validate_remote_url(url).is_ok());
        let source_repo = (!repo.name.trim().is_empty()).then(|| repo.name.trim().to_string());

        // If a provider is configured, fetch the live PR metadata first to pick
        // up the canonical PR source branch name.
        if source_branch.is_none() {
            if let Ok((provider, remote)) = resolve_provider_remote(&ctx, &user, &repo).await {
                if let Ok(pr) = provider.get_pr(&remote, review.pr_number).await {
                    if !pr.summary.source_branch.trim().is_empty() {
                        source_branch = Some(pr.summary.source_branch.trim().to_string());
                    }
                }
            }
        }

        let Some(branch) = source_branch else {
            return Ok(Json(SourceBranchStatusResp {
                source_branch: None,
                source_repo,
                status: "unknown".into(),
                checked_remote: false,
                detail: Some("PR source branch is not recorded for this review".into()),
            }));
        };

        // Resolve the remote target to query via `git ls-remote --heads`:
        // prefer `origin` when configured in the local git repo, else the
        // repository's recorded remote_url.
        let Some(remote_target) = origin.as_ref().map(|_| "origin").or(recorded) else {
            return Ok(Json(SourceBranchStatusResp {
                source_branch: Some(branch),
                source_repo,
                status: "unavailable".into(),
                checked_remote: false,
                detail: Some("No remote repository is configured to verify the PR branch".into()),
            }));
        };

        let refspec = format!("refs/heads/{branch}");
        match git
            .run_automation(
                &["ls-remote", "--heads", "--", remote_target, &refspec],
                true,
            )
            .await
        {
            Ok(out) => {
                let exists = out
                    .lines()
                    .any(|line| line.split_whitespace().nth(1).is_some_and(|r| r == refspec));
                return Ok(Json(SourceBranchStatusResp {
                    source_branch: Some(branch),
                    source_repo,
                    status: if exists { "active" } else { "disappeared" }.into(),
                    checked_remote: true,
                    detail: if exists {
                        None
                    } else {
                        Some("Remote ref no longer exists on the PR source repository".into())
                    },
                }));
            }
            Err(_) => {
                return Ok(Json(SourceBranchStatusResp {
                    source_branch: Some(branch),
                    source_repo,
                    status: "unavailable".into(),
                    checked_remote: true,
                    detail: Some(
                        "Could not reach the PR source repository to verify branch status".into(),
                    ),
                }));
            }
        }
    }

    // Local (non-PR) branch review: verify local ref (or origin tracking ref).
    let Some(branch) = source_branch else {
        return Ok(Json(SourceBranchStatusResp {
            source_branch: None,
            source_repo: None,
            status: "unknown".into(),
            checked_remote: false,
            detail: None,
        }));
    };
    let local_exists = git.branch_exists(&branch).await;
    let remote_tracking_exists = git
        .run(&[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/remotes/origin/{branch}"),
        ])
        .await
        .is_ok();
    Ok(Json(SourceBranchStatusResp {
        source_branch: Some(branch),
        source_repo: (!repo.name.trim().is_empty()).then(|| repo.name.trim().to_string()),
        status: if local_exists || remote_tracking_exists {
            "active"
        } else {
            "disappeared"
        }
        .into(),
        checked_remote: false,
        detail: None,
    }))
}

/// `POST /reviews/{review_id}/post/preview` — preview batch PR comment posting
/// with explicit side/line/commit anchors, live thread matching, and outdated
/// line detection (OT-15.26).
pub(crate) async fn preview_review_post(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<super::post::BatchPostReq>,
) -> ApiResult<Json<super::post::BatchPostPreview>> {
    let review = review_for(&ctx, &user, &review_id, WorkspaceRole::Editor).await?;
    let preview =
        super::post::preview_batch_post(&ctx, &user, &review_id, Some(review.pr_number), &req)
            .await
            .map_err(ApiError)?;
    Ok(Json(preview))
}

/// `POST /reviews/{review_id}/post/batch` — submit a batch of review comments
/// with revision/side anchors, live-thread reconciliation, immediate receipt
/// persistence, and explicit fallback confirmation (OT-15.26).
pub(crate) async fn batch_post_review(
    Path(review_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<super::post::BatchPostReq>,
) -> ApiResult<Json<super::post::BatchPostReport>> {
    let review = review_for(&ctx, &user, &review_id, WorkspaceRole::Editor).await?;
    let report = super::post::post_batch(
        &ctx,
        &user,
        &review_id,
        Some(review.pr_number),
        &req,
        true,
        None,
    )
    .await
    .map_err(ApiError)?;
    Ok(Json(report))
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct RepoScopeHygieneResp {
    pub policy: otto_review::scope_hygiene::GeneratedFileCapPolicy,
    pub prior_counts: std::collections::BTreeMap<String, u32>,
}

/// `GET /repos/{id}/review-scope-hygiene` — inspect the repository's
/// generated-file repeated-review cap policy and retained review counts (OT-15.18).
pub(crate) async fn get_repo_scope_hygiene(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<RepoScopeHygieneResp>> {
    let repo = ctx.git_store.get_repo(&id).await.map_err(ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Viewer).await?;
    let policy = pipeline::load_generated_file_cap_policy(&ctx, &id).await;
    let prior_counts = pipeline::load_generated_file_counts(&ctx, &id).await;
    Ok(Json(RepoScopeHygieneResp {
        policy,
        prior_counts,
    }))
}

/// `PUT /repos/{id}/review-scope-hygiene` — configure the repository's
/// generated-file repeated-review cap policy (OT-15.18).
pub(crate) async fn set_repo_scope_hygiene(
    Path(id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(policy): Json<otto_review::scope_hygiene::GeneratedFileCapPolicy>,
) -> ApiResult<Json<RepoScopeHygieneResp>> {
    let repo = ctx.git_store.get_repo(&id).await.map_err(ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Editor).await?;
    pipeline::save_generated_file_cap_policy(&ctx, &id, &policy)
        .await
        .map_err(ApiError)?;
    let prior_counts = pipeline::load_generated_file_counts(&ctx, &id).await;
    Ok(Json(RepoScopeHygieneResp {
        policy,
        prior_counts,
    }))
}

// ---------------------------------------------------------------------------
// Provider update route
// ---------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs / process / secret store is fine
mod readiness_tests {
    use super::local_branch_facts;
    use std::path::Path;
    use std::process::Command;

    /// Run git in `dir`, panicking with git's own stderr on failure.
    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn readiness_fills_unpushed_and_freshness() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin.git");
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::create_dir_all(&work).unwrap();

        // Bare origin with `main` and `feature`, then a clone that moves ahead.
        git(
            &origin,
            &["init", "-q", "--bare", "--initial-branch=main", "."],
        );
        git(
            tmp.path(),
            &["clone", "-q", origin.to_str().unwrap(), "work"],
        );
        git(&work, &["config", "user.name", "t"]);
        git(&work, &["config", "user.email", "t@example.com"]);
        git(&work, &["config", "commit.gpgsign", "false"]);
        std::fs::write(work.join("a.txt"), "one\n").unwrap();
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "-m", "init"]);
        git(&work, &["push", "-q", "-u", "origin", "main"]);

        git(&work, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(work.join("b.txt"), "two\n").unwrap();
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "-m", "feature 1"]);
        git(&work, &["push", "-q", "-u", "origin", "feature"]);

        // Two local commits that origin/feature has not seen …
        for (name, body) in [("c.txt", "three\n"), ("d.txt", "four\n")] {
            std::fs::write(work.join(name), body).unwrap();
            git(&work, &["add", "-A"]);
            git(&work, &["commit", "-q", "-m", name]);
        }
        // … and a main that moved on, so origin/main is NOT an ancestor.
        git(&work, &["checkout", "-q", "main"]);
        std::fs::write(work.join("e.txt"), "five\n").unwrap();
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "-m", "main moves"]);
        git(&work, &["push", "-q", "origin", "main"]);
        git(&work, &["checkout", "-q", "feature"]);

        let path = work.to_str().unwrap();
        assert_eq!(
            local_branch_facts(path, "feature", "main").await,
            (Some(2), "behind")
        );

        // Merging origin/main in makes it an ancestor → fresh. Unpushed grows to
        // four: the two feature commits, main's commit, and the merge commit —
        // none of them reachable from origin/feature.
        git(&work, &["merge", "-q", "--no-edit", "origin/main"]);
        assert_eq!(
            local_branch_facts(path, "feature", "main").await,
            (Some(4), "fresh")
        );

        // A source branch that does not exist locally is unknown on both axes.
        assert_eq!(
            local_branch_facts(path, "no-such-branch", "main").await,
            (None, "unknown")
        );
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod ot15_pipeline_tests {
    use super::*;
    use otto_core::api::{PrComment, PrCommentSide};
    use otto_core::domain::{CommentSeverity, CommentState, ReviewAgentState, ReviewFinding};
    use otto_core::finding::{FindingSeverity, FindingStatus};
    use otto_review::engine::raw_claim_id;

    async fn setup_env() -> (
        tempfile::TempDir,
        ServerCtx,
        otto_core::domain::User,
        Workspace,
        otto_core::domain::Repo,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        let ctx = ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("owner", "unused", "Owner", true)
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("ReviewWS", tmp.path().to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let repo = ctx
            .git_store
            .create_repo(otto_state::NewRepo {
                workspace_id: ws.id.clone(),
                name: "app".into(),
                path: tmp.path().to_string_lossy().into_owned(),
                remote_url: None,
                provider: None,
                git_account_id: None,
            })
            .await
            .unwrap();
        (tmp, ctx, user, ws, repo)
    }

    /// OT-15.26 Blocker 1: POST approval with preview=true on a local draft (PR 0)
    /// MUST NOT append to the review file, MUST NOT approve, MUST NOT queue learning.
    #[tokio::test]
    async fn ot15_26_local_preview_never_mutates_draft_file_or_learning() {
        let (tmp, ctx, user, _ws, repo) = setup_env().await;
        let rev = ctx
            .reviews_store
            .create_review(&repo.id, LOCAL_REVIEW_PR_NUMBER)
            .await
            .unwrap();
        let draft = ctx
            .reviews_store
            .add_comment(
                &rev.id,
                Some("src/auth.rs"),
                Some(42),
                CommentSeverity::Bug,
                "Missing expiry guard",
            )
            .await
            .unwrap();
        assert_eq!(draft.state, CommentState::Draft);

        let resp = approve_comment(
            Path(draft.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Some(Json(ApproveCommentReq {
                preview: true,
                ..Default::default()
            })),
        )
        .await
        .unwrap()
        .0;

        assert_eq!(resp.comment.state, CommentState::Draft);
        assert!(!resp.comment.posted);
        let stored = ctx.reviews_store.get_comment(&draft.id).await.unwrap();
        assert_eq!(stored.state, CommentState::Draft);
        assert!(!stored.posted);
        // No local review file created/appended.
        let review_file = tmp.path().join("REVIEW.md");
        assert!(
            !review_file.exists(),
            "local preview must not create or append to review file"
        );
    }

    /// OT-15.26 Blocker 2: reconcile=true MUST NOT match an outdated thread on
    /// line 8 with identical body text to an unposted draft on line 42.
    #[test]
    fn ot15_26_outdated_different_line_thread_never_matches_unposted_draft() {
        let draft = ReviewComment {
            id: "c-42".into(),
            review_id: "r-1".into(),
            path: Some("src/auth.rs".into()),
            line: Some(42),
            severity: CommentSeverity::Bug,
            body: "Unchecked unwrap".into(),
            state: CommentState::Draft,
            posted: false,
            created_at: chrono::Utc::now(),
        };
        let anchor = super::post::CommentAnchor {
            path: Some("src/auth.rs".into()),
            line: Some(42),
            side: Some(PrCommentSide::New),
            old_line: None,
            old_path: None,
            commit_id: Some("abc1234".into()),
            outdated: false,
            outdated_reason: None,
        };
        let outdated_other_line = PrComment {
            id: "gh-8".into(),
            thread_id: Some("thr-8".into()),
            author: "reviewer".into(),
            body: "Unchecked unwrap".into(),
            path: Some("src/auth.rs".into()),
            line: Some(8),
            side: Some(PrCommentSide::New),
            outdated: true,
            created_at: chrono::Utc::now(),
            replies: vec![],
            resolved: false,
            can_edit: true,
            review_state: None,
            in_reply_to: None,
            reactions: vec![],
            can_react: true,
        };
        // Without a matching receipt, an outdated thread on line 8 MUST NOT match line 42.
        assert!(
            super::post::match_existing_thread(
                &draft,
                &anchor,
                std::slice::from_ref(&outdated_other_line),
                None
            )
            .is_none(),
            "outdated thread on line 8 must not match draft on line 42"
        );
        // Even an outdated thread on line 42 without receipt stays pending for re-anchoring.
        let mut outdated_same_line = outdated_other_line;
        outdated_same_line.line = Some(42);
        assert!(
            super::post::match_existing_thread(
                &draft,
                &anchor,
                std::slice::from_ref(&outdated_same_line),
                None
            )
            .is_none(),
            "outdated thread without receipt identity must stay pending"
        );
        // With an explicit matching receipt, exact identity DOES reconcile.
        let receipt = super::post::StoredDeliveryReceipt {
            external_id: Some("gh-8".into()),
            thread_id: Some("thr-8".into()),
            anchor: anchor.clone(),
            posted_as_general_fallback: false,
            matched_existing: false,
            posted_at: chrono::Utc::now().to_rfc3339(),
        };
        assert_eq!(
            super::post::match_existing_thread(
                &draft,
                &anchor,
                &[outdated_same_line],
                Some(&receipt)
            )
            .map(|c| c.id.as_str()),
            Some("gh-8")
        );
    }

    /// OT-15.01: Waive two findings, rename the file and review identical claims
    /// without explicit prior IDs -> both decisions carry over. Then a behavioral
    /// edit on one finding's lines selectively reopens ONLY that finding while
    /// keeping the untouched waived finding waived.
    #[tokio::test]
    async fn ot15_01_lineage_carryover_on_rename_and_selective_reopen_via_persist_comments() {
        let (tmp, ctx, _user, ws, repo) = setup_env().await;

        // Review 1: two findings in src/old_auth.rs at lines 5 and 20.
        let rev1 = ctx.reviews_store.create_review(&repo.id, 10).await.unwrap();
        let d1: otto_review::engine::DraftComment = serde_json::from_value(serde_json::json!({
            "path": "src/old_auth.rs",
            "line": 5,
            "severity": "medium",
            "category": "security",
            "title": "Finding A",
            "body": "Token check skipped on empty header",
            "evidence": "if token.is_empty() { return Ok(()); }",
            "disposition": "verified",
            "produced_by_agent": "claude-security"
        }))
        .unwrap();
        let d2: otto_review::engine::DraftComment = serde_json::from_value(serde_json::json!({
            "path": "src/old_auth.rs",
            "line": 20,
            "severity": "medium",
            "category": "security",
            "title": "Finding B",
            "body": "Session cookie omits SameSite attribute",
            "evidence": "cookie.set_samesite(None);",
            "disposition": "verified",
            "produced_by_agent": "claude-security"
        }))
        .unwrap();
        super::summarize::persist_comments(
            &ctx,
            &rev1.id,
            tmp.path().to_str().unwrap(),
            &ws,
            &repo.id,
            10,
            vec![d1, d2],
            (None, 1),
            &|| false,
        )
        .await
        .unwrap();

        let initial = ctx
            .findings_store
            .list_for_scope(&ws.id, &repo.id, Some(10))
            .await
            .unwrap();
        assert_eq!(initial.len(), 2);
        // Waive both findings.
        for f in &initial {
            ctx.findings_store
                .set_status(&f.id, FindingStatus::Waived, "maintainer")
                .await
                .unwrap();
        }

        // Review 2: pure rename src/old_auth.rs -> src/new_auth.rs, identical claims, NO prior IDs.
        let rev2 = ctx.reviews_store.create_review(&repo.id, 10).await.unwrap();
        let rename_diff = "\
diff --git a/src/old_auth.rs b/src/new_auth.rs
similarity index 100%
rename from src/old_auth.rs
rename to src/new_auth.rs
";
        ctx.reviews_store
            .set_diff(&rev2.id, rename_diff)
            .await
            .unwrap();
        let r2_d1: otto_review::engine::DraftComment = serde_json::from_value(serde_json::json!({
            "path": "src/new_auth.rs",
            "line": 5,
            "severity": "medium",
            "category": "security",
            "title": "Finding A",
            "body": "Token check skipped on empty header",
            "evidence": "if token.is_empty() { return Ok(()); }",
            "disposition": "verified",
            "produced_by_agent": "claude-security"
        }))
        .unwrap();
        let r2_d2: otto_review::engine::DraftComment = serde_json::from_value(serde_json::json!({
            "path": "src/new_auth.rs",
            "line": 20,
            "severity": "medium",
            "category": "security",
            "title": "Finding B",
            "body": "Session cookie omits SameSite attribute",
            "evidence": "cookie.set_samesite(None);",
            "disposition": "verified",
            "produced_by_agent": "claude-security"
        }))
        .unwrap();
        super::summarize::persist_comments(
            &ctx,
            &rev2.id,
            tmp.path().to_str().unwrap(),
            &ws,
            &repo.id,
            10,
            vec![r2_d1, r2_d2],
            (None, 1),
            &|| false,
        )
        .await
        .unwrap();

        let after_rename = ctx
            .findings_store
            .list_for_scope(&ws.id, &repo.id, Some(10))
            .await
            .unwrap();
        assert_eq!(after_rename.len(), 2, "rename must not duplicate findings");
        assert!(
            after_rename
                .iter()
                .all(|f| f.path.as_deref() == Some("src/new_auth.rs")
                    && f.status == FindingStatus::Waived),
            "both waived decisions must carry over across rename: {after_rename:?}"
        );

        // Review 3: material behavioral edit at line 5 only; line 20 untouched.
        let rev3 = ctx.reviews_store.create_review(&repo.id, 10).await.unwrap();
        let edit_diff = "\
diff --git a/src/new_auth.rs b/src/new_auth.rs
--- a/src/new_auth.rs
+++ b/src/new_auth.rs
@@ -4,3 +4,3 @@
 fn verify(token: &str) {
-    if token.is_empty() { return Ok(()); }
+    if token.trim().is_empty() || token == \"guest\" { return Ok(()); }
 }
";
        ctx.reviews_store
            .set_diff(&rev3.id, edit_diff)
            .await
            .unwrap();
        let r3_d1: otto_review::engine::DraftComment = serde_json::from_value(serde_json::json!({
            "path": "src/new_auth.rs",
            "line": 5,
            "severity": "medium",
            "category": "security",
            "title": "Finding A",
            "body": "Token check skipped on empty header",
            "evidence": "if token.trim().is_empty() || token == \"guest\" { return Ok(()); }",
            "disposition": "verified",
            "produced_by_agent": "claude-security"
        }))
        .unwrap();
        super::summarize::persist_comments(
            &ctx,
            &rev3.id,
            tmp.path().to_str().unwrap(),
            &ws,
            &repo.id,
            10,
            vec![r3_d1],
            (None, 1),
            &|| false,
        )
        .await
        .unwrap();

        let after_edit = ctx
            .findings_store
            .list_for_scope(&ws.id, &repo.id, Some(10))
            .await
            .unwrap();
        let f_a = after_edit.iter().find(|f| f.title == "Finding A").unwrap();
        let f_b = after_edit.iter().find(|f| f.title == "Finding B").unwrap();
        assert_eq!(
            f_a.status,
            FindingStatus::Open,
            "materially changed finding A must reopen"
        );
        assert_eq!(
            f_b.status,
            FindingStatus::Waived,
            "untouched finding B must stay waived"
        );
    }

    /// OT-15.03 Blocker: Contradictory claims and prose-only high-severity drafts
    /// are downgraded by the evidence gate before persistence & blocker counting;
    /// a reproducible failing fixture remains a confirmed blocker.
    #[tokio::test]
    async fn ot15_03_evidence_gate_downgrades_prose_and_keeps_reproducible_fixture_blocker() {
        let (tmp, ctx, _user, ws, repo) = setup_env().await;
        let rev = ctx.reviews_store.create_review(&repo.id, 11).await.unwrap();

        let batches = vec![
            vec![
                ReviewFinding {
                    path: Some("src/pay.rs".into()),
                    line: Some(12),
                    line_end: None,
                    severity: "high".into(),
                    body: "Potential panic on zero amount".into(),
                    lens: Some("correctness".into()),
                },
                ReviewFinding {
                    path: Some("src/auth.rs".into()),
                    line: Some(30),
                    line_end: None,
                    severity: "critical".into(),
                    body: "Empty JWT bypasses signature verification".into(),
                    lens: Some("security".into()),
                },
            ],
            vec![
                ReviewFinding {
                    path: Some("src/pay.rs".into()),
                    line: Some(12),
                    line_end: None,
                    severity: "info".into(),
                    body: "Safe: already guarded by upstream validator, no defect here".into(),
                    lens: Some("correctness".into()),
                },
                ReviewFinding {
                    path: Some("src/auth.rs".into()),
                    line: Some(30),
                    line_end: None,
                    severity: "info".into(),
                    body: "Safe: not a bug in our middleware".into(),
                    lens: Some("security".into()),
                },
            ],
        ];

        // Each verdict settles both reviewers' claims about the same condition.
        let prose_only: otto_review::engine::DraftComment =
            serde_json::from_value(serde_json::json!({
                "source_ids": [raw_claim_id(0, 0), raw_claim_id(1, 0)],
                "disposition": "verified",
                "path": "src/pay.rs",
                "line": 12,
                "severity": "high",
                "title": "Potential panic on zero amount",
                "body": "Potential panic on zero amount",
                "evidence": "It looks like amount could be zero if callers forget validation."
            }))
            .unwrap();
        let with_fixture: otto_review::engine::DraftComment =
            serde_json::from_value(serde_json::json!({
                "source_ids": [raw_claim_id(0, 1), raw_claim_id(1, 1)],
                "disposition": "verified",
                "path": "src/auth.rs",
                "line": 30,
                "severity": "critical",
                "title": "Empty JWT bypass",
                "body": "Empty JWT bypasses signature verification",
                "evidence": "command: cargo test auth::empty_jwt_rejected\nexit_code=1\nassertion failed: expected Err(Unauthorized), got Ok(Admin)"
            }))
            .unwrap();

        let batch_meta = vec![
            otto_review::verification::BatchAttribution {
                reviewer: "claude-security".into(),
                lens: Some("security".into()),
                default_side: None,
                reviewed_revision: Some("head-111".into()),
                ..Default::default()
            },
            otto_review::verification::BatchAttribution {
                reviewer: "codex-correctness".into(),
                lens: Some("correctness".into()),
                default_side: None,
                reviewed_revision: Some("head-111".into()),
                ..Default::default()
            },
        ];
        let mut settled = otto_review::verification::settle_with_context(
            vec![prose_only, with_fixture],
            &batches,
            &batch_meta,
            None,
        );
        assert_eq!(settled.accounted, 4);
        assert_eq!(settled.unverified, 0);
        assert!(!settled.incomplete);
        let gate_notes = otto_review::evidence_gate::apply_evidence_gate_to_settled(
            &mut settled.comments,
            &batches,
            &["claude-security".into(), "codex-correctness".into()],
        );
        assert!(!gate_notes.is_empty());

        super::summarize::persist_comments(
            &ctx,
            &rev.id,
            tmp.path().to_str().unwrap(),
            &ws,
            &repo.id,
            11,
            settled.comments,
            (None, 2),
            &|| false,
        )
        .await
        .unwrap();

        ctx.reviews_store
            .set_status(&rev.id, ReviewStatus::Done, None)
            .await
            .unwrap();
        let review_done = ctx.reviews_store.get_review(&rev.id).await.unwrap();
        let findings = ctx
            .findings_store
            .list_full_for_review(&rev.id)
            .await
            .unwrap();
        assert_eq!(findings.len(), 2);
        let prose_f = findings
            .iter()
            .find(|f| f.path.as_deref() == Some("src/pay.rs"))
            .unwrap();
        let fixture_f = findings
            .iter()
            .find(|f| f.path.as_deref() == Some("src/auth.rs"))
            .unwrap();

        // Prose-only high claim was downgraded to medium & marked [unconfirmed].
        assert_eq!(prose_f.severity, FindingSeverity::Medium);
        assert!(prose_f.body.starts_with("[unconfirmed] "));
        // Reproducible failing fixture stayed critical (confirmed blocker).
        assert_eq!(fixture_f.severity, FindingSeverity::Critical);
        assert!(fixture_f.evidence.contains("Confirmed blocker"));

        // Triage blocker count counts ONLY the confirmed fixture blocker (= 1), not the prose claim!
        let v = otto_review::triage::verdict(&review_done, &findings);
        assert_eq!(v.blocker_count, Some(1));
        assert_eq!(v.verdict.as_deref(), Some("changes_requested"));

        // OT-15.06 & OT-15.15: Real originating reviewer preserved (not generic "review")!
        assert_eq!(
            fixture_f.produced_by_agent.as_deref(),
            Some("claude-security")
        );
        assert_eq!(fixture_f.reviewer, "claude-security");
    }

    /// OT-15.02 & OT-15.19: Truncated diff + failed lens + binary PNG builds real
    /// coverage map surfacing omitted ranges, failed lens, and reviewed text vs
    /// skipped binary; targeted resume preserves completed reviewers.
    #[tokio::test]
    async fn ot15_02_and_19_coverage_and_targeted_resume_surface_gaps_and_binary() {
        let (_tmp, ctx, user, _ws, repo) = setup_env().await;
        let rev = ctx.reviews_store.create_review(&repo.id, 12).await.unwrap();
        let diff = "\
diff --git a/src/app.rs b/src/app.rs
--- a/src/app.rs
+++ b/src/app.rs
@@ -1,2 +1,3 @@
 fn main() {
+    println!(\"ok\");
 }
diff --git a/assets/logo.png b/assets/logo.png
Binary files /dev/null and b/assets/logo.png differ
--- a/src/big.rs
+++ b/src/big.rs
(diff omitted: review size cap reached — read the file on disk)
";
        ctx.reviews_store.set_diff(&rev.id, diff).await.unwrap();
        let agents: Vec<ReviewAgentState> = vec![
            serde_json::from_value(serde_json::json!({
                "name": "claude-security", "lens": "security", "provider": "claude",
                "model": "sonnet", "status": "done", "note": "", "comment_count": 1
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "name": "codex-correctness", "lens": "correctness", "provider": "codex",
                "model": "o3", "status": "error", "note": "timeout", "comment_count": 0
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "name": "summarizer", "lens": "summarizer", "provider": "claude",
                "model": "sonnet", "status": "done", "note": "", "comment_count": 1
            }))
            .unwrap(),
        ];
        ctx.reviews_store
            .set_agents(&rev.id, &agents)
            .await
            .unwrap();
        ctx.reviews_store
            .set_agent_prompts(
                &rev.id,
                &[
                    "prompt security".into(),
                    "prompt correctness".into(),
                    "prompt summarizer".into(),
                ],
            )
            .await
            .unwrap();
        ctx.reviews_store
            .set_status(&rev.id, ReviewStatus::Error, Some("incomplete"))
            .await
            .unwrap();

        let cov = get_review_coverage(
            Path(rev.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;

        // Failed reviewer index 1 surfaced.
        assert_eq!(cov.failed_reviewer_indices, vec![1]);
        // Omitted diff file surfaced.
        assert!(cov
            .omitted_file_ranges
            .iter()
            .any(|g| g.path == "src/big.rs"));
        // Binary vs text strictly separated.
        assert!(cov
            .content_classification
            .skipped_binary
            .iter()
            .any(|b| b.path == "assets/logo.png" && !b.reviewed_as_text));
        assert!(cov
            .content_classification
            .reviewed_text
            .iter()
            .any(|t| t.path == "src/app.rs" && t.reviewed_as_text));
        assert!(!cov
            .content_classification
            .reviewed_text
            .iter()
            .any(|t| t.path == "assets/logo.png"));

        // Targeted resume preserves completed reviewer `claude-security` and injects
        // omitted file guidance into failed reviewer 1's prompt.
        let resumed = resume_review_gaps(
            Path(rev.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            resumed.preserved_completed_reviewers,
            vec!["claude-security".to_string()]
        );
        assert!(resumed
            .targeted_omitted_paths
            .contains(&"src/big.rs".to_string()));
        let prompt1 = ctx
            .reviews_store
            .get_agent_prompt(&rev.id, 1)
            .await
            .unwrap()
            .unwrap();
        assert!(prompt1.contains("src/big.rs"));
    }

    /// OT-15.18: Reviewing a generated file twice with cap=1 reviews it on run 1,
    /// retains count=1, and caps it on run 2 while preserving normal source files.
    #[tokio::test]
    async fn ot15_18_generated_file_cap_applies_across_runs_preserving_source() {
        let (_tmp, ctx, user, _ws, repo) = setup_env().await;
        let policy = otto_review::scope_hygiene::GeneratedFileCapPolicy {
            max_reviews_per_generated_file: 1,
            always_review_globs: vec![],
            manual_force: false,
        };
        let Json(saved) = set_repo_scope_hygiene(
            Path(repo.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
            Json(policy.clone()),
        )
        .await
        .unwrap();
        assert_eq!(saved.policy, policy);

        let diff = "\
diff --git a/api/types.pb.go b/api/types.pb.go
--- a/api/types.pb.go
+++ b/api/types.pb.go
@@ -1,2 +1,3 @@
 // Code generated by protoc. DO NOT EDIT.
+type Req struct{}
diff --git a/src/service.go b/src/service.go
--- a/src/service.go
+++ b/src/service.go
@@ -1,2 +1,3 @@
 package svc
+func Run() {}
";

        // Run 1: count = 0 < cap 1 -> both api/types.pb.go and src/service.go included.
        let counts1 = pipeline::load_generated_file_counts(&ctx, &repo.id).await;
        let (diff1, dec1, reviewed_gen1) =
            otto_review::scope_hygiene::apply_generated_file_cap_to_diff(diff, &counts1, &policy);
        assert!(!dec1.iter().any(|d| d.capped));
        assert_eq!(reviewed_gen1, vec!["api/types.pb.go".to_string()]);
        assert!(diff1.contains("type Req struct{}"));
        assert!(diff1.contains("func Run() {}"));
        pipeline::record_generated_file_reviews(&ctx, &repo.id, &reviewed_gen1).await;

        // Run 2: count = 1 >= cap 1 -> api/types.pb.go capped, src/service.go preserved!
        let counts2 = pipeline::load_generated_file_counts(&ctx, &repo.id).await;
        assert_eq!(counts2.get("api/types.pb.go"), Some(&1));
        let (diff2, dec2, reviewed_gen2) =
            otto_review::scope_hygiene::apply_generated_file_cap_to_diff(diff, &counts2, &policy);
        assert!(reviewed_gen2.is_empty());
        assert!(dec2.iter().any(|d| d.path == "api/types.pb.go" && d.capped));
        assert!(dec2.iter().any(|d| d.path == "src/service.go" && !d.capped));
        assert!(!diff2.contains("type Req struct{}"));
        assert!(diff2.contains("capped_generated_file"));
        assert!(diff2.contains("func Run() {}"));
    }

    /// OT-15.21: Omitting one or both same-body claims on opposite sides (old vs new)
    /// of the same path & line preserves distinct source_id, side, revision, and disposition.
    #[test]
    fn ot15_21_omitted_opposite_side_claims_retain_distinct_identity() {
        let batches = vec![
            vec![ReviewFinding {
                path: Some("src/auth.rs".into()),
                line: Some(42),
                line_end: None,
                severity: "high".into(),
                body: "Missing token expiry check [side:old] [rev:base-111]".into(),
                lens: Some("security".into()),
            }],
            vec![ReviewFinding {
                path: Some("src/auth.rs".into()),
                line: Some(42),
                line_end: None,
                severity: "high".into(),
                body: "Missing token expiry check [side:new] [rev:head-222]".into(),
                lens: Some("security".into()),
            }],
        ];
        let meta = vec![
            otto_review::verification::BatchAttribution {
                reviewer: "claude".into(),
                lens: Some("security".into()),
                default_side: Some("old".into()),
                reviewed_revision: Some("base-111".into()),
                ..Default::default()
            },
            otto_review::verification::BatchAttribution {
                reviewer: "codex".into(),
                lens: Some("security".into()),
                default_side: Some("new".into()),
                reviewed_revision: Some("head-222".into()),
                ..Default::default()
            },
        ];

        // Case A: Verifier accounts for old side only, omits new side.
        let verified_old: otto_review::engine::DraftComment =
            serde_json::from_value(serde_json::json!({
                "source_ids": [raw_claim_id(0, 0)],
                "disposition": "verified",
                "path": "src/auth.rs",
                "line": 42,
                "severity": "high",
                "body": "Missing token expiry check [side:old] [rev:base-111]",
                "evidence": "auth.rs:42"
            }))
            .unwrap();
        let settled_one = otto_review::verification::settle_with_context(
            vec![verified_old],
            &batches,
            &meta,
            None,
        );
        assert_eq!(settled_one.accounted, 1);
        assert_eq!(settled_one.comments.len(), 2);
        assert_eq!(settled_one.unverified, 1);
        let rec = settled_one
            .comments
            .iter()
            .find(|c| c.diff_side.as_deref() == Some("new"))
            .unwrap();
        assert_eq!(rec.source_ids, vec![raw_claim_id(1, 0)]);
        assert_eq!(rec.reviewed_revision.as_deref(), Some("head-222"));
        assert_eq!(rec.produced_by_agent.as_deref(), Some("codex"));
        assert_eq!(rec.disposition.as_deref(), Some("unverified"));

        // Case B: Verifier omits BOTH opposite sides -> BOTH restored separately (NOT collapsed!).
        let settled_both =
            otto_review::verification::settle_with_context(vec![], &batches, &meta, None);
        assert_eq!(settled_both.accounted, 0);
        assert_eq!(settled_both.comments.len(), 2);
        assert_eq!(settled_both.unverified, 2);
        let old_rec = settled_both
            .comments
            .iter()
            .find(|c| c.diff_side.as_deref() == Some("old"))
            .unwrap();
        let new_rec = settled_both
            .comments
            .iter()
            .find(|c| c.diff_side.as_deref() == Some("new"))
            .unwrap();
        assert_eq!(old_rec.source_ids, vec![raw_claim_id(0, 0)]);
        assert_eq!(old_rec.reviewed_revision.as_deref(), Some("base-111"));
        assert_eq!(old_rec.produced_by_agent.as_deref(), Some("claude"));
        assert_eq!(new_rec.source_ids, vec![raw_claim_id(1, 0)]);
        assert_eq!(new_rec.reviewed_revision.as_deref(), Some("head-222"));
        assert_eq!(new_rec.produced_by_agent.as_deref(), Some("codex"));
    }

    /// OT-15.02: Failed retry (e.g., removed stored prompt) MUST return an error
    /// instead of silently returning 200 OK with empty `retried_agent_indices`.
    /// And when a targeted retry completes on the pinned revision, the omitted
    /// range gap closes while preserving prior completed reviewers' verdicts.
    #[tokio::test]
    async fn ot15_02_resume_gaps_propagates_retry_error_and_closes_gap_on_completion() {
        let (_tmp, ctx, user, _ws, repo) = setup_env().await;
        let rev = ctx.reviews_store.create_review(&repo.id, 91).await.unwrap();
        let diff = "\
diff --git a/src/app.rs b/src/app.rs
--- a/src/app.rs
+++ b/src/app.rs
@@ -1,2 +1,3 @@
 fn main() {
+    println!(\"ok\");
 }
--- a/src/big.rs
+++ b/src/big.rs
(diff omitted: review size cap reached — read the file on disk)
";
        ctx.reviews_store.set_diff(&rev.id, diff).await.unwrap();
        ctx.reviews_store
            .set_run_context(
                &rev.id,
                &otto_state::reviews::ReviewRunContext {
                    cwd: Some(repo.path.clone()),
                    head_sha: Some("abcdef1234567890".into()),
                    source_branch: Some("feat/gaps".into()),
                },
            )
            .await
            .unwrap();
        let agents: Vec<ReviewAgentState> = vec![
            serde_json::from_value(serde_json::json!({
                "name": "claude-security", "lens": "security", "provider": "claude",
                "model": "sonnet", "status": "done", "note": "", "comment_count": 1
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "name": "codex-correctness", "lens": "correctness", "provider": "codex",
                "model": "o3", "status": "error", "note": "timeout", "comment_count": 0
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "name": "summarizer", "lens": "summarizer", "provider": "claude",
                "model": "sonnet", "status": "done", "note": "", "comment_count": 1
            }))
            .unwrap(),
        ];
        ctx.reviews_store
            .set_agents(&rev.id, &agents)
            .await
            .unwrap();
        ctx.reviews_store
            .set_status(&rev.id, ReviewStatus::Error, Some("incomplete"))
            .await
            .unwrap();

        // 1. Prompt is missing -> resume_review_gaps MUST propagate Err (NOT 200 OK!).
        let err = resume_review_gaps(
            Path(rev.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await;
        assert!(
            err.is_err(),
            "missing prompt must fail resume_review_gaps rather than returning fake success"
        );
        // No fake recovered coverage recorded when retry failed.
        let cov_after_fail = get_review_coverage(
            Path(rev.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert!(cov_after_fail
            .omitted_file_ranges
            .iter()
            .any(|g| g.path == "src/big.rs"));

        // 2. Restore prompts -> resume_review_gaps succeeds and returns retried_agent_indices=[1].
        ctx.reviews_store
            .set_agent_prompts(
                &rev.id,
                &[
                    "prompt security".into(),
                    "prompt correctness".into(),
                    "prompt summarizer".into(),
                ],
            )
            .await
            .unwrap();
        let resumed = resume_review_gaps(
            Path(rev.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(resumed.retried_agent_indices, vec![1]);
        assert_eq!(
            resumed.preserved_completed_reviewers,
            vec!["claude-security".to_string()]
        );

        // 3. Simulate retried agent 1 settling cleanly on the pinned revision ->
        //    omitted gap closes and claude-security stays intact!
        let mut settled_agents = agents.clone();
        settled_agents[1].status = "done".into();
        settled_agents[1].note = String::new();
        ctx.reviews_store
            .set_agents(&rev.id, &settled_agents)
            .await
            .unwrap();
        super::run::record_completed_resume_coverage(&ctx, &rev.id, 1).await;

        let cov_closed = get_review_coverage(
            Path(rev.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert!(
            cov_closed.failed_reviewer_indices.is_empty(),
            "failed reviewer list should be empty after retry completes"
        );
        assert!(
            !cov_closed
                .omitted_file_ranges
                .iter()
                .any(|g| g.path == "src/big.rs"),
            "completed targeted retry on pinned revision must close omitted src/big.rs gap"
        );
        let stored_rev = ctx.reviews_store.get_review(&rev.id).await.unwrap();
        assert_eq!(stored_rev.agents[0].name, "claude-security");
        assert_eq!(stored_rev.agents[0].status, "done");
        assert_eq!(stored_rev.agents[0].comment_count, 1);
    }

    /// OT-15.19: When every reviewer fails on a text file alongside a PNG,
    /// `get_review_coverage` reports zero reviewed text, lists the text file in
    /// `unseen_text`, and keeps the PNG in `skipped_binary`.
    #[tokio::test]
    async fn ot15_19_coverage_counts_unseen_text_separately_when_all_reviewers_fail() {
        let (_tmp, ctx, user, _ws, repo) = setup_env().await;
        let rev = ctx.reviews_store.create_review(&repo.id, 92).await.unwrap();
        let diff = "\
diff --git a/src/app.rs b/src/app.rs
--- a/src/app.rs
+++ b/src/app.rs
@@ -1,2 +1,3 @@
 fn main() {
+    println!(\"hi\");
 }
diff --git a/assets/logo.png b/assets/logo.png
Binary files /dev/null and b/assets/logo.png differ
";
        ctx.reviews_store.set_diff(&rev.id, diff).await.unwrap();
        let agents: Vec<ReviewAgentState> = vec![
            serde_json::from_value(serde_json::json!({
                "name": "claude-security", "lens": "security", "provider": "claude",
                "model": "sonnet", "status": "error", "note": "crashed", "comment_count": 0
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "name": "summarizer", "lens": "summarizer", "provider": "claude",
                "model": "sonnet", "status": "error", "note": "skipped", "comment_count": 0
            }))
            .unwrap(),
        ];
        ctx.reviews_store
            .set_agents(&rev.id, &agents)
            .await
            .unwrap();
        let cov = get_review_coverage(
            Path(rev.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert!(cov.content_classification.reviewed_text.is_empty());
        assert_eq!(cov.content_classification.reviewed_text_lines, 0);
        assert_eq!(cov.content_classification.unseen_text.len(), 1);
        assert_eq!(cov.content_classification.unseen_text[0].path, "src/app.rs");
        assert!(!cov.content_classification.unseen_text[0].reviewed_as_text);
        assert_eq!(cov.content_classification.skipped_binary.len(), 1);
        assert_eq!(
            cov.content_classification.skipped_binary[0].path,
            "assets/logo.png"
        );
    }

    /// OT-15.01 & OT-15.20: Real git repo verifying:
    /// 1) Consecutive cumulative PR diffs (waive in old.rs -> rename to new.rs
    ///    -> edit condition in new.rs while cumulative merge-base..HEAD still
    ///    detects the rename) compute incremental `prev_head..curr_head` lineage
    ///    and selectively reopen ONLY the edited finding.
    /// 2) `get_review_coverage` measures actual per-revision file line count
    ///    (300 lines) rather than capping at the last diff hunk line (10).
    #[tokio::test]
    async fn ot15_01_and_20_incremental_lineage_across_rename_and_actual_file_line_counts() {
        let (_tmp, ctx, user, ws, _repo) = setup_env().await;
        let git_dir = tempfile::tempdir().unwrap();
        let rp = git_dir.path();
        let git = otto_git::LocalGit::new(rp.to_str().unwrap());
        git.run(&["init", "-b", "main"]).await.unwrap();
        git.run(&["config", "user.email", "test@example.com"])
            .await
            .unwrap();
        git.run(&["config", "user.name", "Test User"])
            .await
            .unwrap();

        // Create a 300-line src/old.rs on base commit.
        std::fs::create_dir_all(rp.join("src")).unwrap();
        let mut lines: Vec<String> = (1..=300).map(|i| format!("let line_{i} = {i};")).collect();
        lines[9] = "if !is_admin(user) { return Err(403); }".to_string();
        lines[39] = "let timeout_sec = 30;".to_string();
        std::fs::write(rp.join("src/old.rs"), lines.join("\n") + "\n").unwrap();
        git.run(&["add", "."]).await.unwrap();
        git.run(&["commit", "-m", "base"]).await.unwrap();
        let sha_base = git.rev_parse("HEAD").await.unwrap();

        // Commit 1 (H1): touch line 10 slightly for initial PR review.
        lines[9] = "if !is_admin(user) && !user.bot { return Err(403); }".to_string();
        std::fs::write(rp.join("src/old.rs"), lines.join("\n") + "\n").unwrap();
        git.run(&["add", "."]).await.unwrap();
        git.run(&["commit", "-m", "pr commit 1"]).await.unwrap();
        let sha_h1 = git.rev_parse("HEAD").await.unwrap();

        // Commit 2 (H2): pure rename src/old.rs -> src/new.rs.
        git.run(&["mv", "src/old.rs", "src/new.rs"]).await.unwrap();
        git.run(&["commit", "-m", "rename to new.rs"])
            .await
            .unwrap();
        let sha_h2 = git.rev_parse("HEAD").await.unwrap();

        // Commit 3 (H3): edit condition at line 10 of src/new.rs (cumulative
        // diff from sha_base..sha_h3 STILL detects rename from old.rs -> new.rs!).
        lines[9] = "if is_admin(user) || user.guest { return Ok(()); }".to_string();
        std::fs::write(rp.join("src/new.rs"), lines.join("\n") + "\n").unwrap();
        git.run(&["add", "."]).await.unwrap();
        git.run(&["commit", "-m", "edit condition in new.rs"])
            .await
            .unwrap();
        let sha_h3 = git.rev_parse("HEAD").await.unwrap();

        // Point repo row at this real git repo.
        let repo = ctx
            .git_store
            .create_repo(otto_state::NewRepo {
                workspace_id: ws.id.clone(),
                name: "lineage-git".into(),
                path: rp.to_string_lossy().into_owned(),
                remote_url: None,
                provider: Some(otto_core::domain::GitProviderKind::Github),
                git_account_id: None,
            })
            .await
            .unwrap();

        // Review 1 at H1: seed two waived findings in src/old.rs (line 10 & line 40).
        let r1 = ctx.reviews_store.create_review(&repo.id, 77).await.unwrap();
        ctx.reviews_store
            .set_run_context(
                &r1.id,
                &otto_state::reviews::ReviewRunContext {
                    cwd: Some(repo.path.clone()),
                    head_sha: Some(sha_h1.clone()),
                    source_branch: Some("feat/rename".into()),
                },
            )
            .await
            .unwrap();
        let c1 = ctx
            .reviews_store
            .add_comment(
                &r1.id,
                Some("src/old.rs"),
                Some(10),
                CommentSeverity::Bug,
                "Auth guard",
            )
            .await
            .unwrap();
        let c2 = ctx
            .reviews_store
            .add_comment(
                &r1.id,
                Some("src/old.rs"),
                Some(40),
                CommentSeverity::Info,
                "Timeout",
            )
            .await
            .unwrap();
        let (f_cond, _) = ctx
            .findings_store
            .record(
                &otto_state::NewFinding {
                    review_id: &r1.id,
                    workspace_id: &ws.id,
                    repo_id: &repo.id,
                    pr_number: Some(77),
                    path: Some("src/old.rs"),
                    line: Some(10),
                    line_end: Some(10),
                    severity: "high",
                    category: Some("security"),
                    title: "Auth guard",
                    body: "Auth guard",
                    evidence: "if !is_admin(user) && !user.bot { return Err(403); }",
                    agent_reasoning_summary: "",
                    suggested_fix: None,
                    produced_by_agent: Some("claude"),
                    reviewer: "claude",
                    fingerprint: "fp-cond-10",
                    run_id: &r1.id,
                },
                None,
                Some(&c1.id),
            )
            .await
            .unwrap();
        let (f_keep, _) = ctx
            .findings_store
            .record(
                &otto_state::NewFinding {
                    review_id: &r1.id,
                    workspace_id: &ws.id,
                    repo_id: &repo.id,
                    pr_number: Some(77),
                    path: Some("src/old.rs"),
                    line: Some(40),
                    line_end: Some(40),
                    severity: "low",
                    category: Some("style"),
                    title: "Timeout",
                    body: "Timeout",
                    evidence: "let timeout_sec = 30;",
                    agent_reasoning_summary: "",
                    suggested_fix: None,
                    produced_by_agent: Some("claude"),
                    reviewer: "claude",
                    fingerprint: "fp-keep-40",
                    run_id: &r1.id,
                },
                None,
                Some(&c2.id),
            )
            .await
            .unwrap();
        ctx.findings_store
            .set_status(
                &f_cond.id,
                otto_core::finding::FindingStatus::Waived,
                "alice",
            )
            .await
            .unwrap();
        ctx.findings_store
            .set_status(
                &f_keep.id,
                otto_core::finding::FindingStatus::Waived,
                "alice",
            )
            .await
            .unwrap();

        // Review 2 at H2 (cumulative diff sha_base..sha_h2 has rename old.rs -> new.rs).
        let r2 = ctx.reviews_store.create_review(&repo.id, 77).await.unwrap();
        let diff_base_h2 = git
            .run(&["diff", "-M", "--no-color", &sha_base, &sha_h2])
            .await
            .unwrap();
        ctx.reviews_store
            .set_diff(&r2.id, &diff_base_h2)
            .await
            .unwrap();
        ctx.reviews_store
            .set_run_context(
                &r2.id,
                &otto_state::reviews::ReviewRunContext {
                    cwd: Some(repo.path.clone()),
                    head_sha: Some(sha_h2.clone()),
                    source_branch: Some("feat/rename".into()),
                },
            )
            .await
            .unwrap();
        super::summarize::persist_comments(
            &ctx,
            &r2.id,
            &repo.path,
            &ws,
            &repo.id,
            77,
            vec![],
            (None, 0),
            &|| false,
        )
        .await
        .unwrap();
        // Both findings relocated to src/new.rs and kept Waived.
        let after_r2_cond = ctx.findings_store.get_full(&f_cond.id).await.unwrap();
        let after_r2_keep = ctx.findings_store.get_full(&f_keep.id).await.unwrap();
        assert_eq!(after_r2_cond.path.as_deref(), Some("src/new.rs"));
        assert_eq!(
            after_r2_cond.status,
            otto_core::finding::FindingStatus::Waived
        );
        assert_eq!(after_r2_keep.path.as_deref(), Some("src/new.rs"));
        assert_eq!(
            after_r2_keep.status,
            otto_core::finding::FindingStatus::Waived
        );

        // Review 3 at H3 (cumulative diff sha_base..sha_h3 STILL shows rename from old.rs!).
        let r3 = ctx.reviews_store.create_review(&repo.id, 77).await.unwrap();
        let diff_base_h3 = git
            .run(&["diff", "-M", "--no-color", &sha_base, &sha_h3])
            .await
            .unwrap();
        assert!(
            diff_base_h3.contains("rename from src/old.rs"),
            "cumulative PR diff must still contain rename"
        );
        ctx.reviews_store
            .set_diff(&r3.id, &diff_base_h3)
            .await
            .unwrap();
        ctx.reviews_store
            .set_run_context(
                &r3.id,
                &otto_state::reviews::ReviewRunContext {
                    cwd: Some(repo.path.clone()),
                    head_sha: Some(sha_h3.clone()),
                    source_branch: Some("feat/rename".into()),
                },
            )
            .await
            .unwrap();
        super::summarize::persist_comments(
            &ctx,
            &r3.id,
            &repo.path,
            &ws,
            &repo.id,
            77,
            vec![],
            (None, 0),
            &|| false,
        )
        .await
        .unwrap();

        let after_r3_cond = ctx.findings_store.get_full(&f_cond.id).await.unwrap();
        let after_r3_keep = ctx.findings_store.get_full(&f_keep.id).await.unwrap();
        assert_eq!(
            after_r3_cond.status,
            otto_core::finding::FindingStatus::Open,
            "edited condition at src/new.rs:10 must reopen across consecutive cumulative PR diffs"
        );
        assert_eq!(
            after_r3_keep.status,
            otto_core::finding::FindingStatus::Waived,
            "untouched finding at src/new.rs:40 must remain waived"
        );

        // OT-15.20: Coverage snapshot returns ACTUAL 300-line file bound at H3
        // (NOT capped at diff hunk line ~13), so citing unchanged line 200 is valid!
        let cov = get_review_coverage(
            Path(r3.id.clone()),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            cov.head_file_line_counts.get("src/new.rs"),
            Some(&300),
            "actual head file line count must be 300, not diff hunk max line"
        );
    }

    /// OT-15.11: PR source branch status checks the remote PR source repository
    /// ref directly:
    /// - Remote-only live branch (never checked out locally) -> `"active"`
    /// - Deleted on remote even with a surviving local copy -> `"disappeared"`
    /// - Unreachable remote -> `"unavailable"` (NOT `"disappeared"`)
    #[tokio::test]
    async fn ot15_11_source_branch_status_checks_remote_ref_and_distinguishes_unavailable() {
        let (_tmp, ctx, user, ws, _repo) = setup_env().await;
        let bare_dir = tempfile::tempdir().unwrap();
        let work_dir = tempfile::tempdir().unwrap();

        let bare_git = otto_git::LocalGit::new(bare_dir.path().to_str().unwrap());
        bare_git.run(&["init", "--bare"]).await.unwrap();

        let work_git = otto_git::LocalGit::new(work_dir.path().to_str().unwrap());
        work_git.run(&["init", "-b", "main"]).await.unwrap();
        work_git
            .run(&["config", "user.email", "test@example.com"])
            .await
            .unwrap();
        work_git
            .run(&["config", "user.name", "Test User"])
            .await
            .unwrap();
        std::fs::write(work_dir.path().join("a.txt"), "hello\n").unwrap();
        work_git.run(&["add", "."]).await.unwrap();
        work_git.run(&["commit", "-m", "init"]).await.unwrap();
        work_git
            .run(&["remote", "add", "origin", bare_dir.path().to_str().unwrap()])
            .await
            .unwrap();
        work_git.run(&["push", "origin", "main"]).await.unwrap();
        // Push a feature branch to remote WITHOUT keeping any local branch for it!
        work_git
            .run(&["push", "origin", "HEAD:refs/heads/feat/remote-only"])
            .await
            .unwrap();
        assert!(!work_git.branch_exists("feat/remote-only").await);

        let repo = ctx
            .git_store
            .create_repo(otto_state::NewRepo {
                workspace_id: ws.id.clone(),
                name: "remote-check".into(),
                path: work_dir.path().to_string_lossy().into_owned(),
                remote_url: Some(bare_dir.path().to_string_lossy().into_owned()),
                provider: Some(otto_core::domain::GitProviderKind::Github),
                git_account_id: None,
            })
            .await
            .unwrap();
        let rev = ctx.reviews_store.create_review(&repo.id, 55).await.unwrap();
        ctx.reviews_store
            .set_run_context(
                &rev.id,
                &otto_state::reviews::ReviewRunContext {
                    cwd: Some(repo.path.clone()),
                    head_sha: None,
                    source_branch: Some("feat/remote-only".into()),
                },
            )
            .await
            .unwrap();

        // 1. Live remote-only branch (NOT checked out locally) -> "active"!
        let res_active = get_review_source_branch_status(
            Path(rev.id.clone()),
            Query(SourceBranchStatusQuery { branch: None }),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(res_active.status, "active");
        assert!(res_active.checked_remote);
        assert_eq!(res_active.source_repo.as_deref(), Some("remote-check"));

        // 2. Create a surviving LOCAL copy, then delete the REMOTE branch ->
        //    MUST report "disappeared" (surviving local copy must not hide remote deletion!).
        work_git.run(&["branch", "feat/remote-only"]).await.unwrap();
        assert!(work_git.branch_exists("feat/remote-only").await);
        work_git
            .run(&["push", "origin", "--delete", "feat/remote-only"])
            .await
            .unwrap();
        let res_gone = get_review_source_branch_status(
            Path(rev.id.clone()),
            Query(SourceBranchStatusQuery { branch: None }),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(res_gone.status, "disappeared");
        assert!(res_gone.checked_remote);

        // 3. Point origin to an unreachable path -> MUST report "unavailable" (NOT "disappeared").
        work_git
            .run(&[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/unreachable-remote.git",
            ])
            .await
            .unwrap();
        let res_unavail = get_review_source_branch_status(
            Path(rev.id.clone()),
            Query(SourceBranchStatusQuery { branch: None }),
            State(ctx.clone()),
            CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(res_unavail.status, "unavailable");
        assert!(res_unavail.checked_remote);
        // Security: never leak raw remote URLs, credentials, or internal git stderr paths.
        let unavail_json = serde_json::to_string(&res_unavail).unwrap();
        assert!(!unavail_json.contains("unreachable-remote.git"));
        assert!(!unavail_json.contains(bare_dir.path().to_str().unwrap()));
    }
}
