//! PR / commit drafting: the Jira-key helpers, the draft prompt + parser, the
//! `/draft-pr` and `/draft-commit` handlers, and the hosting-remote owner check.

use super::*;
use axum::response::IntoResponse;
use otto_git::draft_prompt::{commit_subject_rule, prompt_diff, summarised_note};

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

/// First `[A-Z]+-[0-9]+` token in a branch name (e.g. `feature/PROJ-16232-x` →
/// `PROJ-16232`). Seeds the Jira key into commit/PR drafts. Returns `None` when the
/// branch carries no such token — we never fabricate a key.
pub(crate) fn jira_key_from_branch(branch: &str) -> Option<String> {
    let b = branch.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_uppercase() {
            let start = i;
            while i < b.len() && b[i].is_ascii_uppercase() {
                i += 1;
            }
            // …immediately followed by `-` and at least one digit.
            if i < b.len() && b[i] == b'-' {
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                if j > i + 1 {
                    return Some(branch[start..j].to_string());
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Guarantee the Jira `key` appears in `subject` (a PR title or a commit subject
/// line). If it's already present anywhere in the subject, return it unchanged;
/// otherwise prefix `"{key} "`. Deterministic — the drafting agent is *asked* to
/// include the key, but LLMs forget (especially under the Conventional-Commits
/// format), so this makes the reference always present, identically for PRs and
/// commits.
pub(crate) fn ensure_jira_in_subject(subject: &str, key: &str) -> String {
    if subject.contains(key) {
        subject.to_string()
    } else {
        format!("{key} {subject}")
    }
}

/// Apply [`ensure_jira_in_subject`] to the FIRST LINE of a (possibly multi-line)
/// commit message, leaving the body untouched.
pub(crate) fn ensure_jira_in_commit(message: &str, key: &str) -> String {
    match message.split_once('\n') {
        Some((subject, rest)) => format!("{}\n{}", ensure_jira_in_subject(subject, key), rest),
        None => ensure_jira_in_subject(message, key),
    }
}

/// Prepend an installed skill (its body + `references/`, via `resolve_skill_inline`)
/// ahead of a built-in draft prompt — the same shape `run_review_core` uses to
/// inline its review lenses, so the method travels in the prompt on any provider.
/// An empty skill string ⇒ the prompt is returned byte-for-byte unchanged, so an
/// un-installed skill is a no-op (identical to the prior drafting behaviour).
pub(crate) fn compose_draft_prompt(skill_text: &str, base_prompt: &str) -> String {
    if skill_text.is_empty() {
        base_prompt.to_string()
    } else {
        format!("{skill_text}\n\n---\n\n{base_prompt}")
    }
}

/// Tolerantly pull `{title, description}` out of an agent reply (which may wrap
/// the JSON in prose or a markdown fence). Falls back to using the branch name
/// as the title and the whole reply as the description.
pub(crate) fn parse_pr_draft(text: &str, fallback_title: &str) -> (String, String) {
    let field = |v: &serde_json::Value, k: &str| -> String {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    // The shared string-aware extractor, taking the first object that carries
    // a title or description: a brace in the preamble (`fn x() {}`) or a lone
    // `{` in prose no longer breaks a first-`{`…last-`}` slice.
    let draft = otto_core::text::extract_json_where(text, |v| {
        !field(v, "title").is_empty() || !field(v, "description").is_empty()
    });
    if let Some(v) = draft {
        let title = field(&v, "title");
        let title = if title.is_empty() {
            fallback_title.to_string()
        } else {
            title
        };
        return (title, field(&v, "description"));
    }
    (fallback_title.to_string(), text.trim().to_string())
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
    let resp = draft_pr_core_for(&ctx, &repo.path, want, head)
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
    repo_path: &str,
    base: Option<&str>,
    head: Option<&str>,
) -> Result<otto_core::api::DraftPrResp> {
    let (prompt, source, base_branch) = pr_draft_prompt_for(ctx, repo_path, base, head).await?;
    let model = pr_draft_model(ctx).await;
    let reply =
        otto_agent_run::headless::claude_draft(ctx.manager.providers(), &model, &prompt, |_| {})
            .await?;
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
/// no diff. Shared by [`draft_pr_core`] (HTTP, claude) and the workflow `git_pr`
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
    let git = otto_git::LocalGit::new(repo_path);
    let source = match head {
        Some(h) => h.to_string(),
        None => git.current_branch().await?,
    };
    let resolved = git.resolve_base(base).await?;
    let base = resolved.branch.as_str();
    // Cap the diff fed to the drafting agent — a title/description doesn't need
    // every line, and a huge prompt is slow + can exceed input limits. git is
    // stopped at a bounded multiple of the cap instead of the whole patch being
    // buffered; [`prompt_diff`] then shares the cap across files.
    const MAX_DIFF: usize = 40_000;
    let (diff, git_cut) = match head {
        Some(h) => {
            git.range_diff_text_capped(&resolved.diff_ref, h, 8 * MAX_DIFF)
                .await?
        }
        None => {
            git.diff_text_capped(Some(&resolved.diff_ref), 8 * MAX_DIFF)
                .await?
        }
    };
    if diff.trim().is_empty() {
        // An explicit head drafts from COMMITS only. When that head is the
        // checked-out branch and the work is still in the working tree, say so
        // — a bare "no changes" reads as a bug to someone looking at their
        // edits (S15-307).
        let uncommitted = match head {
            Some(h) => {
                git.current_branch().await.is_ok_and(|cur| cur == h)
                    && git.status().await.is_ok_and(|st| !st.changes.is_empty())
            }
            None => false,
        };
        return Err(Error::Invalid(no_pr_changes_message(
            &source,
            base,
            uncommitted,
        )));
    }
    let (diff_slice, cut, summarised) = prompt_diff(&diff, MAX_DIFF);
    let truncated = cut || git_cut;

    // Seed the Jira key from the branch (best-effort). It belongs in the PR
    // TITLE only — a key in the body auto-links in some clients (GitKraken) and
    // can crash them. Enrichment (issue summary) is left to the installed skill.
    let jira = match jira_key_from_branch(&source) {
        Some(key) => format!(
            "This branch is for Jira issue {key}. Use `{key}` as the PR title prefix \
             (e.g. `{key} <summary>`); do NOT put the key, a Jira link, or a Jira \
             hostname anywhere in the description body.\n"
        ),
        None => String::new(),
    };

    let base_prompt = format!(
        "You are preparing a pull request from branch `{source}` into `{base}`. Based ONLY on \
         the diff below, write:\n\
         - a concise, imperative PR title (max ~72 chars, no trailing period)\n\
         - a clear PR description in Markdown: a one-line summary, then a \"What changed\" bullet \
         list, then \"Testing\" notes if any are evident from the diff.\n\
         {jira}\
         Reply with ONLY a JSON object, no prose and no markdown fence: \
         {{\"title\": \"...\", \"description\": \"...\"}}.\n\n\
         {trunc}{summarised}DIFF:\n{diff}",
        summarised = summarised_note(&summarised),
        source = source,
        base = base,
        jira = jira,
        trunc = if truncated {
            "(diff truncated for brevity)\n\n"
        } else {
            ""
        },
        diff = diff_slice,
    );
    // Prepend the installed `pull-request` skill (if any). Un-installed ⇒ no-op.
    let skill_text = resolve_skill_inline(&ctx.context_library, "pull-request");
    let prompt = compose_draft_prompt(&skill_text, &base_prompt);

    Ok((prompt, source, base.to_string()))
}

/// The PR-draft "nothing to draft" error. `uncommitted`: the source is the
/// checked-out branch and its working tree has changes that are not in any
/// commit yet — the PR would carry none of them.
pub(crate) fn no_pr_changes_message(source: &str, base: &str, uncommitted: bool) -> String {
    if uncommitted {
        format!(
            "no commits between '{source}' and '{base}' — your changes are not committed yet. \
             Commit your changes first: the PR includes commits only"
        )
    } else {
        format!("no changes between '{source}' and '{base}'")
    }
}

/// Tolerantly extract a commit message from an agent reply. The agent is asked
/// to reply with ONLY the message, but it may still wrap it in a markdown fence
/// or add a stray preamble — strip a leading/trailing ``` fence and trim.
pub(crate) fn parse_commit_draft(text: &str) -> String {
    let trimmed = text.trim();
    // Strip a surrounding ```…``` fence if present (with or without a language
    // tag on the opening line).
    if let Some(rest) = trimmed.strip_prefix("```") {
        if let Some(end) = rest.rfind("```") {
            let inner = &rest[..end];
            // Drop the (possibly empty) language tag on the first line.
            let body = inner.split_once('\n').map(|(_, b)| b).unwrap_or(inner);
            return body.trim().to_string();
        }
    }
    trimmed.to_string()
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

    let git = otto_git::LocalGit::new(&repo.path);
    // Prefer the staged diff (what's actually about to be committed). When the
    // index is empty, fall back to the full working diff so the button is still
    // useful before staging.
    //
    // Cap the diff fed to the drafting agent — a commit message doesn't need
    // every line, and a huge prompt is slow + can exceed input limits. git is
    // stopped at a bounded multiple of the cap instead of buffering the whole
    // patch; [`prompt_diff`] then shares the cap across files.
    const MAX_DIFF: usize = 40_000;
    let (staged, staged_cut) = git
        .staged_diff_text_capped(8 * MAX_DIFF)
        .await
        .map_err(crate::error::ApiError)?;
    let ((diff, git_cut), from_staged) = if staged.trim().is_empty() {
        let working = git
            .diff_text_capped(None, 8 * MAX_DIFF)
            .await
            .map_err(crate::error::ApiError)?;
        (working, false)
    } else {
        ((staged, staged_cut), true)
    };
    if diff.trim().is_empty() {
        return Err(crate::error::ApiError(Error::Invalid(
            "nothing to commit — no staged or unstaged changes".into(),
        )));
    }
    let (diff_slice, cut, summarised) = prompt_diff(&diff, MAX_DIFF);
    let truncated = cut || git_cut;

    let scope = if from_staged {
        "the STAGED changes (what is about to be committed)"
    } else {
        "the working-tree changes (nothing is staged yet)"
    };
    // Seed the Jira key from the current branch (best-effort) so the subject
    // carries it. Enrichment (issue summary) is left to the installed skill.
    let branch = git.current_branch().await.unwrap_or_default();
    let recent: Vec<String> = git
        .log(15, 0, false)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.subject)
        .collect();
    let jira = match jira_key_from_branch(&branch) {
        Some(key) => format!(
            "This change is for Jira issue {key}. Prefix the subject line with `{key}` \
             (e.g. `{key} type(scope): summary`); do NOT repeat the key in the body. "
        ),
        None => String::new(),
    };
    let base_prompt = format!(
        "You are writing a git commit message for {scope}. Based ONLY on the diff below, write:\n\
         - {subject_rule}\n\
         - an optional body (blank line, then a short bullet list of WHAT changed and WHY) when \
         the change is non-trivial; omit the body for tiny changes.\n\
         Infer and honor any repo convention you can see in the diff (e.g. an emoji prefix or a \
         scope naming style). {jira}Reply with ONLY the raw commit message text — no prose, no \
         explanation, and no markdown code fence.\n\n\
         {trunc}{summarised}DIFF:\n{diff}",
        summarised = summarised_note(&summarised),
        subject_rule = commit_subject_rule(&recent),
        scope = scope,
        jira = jira,
        trunc = if truncated {
            "(diff truncated for brevity)\n\n"
        } else {
            ""
        },
        diff = diff_slice,
    );
    // Prepend the installed `commit-message` skill (if any). Un-installed ⇒ no-op.
    let skill_text = resolve_skill_inline(&ctx.context_library, "commit-message");
    let prompt = compose_draft_prompt(&skill_text, &base_prompt);

    // Headless on the drafting model, like the PR draft (`draft_pr_core_for`);
    // streamed when asked, so the card shows the message as it is written.
    let model = pr_draft_model(&ctx).await;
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
        otto_agent_run::headless::claude_draft(ctx.manager.providers(), &model, &prompt, on_text)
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
mod commit_pr_draft_tests {
    use super::{compose_draft_prompt, jira_key_from_branch, parse_pr_draft};

    #[test]
    fn jira_key_parsed_from_branch() {
        assert_eq!(
            jira_key_from_branch("feature/PROJ-16232-rate-limit").as_deref(),
            Some("PROJ-16232")
        );
        assert_eq!(
            jira_key_from_branch("PROJ-445").as_deref(),
            Some("PROJ-445")
        );
        assert_eq!(
            jira_key_from_branch("bugfix/PROJ-7").as_deref(),
            Some("PROJ-7")
        );
        assert_eq!(jira_key_from_branch("main"), None);
        assert_eq!(jira_key_from_branch("hotfix/no-key-here"), None);
        // An uppercase run without a numeric suffix is not a key.
        assert_eq!(jira_key_from_branch("release/NOTES-final"), None);
    }

    #[test]
    fn jira_prefixed_when_missing_left_alone_when_present() {
        use super::{ensure_jira_in_commit, ensure_jira_in_subject};
        // Subject: prefix when absent, untouched when already referenced anywhere.
        assert_eq!(
            ensure_jira_in_subject("feat(bonus): add id column", "PROJ-16519"),
            "PROJ-16519 feat(bonus): add id column"
        );
        assert_eq!(
            ensure_jira_in_subject("PROJ-16519 feat: add id", "PROJ-16519"),
            "PROJ-16519 feat: add id"
        );
        assert_eq!(
            ensure_jira_in_subject("feat: add id (PROJ-16519)", "PROJ-16519"),
            "feat: add id (PROJ-16519)"
        );
        // Commit: only the subject line is touched; the body is preserved verbatim.
        assert_eq!(
            ensure_jira_in_commit("fix: thing\n\n- detail one\n- detail two", "PROJ-7"),
            "PROJ-7 fix: thing\n\n- detail one\n- detail two"
        );
        // Single-line commit message.
        assert_eq!(
            ensure_jira_in_commit("chore: bump", "AB-1"),
            "AB-1 chore: bump"
        );
    }

    #[test]
    fn compose_passthrough_when_no_skill() {
        assert_eq!(compose_draft_prompt("", "BASE PROMPT"), "BASE PROMPT");
    }

    #[test]
    fn parse_pr_draft_skips_braces_before_the_draft() {
        // backend-correctness-3-03: a balanced `{}` in the preamble made the
        // first-`{`…last-`}` slice unparseable, and a lone `{` did the same.
        let reply =
            "Drafted from the `fn x() {}` change: {\"title\":\"Fix x\",\"description\":\"Body\"}";
        assert_eq!(
            parse_pr_draft(reply, "branch"),
            ("Fix x".to_string(), "Body".to_string())
        );
        let lone = "The `if a {` guard moved. {\"title\":\"T\",\"description\":\"D\"}";
        assert_eq!(
            parse_pr_draft(lone, "branch"),
            ("T".to_string(), "D".to_string())
        );
        // No draft object: the branch title and the whole reply.
        assert_eq!(
            parse_pr_draft("just prose {}", "branch"),
            ("branch".to_string(), "just prose {}".to_string())
        );
    }

    #[test]
    fn compose_prepends_skill() {
        assert_eq!(
            compose_draft_prompt("SKILL", "BASE"),
            "SKILL\n\n---\n\nBASE"
        );
    }
}
