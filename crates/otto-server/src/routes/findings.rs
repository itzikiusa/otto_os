//! Review **findings workflow** endpoints — the id-keyed action surface that
//! turns code-review output into a tracked security/code-quality workflow.
//!
//! Each finding (`crates/otto-state/review_findings`) carries the 11 required
//! fields + a 6-state workflow `status`. Every action here resolves the finding,
//! checks the workspace role, performs the transition / field patch (validated by
//! `FindingStatus::can_transition`), appends an immutable `finding_events` audit
//! row, emits `Event::FindingUpdated`, and returns the updated `Finding`.
//!
//! - `GET  /findings/{id}`                      — finding + its event timeline
//! - `POST /findings/{id}/accept`               — open → accepted
//! - `POST /findings/{id}/waive`                — → waived
//! - `POST /findings/{id}/false-positive`       — → false_positive
//! - `POST /findings/{id}/require-approval`     — set the human-approval gate
//! - `POST /findings/{id}/approve`              — approve (clear gate) / reject (→ FP)
//! - `POST /findings/{id}/jira`                 — convert to a Jira issue        (jira.rs pass)
//! - `POST /findings/{id}/repo-rule`            — generalize into a repo rule    (repo_rules pass)
//! - `POST /findings/{id}/fix|verify|regression-test` — agent-backed            (finding_agent pass)

use axum::extract::{Path, State};
use axum::{Json, Router};
use serde::Deserialize;

use otto_core::domain::{User, WorkspaceRole};
use otto_core::event::Event;
use otto_core::finding::{Finding, FindingActionResp, FindingDetail, FindingStatus, RepoRule};
use otto_core::{Error, Id};
use otto_review::findings::{
    self, fix_prompt, jira_description_md, regression_prompt, FindingActions, JiraCreateClaim,
    VerifyFindingResp,
};
use otto_state::repo_rules::NewRepoRule;
use otto_state::FindingPatch;

use crate::auth::{require_ws_role, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::fast_routing::{get, post, FastRouter};
use crate::finding_agent;
use crate::state::ServerCtx;

pub fn routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route("/findings/{id}", get(get_finding))
        .route("/findings/{id}/accept", post(accept))
        .route("/findings/{id}/waive", post(waive))
        .route("/findings/{id}/false-positive", post(false_positive))
        .route("/findings/{id}/require-approval", post(require_approval))
        .route("/findings/{id}/approve", post(approve))
        .route("/findings/{id}/jira", post(to_jira))
        .route("/findings/{id}/repo-rule", post(to_repo_rule))
        .route("/findings/{id}/fix", post(fix))
        .route("/findings/{id}/verify", post(verify))
        .route("/findings/{id}/regression-test", post(regression_test))
        .route("/findings/{id}/link-test", post(link_test))
        .route("/findings/{id}/reopen", post(reopen))
        // E2E-only seed (handler 404s unless OTTO_E2E; policy-exempt).
        .route("/workspaces/{ws}/__e2e/review", post(e2e_seed_review))
        .route("/workspaces/{ws}/__e2e/findings", post(e2e_seed))
        .into_router()
}

/// The provider used for agent-backed finding actions. Resolves through the
/// configured default: `OTTO_DEFAULT_PROVIDER` env override (highest precedence)
/// → the finding's workspace default → the global `default_provider` setting →
/// "claude". The session is best-effort so a missing CLI just means no live
/// session, not a failed action.
async fn finding_agent_provider(ctx: &ServerCtx, workspace_id: &Id) -> String {
    // Env override wins outright (deploy/test escape hatch).
    if let Ok(p) = std::env::var("OTTO_DEFAULT_PROVIDER") {
        if !p.trim().is_empty() {
            return p.trim().to_string();
        }
    }
    let ws = ctx.workspaces.get(workspace_id).await.ok();
    ctx.resolve_provider_or_fallback(ws.as_ref(), None, "findings.agent")
        .await
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// The label recorded as a finding's `reviewer` / an event `actor`.
pub(crate) fn actor_label(user: &User) -> String {
    if user.display_name.trim().is_empty() {
        user.id.clone()
    } else {
        user.display_name.clone()
    }
}

/// Load a finding by id and enforce the caller's workspace role (the finding row
/// carries its own `workspace_id`, so no review/repo join is needed).
pub(crate) async fn load_for_role(
    ctx: &ServerCtx,
    user: &User,
    id: &str,
    min: WorkspaceRole,
) -> ApiResult<Finding> {
    let f = ctx.findings_store.get_full(id).await.map_err(ApiError)?;
    require_ws_role(ctx, user, &f.workspace_id, min).await?;
    Ok(f)
}

fn finding_actions(ctx: &ServerCtx) -> FindingActions {
    FindingActions {
        findings: ctx.findings_store.clone(),
        events: ctx.finding_events_store.clone(),
        bus: ctx.events.clone(),
    }
}

/// Broadcast a `finding_updated` so the board refetches live.
pub(crate) fn emit_updated(ctx: &ServerCtx, f: &Finding) {
    findings::emit_updated(&ctx.events, f);
}

/// Append one audit-trail event (best-effort log on failure).
pub(crate) async fn audit(
    ctx: &ServerCtx,
    f: &Finding,
    kind: &str,
    actor: &str,
    from: Option<&str>,
    to: Option<&str>,
    detail: serde_json::Value,
) {
    findings::audit(&ctx.finding_events_store, f, kind, actor, from, to, detail).await;
}

// ---------------------------------------------------------------------------
// Read
// ---------------------------------------------------------------------------

/// `GET /findings/{id}` → the finding plus its full event timeline.
async fn get_finding(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<FindingDetail>> {
    let finding = load_for_role(&ctx, &user, &id, WorkspaceRole::Viewer).await?;
    let events = ctx
        .finding_events_store
        .list_for_finding(&id)
        .await
        .map_err(ApiError)?;
    Ok(Json(FindingDetail { finding, events }))
}

// ---------------------------------------------------------------------------
// Pure-status triage actions
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ReasonReq {
    #[serde(default)]
    reason: Option<String>,
}

/// `POST /findings/{id}/accept` — open → accepted (this is a real issue to fix).
async fn accept(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Finding>> {
    let cur = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    let who = actor_label(&user);
    let f = ctx
        .findings_store
        .set_status(&id, FindingStatus::Accepted, &who)
        .await
        .map_err(ApiError)?;
    audit(
        &ctx,
        &f,
        "accepted",
        &who,
        Some(cur.status.as_str()),
        Some("accepted"),
        serde_json::json!({}),
    )
    .await;
    emit_updated(&ctx, &f);
    Ok(Json(f))
}

/// `POST /findings/{id}/waive` — accepted risk; intentionally not fixing.
async fn waive(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<ReasonReq>,
) -> ApiResult<Json<Finding>> {
    dismiss(&ctx, &user, &id, FindingStatus::Waived, body.reason).await
}

/// `POST /findings/{id}/false-positive` — not a real issue.
async fn false_positive(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<ReasonReq>,
) -> ApiResult<Json<Finding>> {
    dismiss(&ctx, &user, &id, FindingStatus::FalsePositive, body.reason).await
}

/// Waive / mark false positive, then decline the still-draft comment that
/// would post the dismissed issue (`otto_review::triage::follow_finding`).
async fn dismiss(
    ctx: &ServerCtx,
    user: &User,
    id: &str,
    to: FindingStatus,
    reason: Option<String>,
) -> ApiResult<Json<Finding>> {
    let cur = load_for_role(ctx, user, id, WorkspaceRole::Editor).await?;
    let who = actor_label(user);
    let f = ctx
        .findings_store
        .set_status(id, to, &who)
        .await
        .map_err(ApiError)?;
    let detail = serde_json::json!({ "reason": reason });
    let from = Some(cur.status.as_str());
    audit(ctx, &f, to.as_str(), &who, from, Some(to.as_str()), detail).await;
    emit_updated(ctx, &f);
    otto_review::triage::follow_finding(&links(ctx, user), &f).await;
    Ok(Json(f))
}

/// The comment ↔ finding link's stores, bus and actor (`otto_review::triage`).
pub(crate) fn links<'a>(ctx: &'a ServerCtx, user: &User) -> otto_review::triage::Links<'a> {
    otto_review::triage::Links {
        reviews: &ctx.reviews_store,
        findings: &ctx.findings_store,
        events: &ctx.finding_events_store,
        bus: &ctx.events,
        actor: actor_label(user),
    }
}

/// `POST /findings/{id}/require-approval` — flag that a human must sign off
/// before this finding can be auto-closed. Orthogonal to status (the gate).
async fn require_approval(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Finding>> {
    let _cur = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    let who = actor_label(&user);
    let f = ctx
        .findings_store
        .set_fields(
            &id,
            &FindingPatch {
                requires_human_approval: Some(true),
                ..Default::default()
            },
        )
        .await
        .map_err(ApiError)?;
    audit(
        &ctx,
        &f,
        "approval_required",
        &who,
        None,
        None,
        serde_json::json!({}),
    )
    .await;
    emit_updated(&ctx, &f);
    Ok(Json(f))
}

#[derive(Deserialize)]
struct ApproveReq {
    /// "approve" | "reject"
    decision: String,
    #[serde(default)]
    note: Option<String>,
}

/// `POST /findings/{id}/approve` — resolve the human-approval gate. `approve`
/// clears the gate (and accepts an `open` finding); `reject` → `false_positive`.
async fn approve(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<ApproveReq>,
) -> ApiResult<Json<Finding>> {
    let cur = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    let who = actor_label(&user);
    let now = chrono::Utc::now().to_rfc3339();
    let approved = matches!(body.decision.as_str(), "approve" | "approved" | "accept");
    let decision = if approved { "approved" } else { "rejected" };

    // Record the decision + clear the gate.
    let mut f = ctx
        .findings_store
        .set_fields(
            &id,
            &FindingPatch {
                requires_human_approval: Some(false),
                approved_by: Some(who.clone()),
                approved_at: Some(now),
                approval_decision: Some(decision.to_string()),
                ..Default::default()
            },
        )
        .await
        .map_err(ApiError)?;

    // Apply the status effect.
    if approved {
        // Accept an untriaged finding; otherwise leave its disposition as-is.
        if cur.status == FindingStatus::Open {
            f = ctx
                .findings_store
                .set_status(&id, FindingStatus::Accepted, &who)
                .await
                .map_err(ApiError)?;
        }
    } else {
        f = ctx
            .findings_store
            .set_status(&id, FindingStatus::FalsePositive, &who)
            .await
            .map_err(ApiError)?;
    }
    audit(
        &ctx,
        &f,
        decision,
        &who,
        Some(cur.status.as_str()),
        Some(f.status.as_str()),
        serde_json::json!({ "note": body.note }),
    )
    .await;
    emit_updated(&ctx, &f);
    // A rejection is a false positive: its draft comment must not post.
    otto_review::triage::follow_finding(&links(&ctx, &user), &f).await;
    Ok(Json(f))
}

// ---------------------------------------------------------------------------
// Convert to Jira
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct JiraReq {
    project_key: String,
    #[serde(default)]
    issue_type: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
}

/// `POST /findings/{id}/jira` — file the finding as a Jira issue. Idempotent: if
/// already filed, returns the finding unchanged. 400 if no Jira account exists.
async fn to_jira(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<JiraReq>,
) -> ApiResult<Json<Finding>> {
    let f = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    if f.jira_key.is_some() {
        return Ok(Json(f)); // already filed
    }
    // Check-then-create had no lock: a double click filed TWO Jira issues.
    // Hold a per-finding in-flight claim across the create, then re-check
    // (a request that just finished may have filed it).
    let Some(_claim) = JiraCreateClaim::take(&id) else {
        return Err(ApiError(Error::Conflict(
            "a Jira issue is already being created for this finding".to_string(),
        )));
    };
    let f = ctx.findings_store.get_full(&id).await.map_err(ApiError)?;
    if f.jira_key.is_some() {
        return Ok(Json(f));
    }
    let account = match &body.account_id {
        Some(aid) => ctx.issues_store.get_account(aid).await.map_err(ApiError)?,
        // No account named: only the caller's sole Jira account is a safe
        // default — with several sites "the oldest" filed into the wrong one.
        None => {
            let mut mine = ctx
                .issues_store
                .list_accounts(&user.id)
                .await
                .map_err(ApiError)?
                .into_iter();
            match (mine.next(), mine.next()) {
                (Some(only), None) => only,
                (None, _) => {
                    return Err(ApiError(Error::Invalid(
                        "no Jira account configured".to_string(),
                    )));
                }
                (Some(_), Some(_)) => {
                    return Err(ApiError(Error::Invalid(
                        "several Jira accounts are connected: pass account_id".to_string(),
                    )));
                }
            }
        }
    };
    otto_core::auth::authorize_owner(&account, &user).map_err(ApiError)?;
    let token = otto_core::secrets::get_async(&ctx.secrets, &account.token_ref)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::Invalid("Jira token missing".to_string())))?;
    let client = otto_issues::Tracker::for_account(&account, &token);
    let issue_type = body.issue_type.clone().unwrap_or_else(|| "Bug".to_string());
    let created = client
        .create_issue(
            &body.project_key,
            &issue_type,
            &f.title,
            &jira_description_md(&f),
        )
        .await
        .map_err(ApiError)?;

    let who = actor_label(&user);
    let f = ctx
        .findings_store
        .set_fields(
            &id,
            &FindingPatch {
                jira_key: Some(created.key.clone()),
                jira_url: Some(created.url.clone()),
                ..Default::default()
            },
        )
        .await
        .map_err(ApiError)?;
    audit(
        &ctx,
        &f,
        "jira_created",
        &who,
        None,
        None,
        serde_json::json!({ "jira_key": created.key, "jira_url": created.url }),
    )
    .await;
    emit_updated(&ctx, &f);
    Ok(Json(f))
}

// ---------------------------------------------------------------------------
// Add to repo rule (Context Engine)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RepoRuleReq {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    glob: Option<String>,
}

/// `POST /findings/{id}/repo-rule` — generalize the finding into a durable repo
/// rule and register it with the Context Engine (materialized into future
/// sessions' instruction files).
async fn to_repo_rule(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<RepoRuleReq>,
) -> ApiResult<Json<RepoRule>> {
    let f = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    let who = actor_label(&user);
    let title = body
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| f.title.clone());
    let rule_body = body
        .body
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            f.suggested_fix
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| f.agent_reasoning_summary.clone())
        });
    let rule = ctx
        .repo_rules_store
        .create(
            &f.workspace_id,
            &who,
            NewRepoRule {
                title: &title,
                body: &rule_body,
                category: f.category.as_deref(),
                severity: Some(f.severity.as_str()),
                glob: body.glob.as_deref(),
                source_finding_id: Some(&f.id),
            },
        )
        .await
        .map_err(ApiError)?;
    // Link the rule to the finding + re-render the workspace context block.
    let _ = ctx
        .findings_store
        .set_fields(
            &id,
            &FindingPatch {
                repo_rule_id: Some(rule.id.clone()),
                ..Default::default()
            },
        )
        .await;
    let _ = crate::finding_context::apply_repo_rules_to_context(&ctx, &f.workspace_id).await;
    audit(
        &ctx,
        &f,
        "repo_rule_added",
        &who,
        None,
        None,
        serde_json::json!({ "repo_rule_id": rule.id }),
    )
    .await;
    if let Ok(updated) = ctx.findings_store.get_full(&id).await {
        emit_updated(&ctx, &updated);
    }
    Ok(Json(rule))
}

// ---------------------------------------------------------------------------
// Agent-backed actions (fix / verify / regression-test)
// ---------------------------------------------------------------------------

/// Fix and Regression test share the finding's worktree and the fix watcher counts
/// any commit there as the fix: neither starts while the fix agent is live (G-440).
fn refuse_while_fixing(fix_session: Option<&Id>, is_live: impl Fn(&Id) -> bool) -> ApiResult<()> {
    if fix_session.is_some_and(is_live) {
        return Err(ApiError(Error::Conflict("a fix is running".into())));
    }
    Ok(())
}

/// Resolve `(pr_number, reviewed_head_sha)` for a finding from its review row
/// (`review_run_context.head_sha`, falling back to `scope_plan.head_sha`).
/// Only PR reviews (`pr_number > 0`) pin a reviewed commit `B`; local reviews
/// (`pr_number == 0`) continue to branch from local `HEAD`.
pub(crate) async fn resolve_finding_reviewed_head(
    ctx: &ServerCtx,
    f: &Finding,
) -> (Option<u64>, Option<String>) {
    findings::resolve_finding_reviewed_head(&ctx.reviews_store, f).await
}

/// `POST /findings/{id}/fix` — accept the finding + spawn a fix agent in an
/// isolated worktree starting from the PR's reviewed commit `B` (reopening
/// preserves any dirty WIP). Returns immediately with the session id; the
/// watcher stamps `fixed` + `linked_commit` when the agent commits.
async fn fix(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<FindingActionResp>> {
    let cur = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    refuse_while_fixing(cur.fix_session_id.as_ref(), |s| ctx.manager.is_live(s))?;
    let who = actor_label(&user);
    let repo = ctx
        .git_store
        .get_repo(&cur.repo_id)
        .await
        .map_err(ApiError)?;
    let (pr_number, reviewed_head_sha) = resolve_finding_reviewed_head(&ctx, &cur).await;
    let transport_credential =
        crate::modules::review::service::repo_transport_credential(&ctx, &repo).await;
    let provisioned = finding_agent::provision_worktree_at(
        &ctx.data_dir,
        &repo.path,
        &cur.id,
        finding_agent::FixWorktreeTarget {
            pr_number,
            reviewed_head_sha: reviewed_head_sha.as_deref(),
            transport_credential,
        },
    )
    .await;
    // Fail closed when a PR finding has a recorded reviewed commit B that is
    // unavailable locally and could not be fetched — never start from local A.
    let (worktree_info, provision_err) = match provisioned {
        Ok(pair) => (Some(pair), None),
        Err(e) if reviewed_head_sha.is_some() => return Err(ApiError(e)),
        Err(e) => {
            tracing::warn!("fix worktree provision failed: {e}");
            (None, Some(e.to_string()))
        }
    };
    // Accept it (we've decided it's a real issue to fix).
    let f = if matches!(cur.status, FindingStatus::Open | FindingStatus::Accepted) {
        ctx.findings_store
            .set_status(&id, FindingStatus::Accepted, &who)
            .await
            .map_err(ApiError)?
    } else {
        cur.clone()
    };
    let provider = finding_agent_provider(&ctx, &f.workspace_id).await;
    let (session_id, base_commit) = match worktree_info {
        Some((wt, base)) => {
            let sid = finding_agent::spawn_session(
                &ctx,
                &f.workspace_id,
                &user.id,
                &provider,
                &wt,
                &f.id,
                "fix",
                fix_prompt(&f),
            )
            .await;
            if let Some(ref s) = sid {
                let _ = ctx
                    .findings_store
                    .set_fields(
                        &id,
                        &FindingPatch {
                            fix_session_id: Some(s.clone()),
                            ..Default::default()
                        },
                    )
                    .await;
                finding_actions(&ctx).spawn_fix_watcher(id.clone(), wt, base.clone());
            }
            (sid, Some(base))
        }
        None => (None, None),
    };
    audit(
        &ctx,
        &f,
        "fix_requested",
        &who,
        Some(cur.status.as_str()),
        Some(f.status.as_str()),
        serde_json::json!({
            "session_id": session_id,
            "base_commit": base_commit,
            "reviewed_head_sha": reviewed_head_sha,
        }),
    )
    .await;
    let _ = ctx.events.send(Event::FindingActionStarted {
        workspace_id: f.workspace_id.clone(),
        review_id: f.review_id.clone(),
        finding_id: f.id.clone(),
        action: "fix".to_string(),
        session_id: session_id.clone(),
    });
    emit_updated(&ctx, &f);
    let finding = ctx.findings_store.get_full(&id).await.map_err(ApiError)?;
    Ok(Json(FindingActionResp {
        finding,
        session_id,
        note: provision_err,
    }))
}

/// `POST /findings/{id}/verify` — verify the finding is resolved against its
/// resulting fix commit. On pass → `verified` + `linked_commit` stamped to the
/// verified commit. Unsupported runners, missing fix commits, and zero-test
/// runs are explicitly recorded as **unverified** (never `verified`) and do
/// NOT launch an orphan verify agent session. Blocked by the approval gate.
async fn verify(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<VerifyFindingResp>> {
    let cur = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    refuse_while_fixing(cur.fix_session_id.as_ref(), |s| ctx.manager.is_live(s))?;
    let who = actor_label(&user);
    if cur.requires_human_approval && cur.approved_at.is_none() {
        return Err(ApiError(Error::Invalid(
            "finding requires human approval before verification".to_string(),
        )));
    }
    if !matches!(
        cur.status,
        FindingStatus::Accepted | FindingStatus::Fixed | FindingStatus::Verified
    ) {
        return Err(ApiError(Error::Invalid(format!(
            "cannot verify a finding in status '{}'",
            cur.status.as_str()
        ))));
    }
    let repo = ctx
        .git_store
        .get_repo(&cur.repo_id)
        .await
        .map_err(ApiError)?;

    // Deterministic hermetic E2E path (review-findings.spec.ts).
    if e2e_enabled() {
        if cur.linked_commit.is_none() {
            if let Some(head) =
                finding_agent::head_of_async(std::path::PathBuf::from(&repo.path)).await
            {
                let _ = ctx
                    .findings_store
                    .set_fields(
                        &id,
                        &FindingPatch {
                            linked_commit: Some(head),
                            ..Default::default()
                        },
                    )
                    .await;
            }
        }
        let f = ctx
            .findings_store
            .set_status(&id, FindingStatus::Verified, &who)
            .await
            .map_err(ApiError)?;
        audit(
            &ctx,
            &f,
            "verified",
            &who,
            Some(cur.status.as_str()),
            Some("verified"),
            serde_json::json!({
                "commit": f.linked_commit,
                "evidence": "e2e",
                "outcome": "verified",
                "fixed_exit_code": 0,
                "fixed_summary": "e2e pass",
            }),
        )
        .await;
        emit_updated(&ctx, &f);
        return Ok(Json(VerifyFindingResp::isolated(f)));
    }

    let (pr_number, reviewed_head_sha) = resolve_finding_reviewed_head(&ctx, &cur).await;
    let transport_credential =
        crate::modules::review::service::repo_transport_credential(&ctx, &repo).await;
    let resp = finding_actions(&ctx)
        .verify(
            &ctx.data_dir,
            &repo.path,
            &cur,
            &who,
            finding_agent::FixWorktreeTarget {
                pr_number,
                reviewed_head_sha: reviewed_head_sha.as_deref(),
                transport_credential,
            },
        )
        .await
        .map_err(ApiError)?;
    Ok(Json(resp))
}

#[derive(Deserialize)]
struct LinkTestReq {
    linked_test: String,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    snippet: Option<String>,
    #[serde(default)]
    fails_on_revision: Option<String>,
}

/// `POST /findings/{id}/link-test` — attach a concrete regression test
/// reference onto the finding so `POST /findings/{id}/verify` executes it
/// against the fix revision (OT-15.08).
async fn link_test(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<LinkTestReq>,
) -> ApiResult<Json<Finding>> {
    let cur = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    let linked = body.linked_test.trim().to_string();
    if linked.is_empty() {
        return Err(ApiError(Error::Invalid(
            "linked_test must not be empty".to_string(),
        )));
    }
    let who = actor_label(&user);
    let updated = ctx
        .findings_store
        .set_fields(
            &id,
            &FindingPatch {
                linked_test: Some(linked.clone()),
                ..Default::default()
            },
        )
        .await
        .map_err(ApiError)?;
    audit(
        &ctx,
        &updated,
        "regression_test_linked",
        &who,
        Some(cur.status.as_str()),
        Some(updated.status.as_str()),
        serde_json::json!({
            "test": linked,
            "command": body.command,
            "snippet": body.snippet,
            "fails_on_revision": body.fails_on_revision,
        }),
    )
    .await;
    emit_updated(&ctx, &updated);
    Ok(Json(updated))
}

#[derive(Deserialize, Default)]
struct ReopenReq {
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    review_date: Option<String>,
}

/// `POST /findings/{id}/reopen` — transition a waived/accepted/dismissed/fixed/
/// verified finding back to `open` (e.g., when an accepted risk expires on its
/// recorded review date — OT-15.12 — or when a split cluster member is
/// independently reopened — OT-15.22).
async fn reopen(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<ReopenReq>>,
) -> ApiResult<Json<Finding>> {
    let cur = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let who = actor_label(&user);
    if cur.status == FindingStatus::Open {
        return Ok(Json(cur));
    }
    let updated = ctx
        .findings_store
        .set_status(&id, FindingStatus::Open, &who)
        .await
        .map_err(ApiError)?;
    let kind = if req.review_date.is_some() {
        "risk_expired_reopened"
    } else {
        "reopened"
    };
    audit(
        &ctx,
        &updated,
        kind,
        &who,
        Some(cur.status.as_str()),
        Some("open"),
        serde_json::json!({
            "reason": req.reason,
            "review_date": req.review_date,
        }),
    )
    .await;
    emit_updated(&ctx, &updated);
    Ok(Json(updated))
}

/// `POST /findings/{id}/regression-test` — spawn an agent to add a guard test;
/// the watcher sets `linked_test` when a new test file appears.
async fn regression_test(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<FindingActionResp>> {
    let cur = load_for_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    refuse_while_fixing(cur.fix_session_id.as_ref(), |s| ctx.manager.is_live(s))?;
    let who = actor_label(&user);
    let repo = ctx
        .git_store
        .get_repo(&cur.repo_id)
        .await
        .map_err(ApiError)?;
    let (pr_number, reviewed_head_sha) = resolve_finding_reviewed_head(&ctx, &cur).await;
    let transport_credential =
        crate::modules::review::service::repo_transport_credential(&ctx, &repo).await;
    let provider = finding_agent_provider(&ctx, &cur.workspace_id).await;
    let provisioned = finding_agent::provision_worktree_at(
        &ctx.data_dir,
        &repo.path,
        &cur.id,
        finding_agent::FixWorktreeTarget {
            pr_number,
            reviewed_head_sha: reviewed_head_sha.as_deref(),
            transport_credential,
        },
    )
    .await;
    let session_id = match provisioned {
        Ok((wt, _)) => {
            let before = finding_agent::list_test_files_async(std::path::PathBuf::from(&wt)).await;
            let sid = finding_agent::spawn_session(
                &ctx,
                &cur.workspace_id,
                &user.id,
                &provider,
                &wt,
                &cur.id,
                "regression_test",
                regression_prompt(&cur),
            )
            .await;
            if sid.is_some() {
                finding_actions(&ctx).spawn_regression_watcher(id.clone(), wt, before);
            }
            sid
        }
        Err(e) if reviewed_head_sha.is_some() => return Err(ApiError(e)),
        Err(_) => None,
    };
    let _ = ctx.events.send(Event::FindingActionStarted {
        workspace_id: cur.workspace_id.clone(),
        review_id: cur.review_id.clone(),
        finding_id: cur.id.clone(),
        action: "regression_test".to_string(),
        session_id: session_id.clone(),
    });
    audit(
        &ctx,
        &cur,
        "regression_test_requested",
        &who,
        None,
        None,
        serde_json::json!({ "session_id": session_id }),
    )
    .await;
    let finding = ctx.findings_store.get_full(&id).await.map_err(ApiError)?;
    emit_updated(&ctx, &finding);
    Ok(Json(FindingActionResp {
        finding,
        session_id,
        note: None,
    }))
}

// ---------------------------------------------------------------------------
// E2E-only seed (deterministic preconditions; OTTO_E2E-gated, policy-exempt)
// ---------------------------------------------------------------------------

fn e2e_enabled() -> bool {
    otto_core::e2e::isolated()
}

/// Drive a freshly-seeded (open) finding to a target status via legal transitions
/// (every status is reachable from `open` in ≤2 legal steps — no machine bypass).
async fn drive_to_status(
    ctx: &ServerCtx,
    id: &str,
    target: FindingStatus,
    who: &str,
) -> ApiResult<Finding> {
    use FindingStatus::*;
    let steps: &[FindingStatus] = match target {
        Open => &[],
        Accepted => &[Accepted],
        FalsePositive => &[FalsePositive],
        Waived => &[Waived],
        Fixed => &[Accepted, Fixed],
        Verified => &[Accepted, Verified],
    };
    let mut last = ctx.findings_store.get_full(id).await.map_err(ApiError)?;
    for s in steps {
        last = ctx
            .findings_store
            .set_status(id, *s, who)
            .await
            .map_err(ApiError)?;
    }
    Ok(last)
}

#[derive(Deserialize)]
struct SeedReviewReq {
    repo_id: String,
    #[serde(default)]
    pr_number: Option<u64>,
    /// Optional agent rows to seed verbatim (E2E drives per-agent stop/retry
    /// against real statuses — include a trailing summarizer row yourself).
    #[serde(default)]
    agents: Option<Vec<otto_core::domain::ReviewAgentState>>,
    /// Optional per-index durable prompts (E2E proves DB-backed retry).
    #[serde(default)]
    prompts: Option<Vec<String>>,
    /// Optional durable diff (E2E proves diff re-materialization on retry).
    #[serde(default)]
    diff: Option<String>,
    /// Optional review status (`running` by default) — E2E seeds a settled
    /// review to exercise per-agent retry, which refuses a mid-run review.
    #[serde(default)]
    status: Option<String>,
    /// Optional reviewed head SHA recorded into `review_run_context`.
    #[serde(default)]
    head_sha: Option<String>,
}

/// `POST /workspaces/{ws}/__e2e/review` — create a real review row so the
/// review-scoped endpoints (`/reviews/{id}/findings`, `/proof-pack`) resolve.
/// 404 unless `OTTO_E2E`.
async fn e2e_seed_review(
    Path(_ws): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(_user): CurrentUser,
    Json(b): Json<SeedReviewReq>,
) -> ApiResult<Json<otto_core::domain::Review>> {
    if !e2e_enabled() {
        return Err(ApiError(Error::NotFound("not found".to_string())));
    }
    let review = ctx
        .reviews_store
        .create_review(&b.repo_id, b.pr_number.unwrap_or(0))
        .await
        .map_err(ApiError)?;
    if let Some(head_sha) = b
        .head_sha
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ctx.reviews_store
            .set_run_context(
                &review.id,
                &otto_state::ReviewRunContext {
                    source_branch: None,
                    cwd: None,
                    head_sha: Some(head_sha.to_string()),
                },
            )
            .await
            .map_err(ApiError)?;
    }
    if let Some(agents) = &b.agents {
        ctx.reviews_store
            .set_agents(&review.id, agents)
            .await
            .map_err(ApiError)?;
    }
    if let Some(prompts) = &b.prompts {
        ctx.reviews_store
            .set_agent_prompts(&review.id, prompts)
            .await
            .map_err(ApiError)?;
    }
    if let Some(diff) = &b.diff {
        ctx.reviews_store
            .set_diff(&review.id, diff)
            .await
            .map_err(ApiError)?;
    }
    if let Some(status) = b.status.as_deref() {
        let status = otto_core::domain::ReviewStatus::parse(status)
            .ok_or_else(|| ApiError(Error::Invalid(format!("unknown review status {status:?}"))))?;
        ctx.reviews_store
            .set_status(&review.id, status, None)
            .await
            .map_err(ApiError)?;
    }
    let review = ctx
        .reviews_store
        .get_review(&review.id)
        .await
        .map_err(ApiError)?;
    Ok(Json(review))
}

#[derive(Deserialize)]
struct SeedReq {
    review_id: String,
    repo_id: String,
    #[serde(default)]
    pr_number: Option<u64>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    line: Option<i64>,
    #[serde(default)]
    line_end: Option<i64>,
    #[serde(default = "default_seed_sev")]
    severity: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default = "default_seed_title")]
    title: String,
    #[serde(default = "default_seed_body")]
    body: String,
    #[serde(default = "default_seed_evidence")]
    evidence: String,
    #[serde(default = "default_seed_reasoning")]
    reasoning: String,
    #[serde(default)]
    suggested_fix: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    linked_commit: Option<String>,
    #[serde(default)]
    linked_test: Option<String>,
    #[serde(default)]
    requires_human_approval: Option<bool>,
}
fn default_seed_sev() -> String {
    "high".into()
}
fn default_seed_title() -> String {
    "Seeded finding".into()
}
fn default_seed_body() -> String {
    "Seeded body".into()
}
fn default_seed_evidence() -> String {
    "seeded evidence".into()
}
fn default_seed_reasoning() -> String {
    "seeded reasoning".into()
}

/// `POST /workspaces/{ws}/__e2e/findings` — insert a finding with arbitrary fields
/// for deterministic E2E preconditions. 404 unless `OTTO_E2E` is set.
async fn e2e_seed(
    Path(ws): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(b): Json<SeedReq>,
) -> ApiResult<Json<Finding>> {
    if !e2e_enabled() {
        return Err(ApiError(Error::NotFound("not found".to_string())));
    }
    let who = actor_label(&user);
    // Each seed is a distinct test fixture: salt the fingerprint so identical
    // title/body across calls don't dedup into one finding.
    let fingerprint = otto_state::review_findings::compute_fingerprint(
        &b.repo_id,
        b.pr_number.unwrap_or(0),
        b.path.as_deref(),
        b.category.as_deref(),
        &format!("{}-{}-{}", b.title, b.body, otto_core::new_id()),
    );
    let nf = otto_state::NewFinding {
        review_id: &b.review_id,
        workspace_id: &ws,
        repo_id: &b.repo_id,
        pr_number: b.pr_number,
        path: b.path.as_deref(),
        line: b.line,
        line_end: b.line_end,
        severity: &b.severity,
        category: b.category.as_deref(),
        title: &b.title,
        body: &b.body,
        evidence: &b.evidence,
        agent_reasoning_summary: &b.reasoning,
        suggested_fix: b.suggested_fix.as_deref(),
        produced_by_agent: Some("e2e"),
        reviewer: &who,
        fingerprint: &fingerprint,
        run_id: &b.review_id,
    };
    let (mut f, _) = ctx.findings_store.upsert(&nf).await.map_err(ApiError)?;
    // anchor a created event
    let _ = ctx
        .finding_events_store
        .append(
            &f.id,
            &ws,
            "created",
            "e2e",
            None,
            Some("open"),
            serde_json::json!({}),
        )
        .await;
    // patch artifact/gate fields
    if b.linked_commit.is_some() || b.linked_test.is_some() || b.requires_human_approval.is_some() {
        f = ctx
            .findings_store
            .set_fields(
                &f.id,
                &FindingPatch {
                    linked_commit: b.linked_commit,
                    linked_test: b.linked_test,
                    requires_human_approval: b.requires_human_approval,
                    ..Default::default()
                },
            )
            .await
            .map_err(ApiError)?;
    }
    // drive to the requested status
    if let Some(s) = b.status.as_deref().and_then(FindingStatus::parse) {
        f = drive_to_status(&ctx, &f.id, s, &who).await?;
    }
    Ok(Json(f))
}

#[cfg(test)]
mod tests {
    use super::JiraCreateClaim;

    /// G-440: Fix and Regression test wait while the fix session is live.
    #[test]
    fn a_live_fix_session_blocks_the_next_action() {
        use super::refuse_while_fixing;
        let s: otto_core::Id = "s-1".into();
        assert!(refuse_while_fixing(Some(&s), |_| true).is_err());
        assert!(refuse_while_fixing(Some(&s), |_| false).is_ok());
        assert!(refuse_while_fixing(None, |_| true).is_ok());
    }

    #[test]
    fn jira_create_claim_is_exclusive_until_dropped() {
        let first = JiraCreateClaim::take("f-claim-test");
        assert!(first.is_some());
        // A concurrent (double-click) request is refused while the first runs.
        assert!(JiraCreateClaim::take("f-claim-test").is_none());
        // Other findings are independent.
        assert!(JiraCreateClaim::take("f-claim-other").is_some());
        drop(first);
        assert!(JiraCreateClaim::take("f-claim-test").is_some());
    }

    #[tokio::test]
    async fn resolve_finding_reviewed_head_uses_run_context_and_scope_plan_for_prs() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        let ctx = crate::state::ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("owner", "unused", "Owner", true)
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("Findings", tmp.path().to_str().unwrap(), &user.id)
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

        // PR review with review_run_context.head_sha
        let pr_rev = ctx.reviews_store.create_review(&repo.id, 42).await.unwrap();
        let sha_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        ctx.reviews_store
            .set_run_context(
                &pr_rev.id,
                &otto_state::ReviewRunContext {
                    source_branch: Some("pr-42".into()),
                    cwd: None,
                    head_sha: Some(sha_b.into()),
                },
            )
            .await
            .unwrap();
        let (f_pr, _) = ctx
            .findings_store
            .upsert(&otto_state::NewFinding {
                review_id: &pr_rev.id,
                workspace_id: &ws.id,
                repo_id: &repo.id,
                pr_number: Some(42),
                path: Some("src/lib.rs"),
                line: Some(10),
                line_end: None,
                severity: "high",
                category: Some("bug"),
                title: "t",
                body: "b",
                evidence: "e",
                agent_reasoning_summary: "r",
                suggested_fix: None,
                produced_by_agent: Some("test"),
                reviewer: "owner",
                fingerprint: "fp-pr-42",
                run_id: &pr_rev.id,
            })
            .await
            .unwrap();
        let (pr, head) = super::resolve_finding_reviewed_head(&ctx, &f_pr).await;
        assert_eq!(pr, Some(42));
        assert_eq!(head.as_deref(), Some(sha_b));

        // PR review falling back to scope_plan.head_sha when run_context is absent
        let pr_rev2 = ctx.reviews_store.create_review(&repo.id, 43).await.unwrap();
        let sha_scope = "cccccccccccccccccccccccccccccccccccccccc";
        let plan: otto_core::domain::ReviewScopePlan = serde_json::from_value(serde_json::json!({
            "head_sha": sha_scope,
            "summary": "s",
            "related_modules": [],
            "risks": [],
            "lenses": [],
            "prior_findings": [],
            "verification_notes": [],
            "source": "review"
        }))
        .unwrap();
        ctx.reviews_store
            .set_scope_plan(&pr_rev2.id, &plan)
            .await
            .unwrap();
        let (f_scope, _) = ctx
            .findings_store
            .upsert(&otto_state::NewFinding {
                review_id: &pr_rev2.id,
                workspace_id: &ws.id,
                repo_id: &repo.id,
                pr_number: None,
                path: Some("src/lib.rs"),
                line: Some(10),
                line_end: None,
                severity: "high",
                category: Some("bug"),
                title: "t2",
                body: "b2",
                evidence: "e2",
                agent_reasoning_summary: "r2",
                suggested_fix: None,
                produced_by_agent: Some("test"),
                reviewer: "owner",
                fingerprint: "fp-pr-43",
                run_id: &pr_rev2.id,
            })
            .await
            .unwrap();
        let (pr2, head2) = super::resolve_finding_reviewed_head(&ctx, &f_scope).await;
        assert_eq!(pr2, Some(43));
        assert_eq!(head2.as_deref(), Some(sha_scope));

        // Local review (pr_number == 0) returns (None, None)
        let local_rev = ctx.reviews_store.create_review(&repo.id, 0).await.unwrap();
        let (f_local, _) = ctx
            .findings_store
            .upsert(&otto_state::NewFinding {
                review_id: &local_rev.id,
                workspace_id: &ws.id,
                repo_id: &repo.id,
                pr_number: None,
                path: Some("src/lib.rs"),
                line: Some(10),
                line_end: None,
                severity: "high",
                category: Some("bug"),
                title: "t3",
                body: "b3",
                evidence: "e3",
                agent_reasoning_summary: "r3",
                suggested_fix: None,
                produced_by_agent: Some("test"),
                reviewer: "owner",
                fingerprint: "fp-local",
                run_id: &local_rev.id,
            })
            .await
            .unwrap();
        let (pr_l, head_l) = super::resolve_finding_reviewed_head(&ctx, &f_local).await;
        assert_eq!(pr_l, None);
        assert_eq!(head_l, None);
    }

    /// OT-15.28 major + OT-15.08 + OT-15.12: re-verifying a previously verified
    /// finding with an unsupported test returns explicit `outcome == "unverified"`
    /// separate from historical `finding.status == Verified`; `link_test` persists
    /// `linked_test` onto the finding; `reopen` transitions a waived risk to `open`.
    #[tokio::test]
    async fn reverify_separates_latest_outcome_and_link_test_and_reopen_persist() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        let git = async |args: &[&str]| {
            let out = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&repo_dir)
                .args(args)
                .output()
                .await
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-q"]).await;
        git(&["config", "user.email", "t@t.io"]).await;
        git(&["config", "user.name", "t"]).await;
        std::fs::write(repo_dir.join("app.txt"), "v1\n").unwrap();
        git(&["add", "."]).await;
        git(&["commit", "-qm", "init"]).await;
        let sha_c = git(&["rev-parse", "HEAD"]).await;

        let pool = otto_state::db::test_pool().await;
        let ctx = crate::state::ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
        let user = otto_state::UsersRepo::new(pool.clone())
            .create("owner", "unused", "Owner", true)
            .await
            .unwrap();
        let ws = ctx
            .workspaces
            .create("VerifyWS", repo_dir.to_str().unwrap(), &user.id)
            .await
            .unwrap();
        let repo = ctx
            .git_store
            .create_repo(otto_state::NewRepo {
                workspace_id: ws.id.clone(),
                name: "app".into(),
                path: repo_dir.to_string_lossy().into_owned(),
                remote_url: None,
                provider: None,
                git_account_id: None,
            })
            .await
            .unwrap();
        let rev = ctx.reviews_store.create_review(&repo.id, 0).await.unwrap();
        let (f, _) = ctx
            .findings_store
            .upsert(&otto_state::NewFinding {
                review_id: &rev.id,
                workspace_id: &ws.id,
                repo_id: &repo.id,
                pr_number: None,
                path: Some("app.txt"),
                line: Some(1),
                line_end: None,
                severity: "high",
                category: Some("bug"),
                title: "Null guard",
                body: "Missing null guard",
                evidence: "app.txt:1",
                agent_reasoning_summary: "panics on empty",
                suggested_fix: None,
                produced_by_agent: Some("claude"),
                reviewer: "claude",
                fingerprint: "fp-reverify-1",
                run_id: &rev.id,
            })
            .await
            .unwrap();

        // 1. Persist linked_test via link_test handler (OT-15.08).
        let linked = super::link_test(
            axum::extract::Path(f.id.clone()),
            axum::extract::State(ctx.clone()),
            crate::auth::CurrentUser(user.clone()),
            axum::Json(super::LinkTestReq {
                linked_test: "tests/unsupported.py".into(),
                command: Some("pytest tests/unsupported.py".into()),
                snippet: Some("def test_guard(): assert False".into()),
                fails_on_revision: Some(sha_c.clone()),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(linked.linked_test.as_deref(), Some("tests/unsupported.py"));

        // Drive to Verified with linked_commit = sha_c (simulating prior pass).
        ctx.findings_store
            .set_fields(
                &f.id,
                &otto_state::FindingPatch {
                    linked_commit: Some(sha_c.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        ctx.findings_store
            .set_status(&f.id, otto_core::finding::FindingStatus::Accepted, "Owner")
            .await
            .unwrap();
        ctx.findings_store
            .set_status(&f.id, otto_core::finding::FindingStatus::Verified, "Owner")
            .await
            .unwrap();

        // 2. Re-verify: linked_test is now unsupported -> outcome MUST be
        //    "unverified" even though historical finding.status remains Verified.
        let resp = super::verify(
            axum::extract::Path(f.id.clone()),
            axum::extract::State(ctx.clone()),
            crate::auth::CurrentUser(user.clone()),
        )
        .await
        .unwrap()
        .0;
        let wire = serde_json::to_value(&resp).unwrap();
        assert_eq!(wire["outcome"], "unverified");
        assert_eq!(
            wire["finding"]["status"],
            serde_json::json!(otto_core::finding::FindingStatus::Verified)
        );
        assert!(wire["note"]
            .as_str()
            .is_some_and(|n| n.starts_with("unverified:")));

        // 3. Waive a second finding and reopen it via /reopen (OT-15.12).
        let (f2, _) = ctx
            .findings_store
            .upsert(&otto_state::NewFinding {
                review_id: &rev.id,
                workspace_id: &ws.id,
                repo_id: &repo.id,
                pr_number: None,
                path: Some("app.txt"),
                line: Some(1),
                line_end: None,
                severity: "medium",
                category: Some("risk"),
                title: "Accepted risk",
                body: "Temporary waiver",
                evidence: "app.txt:1",
                agent_reasoning_summary: "waived",
                suggested_fix: None,
                produced_by_agent: Some("codex"),
                reviewer: "codex",
                fingerprint: "fp-waive-reopen",
                run_id: &rev.id,
            })
            .await
            .unwrap();
        ctx.findings_store
            .set_status(&f2.id, otto_core::finding::FindingStatus::Waived, "Owner")
            .await
            .unwrap();
        let reopened = super::reopen(
            axum::extract::Path(f2.id.clone()),
            axum::extract::State(ctx.clone()),
            crate::auth::CurrentUser(user.clone()),
            Some(axum::Json(super::ReopenReq {
                reason: Some("accepted_risk_expired".into()),
                review_date: Some("2026-12-20".into()),
            })),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(reopened.status, otto_core::finding::FindingStatus::Open);
    }
}
