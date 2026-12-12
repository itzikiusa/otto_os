//! PR / commit drafting handlers, usage attribution and hosting-remote owner check.

use super::*;
use axum::response::IntoResponse;
use otto_core::domain::Repo;
#[cfg(test)]
pub(crate) use otto_git::draft_prompt::no_pr_changes_message;
use otto_git::draft_prompt::{
    commit_draft_base, ensure_jira_in_commit, parse_commit_draft, pr_draft_base,
};
pub(crate) use otto_git::draft_prompt::{
    compose_draft_prompt, ensure_jira_in_subject, jira_key_from_branch, parse_pr_draft,
};

/// Helper: build provider + remote ref from a repo row in ServerCtx.
///
/// S4: the repo's bound git credential may be *used* only by its owner (or root).
/// A workspace can have many members but a repo binds exactly one account, so the
/// Editor role-check on the repo is not sufficient to stop user B from opening /
/// drafting PRs through user A's hosting token — authorize the owner here.
pub(crate) async fn resolve_provider_remote(
    ctx: &ServerCtx,
    user: &otto_core::domain::User,
    repo: &otto_core::domain::Repo,
) -> Result<(Arc<dyn otto_git::GitProvider>, otto_git::RemoteRef)> {
    otto_git::http::provider_ctx(ctx, &otto_core::auth::AuthUser(user.clone()), repo).await
}

/// `POST /repos/{id}/pr/draft` — draft a PR title + description from the current
/// branch's diff against `base`, using the configured default agent CLI.
pub(crate) async fn draft_pr(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(body): Json<otto_core::api::DraftPrReq>,
) -> crate::error::ApiResult<Json<otto_core::api::DraftPrResp>> {
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Editor).await?;

    // Empty base ⇒ detect the repo's default branch instead of erroring.
    let want = Some(body.base.as_str()).filter(|s| !s.trim().is_empty());
    // `head` = the branch the PR is FOR (the modal's Source). Absent ⇒ the
    // checked-out branch, diffed by its COMMITS like a named head: the PR
    // carries no uncommitted edits, so neither does its draft (G-433). A
    // named head is diffed as merge-base(base, head)..head, so drafting a PR
    // for a branch that isn't checked out describes THAT branch.
    let current = otto_git::LocalGit::new(&repo.path)
        .current_branch()
        .await
        .ok();
    let head = body
        .head
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .or(current.as_deref().filter(|b| *b != "HEAD"));
    let resp = draft_pr_core_for(&ctx, &repo, &user, want, head)
        .await
        .map_err(crate::error::ApiError)?;
    Ok(Json(resp))
}

/// Core PR-draft logic for an explicit source branch `head` (`None` ⇒ the
/// checkout's current branch). The reply's `source_branch` is `head`.
/// Headless on the drafting model (`otto_agent_run::headless`): the prompt
/// carries the diff and the `pull-request` skill, so a TUI, MCP servers and
/// tools are pure latency — and a TUI start-up screen could swallow it. The
/// workflow git_pr node uses `pr_draft_prompt` + `run_node_agent` instead so
/// it can honor the node's chosen Provider/Model.
pub(crate) async fn draft_pr_core_for(
    ctx: &ServerCtx,
    repo: &Repo,
    user: &User,
    base: Option<&str>,
    head: Option<&str>,
) -> Result<otto_core::api::DraftPrResp> {
    let (prompt, source, base_branch) = pr_draft_prompt_for(ctx, &repo.path, base, head).await?;
    let reply = run_draft(ctx, repo, user, GitDraft::Pr, &prompt, |_| {}).await?;
    let (mut title, description) = parse_pr_draft(&reply, &source);
    if let Some(key) = jira_key_from_branch(&source) {
        title = ensure_jira_in_subject(&title, &key);
    }
    Ok(otto_core::api::DraftPrResp {
        title,
        description,
        source_branch: source,
        target_branch: base_branch,
        session_id: None,
    })
}

enum GitDraft {
    Commit,
    Pr,
}

impl GitDraft {
    fn labels(&self) -> (&'static str, &'static str) {
        match self {
            Self::Commit => ("git_commit", "Draft commit message"),
            Self::Pr => ("git_pr", "Draft pull request"),
        }
    }
}

// --no-session-persistence means the transcript tailer never sees these
// turns. Bind their label to the authenticated user and repository workspace
// before publishing the event. Never retain a prompt, output or repo path.
async fn run_draft(
    ctx: &ServerCtx,
    repo: &Repo,
    user: &User,
    kind: GitDraft,
    prompt: &str,
    on_text: impl FnMut(&str) + Send,
) -> Result<String> {
    let model = pr_draft_model(ctx).await;
    let (reply, usage) = otto_agent_run::headless::claude_draft_metered(
        ctx.manager.providers(),
        &model,
        prompt,
        on_text,
    )
    .await;
    if let Some(usage) = usage.filter(|_| ctx.usage.recording_enabled()) {
        let (source, title) = kind.labels();
        let id = otto_core::new_id();
        let settled = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let saved = sqlx::query(
            "INSERT INTO usage_session_history
             (id, workspace_id, provider, title, created_by, created_at, kind, source)
             VALUES (?, ?, 'claude', ?, ?, ?, 'headless', ?)",
        )
        .bind(&id)
        .bind(&repo.workspace_id)
        .bind(title)
        .bind(&user.id)
        .bind(&settled)
        .bind(source)
        .execute(&ctx.pool)
        .await;
        if saved.is_ok() {
            let model = if usage.model.is_empty() {
                model
            } else {
                usage.model
            };
            let cost = usage.cost_usd.unwrap_or_else(|| {
                if model == "mixed" {
                    // An incomplete breakdown has no single rate to apply.
                    return 0.0;
                }
                otto_usage::estimate_cost(
                    &model,
                    usage.input,
                    usage.output,
                    usage.cache_read,
                    usage.cache_write,
                )
            });
            let event = otto_usage::UsageEvent {
                ts: Some(settled),
                workspace_id: repo.workspace_id.clone(),
                repo_id: repo.id.clone(),
                session_id: id,
                provider: "claude".into(),
                model,
                kind: "completion".into(),
                input_tokens: usage.input,
                output_tokens: usage.output,
                cache_read_tokens: usage.cache_read,
                cache_write_tokens: usage.cache_write,
                duration_ms: usage.duration_ms,
                cost_usd: cost,
                origin: source.into(),
                ..Default::default()
            };
            if ctx.usage.enqueue_headless_turn(event).await.is_err() {
                tracing::warn!(source, "usage: could not queue Git draft totals");
            }
        } else {
            tracing::warn!(source, "usage: could not save Git draft attribution");
        }
    }
    reply
}

/// The model that drafts PR titles/descriptions and commit messages, from the
/// `pr_draft_model` setting. Falls back to the fast default when unset — never
/// to the user's default agent model, which is what made drafting take minutes.
pub(crate) async fn pr_draft_model(ctx: &ServerCtx) -> String {
    let repo = otto_state::SettingsRepo::new(ctx.pool.clone());
    let value = repo
        .get(otto_state::PR_DRAFT_MODEL_KEY)
        .await
        .ok()
        .flatten();
    otto_state::pr_draft_model_from(value.as_ref())
}

/// Build the PR-draft agent prompt for the checkout at `repo_path` vs `base`
/// (diff → title/description instructions + the installed `pull-request` skill).
/// Returns `(prompt, source_branch, resolved_base_branch)`. Errors when there is
/// no diff. Shared by [`draft_pr_core_for`] (HTTP, claude) and the workflow `git_pr`
/// node (honors the node's provider) so both craft the message identically.
pub(crate) async fn pr_draft_prompt(
    ctx: &ServerCtx,
    repo_path: &str,
    base: Option<&str>,
) -> Result<(String, String, String)> {
    pr_draft_prompt_for(ctx, repo_path, base, None).await
}

/// [`pr_draft_prompt`] for an explicit source branch `head`: the diff is
/// `merge-base(base, head)..head` (committed work on that branch only), and
/// the prompt/`source` name `head`. `None` ⇒ the checked-out branch + its
/// working tree, exactly as before.
pub(crate) async fn pr_draft_prompt_for(
    ctx: &ServerCtx,
    repo_path: &str,
    base: Option<&str>,
    head: Option<&str>,
) -> Result<(String, String, String)> {
    let (base_prompt, source, base) = pr_draft_base(repo_path, base, head).await?;
    // Prepend the installed `pull-request` skill (if any). Un-installed ⇒ no-op.
    let skill_text = resolve_skill_inline(&ctx.context_library, "pull-request");
    let prompt = compose_draft_prompt(&skill_text, &base_prompt);

    Ok((prompt, source, base))
}

/// `POST /repos/{id}/draft-commit-message` — draft a Conventional Commits–style
/// commit message from the STAGED diff (falls back to the full working diff when
/// nothing is staged), using the configured default agent CLI. Symmetric with
/// `draft_pr`, but scoped to what's about to be committed.
pub(crate) async fn draft_commit_message(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<otto_core::api::DraftCommitMessageReq>>, // none = `{}`
) -> crate::error::ApiResult<axum::response::Response> {
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Editor).await?;

    let (base_prompt, branch, from_staged) = commit_draft_base(&repo.path)
        .await
        .map_err(crate::error::ApiError)?;
    // Prepend the installed `commit-message` skill (if any). Un-installed ⇒ no-op.
    let skill_text = resolve_skill_inline(&ctx.context_library, "commit-message");
    let prompt = compose_draft_prompt(&skill_text, &base_prompt);

    // Headless on the drafting model, like the PR draft (`draft_pr_core_for`);
    // streamed when asked, so the card shows the message as it is written.
    let finish = move |reply: &str| {
        let message = parse_commit_draft(reply);
        // Always carry the Jira key in the subject line (the agent is asked to,
        // but forgets under the Conventional-Commits format) — as the PR does.
        let message = match jira_key_from_branch(&branch) {
            Some(key) => ensure_jira_in_commit(&message, &key),
            None => message,
        };
        otto_core::api::DraftCommitMessageResp {
            message,
            from_staged,
            session_id: None,
        }
    };
    let draft = move |on_text: Box<dyn FnMut(&str) + Send>| async move {
        run_draft(&ctx, &repo, &user, GitDraft::Commit, &prompt, on_text)
            .await
            .map(|reply| finish(&reply))
    };
    if !body.is_some_and(|b| b.stream) {
        let resp = draft(Box::new(|_: &str| {})).await;
        return Ok(Json(resp.map_err(crate::error::ApiError)?).into_response());
    }
    let lines = otto_agent_run::headless::ndjson_lines(|on_text| async move {
        match draft(on_text).await {
            Ok(done) => serde_json::json!({ "done": done }),
            Err(Error::Upstream(why) | Error::Internal(why)) => serde_json::json!({ "error": why }),
            Err(e) => serde_json::json!({ "error": e.to_string() }),
        }
    });
    let body = axum::body::Body::from_stream(futures_util::StreamExt::map(
        lines,
        Ok::<_, std::convert::Infallible>,
    ));
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/x-ndjson")],
        body,
    )
        .into_response())
}
