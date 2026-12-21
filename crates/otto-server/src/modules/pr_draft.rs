//! PR / commit drafting handlers, usage attribution and hosting-remote owner check.

use super::*;
use axum::response::IntoResponse;
use otto_core::domain::Repo;
#[cfg(test)]
pub(crate) use otto_git::draft_prompt::no_pr_changes_message;
use otto_git::draft_prompt::{
    commit_draft_base, ensure_jira_in_commit, parse_commit_draft, pr_draft_base,
    pr_draft_base_scoped,
};
pub(crate) use otto_git::draft_prompt::{
    compose_draft_prompt, ensure_jira_in_subject, jira_key_from_branch, parse_pr_draft,
};

use otto_review::pr_draft::{
    apply_draft_scope_directive, run_codex_draft, verify_draft_head_pin, DraftProvider,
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

/// Wire request for `POST /repos/{id}/pr/draft`. Flattens `otto_core::api::DraftPrReq`
/// so existing `{ base, head }` callers stay 100% compatible while OT-14.27 callers
/// can pin the head revision, select the drafting provider (`claude` | `codex`), and
/// scope the narrative to the included file paths + full omission list.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct DraftPrWireReq {
    #[serde(flatten)]
    pub base_req: otto_core::api::DraftPrReq,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub expected_head_sha: Option<String>,
    #[serde(default)]
    pub included_paths: Option<Vec<String>>,
    #[serde(default)]
    pub omitted_paths: Option<Vec<String>>,
}

#[derive(Default)]
struct DraftScope<'a> {
    head_pin: Option<&'a str>,
    included: Option<&'a [String]>,
    omitted: Option<&'a [String]>,
}

/// Wire response for `POST /repos/{id}/pr/draft`. Flattens `DraftPrResp` for
/// full backwards compatibility while also reporting the actual included and
/// omitted paths fed to the drafting provider (OT-14.27).
#[derive(Debug, serde::Serialize)]
pub(crate) struct DraftPrWireResp {
    #[serde(flatten)]
    pub base_resp: otto_core::api::DraftPrResp,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub included_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_head_sha: Option<String>,
}

/// `POST /repos/{id}/pr/draft` — draft a PR title + description from the current
/// branch's diff against `base`, using the selected provider (`claude` | `codex`).
pub(crate) async fn draft_pr(
    Path(repo_id): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(wire): Json<DraftPrWireReq>,
) -> crate::error::ApiResult<Json<DraftPrWireResp>> {
    let repo = ctx
        .git_store
        .get_repo(&repo_id)
        .await
        .map_err(crate::error::ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &repo.workspace_id, WorkspaceRole::Editor).await?;

    let provider =
        DraftProvider::parse(wire.provider.as_deref()).map_err(crate::error::ApiError)?;
    let body = wire.base_req;

    // Empty base ⇒ detect the repo's default branch instead of erroring.
    let want = Some(body.base.as_str()).filter(|s| !s.trim().is_empty());
    // `head` = the branch the PR is FOR (the modal's Source). Absent ⇒ the
    // checked-out branch, diffed by its COMMITS like a named head: the PR
    // carries no uncommitted edits, so neither does its draft (G-433). A
    // named head is diffed as merge-base(base, head)..head, so drafting a PR
    // for a branch that isn't checked out describes THAT branch.
    let local_git = otto_git::LocalGit::new(&repo.path);
    let current = local_git.current_branch().await.ok();
    let head = body
        .head
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .or(current.as_deref().filter(|b| *b != "HEAD"));
    let mut pinned_head_sha: Option<String> = None;
    if let Some(expected_sha) = wire
        .expected_head_sha
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let rev_ref = head.unwrap_or("HEAD");
        let actual_sha = local_git.rev_parse(rev_ref).await.ok();
        verify_draft_head_pin(actual_sha.as_deref(), expected_sha)
            .map_err(crate::error::ApiError)?;
        pinned_head_sha = actual_sha;
    }
    let resp = draft_pr_core_with_options(
        &ctx,
        &repo,
        &user,
        want,
        head,
        provider,
        DraftScope {
            head_pin: pinned_head_sha.as_deref(),
            included: wire.included_paths.as_deref(),
            omitted: wire.omitted_paths.as_deref(),
        },
    )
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
async fn draft_pr_core_with_options(
    ctx: &ServerCtx,
    repo: &Repo,
    user: &User,
    base: Option<&str>,
    head: Option<&str>,
    provider: DraftProvider,
    scope: DraftScope<'_>,
) -> Result<DraftPrWireResp> {
    let scoped = pr_draft_base_scoped(
        &repo.path,
        base,
        head,
        scope.head_pin,
        scope.included,
        scope.omitted,
    )
    .await?;
    let skill_text = resolve_skill_inline(&ctx.context_library, "pull-request");
    let composed = compose_draft_prompt(&skill_text, &scoped.prompt);
    let prompt = apply_draft_scope_directive(
        &composed,
        Some(&scoped.included_paths),
        Some(&scoped.omitted_paths),
    );
    let reply =
        run_draft_with_provider(ctx, repo, user, GitDraft::Pr, provider, &prompt, |_| {}).await?;
    let (mut title, description) = parse_pr_draft(&reply, &scoped.source);
    if let Some(key) = jira_key_from_branch(&scoped.source) {
        title = ensure_jira_in_subject(&title, &key);
    }
    Ok(DraftPrWireResp {
        base_resp: otto_core::api::DraftPrResp {
            title,
            description,
            source_branch: scoped.source,
            target_branch: scoped.base,
            session_id: None,
        },
        included_paths: scoped.included_paths,
        omitted_paths: scoped.omitted_paths,
        pinned_head_sha: scope.head_pin.map(str::to_string),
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
    run_draft_with_provider(
        ctx,
        repo,
        user,
        kind,
        DraftProvider::Claude,
        prompt,
        on_text,
    )
    .await
}

async fn run_draft_with_provider(
    ctx: &ServerCtx,
    repo: &Repo,
    user: &User,
    kind: GitDraft,
    provider: DraftProvider,
    prompt: &str,
    mut on_text: impl FnMut(&str) + Send,
) -> Result<String> {
    if provider == DraftProvider::Codex {
        let reply = run_codex_draft(ctx.manager.providers(), prompt).await?;
        on_text(&reply);
        return Ok(reply);
    }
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
/// no diff. Shared by [`draft_pr_core_with_options`] (HTTP, selected provider) and the workflow `git_pr`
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

    // Headless on the drafting model, like the PR draft (`draft_pr_core_with_options`);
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

#[cfg(test)]
mod scoped_draft_tests {
    use super::*;

    #[tokio::test]
    async fn scoped_prompt_filters_oversized_omitted_file_before_provider_input() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        let git_run = async |args: &[&str]| {
            let out = otto_git::hardened_command()
                .current_dir(&dir)
                .args(args)
                .output()
                .await
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git_run(&["init", "-q", "-b", "main"]).await;
        git_run(&["config", "user.email", "otto@test.local"]).await;
        git_run(&["config", "user.name", "Otto Test"]).await;
        git_run(&["config", "commit.gpgsign", "false"]).await;
        std::fs::write(dir.join("base.txt"), "base\n").unwrap();
        git_run(&["add", "base.txt"]).await;
        git_run(&["commit", "-qm", "initial"]).await;

        git_run(&["checkout", "-qb", "feat/draft"]).await;
        let huge = "excluded_giant_block_data_0123456789\n".repeat(10_000);
        std::fs::write(dir.join("a_giant_excluded.log"), &huge).unwrap();
        std::fs::write(
            dir.join("z_small_included.rs"),
            "pub fn kept_in_prompt() {}\n",
        )
        .unwrap();
        git_run(&["add", "."]).await;
        git_run(&["commit", "-qm", "giant omitted plus small included"]).await;
        let pinned_sha = git_run(&["rev-parse", "HEAD"]).await;

        let included = vec!["z_small_included.rs".to_string()];
        let omitted = vec!["a_giant_excluded.log".to_string()];
        let scoped = pr_draft_base_scoped(
            dir.to_str().unwrap(),
            Some("main"),
            Some("feat/draft"),
            Some(&pinned_sha),
            Some(&included),
            Some(&omitted),
        )
        .await
        .unwrap();
        let final_prompt = apply_draft_scope_directive(
            &scoped.prompt,
            Some(&scoped.included_paths),
            Some(&scoped.omitted_paths),
        );
        assert!(final_prompt.contains("kept_in_prompt"));
        assert!(!final_prompt.contains("excluded_giant_block_data"));
        assert!(final_prompt.contains("- a_giant_excluded.log"));
        assert_eq!(
            scoped.included_paths,
            vec!["z_small_included.rs".to_string()]
        );
        assert_eq!(
            scoped.omitted_paths,
            vec!["a_giant_excluded.log".to_string()]
        );
    }
}
