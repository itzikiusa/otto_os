//! Axum router for contract endpoints #31–#56: git accounts, repos, local
//! operations and pull requests. Mounted by otto-server under `/api/v1`.

use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use otto_core::api::{
    AddRepoReq, BranchInfo, CheckoutReq, CleanupBaseResp, CommitReq, ConflictFile,
    CreateGitAccountReq, CreatePrReq, DiffResp, EditPrCommentReq, GitAccountTestResp,
    MergeBranchReq, MergeCommitReq, MergeConflictStatus, MergePrReq, MergePreview, MergePreviewReq,
    MergeResult, NewPrCommentReq, PrComment, PrCommit, PrDetail, PrState, PrSummary, Problem,
    RefsResp, RepoStatusResp, RequestChangesReq, ResolveConflictReq, ResolvePrThreadReq,
    SetCleanupBaseReq, StagePathsReq, StashInfo, SubmoduleInfo, TestGitAccountReq,
    UpdateGitAccountReq, UpdatePrReq, UpdateRepoReq, WorktreeInfo,
};
use otto_core::auth::{authorize_owner, AuthUser, RoleChecker};
use otto_core::domain::{GitAccount, GitProviderKind, Repo, WorkspaceRole};
use otto_core::event::Event;
use otto_core::keyed_lock::KeyedLocks;
use otto_core::secrets::SecretStore;
use otto_core::{new_id, Error, Id, Result};
use otto_state::{GitStore, NewGitAccount, NewRepo, WorkspacesRepo};
use serde::{Deserialize, Serialize};

use crate::collections::collection_rel_path;
use crate::local::{DiffTarget, LocalGit};
use crate::providers::{detect, make_provider, GitProvider, RemoteRef, RemoteRepoSummary};

/// Dependencies the git router needs from the host application state.
/// otto-server implements this on its `AppState`.
#[async_trait::async_trait]
pub trait GitCtx: Send + Sync + 'static {
    fn store(&self) -> &GitStore;
    /// Needed to resolve a workspace's `root_path` as the clone destination.
    fn workspaces(&self) -> &WorkspacesRepo;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn events(&self) -> &tokio::sync::broadcast::Sender<Event>;

    /// The per-repo `cleanup_base_branch` override used by the "safe to delete
    /// (merged)" branch indicators. The default returns `None` (follow the
    /// detected default branch); `otto-server` overrides it to read the stored
    /// setting.
    async fn cleanup_base_branch(&self, _repo_id: &Id) -> Option<String> {
        None
    }

    /// Persist (or clear, on `None`/empty) the per-repo `cleanup_base_branch`
    /// override. The default is a no-op; `otto-server` overrides it.
    async fn set_cleanup_base_branch(&self, _repo_id: &Id, _base: Option<String>) -> Result<()> {
        Ok(())
    }

    /// A checkout, pull or stash rewrote these worktree files (absolute paths;
    /// gone ones were deleted). The default ignores them; `otto-server` tells the
    /// IDE's language servers.
    fn worktree_files_changed(&self, _paths: Vec<PathBuf>) {}
}

#[async_trait::async_trait]
impl GitCtx for Arc<dyn GitCtx> {
    fn store(&self) -> &GitStore {
        (**self).store()
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        (**self).workspaces()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        (**self).secrets()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        (**self).roles()
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<Event> {
        (**self).events()
    }
    async fn cleanup_base_branch(&self, repo_id: &Id) -> Option<String> {
        (**self).cleanup_base_branch(repo_id).await
    }
    async fn set_cleanup_base_branch(&self, repo_id: &Id, base: Option<String>) -> Result<()> {
        (**self).set_cleanup_base_branch(repo_id, base).await
    }
    fn worktree_files_changed(&self, paths: Vec<PathBuf>) {
        (**self).worktree_files_changed(paths)
    }
}

/// Read-only PR routes (list, detail, commits, diff) — the subset a host (the
/// plugin host) re-serves under its own prefix via [`serve_pr_read`].
pub const PR_READ_PATHS: [&str; 4] = [
    "/repos/{id}/prs",
    "/repos/{id}/prs/{number}",
    "/repos/{id}/prs/{number}/commits",
    "/repos/{id}/prs/{number}/diff",
];

/// The [`PR_READ_PATHS`] router — same handlers (and caller checks) as [`router`].
pub fn pr_read_router() -> Router<Arc<dyn GitCtx>> {
    Router::new()
        .route(PR_READ_PATHS[0], get(pr_list))
        .route(PR_READ_PATHS[1], get(pr_detail))
        .route(PR_READ_PATHS[2], get(pr_commits))
        .route(PR_READ_PATHS[3], get(pr_diff))
}

/// Serve one read-only PR request as `user` (the host's lookup: `Ok(None)` →
/// 409, not onboarded) for a host re-exposing [`pr_read_router`] under
/// `prefix`. Strips the prefix, the caller's bearer and the outer match's
/// extensions (axum would otherwise hand `Path` both routes' params).
pub async fn serve_pr_read(
    state: Arc<dyn GitCtx>,
    user: Result<Option<otto_core::domain::User>>,
    prefix: &str,
    req: axum::extract::Request,
) -> Response {
    use tower::ServiceExt;
    let user = match user {
        Ok(Some(u)) => AuthUser(u),
        Ok(None) => return (StatusCode::CONFLICT, "no root user yet").into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let (mut parts, body) = req.into_parts();
    let pq = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("");
    let Some(uri) = pq.strip_prefix(prefix).and_then(|r| r.parse().ok()) else {
        return (StatusCode::BAD_REQUEST, "bad PR path").into_response();
    };
    parts.uri = uri;
    parts.headers.remove(axum::http::header::AUTHORIZATION);
    parts.extensions = Default::default();
    let app = pr_read_router().with_state(state).layer(Extension(user));
    match app
        .oneshot(axum::extract::Request::from_parts(parts, body))
        .await
    {
        Ok(resp) => resp,
        Err(never) => match never {},
    }
}

/// Build the git router. Paths are relative to the `/api/v1` mount point.
pub fn router(ctx: Arc<dyn GitCtx>) -> Router {
    Router::new()
        // accounts (#31–33)
        .route("/git/accounts", get(list_accounts).post(create_account))
        .route(
            "/git/accounts/{id}",
            patch(update_account).delete(delete_account),
        )
        .route("/git/accounts/{id}/remote-repos", get(remote_repos))
        // connection test: stored-token (id) + draft-form variants
        .route("/git/accounts/{id}/test", post(test_account))
        .route("/git/accounts/test", post(test_account_draft))
        // global repo list (workspace-independent Git page)
        .route("/git/repos", get(list_all_repos))
        // repos (#34–36)
        .route("/workspaces/{id}/repos", get(list_repos).post(add_repo))
        .route("/workspaces/{id}/repos/detect", post(detect_repo))
        .route("/repos/{id}", patch(update_repo).delete(delete_repo))
        // local ops (#37–47)
        .route("/repos/{id}/status", get(repo_status))
        .route("/repos/{id}/overview", get(repo_overview_http))
        .route("/repos/{id}/file", get(file_routes::repo_file))
        .route("/repos/{id}/branches", get(repo_branches))
        .route("/repos/{id}/refs", get(repo_refs))
        .route(
            "/repos/{id}/cleanup-base",
            get(repo_cleanup_base).put(repo_set_cleanup_base),
        )
        .route("/repos/{id}/log", get(repo_log))
        .route("/repos/{id}/stashes", get(repo_stashes))
        .route("/repos/{id}/head/remotes", get(repo_head_remotes))
        .route(
            "/repos/{id}/worktrees",
            get(repo_worktrees).post(gitops_routes::repo_worktree_create),
        )
        .route(
            "/repos/{id}/worktrees/setup",
            post(gitops_routes::repo_worktree_setup),
        )
        .route(
            "/repos/{id}/worktrees/remove",
            post(gitops_routes::repo_worktree_remove),
        )
        .route(
            "/repos/{id}/worktrees/status",
            get(gitops_routes::repo_worktree_status),
        )
        .route(
            "/repos/{id}/stashes/{sha}",
            get(gitops_routes::repo_stash_detail),
        )
        .route(
            "/repos/{id}/branches/delete",
            post(gitops_routes::repo_branches_delete),
        )
        .route("/repos/{id}/worktrees/prune", post(repo_worktree_prune))
        .route("/repos/{id}/submodules", get(repo_submodules))
        .route("/repos/{id}/submodules/update", post(repo_submodule_update))
        .route("/repos/{id}/fetch", post(repo_fetch))
        .route("/repos/{id}/cancel", post(repo_cancel))
        .route("/repos/{id}/diff", get(repo_diff))
        .route("/repos/{id}/stage", post(repo_stage))
        .route("/repos/{id}/unstage", post(repo_unstage))
        .route("/repos/{id}/discard", post(repo_discard))
        .route("/repos/{id}/commit", post(repo_commit))
        .route("/repos/{id}/push", post(repo_push))
        .route("/repos/{id}/push/preflight", post(repo_push_preflight))
        .route("/repos/{id}/push-target", get(repo_push_target))
        .route("/repos/{id}/pull", post(repo_pull))
        .route("/repos/{id}/checkout", post(repo_checkout))
        // graph context-menu ops (commit / branch / tag)
        .route("/repos/{id}/cherry-pick", post(repo_cherry_pick))
        .route("/repos/{id}/revert", post(repo_revert))
        .route("/repos/{id}/branch", post(repo_branch_create))
        .route("/repos/{id}/branch/rename", post(repo_branch_rename))
        .merge(history_routes::routes())
        .route("/repos/{id}/branch/delete", post(repo_branch_delete))
        .route("/repos/{id}/tag", post(repo_tag_create))
        .route("/repos/{id}/tag/push", post(repo_tag_push))
        .route("/repos/{id}/tag/delete", post(repo_tag_delete))
        .route(
            "/repos/{id}/api-collections/pull",
            post(repo_collections_pull),
        )
        .route(
            "/repos/{id}/api-collections/push",
            post(repo_collections_push),
        )
        .route("/repos/{id}/stash", post(repo_stash))
        // local merge + conflict resolution (#4)
        .route("/repos/{id}/merge", post(repo_merge))
        .route("/repos/{id}/merge/preview", post(repo_merge_preview))
        .route("/repos/{id}/merge/status", get(repo_merge_status))
        .route("/repos/{id}/merge/abort", post(repo_merge_abort))
        .route("/repos/{id}/merge/commit", post(repo_merge_commit))
        .route("/repos/{id}/conflict", get(repo_conflict))
        .route("/repos/{id}/conflict/resolve", post(repo_conflict_resolve))
        // PRs (#48–56)
        .route("/repos/{id}/collaborators", get(repo_collaborators))
        .route("/repos/{id}/prs", get(pr_list).post(pr_create))
        .route("/repos/{id}/prs/{number}", get(pr_detail).patch(pr_update))
        .route("/repos/{id}/prs/{number}/diff", get(pr_diff))
        .route("/repos/{id}/prs/{number}/comments", post(pr_comment))
        .route(
            "/repos/{id}/prs/{number}/comments/{cid}",
            patch(pr_comment_edit).delete(pr_comment_delete),
        )
        .route(
            "/repos/{id}/prs/{number}/comments/{cid}/resolve",
            post(pr_resolve_thread),
        )
        .route(
            "/repos/{id}/prs/{number}/approve",
            post(pr_approve).delete(pr_unapprove),
        )
        .route("/repos/{id}/prs/{number}/merge", post(pr_merge))
        .route("/repos/{id}/prs/{number}/decline", post(pr_decline))
        .route(
            "/repos/{id}/prs/{number}/request-changes",
            post(pr_request_changes).delete(pr_withdraw_request_changes),
        )
        .route("/repos/{id}/prs/{number}/commits", get(pr_commits))
        .merge(crate::patch::router())
        .merge(crate::pr_checks::router())
        .merge(crate::pr_reactions::router())
        .merge(crate::pr_reviewers::router())
        .merge(crate::pr_branch_update::router())
        .merge(crate::history::router())
        .merge(crate::ops::router())
        .merge(crate::recovery::router())
        .layer(axum::middleware::from_fn(invalidate_status_after_write))
        .with_state(ctx)
}

/// Every non-GET under `/repos/{id}/…` (stage, commit, checkout, stash, PR
/// merge, …) invalidates that repo's status memo once it has run, so the
/// status read right after a mutation never comes from before it — without
/// waiting for the watcher's event. Detached, so a dropped request still bumps.
async fn invalidate_status_after_write(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let write = !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    );
    let path = req.uri().path();
    let worktree_only = path.ends_with("/stage")
        || path.ends_with("/unstage")
        || path.ends_with("/discard")
        || path.ends_with("/stage-hunk")
        || path.ends_with("/conflict/resolve");
    let Some(id) = write.then(|| repo_id_of(path)).flatten() else {
        return next.run(req).await;
    };
    let run = tokio::spawn(async move {
        let resp = next.run(req).await;
        crate::status_cache::bump_after_write(&id, worktree_only);
        resp
    });
    run.await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// The `{id}` of a `…/repos/{id}/…` request path.
fn repo_id_of(path: &str) -> Option<String> {
    let mut segs = path.split('/');
    segs.by_ref().find(|s| *s == "repos")?;
    segs.next().filter(|s| !s.is_empty()).map(str::to_string)
}

// ---------------------------------------------------------------------------
// Error → response
// ---------------------------------------------------------------------------

/// Local error wrapper: `otto_core::Error` → Problem JSON with the right status.
#[derive(Debug)]
pub struct ApiError(pub Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!(error = %self.0, "git router internal error");
        }
        let message = match &self.0 {
            Error::Internal(_) => "internal server error".to_string(),
            other => other.to_string(),
        };
        let body = Problem {
            code: self.0.code().to_string(),
            message,
        };
        (status, Json(body)).into_response()
    }
}

pub(crate) type ApiResult<T> = std::result::Result<T, ApiError>;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Populate `Repo::forge` live from the remote URL (otto-state leaves it None
/// — it has no detection logic). "unrecognized" drives the UI's honest
/// unsupported-forge empty state; None = repo has no remote at all.
fn fill_forge(repo: &mut Repo) {
    repo.forge = repo
        .remote_url
        .as_deref()
        .map(|u| crate::providers::detect::forge(u).to_string());
}

/// Load a repo, check the caller's workspace role, return a LocalGit handle.
pub(crate) async fn repo_ctx(
    s: &dyn GitCtx,
    user: &AuthUser,
    repo_id: &Id,
    min: WorkspaceRole,
) -> Result<(Repo, LocalGit)> {
    let repo = s.store().get_repo(repo_id).await?;
    s.roles().check(&user.0, &repo.workspace_id, min).await?;
    // A git route call on a PERSON's credential is their deliberate act: their
    // hooks run, an in-work-tree `core.hooksPath` (husky) included. An agent
    // session's own token is not (S11-304): it could have just written those
    // hook files from inside its sandbox, and ottod runs git unconfined — so
    // its commit/merge/checkout skips in-work-tree hooks like any
    // daemon-internal call.
    let git = LocalGit::new(&repo.path).at_root();
    // The credential class is the one the server's feature guard publishes for
    // every request (`otto_core::auth::RequestCredential`); with no request
    // scope (daemon-internal callers, a spawned task) it is not a person.
    let git = if otto_core::auth::request_is_person() {
        git.person_initiated()
    } else {
        git
    };
    Ok((repo, git))
}

/// Read one secret OFF the runtime. `SecretStore::get` is a SYNCHRONOUS
/// Keychain FFI call (an XPC round-trip to `securityd`, plus whatever an EDR
/// agent adds); on a loaded box it parks a tokio worker for tens of
/// milliseconds, and it sits on request paths as hot as the Git page's 10 s
/// auto-fetch. The trait stays sync — we wrap at the call sites, through
/// [`otto_core::secrets::get_async`] so a store-cache hit answers inline
/// instead of paying a blocking-pool hop on every push/fetch/PR call.
async fn secret(store: &Arc<dyn SecretStore>, key: &str) -> Result<Option<String>> {
    otto_core::secrets::get_async(store, key).await
}

/// Resolve the push/pull token for a repo's bound account (None when no
/// account is bound — ssh remotes work through the user's agent).
async fn account_token(s: &dyn GitCtx, account: &GitAccount) -> Result<String> {
    secret(s.secrets(), &account.token_ref)
        .await?
        .ok_or_else(|| Error::Invalid(format!("token missing for git account {}", account.id)))
}

/// S4 guard: a repo's bound git credential may be *used* only by its owner (or
/// root). A workspace can have many members and a repo binds exactly one account,
/// so the workspace role-check alone does not stop user B from pushing / opening
/// PRs through user A's hosting token. Returns the bound account when the caller
/// is authorized; `None` when no account is bound (ssh-via-agent remotes); and
/// `Forbidden` when the caller is neither the owner nor root.
async fn authorized_repo_account(
    s: &dyn GitCtx,
    user: &AuthUser,
    repo: &Repo,
) -> Result<Option<GitAccount>> {
    let Some(account_id) = repo.git_account_id.as_ref() else {
        return Ok(None);
    };
    let account = s.store().get_account(account_id).await?;
    authorize_owner(&account, &user.0)?;
    Ok(Some(account))
}

/// Resolve the push/pull token for a repo's bound account, enforcing the S4
/// ownership guard. `None` when no account is bound (ssh remotes work through the
/// user's agent); `Forbidden` when the caller does not own the bound account.
pub(crate) async fn optional_token(
    s: &dyn GitCtx,
    user: &AuthUser,
    repo: &Repo,
) -> Result<Option<crate::transport::TransportCredential>> {
    match authorized_repo_account(s, user, repo).await? {
        Some(account) => secret(s.secrets(), &account.token_ref)
            .await?
            .map(|token| crate::transport::TransportCredential::for_repo(token, &account, repo))
            .transpose(),
        None => Ok(None),
    }
}

/// Resolve provider client + remote ref for PR routes (400 when not bound).
/// Enforces the S4 ownership guard: the caller must own the repo's bound account.
pub async fn provider_ctx(
    s: &dyn GitCtx,
    user: &AuthUser,
    repo: &Repo,
) -> Result<(Arc<dyn GitProvider>, RemoteRef)> {
    let (provider, remote, _) = provider_ctx_with_account(s, user, repo).await?;
    Ok((provider, remote))
}

/// [`provider_ctx`] plus the id of the git account whose credential the
/// provider carries — for memo keys that must not serve one credential's
/// fetch to another.
async fn provider_ctx_with_account(
    s: &dyn GitCtx,
    user: &AuthUser,
    repo: &Repo,
) -> Result<(Arc<dyn GitProvider>, RemoteRef, GitAccount)> {
    // Origin can change through Otto or an external CLI. The registration
    // snapshot is never authority for a hosted action's destination.
    let refreshed = refresh_remote(s, repo.clone()).await?;
    let repo = &refreshed;
    let kind = repo
        .provider
        .ok_or_else(|| Error::Invalid("repo has no git provider".into()))?;
    let account = match authorized_repo_account(s, user, repo).await? {
        Some(account) => account,
        None => adopt_account(s, user, repo, kind).await?,
    };
    provider_for_bound_account(s, repo, &account).await
}

/// Resolve an already-authorized autonomous run's bound provider. Unlike a
/// user route this does not adopt an account or perform caller authorization;
/// it still refreshes the live origin so an old binding cannot target another
/// forge's same-named project. The run engine owns authorization at admission.
pub async fn bound_provider_ctx(
    s: &dyn GitCtx,
    repo: &Repo,
) -> Result<(Arc<dyn GitProvider>, RemoteRef)> {
    let repo = refresh_remote(s, repo.clone()).await?;
    let account_id = repo
        .git_account_id
        .as_ref()
        .ok_or_else(|| Error::Invalid("repo has no git account".into()))?;
    let account = s.store().get_account(account_id).await?;
    let (provider, remote, _) = provider_for_bound_account(s, &repo, &account).await?;
    Ok((provider, remote))
}

async fn provider_for_bound_account(
    s: &dyn GitCtx,
    repo: &Repo,
    account: &GitAccount,
) -> Result<(Arc<dyn GitProvider>, RemoteRef, GitAccount)> {
    let kind = repo
        .provider
        .ok_or_else(|| Error::Invalid("repo has no git provider".into()))?;
    if account.provider != kind {
        return Err(Error::Invalid(
            "git account provider does not match repo provider".into(),
        ));
    }
    let remote = repo
        .remote_url
        .as_deref()
        .ok_or_else(|| Error::Invalid("repo has no remote url".into()))?;
    // Userinfo stripped: a remote URL can embed `user:token@`, and this text
    // reaches the UI and the logs.
    let (_, remote_ref) = detect(remote).ok_or_else(|| {
        Error::Invalid(format!(
            "unsupported remote: {}",
            crate::local::strip_url_userinfo(remote)
        ))
    })?;
    // Before the token is loaded: a GitHub Enterprise remote must never send
    // it to api.github.com.
    crate::providers::check_remote_reachable(kind, remote, account.api_base_url.as_deref())?;
    let token = account_token(s, account).await?;
    Ok((make_provider(account, token), remote_ref, account.clone()))
}

/// Bind an unbound repo to the caller's account for `kind` and persist it.
///
/// Registration already applies [`pick_account`] — but it only runs once, so a repo registered BEFORE its account
/// existed stays unbound forever and every provider call dies with "repo has no
/// git account". Applying the same rule lazily heals those repos; it is only
/// ever the caller's OWN credential, so it opens no path S4 didn't already
/// allow. Ambiguity (two accounts on one provider, none owning the remote's
/// namespace) is never guessed — the user picks via `PATCH /repos/{id}`.
async fn adopt_account(
    s: &dyn GitCtx,
    user: &AuthUser,
    repo: &Repo,
    kind: GitProviderKind,
) -> Result<GitAccount> {
    let owner = repo
        .remote_url
        .as_deref()
        .and_then(detect)
        .map(|(_, r)| r.owner);
    let accounts = s
        .store()
        .list_accounts(&user.0.id)
        .await?
        .into_iter()
        .filter(|account| {
            repo.remote_url
                .as_deref()
                .is_some_and(|remote| crate::transport::account_matches_remote(account, remote))
        })
        .collect();
    let Some(account) = pick_account(accounts, kind, owner.as_deref()) else {
        return Err(Error::Invalid(format!(
            "repo has no git account: link a {} account to this repo (Git → repo card → Account)",
            kind.as_str()
        )));
    };
    // Binding is a SHARED repo setting (#36b: Editor + owner) — once bound,
    // every push/fetch needs the binder's token. A Viewer merely opening the
    // PR tab must not decide that for the workspace: use the account for this
    // request only.
    if s.roles()
        .check(&user.0, &repo.workspace_id, WorkspaceRole::Editor)
        .await
        .is_err()
    {
        return Ok(account);
    }
    s.store()
        .set_repo_account(&repo.id, Some(&account.id))
        .await?;
    tracing::info!(
        repo = %repo.name,
        account = %account.label,
        "linked repo to the matching {} account",
        kind.as_str()
    );
    Ok(account)
}

pub(crate) fn notice(s: &dyn GitCtx, level: &str, title: &str, body: &str) {
    let _ = s.events().send(Event::Notice {
        level: level.to_string(),
        title: title.to_string(),
        body: body.to_string(),
    });
}

/// Per-repo async locks. A merge is a multi-step sequence (checkout → merge →
/// status); serialising all mutating merge/conflict operations on a given repo
/// id prevents concurrent requests from interleaving and corrupting the
/// in-progress merge state. Read-only GETs skip this.
static REPO_LOCKS: KeyedLocks<String> = KeyedLocks::new();

/// Return the async mutex guarding repo `id` (pruned once nobody holds it).
pub(crate) fn repo_lock(id: &Id) -> Arc<tokio::sync::Mutex<()>> {
    REPO_LOCKS.handle(id.as_str())
}

/// Run a multi-step write (stash → operate → restore) in its own task so a
/// dropped request cannot stop it half-way with the work parked in a stash;
/// the guards moved into `f` are held until it ends (G-029).
async fn run_to_end<T: Send + 'static>(
    f: impl std::future::Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::spawn(f)
        .await
        .map_err(|e| Error::Internal(e.to_string()))?
}

/// Per-repo locks for the NETWORK legs (push, tag push, fetch, pull), kept
/// apart from [`repo_lock`] so a push — up to the 180 s remote budget — no
/// longer queues stage/commit/discard behind it. A push writes only
/// `refs/remotes/*` (plus `branch.*` config for `--set-upstream`, under git's
/// own `config.lock`); it never touches the index or the worktree, which is
/// what `repo_lock` protects. Two remote operations still serialise (push vs
/// fetch both rewrite the tracking refs).
///
/// Lock order is ALWAYS `repo_lock` → `remote_lock` (pull holds both: it
/// writes the worktree and the tracking refs); nothing takes them the other
/// way round, so the pair cannot deadlock.
static REMOTE_LOCKS: KeyedLocks<String> = KeyedLocks::new();

/// Return the network-leg mutex of repo `id`.
pub(crate) fn remote_lock(id: &Id) -> Arc<tokio::sync::Mutex<()>> {
    REMOTE_LOCKS.handle(id.as_str())
}

/// When each repo's last SUCCESSFUL fetch finished — the single-flight
/// marker [`fetch_coalesced`] compares a caller's arrival against.
fn fetch_done() -> &'static StdMutex<HashMap<String, std::time::Instant>> {
    static DONE: OnceLock<StdMutex<HashMap<String, std::time::Instant>>> = OnceLock::new();
    DONE.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// Single-flight `git fetch` per repo. Callers serialise on the repo's
/// remote lock; one that arrived while another fetch of the same repo was
/// running reuses that fetch's refs instead of re-running it, so N windows
/// (or the auto-fetch sweep racing a manual click) cost ONE network round,
/// not N back-to-back ones (telemetry: `POST /repos/{id}/fetch` ~6/min at
/// p95 3 s). Only a success is shared — after a failure the next waiter runs
/// its own fetch (it may carry a different, valid token). Returns the held
/// lock guard and whether this caller actually ran the fetch.
pub(crate) async fn fetch_coalesced<'a, F, Fut>(
    id: &Id,
    lock: &'a tokio::sync::Mutex<()>,
    fetch: F,
) -> Result<(tokio::sync::MutexGuard<'a, ()>, bool)>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let arrived = std::time::Instant::now();
    let guard = lock.lock().await;
    let shared = fetch_done()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(id.as_str())
        .is_some_and(|done| *done > arrived);
    if shared {
        return Ok((guard, false));
    }
    fetch().await?;
    fetch_done()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(id.to_string(), std::time::Instant::now());
    Ok((guard, true))
}

/// Forget a deleted repo's fetch marker and process-wide caches. Its
/// repo/remote locks need nothing: [`KeyedLocks`] prunes an entry once nobody
/// holds or waits on it.
fn forget_repo_locks(id: &Id) {
    fetch_done()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(id.as_str());
    remote_url_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(id.as_str());
    worktrees_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(id.as_str());
    overview_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(id.as_str());
    let prefix = format!("{id}\0");
    mutable_summary_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .retain(|k, _| !k.starts_with(&prefix));
}

/// The fresh status a mutating route answers with, read AFTER its lock is
/// released. `status()` is lock-free (`GIT_OPTIONAL_LOCKS=0`: it never takes
/// `index.lock`), so a stage queued behind this route starts while the walk
/// runs instead of waiting for it; the read may already include that next
/// write, which only makes it fresher.
pub(crate) async fn status_after_release(
    git: &LocalGit,
    guard: tokio::sync::MutexGuard<'_, ()>,
) -> ApiResult<Json<RepoStatusResp>> {
    drop(guard);
    Ok(Json(git.status_after_write().await))
}

// ---------------------------------------------------------------------------
// Accounts (#31–33)
// ---------------------------------------------------------------------------

async fn list_accounts(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Vec<GitAccount>>> {
    let accounts = s.store().list_accounts(&user.0.id).await?;
    Ok(Json(accounts))
}

/// Opt-out of the https requirement for a self-hosted forge served over plain
/// http (set `OTTO_GIT_ALLOW_HTTP_API=1` in the daemon's environment).
const ALLOW_HTTP_API_ENV: &str = "OTTO_GIT_ALLOW_HTTP_API";

/// DNS-free shape check of a git account's `api_base_url` (S2-311): an
/// http(s) URL with a host, no userinfo / query / fragment, https unless
/// [`ALLOW_HTTP_API_ENV`] opts out, and never an IP literal / `localhost` that
/// is loopback, link-local (cloud metadata), unspecified or multicast.
/// Private ranges stay allowed — self-hosted GitLab lives there.
pub(crate) fn api_base_url_shape(url: &str, allow_http: bool) -> Result<reqwest::Url> {
    let bad = |why: &str| Error::Invalid(format!("api_base_url {why}"));
    let u = reqwest::Url::parse(url.trim()).map_err(|e| bad(&format!("is not a URL: {e}")))?;
    match u.scheme() {
        "https" => {}
        "http" if allow_http => {}
        "http" => {
            return Err(bad(&format!(
                "must use https — the token would travel unencrypted (set {ALLOW_HTTP_API_ENV}=1                  to allow plain http for a self-hosted forge)"
            )))
        }
        other => return Err(bad(&format!("has an unsupported scheme: {other}"))),
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(bad("must not carry credentials"));
    }
    if u.query().is_some() || u.fragment().is_some() || url.contains(['?', '#']) {
        return Err(bad("must not have a query or fragment"));
    }
    let host = u
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| bad("has no host"))?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        return Err(bad("must not point at this machine"));
    }
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        if internal_only_ip(ip) {
            return Err(bad(&format!(
                "must not point at {ip} (loopback / link-local / metadata)"
            )));
        }
    }
    Ok(u)
}

/// Addresses a forge API can never legitimately live at: loopback,
/// link-local (169.254.0.0/16 incl. the cloud-metadata endpoint, fe80::/10),
/// unspecified, multicast, broadcast — and the IPv4-mapped forms of them.
fn internal_only_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.octets()[0] == 0
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return internal_only_ip(std::net::IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// [`api_base_url_shape`] plus a resolution check: a hostname that resolves
/// to an internal-only address is refused the same as the literal (the
/// test-draft route echoes upstream error text, which would otherwise make it
/// a readable SSRF). An unresolvable name passes — the forge call fails on
/// its own, and an offline save must keep working.
async fn check_api_base_url(url: &str) -> Result<()> {
    let allow_http = matches!(
        std::env::var(ALLOW_HTTP_API_ENV).as_deref(),
        Ok("1") | Ok("true")
    );
    let u = api_base_url_shape(url, allow_http)?;
    let (Some(host), Some(port)) = (u.host_str(), u.port_or_known_default()) else {
        return Ok(());
    };
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Ok(());
    }
    if let Ok(addrs) = tokio::net::lookup_host((host.as_str(), port)).await {
        for a in addrs {
            if internal_only_ip(a.ip()) {
                return Err(Error::Invalid(format!(
                    "api_base_url host {host} resolves to {} (loopback / link-local / metadata)",
                    a.ip()
                )));
            }
        }
    }
    Ok(())
}

async fn create_account(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<CreateGitAccountReq>,
) -> ApiResult<Json<GitAccount>> {
    if req.token.trim().is_empty() {
        return Err(Error::Invalid("token must not be empty".into()).into());
    }
    if let Some(url) = req.api_base_url.as_deref().filter(|u| !u.trim().is_empty()) {
        check_api_base_url(url).await?;
    }
    if req.username.trim().is_empty() {
        return Err(Error::Invalid("username must not be empty".into()).into());
    }
    let token_ref = format!("gitacct-{}", new_id());
    otto_core::secrets::put_async(s.secrets(), &token_ref, &req.token).await?;
    let created = s
        .store()
        .create_account(NewGitAccount {
            user_id: user.0.id.clone(),
            provider: req.provider,
            label: req.label,
            username: req.username,
            token_ref: token_ref.clone(),
            api_base_url: req.api_base_url,
            namespace: req.namespace,
            token_expires_at: req.token_expires_at,
        })
        .await;
    match created {
        Ok(a) => Ok(Json(a)),
        Err(e) => {
            // Don't leave an orphan secret behind.
            let _ = otto_core::secrets::delete_async(s.secrets(), &token_ref).await;
            Err(e.into())
        }
    }
}

async fn update_account(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpdateGitAccountReq>,
) -> ApiResult<Json<GitAccount>> {
    let account = s.store().get_account(&id).await?;
    if account.user_id != user.0.id && !user.0.is_root {
        return Err(Error::Forbidden("not the account owner".into()).into());
    }

    // Merge: absent field keeps current value; present field overwrites.
    let label = req.label.as_deref().unwrap_or(&account.label);
    let username = req.username.as_deref().unwrap_or(&account.username);

    // namespace / api_base_url: absent → keep current; Some("") → clear (None); Some(v) → set.
    let namespace: Option<String> = match req.namespace.as_deref() {
        None => account.namespace.clone(),
        Some("") => None,
        Some(v) => Some(v.to_string()),
    };
    let api_base_url: Option<String> = match req.api_base_url.as_deref() {
        None => account.api_base_url.clone(),
        Some("") => None,
        Some(v) => Some(v.to_string()),
    };
    // Only a CHANGED url is vetted: an account saved before the check keeps
    // working when its label or token is edited.
    if let Some(url) = api_base_url
        .as_deref()
        .filter(|u| Some(*u) != account.api_base_url.as_deref())
    {
        check_api_base_url(url).await?;
    }

    // Token rotation: non-empty → store the new secret under a NEW ref, point
    // the row at it, and only THEN delete the old one. The other order (S2-313)
    // left a row pointing at a deleted secret whenever the DB update failed.
    let rotated = req.token.as_deref().filter(|t| !t.is_empty());
    let token_ref = if let Some(tok) = rotated {
        let new_ref = format!("gitacct-{}", new_id());
        otto_core::secrets::put_async(s.secrets(), &new_ref, tok).await?;
        new_ref
    } else {
        account.token_ref.clone()
    };

    // token_expires_at: present → set; absent (None) → keep current.
    let token_expires_at = req.token_expires_at.or(account.token_expires_at);

    let updated = s
        .store()
        .update_account(
            &id,
            label,
            username,
            &token_ref,
            namespace.as_deref(),
            api_base_url.as_deref(),
            token_expires_at,
        )
        .await;
    match updated {
        Ok(updated) => {
            if rotated.is_some() {
                // Best-effort cleanup of the old secret; don't fail if it's gone.
                let _ = otto_core::secrets::delete_async(s.secrets(), &account.token_ref).await;
            }
            Ok(Json(updated))
        }
        Err(e) => {
            if rotated.is_some() {
                // The row still names the old secret: drop the orphan new one.
                let _ = otto_core::secrets::delete_async(s.secrets(), &token_ref).await;
            }
            Err(e.into())
        }
    }
}

async fn delete_account(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let account = s.store().get_account(&id).await?;
    if account.user_id != user.0.id && !user.0.is_root {
        return Err(Error::Forbidden("not the account owner".into()).into());
    }
    let _ = otto_core::secrets::delete_async(s.secrets(), &account.token_ref).await;
    s.store().delete_account(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Connection test (Test button on the git-account form)
// ---------------------------------------------------------------------------

/// A `verify_token` outcome as the wire response: failures come back `ok: false`
/// + error text under HTTP 200, so the form renders them inline (no toast).
fn test_resp(r: Result<crate::providers::TokenCheck>) -> GitAccountTestResp {
    match r {
        Ok(t) => GitAccountTestResp {
            ok: true,
            login: Some(t.login),
            scopes: t.scopes,
            error: None,
            warning: t.warning,
        },
        Err(e) => GitAccountTestResp {
            ok: false,
            error: Some(e.to_string()),
            ..Default::default()
        },
    }
}

/// `POST /git/accounts/{id}/test` — exercise the **stored** token with the
/// provider's cheapest authenticated call. Owner-or-root only (S4: a member
/// must not probe another user's token). The token itself never leaves the
/// daemon.
async fn test_account(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<GitAccountTestResp>> {
    let account = s.store().get_account(&id).await?;
    authorize_owner(&account, &user.0)?;
    let token = account_token(&s, &account).await?;
    let provider = make_provider(&account, token);
    Ok(Json(test_resp(provider.verify_token().await)))
}

/// `POST /git/accounts/test` — verify a not-yet-saved account form. The draft
/// token travels in the body exactly once and is neither persisted nor logged.
async fn test_account_draft(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<TestGitAccountReq>,
) -> ApiResult<Json<GitAccountTestResp>> {
    let _ = (&s, &user); // auth is the route policy (Git Edit); no stored state involved.
    let provider_kind = req
        .provider
        .ok_or_else(|| Error::Invalid("provider is required".into()))?;
    let token = req
        .token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| Error::Invalid("token is required".into()))?;
    if let Some(url) = req.api_base_url.as_deref().filter(|u| !u.trim().is_empty()) {
        check_api_base_url(url).await?;
    }
    let account = GitAccount {
        id: String::new(),
        user_id: user.0.id.clone(),
        provider: provider_kind,
        label: String::new(),
        username: req.username.clone().unwrap_or_default(),
        token_ref: String::new(),
        api_base_url: req.api_base_url.clone().filter(|u| !u.trim().is_empty()),
        namespace: None,
        token_expires_at: None,
        created_at: chrono::Utc::now(),
    };
    let provider = make_provider(&account, token.to_string());
    Ok(Json(test_resp(provider.verify_token().await)))
}

// ---------------------------------------------------------------------------
// Remote repo listing
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RemoteReposQuery {
    q: Option<String>,
}

async fn remote_repos(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<RemoteReposQuery>,
) -> ApiResult<Json<Vec<RemoteRepoSummary>>> {
    let account = s.store().get_account(&id).await?;
    if account.user_id != user.0.id && !user.0.is_root {
        return Err(Error::Forbidden("not the account owner".into()).into());
    }
    let namespace = account
        .namespace
        .as_deref()
        .filter(|n| !n.is_empty())
        .ok_or_else(|| Error::Invalid("set a namespace on this account first".into()))?;
    let token = account_token(&s, &account).await?;
    let provider = make_provider(&account, token);
    let query = q.q.as_deref().filter(|s| !s.is_empty());
    Ok(Json(provider.list_repos(namespace, query).await?))
}

// ---------------------------------------------------------------------------
// Repos (#34–36)
// ---------------------------------------------------------------------------

/// `GET /git/repos` — every repo across the workspaces the caller may view,
/// ordered by name. Backs the workspace-independent Git page (top-level repo
/// tabs + landing list). Root sees all repos; a non-root user sees repos only in
/// workspaces they are a member of (any role ≥ Viewer — membership grants at
/// least Viewer). Per-repo operations still authorize against the repo's own
/// workspace, so this only widens *discovery*, not access.
/// Drop repos whose path no longer exists on disk (failed/aborted clones,
/// deleted checkouts) so they don't linger in pickers. Rows are kept — a repo
/// on an unmounted volume reappears when the path does.
fn repo_path_probe_cache() -> &'static StdMutex<HashMap<String, (std::time::Instant, bool)>> {
    static C: OnceLock<StdMutex<HashMap<String, (std::time::Instant, bool)>>> = OnceLock::new();
    C.get_or_init(|| StdMutex::new(HashMap::new()))
}

async fn path_exists_cached(path: &str) -> bool {
    const TTL: std::time::Duration = std::time::Duration::from_secs(5);
    if let Some((at, ok)) = repo_path_probe_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(path)
        .copied()
    {
        if at.elapsed() < TTL {
            return ok;
        }
    }
    let ok = tokio::fs::metadata(path).await.is_ok();
    let mut m = repo_path_probe_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if m.len() >= 512 {
        m.retain(|_, (at, _)| at.elapsed() < TTL);
    }
    m.insert(path.to_string(), (std::time::Instant::now(), ok));
    ok
}

async fn retain_on_disk(repos: &mut Vec<Repo>) {
    use futures_util::StreamExt;
    let keep: Vec<Repo> = futures_util::stream::iter(
        repos
            .drain(..)
            .map(|r| async move { path_exists_cached(&r.path).await.then_some(r) }),
    )
    .buffered(16)
    .filter_map(|opt| async move { opt })
    .collect()
    .await;
    *repos = keep;
}

async fn list_all_repos(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Vec<Repo>>> {
    let mut all = s.store().list_all_repos().await?;
    if !user.0.is_root {
        // Membership in a workspace implies ≥ Viewer; filter BEFORE statting paths on disk.
        let visible: std::collections::HashSet<Id> = s
            .workspaces()
            .list_for_user(&user.0.id)
            .await?
            .into_iter()
            .map(|(ws, _role)| ws.id)
            .collect();
        all.retain(|r| visible.contains(&r.workspace_id));
    }
    retain_on_disk(&mut all).await;
    all.iter_mut().for_each(fill_forge);
    Ok(Json(all))
}

async fn list_repos(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
) -> ApiResult<Json<Vec<Repo>>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Viewer)
        .await?;
    let mut repos = s.store().list_repos(&ws_id).await?;
    retain_on_disk(&mut repos).await;
    repos.iter_mut().for_each(fill_forge);
    Ok(Json(repos))
}

async fn add_repo(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<AddRepoReq>,
) -> ApiResult<Json<Repo>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    let mut repo = match (&req.path, &req.clone_url) {
        (Some(path), None) => register_repo(&s, &user, &ws_id, path, &req).await?,
        (None, Some(url)) => clone_into_workspace(&s, &user, &ws_id, url, &req).await?,
        _ => return Err(Error::Invalid("provide exactly one of path | clone_url".into()).into()),
    };
    fill_forge(&mut repo);
    Ok(Json(repo))
}

#[derive(Deserialize)]
struct DetectRepoReq {
    /// Any path inside a working tree (typically a session's cwd).
    path: String,
}

/// POST /workspaces/{id}/repos/detect — resolve the git work-tree root that
/// contains `path` and register it in the workspace (idempotent: a repo already
/// registered at that root is returned as-is). Lets the UI surface git for the
/// folder a session is running in without manual registration.
async fn detect_repo(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(ws_id): Path<Id>,
    Json(req): Json<DetectRepoReq>,
) -> ApiResult<Json<Repo>> {
    s.roles()
        .check(&user.0, &ws_id, WorkspaceRole::Editor)
        .await?;
    let top = file_routes::resolve_project_repo_toplevel(&req.path).await?;
    // Already registered at this root? Return it.
    let existing = s.store().list_repos(&ws_id).await?;
    if let Some(mut found) = existing.into_iter().find(|r| r.path == top) {
        fill_forge(&mut found);
        return Ok(Json(found));
    }
    let add = AddRepoReq {
        path: Some(top.clone()),
        clone_url: None,
        name: None,
        git_account_id: None,
        clone_dir: None,
    };
    let mut repo = register_repo(&s, &user, &ws_id, &top, &add).await?;
    fill_forge(&mut repo);
    Ok(Json(repo))
}

async fn register_repo(
    s: &dyn GitCtx,
    user: &AuthUser,
    ws_id: &Id,
    path: &str,
    req: &AddRepoReq,
) -> Result<Repo> {
    // Resolve to the git work-tree root so registering the same repo (or any
    // subdirectory of one) is idempotent — and this also validates that `path`
    // actually IS a git repository (toplevel errors otherwise).
    let top = file_routes::resolve_project_repo_toplevel(path).await?;
    // De-dup: a repo already registered at this root in the workspace is returned
    // as-is instead of inserting a duplicate row (mirrors `detect_repo`). Without
    // this, re-adding the same local path mints a fresh id → a second, identical
    // tab in the Git page.
    if let Some(found) = s
        .store()
        .list_repos(ws_id)
        .await?
        .into_iter()
        .find(|r| r.path == top)
    {
        return Ok(found);
    }
    let p = PathBuf::from(&top);
    let git = LocalGit::new(&p);
    let remote_url = git.remote_url().await;
    let detected = remote_url.as_deref().and_then(detect);
    let provider = detected.as_ref().map(|(k, _)| *k);
    let owner = detected.as_ref().map(|(_, r)| r.owner.as_str());
    let account_id = resolve_account(
        s,
        user,
        req.git_account_id.as_ref(),
        provider,
        owner,
        remote_url.as_deref(),
    )
    .await?;
    let name = req
        .name
        .clone()
        .or_else(|| p.file_name().map(|f| f.to_string_lossy().into_owned()))
        .ok_or_else(|| Error::Invalid("cannot derive repo name from path".into()))?;
    s.store()
        .create_repo(NewRepo {
            workspace_id: ws_id.clone(),
            name,
            path: p.to_string_lossy().into_owned(),
            remote_url,
            provider,
            git_account_id: account_id,
        })
        .await
}

async fn clone_into_workspace(
    s: &Arc<dyn GitCtx>,
    user: &AuthUser,
    ws_id: &Id,
    url: &str,
    req: &AddRepoReq,
) -> Result<Repo> {
    // Before anything else: a clone URL is caller input that reaches `git
    // clone` as a positional argument.
    crate::local::validate_remote_url(url)?;
    let ws = s.workspaces().get(ws_id).await?;
    let name = req
        .name
        .clone()
        .or_else(|| derive_repo_name(url))
        .ok_or_else(|| Error::Invalid("cannot derive repo name from clone url".into()))?;
    validate_clone_repo_name(&name)?;
    // Clone INTO a user-chosen parent dir when provided (`~` expanded), else the
    // workspace root. The repo lands at `<base>/<name>`.
    let base = match req
        .clone_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // `~user/…` is refused (a 400), not mangled into `$HOMEuser/…`.
        Some(dir) => otto_core::paths::expand_home_strict(dir)
            .map_err(Error::Invalid)?
            .to_string_lossy()
            .into_owned(),
        None => ws.root_path.clone(),
    };
    let dest = FsPath::new(&base).join(&name);
    if otto_core::paths::is_broad_non_project_root(&dest)
        || otto_core::paths::is_broad_non_project_root(&lexical_clean_path(&dest))
    {
        return Err(Error::Invalid(
            "refusing broad non-project directory (e.g. $HOME or system root) as a Git repository"
                .into(),
        ));
    }
    // The chosen parent must exist for `git clone <url> <dest>` to succeed.
    let _ = tokio::fs::create_dir_all(&base).await;
    if tokio::fs::metadata(&dest).await.is_ok() {
        return Err(Error::Conflict(format!(
            "destination already exists: {}",
            dest.display()
        )));
    }

    let detected = detect(url);
    let provider = detected.as_ref().map(|(k, _)| *k);
    let owner = detected.as_ref().map(|(_, r)| r.owner.as_str());
    let account_id = resolve_account(
        s,
        user,
        req.git_account_id.as_ref(),
        provider,
        owner,
        Some(url),
    )
    .await?;

    let dest_str = dest.to_string_lossy().into_owned();
    // Row first — the UI sees the repo immediately; Notice events track progress.
    // Reuse a leftover row for the same path (a prior failed clone) instead of
    // minting a duplicate — same rule as `register_repo` for local adds.
    let existing = s
        .store()
        .list_repos(ws_id)
        .await?
        .into_iter()
        .find(|r| r.path == dest_str);
    let repo = match existing {
        Some(r) => r,
        None => {
            s.store()
                .create_repo(NewRepo {
                    workspace_id: ws_id.clone(),
                    name: name.clone(),
                    path: dest_str,
                    remote_url: Some(url.to_string()),
                    provider,
                    git_account_id: account_id.clone(),
                })
                .await?
        }
    };

    let token = match &account_id {
        Some(aid) => {
            let account = s.store().get_account(aid).await?;
            secret(s.secrets(), &account.token_ref)
                .await?
                .map(|token| {
                    crate::transport::TransportCredential::for_remote(token, &account, Some(url))
                })
                .transpose()?
        }
        None => None,
    };

    let task_state = s.clone();
    let task_url = url.to_string();
    let task_name = name.clone();
    let task_repo_id = repo.id.clone();
    tokio::spawn(async move {
        // Display URL only — strip any user:pass@ a caller may have embedded so
        // it isn't echoed into the notice/log (the real URL still drives clone).
        let display_url = crate::local::strip_url_userinfo(&task_url);
        notice(
            &task_state,
            "info",
            "Clone started",
            &format!("Cloning {task_name} from {display_url}"),
        );
        let result = crate::local::clone_repo(&task_url, &dest, token.as_ref(), |line| {
            tracing::debug!(repo = %task_name, "clone: {}", crate::local::strip_url_userinfo(&line));
        })
        .await;
        match result {
            Ok(()) => notice(
                &task_state,
                "info",
                "Clone finished",
                &format!("{task_name} is ready"),
            ),
            Err(e) => {
                notice(
                    &task_state,
                    "error",
                    "Clone failed",
                    &format!("{task_name}: {e}"),
                );
                // The eager row now points at nothing (git removes the dest it
                // created on failure) — unregister it so failed attempts don't
                // pile up as dead entries in the repo list. Files untouched;
                // if the dest somehow exists, keep the row.
                if tokio::fs::metadata(&dest).await.is_err() {
                    let _ = task_state.store().delete_repo(&task_repo_id).await;
                }
            }
        }
    });

    Ok(repo)
}

/// Validate an explicit account id, or auto-match the caller's account for the
/// detected provider by [`pick_account`]'s no-guess rule.
async fn resolve_account(
    s: &dyn GitCtx,
    user: &AuthUser,
    explicit: Option<&Id>,
    provider: Option<GitProviderKind>,
    owner: Option<&str>,
    remote: Option<&str>,
) -> Result<Option<Id>> {
    if let Some(id) = explicit {
        let account = s.store().get_account(id).await?;
        // S4: never let a caller bind a repo to a credential they don't own —
        // otherwise any workspace member could later push through it.
        authorize_owner(&account, &user.0)?;
        return Ok(Some(account.id));
    }
    let Some(kind) = provider else {
        return Ok(None);
    };
    let accounts = s
        .store()
        .list_accounts(&user.0.id)
        .await?
        .into_iter()
        .filter(|account| {
            remote.is_some_and(|remote| crate::transport::account_matches_remote(account, remote))
        })
        .collect();
    Ok(pick_account(accounts, kind, owner).map(|a| a.id))
}

/// The caller's account for `kind` that a repo may bind to WITHOUT asking:
/// the only one on file, else the only one whose namespace (Bitbucket
/// workspace, GitHub org, GitLab group — nested groups match by prefix) owns
/// the remote. With several accounts per provider "the oldest" silently bound
/// repos to the wrong credential, so anything still ambiguous is `None` and the
/// user links one (Git → repo card → Account).
fn pick_account(
    accounts: Vec<GitAccount>,
    kind: GitProviderKind,
    owner: Option<&str>,
) -> Option<GitAccount> {
    let mut mine: Vec<GitAccount> = accounts
        .into_iter()
        .filter(|a| a.provider == kind)
        .collect();
    if mine.len() == 1 {
        return mine.pop();
    }
    let owner = owner?.to_ascii_lowercase();
    let mut owning = mine.into_iter().filter(|a| {
        a.namespace.as_deref().is_some_and(|ns| {
            let ns = ns.trim().trim_matches('/').to_ascii_lowercase();
            !ns.is_empty() && (owner == ns || owner.starts_with(&format!("{ns}/")))
        })
    });
    // Several owning accounts under ONE login (e.g. a re-added token) are the
    // same identity, not an ambiguity: take the oldest (`list_accounts` order).
    // Different logins on one namespace are still never guessed.
    let first = owning.next()?;
    owning
        .all(|a| a.username.eq_ignore_ascii_case(&first.username))
        .then_some(first)
}

fn validate_clone_repo_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(Error::Invalid("repo name must not be empty".into()));
    }
    if name.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "repo name must not contain control characters".into(),
        ));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(Error::Invalid(
            "repo name must be a single path segment".into(),
        ));
    }
    if name.starts_with('-') || name.trim_start().starts_with('-') {
        return Err(Error::Invalid(format!(
            "refusing option-like repo name '{name}'"
        )));
    }
    let mut comps = FsPath::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(seg)), None) if seg.to_str() == Some(name) => Ok(()),
        _ => Err(Error::Invalid(format!(
            "repo name '{name}' must be a single normal path segment"
        ))),
    }
}

fn lexical_clean_path(path: &FsPath) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Prefix(p) => out.push(p.as_os_str()),
            std::path::Component::RootDir => out.push(comp.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn derive_repo_name(url: &str) -> Option<String> {
    let tail = url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()?
        .trim_end_matches(".git");
    if tail.is_empty() {
        None
    } else {
        Some(tail.to_string())
    }
}

/// `PATCH /repos/{id}` — (re)bind the repo's hosting account. `git_account_id`
/// is authoritative: an id binds, `null` unbinds. Registration is the only other
/// place an account is resolved, so without this a repo added BEFORE its account
/// existed (or one whose `origin` was added later) can never reach a provider.
async fn update_repo(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<UpdateRepoReq>,
) -> ApiResult<Json<Repo>> {
    let repo = s.store().get_repo(&id).await?;
    s.roles()
        .check(&user.0, &repo.workspace_id, WorkspaceRole::Editor)
        .await?;
    // Re-read `origin` first: a repo can only be bound to a provider account
    // once we know WHICH provider it points at, and the stored remote is a
    // snapshot from registration time.
    let repo = refresh_remote(&s, repo).await?;
    let Some(account_id) = req.git_account_id.as_ref() else {
        return Ok(Json(with_forge(
            s.store().set_repo_account(&id, None).await?,
        )));
    };
    let account = s.store().get_account(account_id).await?;
    // S4: binding a repo to someone else's credential would let this caller
    // push through it later — the same guard registration applies.
    authorize_owner(&account, &user.0)?;
    match repo.provider {
        Some(kind) if kind != account.provider => {
            return Err(Error::Invalid(format!(
                "repo remote is {} but the account is {}",
                kind.as_str(),
                account.provider.as_str()
            ))
            .into())
        }
        // No detectable remote (or an unsupported host): binding an account
        // would be a lie — provider calls resolve the remote, not the account.
        None => {
            return Err(Error::Invalid(
                "repo has no supported remote — add an origin on a supported host first".into(),
            )
            .into())
        }
        Some(_) => {}
    }
    Ok(Json(with_forge(
        s.store().set_repo_account(&id, Some(&account.id)).await?,
    )))
}

/// Metadata stamp of a repo's git `config` file: changes whenever `git remote`
/// (which atomically renames `config.lock` over `config`) or an editor writes it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ConfigStamp {
    mtime: std::time::SystemTime,
    len: u64,
    #[cfg(unix)]
    ino: u64,
}

type RemoteUrlEntry = (ConfigStamp, Option<String>, Option<GitProviderKind>);

const REMOTE_URL_CACHE_MAX: usize = 256;

fn remote_url_cache() -> &'static StdMutex<HashMap<String, RemoteUrlEntry>> {
    static C: OnceLock<StdMutex<HashMap<String, RemoteUrlEntry>>> = OnceLock::new();
    C.get_or_init(|| StdMutex::new(HashMap::new()))
}

async fn git_config_stamp(repo_path: &str) -> Option<ConfigStamp> {
    let dot = FsPath::new(repo_path).join(".git");
    let meta = tokio::fs::metadata(&dot).await.ok()?;
    let cfg_path = if meta.is_dir() {
        dot.join("config")
    } else {
        let gd = LocalGit::new(repo_path).git_dir().await?;
        let cfg_dir = match tokio::fs::read_to_string(gd.join("commondir")).await {
            Ok(rel) if !rel.trim().is_empty() => {
                let p = FsPath::new(rel.trim());
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    gd.join(p)
                }
            }
            _ => gd,
        };
        cfg_dir.join("config")
    };
    let m = tokio::fs::metadata(cfg_path).await.ok()?;
    let mtime = m.modified().ok()?;
    Some(ConfigStamp {
        mtime,
        len: m.len(),
        #[cfg(unix)]
        ino: std::os::unix::fs::MetadataExt::ino(&m),
    })
}

/// Re-detect the repo's `origin` from disk and persist it when it differs from
/// the stored snapshot. Returns the (possibly updated) repo; a working tree that
/// has gone missing is left untouched rather than having its remote wiped.
/// Memoized per `(repo_id, mtime(.git/config))` so hot PR routes don't spawn
/// `git remote get-url origin` on every request while `.git/config` is unchanged.
pub(crate) async fn refresh_remote(s: &dyn GitCtx, repo: Repo) -> Result<Repo> {
    if tokio::fs::metadata(&repo.path).await.is_err() {
        return Ok(repo);
    }
    let stamp = git_config_stamp(&repo.path).await;
    let cached = stamp.and_then(|st| {
        remote_url_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(repo.id.as_str())
            .filter(|(s0, _, _)| *s0 == st)
            .map(|(_, url, prov)| (url.clone(), *prov))
    });
    let (remote_url, provider) = match cached {
        Some(hit) => hit,
        None => {
            let remote_url = LocalGit::new(&repo.path).remote_url().await;
            let provider = remote_url.as_deref().and_then(detect).map(|(k, _)| k);
            if let Some(st) = stamp {
                let mut m = remote_url_cache().lock().unwrap_or_else(|p| p.into_inner());
                if m.len() >= REMOTE_URL_CACHE_MAX && !m.contains_key(repo.id.as_str()) {
                    m.clear();
                }
                m.insert(repo.id.clone(), (st, remote_url.clone(), provider));
            }
            (remote_url, provider)
        }
    };
    if remote_url == repo.remote_url && provider == repo.provider {
        return Ok(repo);
    }
    collaborators_cache()
        .lock()
        .expect("collaborators cache poisoned")
        .retain(|key, _| !key.starts_with(&format!("{}\u{1f}", repo.id)));
    // The recorded remote is also the identity approved when this account was
    // bound. Refreshing metadata must never silently transfer that approval to
    // another forge (including a same-provider, same-project namesake).
    let keep_account = matches!(
        (repo.remote_url.as_deref().and_then(crate::transport::forge_identity),
         remote_url.as_deref().and_then(crate::transport::forge_identity)),
        (Some(old), Some(new)) if old == new
    );
    s.store()
        .refresh_repo_binding(&repo, remote_url.as_deref(), provider, keep_account)
        .await
}

fn with_forge(mut repo: Repo) -> Repo {
    fill_forge(&mut repo);
    repo
}

async fn delete_repo(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    let repo = s.store().get_repo(&id).await?;
    s.roles()
        .check(&user.0, &repo.workspace_id, WorkspaceRole::Editor)
        .await?;
    // Unregister only — never touch the files on disk.
    s.store().delete_repo(&id).await?;
    crate::watch::global(s.events()).forget(&id);
    forget_repo_locks(&id);
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Local ops (#37–47)
// ---------------------------------------------------------------------------

async fn repo_status(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<file_routes::StatusQuery>,
) -> ApiResult<Response> {
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    watch_repo(&s, &repo, &git);
    if q.fresh {
        crate::status_cache::bump(&id);
    }
    // Shared across windows: one walk per change, a 3 s memo between (see
    // `status_cache`). Tagged `x-otto-status-cache: hit|miss`.
    let (body, cache) = crate::status_cache::status_body(&id, &git).await?;
    Ok(json_tagged(body, "x-otto-status-cache", cache))
}

struct OverviewParts {
    status_bytes: axum::body::Bytes,
    refs: Option<RefsResp>,
    stashes: Option<Vec<StashInfo>>,
    worktrees: Option<Vec<WorktreeInfo>>,
    submodules: Option<Vec<SubmoduleInfo>>,
}

impl OverviewParts {
    fn estimated_json_bytes(&self) -> usize {
        self.status_bytes.len()
            + self.refs.as_ref().map_or(4, |r| {
                (r.local.len() + r.remote.len() + r.tags.len()) * 128 + 64
            })
            + self.stashes.as_ref().map_or(4, |s| s.len() * 192 + 16)
            + self.worktrees.as_ref().map_or(4, |w| w.len() * 256 + 16)
            + self.submodules.as_ref().map_or(4, |s| s.len() * 128 + 16)
            + 96
    }

    fn encode_json(&self) -> std::result::Result<Vec<u8>, serde_json::Error> {
        // `status_bytes` was already serialized by `serde_json::to_vec` in
        // `status_cache::status_body`; embed it verbatim without UTF-8 rescan
        // or `RawValue::from_string` re-validation.
        let mut buf = Vec::with_capacity(self.estimated_json_bytes());
        buf.extend_from_slice(br#"{"status":"#);
        buf.extend_from_slice(&self.status_bytes);
        buf.extend_from_slice(br#","refs":"#);
        serde_json::to_writer(&mut buf, &self.refs)?;
        buf.extend_from_slice(br#","stashes":"#);
        serde_json::to_writer(&mut buf, &self.stashes)?;
        buf.extend_from_slice(br#","worktrees":"#);
        serde_json::to_writer(&mut buf, &self.worktrees)?;
        buf.extend_from_slice(br#","submodules":"#);
        serde_json::to_writer(&mut buf, &self.submodules)?;
        buf.push(b'}');
        Ok(buf)
    }
}

#[cfg(test)]
#[derive(Serialize)]
struct RepoOverviewResp {
    status: Box<serde_json::value::RawValue>,
    refs: Option<RefsResp>,
    stashes: Option<Vec<StashInfo>>,
    worktrees: Option<Vec<WorktreeInfo>>,
    submodules: Option<Vec<SubmoduleInfo>>,
}

type OverviewMemo = HashMap<String, (u64, Option<String>, std::time::Instant, axum::body::Bytes)>;

fn overview_cache() -> &'static StdMutex<OverviewMemo> {
    static C: OnceLock<StdMutex<OverviewMemo>> = OnceLock::new();
    C.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn overview_flights() -> &'static crate::diff_cache::SingleFlight<axum::body::Bytes> {
    static F: OnceLock<crate::diff_cache::SingleFlight<axum::body::Bytes>> = OnceLock::new();
    F.get_or_init(crate::diff_cache::SingleFlight::new)
}

async fn compute_overview_parts(
    id_owned: &str,
    git_owned: &LocalGit,
    base_owned: Option<&str>,
    gen: u64,
) -> Result<OverviewParts> {
    let wt_cached = worktrees_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(id_owned)
        .filter(|(g, at, _)| *g == gen && at.elapsed() < WORKTREES_CACHE_TTL)
        .map(|(_, _, rows)| rows.clone());
    let (status, refs, stashes, worktrees, submodules) = tokio::join!(
        crate::status_cache::status_body(id_owned, git_owned),
        git_owned.refs_with_base(base_owned),
        git_owned.stash_list_counted(),
        async {
            if let Some(hit) = wt_cached {
                Ok((hit, true))
            } else {
                git_owned
                    .worktree_list_detailed_skip_main()
                    .await
                    .map(|rows| (rows, false))
            }
        },
        git_owned.submodule_list(),
    );
    let status_bytes = status?.0;
    let worktrees = match worktrees {
        Ok((mut rows, was_cached)) => {
            if !was_cached {
                if let Some((changes, untracked)) =
                    crate::status_cache::fresh_counts_for_path(git_owned.path())
                {
                    for w in &mut rows {
                        if w.is_main && !w.prunable {
                            w.changes = changes;
                            w.untracked = untracked;
                            w.dirty = changes + untracked > 0;
                            w.dirty_known = true;
                            w.risks = crate::gitops::removal_risks(w);
                        }
                    }
                }
                // Only cache in the shared worktrees cache when every live
                // worktree has authoritative counts; unprobed linked worktrees
                // stay uncached so `GET /worktrees` still gets exact counts.
                let all_known = rows.iter().all(|w| w.prunable || w.dirty_known);
                if all_known && crate::status_cache::generation(id_owned) == gen {
                    insert_worktrees_cache(id_owned.to_string(), gen, rows.clone());
                }
            }
            Some(rows)
        }
        Err(_) => None,
    };
    Ok(OverviewParts {
        status_bytes,
        refs: refs.ok(),
        stashes: stashes.ok(),
        worktrees,
        submodules: submodules.ok(),
    })
}

/// `GET /repos/{id}/overview` — what opening a repository reads, in ONE
/// request instead of five: the status (the same shared memo as `/status`),
/// the refs (as `/refs`), stashes, worktrees and submodules. Status is the
/// one that must succeed; a list that fails comes back null (never [], which
/// is "none") and the client reads it on its own route again.
async fn repo_overview_http(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Response> {
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    watch_repo(&s, &repo, &git);
    let base = s.cleanup_base_branch(&id).await;
    let gen = crate::status_cache::generation(&id);
    if let Some(hit) = overview_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(id.as_str())
        .filter(|(g, b, at, _)| {
            *g == gen && *b == base && at.elapsed() < crate::status_cache::MEMO_TTL
        })
        .map(|(_, _, _, bytes)| bytes.clone())
    {
        return Ok(json_tagged(hit, "x-otto-overview-cache", "hit"));
    }

    let flight_key = format!("{id}\0{gen}\0{}", base.as_deref().unwrap_or(""));
    let id_owned = id.to_string();
    let git_owned = git.clone();
    let base_owned = base.clone();
    let body = overview_flights()
        .run(&flight_key, move || async move {
            let parts =
                compute_overview_parts(&id_owned, &git_owned, base_owned.as_deref(), gen).await?;
            let est = parts.estimated_json_bytes();
            let bytes = crate::local::off_runtime(est, move || parts.encode_json())
                .await?
                .map(axum::body::Bytes::from)
                .map_err(|e| Error::Internal(format!("overview json: {e}")))?;
            if crate::status_cache::generation(&id_owned) == gen {
                let mut m = overview_cache().lock().unwrap_or_else(|p| p.into_inner());
                if m.len() >= WORKTREES_CACHE_MAX && !m.contains_key(&id_owned) {
                    m.retain(|_, (_, _, at, _)| at.elapsed() < crate::status_cache::MEMO_TTL);
                    if m.len() >= WORKTREES_CACHE_MAX {
                        if let Some(oldest) = m
                            .iter()
                            .min_by_key(|(_, (_, _, at, _))| *at)
                            .map(|(k, _)| k.clone())
                        {
                            m.remove(&oldest);
                        }
                    }
                }
                m.insert(
                    id_owned,
                    (gen, base_owned, std::time::Instant::now(), bytes.clone()),
                );
            }
            Ok(bytes)
        })
        .await?;
    Ok(json_tagged(body, "x-otto-overview-cache", "miss"))
}

#[cfg(test)]
async fn repo_overview(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<RepoOverviewResp>> {
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    watch_repo(&s, &repo, &git);
    let base = s.cleanup_base_branch(&id).await;
    let gen = crate::status_cache::generation(&id);
    let parts = compute_overview_parts(&id, &git, base.as_deref(), gen).await?;
    let status_str = String::from_utf8(parts.status_bytes.to_vec())
        .map_err(|e| Error::Internal(format!("status utf8: {e}")))?;
    let status = serde_json::value::RawValue::from_string(status_str)
        .map_err(|e| Error::Internal(format!("status json: {e}")))?;
    Ok(Json(RepoOverviewResp {
        status,
        refs: parts.refs,
        stashes: parts.stashes,
        worktrees: parts.worktrees,
        submodules: parts.submodules,
    }))
}

/// Keep the repo's working-tree watcher armed (see `watch.rs`): the client
/// asking for status/fetch is what marks a repo as "open". Fully detached so
/// `git_dir`, watcher registration, and `seed_commit_graph` never sit on the
/// request critical path.
fn watch_repo(s: &dyn GitCtx, repo: &Repo, git: &LocalGit) {
    let root = PathBuf::from(&repo.path);
    if otto_core::paths::is_broad_non_project_root(&root) {
        return;
    }
    let registry = crate::watch::global(s.events());
    let (id, ws) = (repo.id.clone(), repo.workspace_id.clone());
    let git = git.clone();
    tokio::spawn(async move {
        let git_dir = git.git_dir().await;
        let _ = tokio::task::spawn_blocking(move || {
            registry.touch(&id, &ws, &root, git_dir.as_deref())
        })
        .await;
        // The session's first status also seeds a missing commit-graph (once,
        // guarded): a never-fetched repo otherwise never gets one, and the
        // graph's `log --all --date-order` walks all history without it.
        git.seed_commit_graph();
    });
}

async fn repo_branches(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<BranchInfo>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.branches().await?))
}

async fn repo_refs(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<RefsResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    // Flag merged branches against the per-repo cleanup base (else the detected
    // default). Reading the setting is cheap and best-effort inside GitCtx.
    let base = s.cleanup_base_branch(&id).await;
    Ok(Json(git.refs_with_base(base.as_deref()).await?))
}

/// GET the repo's cleanup base branch: the stored override (or `None`) plus what
/// it currently resolves to (override if valid, else detected default branch).
async fn repo_cleanup_base(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<CleanupBaseResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let base_branch = s.cleanup_base_branch(&id).await;
    let resolved = git.resolve_cleanup_base(base_branch.as_deref()).await;
    Ok(Json(CleanupBaseResp {
        base_branch,
        resolved,
    }))
}

/// PUT the repo's cleanup base branch override. An empty/`None` value clears it
/// so the repo follows its detected default branch again. Never deletes or moves
/// any branch — this only picks which base the "merged" indicators compute against.
async fn repo_set_cleanup_base(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SetCleanupBaseReq>,
) -> ApiResult<Json<CleanupBaseResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let base = req
        .base_branch
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());
    s.set_cleanup_base_branch(&id, base.clone()).await?;
    let resolved = git.resolve_cleanup_base(base.as_deref()).await;
    Ok(Json(CleanupBaseResp {
        base_branch: base,
        resolved,
    }))
}

#[derive(Deserialize, Default)]
struct FetchQuery {
    /// The client's auto-fetch: skipped (the current status comes back) while
    /// a push or another fetch holds the repo's network leg, instead of
    /// queueing behind it — a hung push held every background fetch for its
    /// whole 1-2 minutes (the fetch p95 of 3.9 s, single fetches of 31-72 s).
    #[serde(default)]
    background: bool,
}

async fn repo_fetch(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<FetchQuery>,
) -> ApiResult<Json<RepoStatusResp>> {
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    watch_repo(&s, &repo, &git);
    let token = optional_token(&s, &user, &repo).await?;
    // Fetch and push both rewrite the tracking refs: one at a time per repo,
    // so neither dies on "cannot lock ref". The worktree lock is not needed.
    // Concurrent callers share one fetch (see `fetch_coalesced`).
    let lock = remote_lock(&id);
    if q.background && lock.try_lock().is_err() {
        return Ok(Json(git.status().await?));
    }
    let _bg = q.background.then(|| BackgroundFetch::new(&id, git.path()));
    let (_g, _ran) =
        fetch_coalesced(&id, &lock, || async { git.fetch(token).await.map(drop) }).await?;
    status_after_release(&git, _g).await
}

/// `POST /repos/{id}/cancel` — stop the repo's running fetch, pull or push
/// (G-032); that request then fails as "cancelled".
async fn repo_cancel(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<serde_json::Value>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let n = crate::local::cancel::cancel(git.path());
    Ok(Json(serde_json::json!({ "cancelled": n })))
}

/// Auto-fetches running now, repo id → work tree (G-041).
fn background_fetches() -> &'static StdMutex<HashMap<String, std::path::PathBuf>> {
    static M: OnceLock<StdMutex<HashMap<String, std::path::PathBuf>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Marks a running auto-fetch until dropped.
struct BackgroundFetch(String);

impl BackgroundFetch {
    fn new(id: &Id, path: &std::path::Path) -> Self {
        background_fetches()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.to_string(), path.to_path_buf());
        Self(id.to_string())
    }
}

impl Drop for BackgroundFetch {
    fn drop(&mut self) {
        background_fetches()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.0);
    }
}

/// A person's push or pull never waits out an auto-fetch (up to its whole
/// remote budget, G-041): the auto-fetch is stopped and runs again later.
fn stop_background_fetch(id: &Id) {
    let path = background_fetches()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(id.as_str())
        .cloned();
    if let Some(path) = path {
        crate::local::cancel::cancel(&path);
    }
}

#[derive(Deserialize)]
struct LogQuery {
    limit: Option<u32>,
    skip: Option<u32>,
    all: Option<bool>,
    /// Scope history to one path (file history); `follow` walks it across
    /// renames (git requires exactly one pathspec for that → 400 without one).
    path: Option<String>,
    follow: Option<bool>,
    /// Server-side search (`--grep` / `--author`): literal, case-insensitive.
    grep: Option<String>,
    author: Option<String>,
    /// Page TO this commit sha in one spawn (see `LogOpts::until`).
    until: Option<String>,
    /// Commits that add or remove this literal text (`-S`).
    pickaxe: Option<String>,
}

async fn repo_log(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<LogQuery>,
) -> ApiResult<Response> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    // No server-side ceiling: `limit=0` (or an explicit large limit) returns the
    // full reachable history. The graph pages through history with skip/limit and
    // must be able to walk back to the ROOT commit — a silent .min(500) here made
    // older commits unreachable no matter what the client asked for.
    let limit = q.limit.unwrap_or(50);
    let blank = |s: &Option<String>| {
        s.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let opts = crate::history::LogOpts {
        limit,
        skip: q.skip.unwrap_or(0),
        all: q.all.unwrap_or(false),
        path: blank(&q.path),
        follow: q.follow.unwrap_or(false),
        grep: blank(&q.grep),
        author: blank(&q.author),
        until: blank(&q.until),
        pickaxe: blank(&q.pickaxe),
    };
    let body = crate::history::log_page_cached(&id, &git, &opts).await?;
    Ok((
        [(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/json"),
        )],
        body,
    )
        .into_response())
}

#[derive(Deserialize)]
struct DiffQuery {
    target: Option<String>,
    /// Scope the diff to a single file (`-- <path>`). The Changes view passes
    /// this when a file is selected so it computes only that file's diff instead
    /// of the whole working tree.
    path: Option<String>,
    /// A rename's origin, sent with `path` so both pathspecs reach git and
    /// `-M` still pairs the two sides.
    old_path: Option<String>,
    /// File list + counts only (`--raw --numstat`, never the patch).
    summary: Option<bool>,
    /// With `path`: lift the per-file cap to the hard ceiling.
    full: Option<bool>,
}

impl DiffQuery {
    fn opts(&self) -> crate::local::DiffOpts {
        use crate::parse::DiffCaps;
        let blank = |s: &Option<String>| s.clone().filter(|v| !v.is_empty());
        let (path, old_path) = (blank(&self.path), blank(&self.old_path));
        let summary = self.summary.unwrap_or(false);
        let caps = if summary {
            None
        } else if self.full.unwrap_or(false) && path.is_some() {
            Some(DiffCaps::FULL_FILE)
        } else {
            Some(DiffCaps::DEFAULT)
        };
        crate::local::DiffOpts {
            path,
            old_path,
            summary,
            caps,
            ignore_whitespace: false,
        }
    }
}

/// `application/json` response from already-serialized bytes, tagged with
/// whether the diff memo answered it (`x-otto-diff-cache: hit|miss|off`).
fn json_body(body: axum::body::Bytes, cache: &'static str) -> Response {
    use axum::http::header::{HeaderName, HeaderValue, CONTENT_TYPE};
    (
        [
            (CONTENT_TYPE, HeaderValue::from_static("application/json")),
            (
                HeaderName::from_static("x-otto-diff-cache"),
                HeaderValue::from_static(cache),
            ),
        ],
        body,
    )
        .into_response()
}

/// `application/json` from serialized bytes plus one diagnostic header.
fn json_tagged(body: axum::body::Bytes, name: &'static str, value: &'static str) -> Response {
    use axum::http::header::{HeaderName, HeaderValue, CONTENT_TYPE};
    (
        [
            (CONTENT_TYPE, HeaderValue::from_static("application/json")),
            (
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            ),
        ],
        body,
    )
        .into_response()
}

/// Serialize any response body off the async workers once its estimated
/// size (`est` bytes) is big enough to matter — a 10k-commit graph page or a
/// big blame is several MB of JSON that axum's `Json` would encode inline.
pub(crate) async fn json_off_runtime<T: serde::Serialize + Send + 'static>(
    value: T,
    est: usize,
) -> Result<Response> {
    use axum::http::header::{HeaderValue, CONTENT_TYPE};
    let body = crate::local::off_runtime(est, move || serde_json::to_vec(&value))
        .await?
        .map_err(|e| Error::Internal(format!("json: {e}")))?;
    Ok((
        [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
        axum::body::Bytes::from(body),
    )
        .into_response())
}

/// Serialize a diff off the async workers once it is big enough to matter.
pub(crate) async fn diff_json(resp: DiffResp) -> Result<axum::body::Bytes> {
    let lines: usize = resp
        .files
        .iter()
        .flat_map(|f| f.hunks.iter())
        .map(|h| h.lines.len())
        .sum();
    crate::local::off_runtime(lines * 64 + resp.files.len() * 128, move || {
        serde_json::to_vec(&resp)
    })
    .await?
    .map(axum::body::Bytes::from)
    .map_err(|e| Error::Internal(format!("diff json: {e}")))
}

fn diff_opts_mode(opts: &crate::local::DiffOpts) -> String {
    let mut mode = match (opts.summary, opts.caps) {
        (true, _) => "summary".to_string(),
        (false, Some(c)) => format!("capped:{}:{}", c.file_lines, c.total_lines),
        (false, None) => "full".to_string(),
    };
    if opts.ignore_whitespace {
        mode.push_str(":ws");
    }
    mode
}

fn diff_target_key(target: &DiffTarget) -> String {
    match target {
        DiffTarget::Worktree => "worktree".into(),
        DiffTarget::Working => "working".into(),
        DiffTarget::Staged => "staged".into(),
        DiffTarget::Commit(c) => format!("commit:{c}"),
        DiffTarget::Range(a, b) => format!("range2:{a}:{b}"),
        DiffTarget::MergeBase(a, b) => format!("range3:{a}:{b}"),
    }
}

const MUTABLE_SUMMARY_TTL: std::time::Duration = std::time::Duration::from_secs(10);
const MUTABLE_SUMMARY_MAX: usize = 128;

type MutableSummaryMemo = HashMap<String, (u64, std::time::Instant, axum::body::Bytes)>;

fn mutable_summary_cache() -> &'static StdMutex<MutableSummaryMemo> {
    static C: OnceLock<StdMutex<MutableSummaryMemo>> = OnceLock::new();
    C.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// The content-addressed form of an immutable `target` plus its memo key, or
/// `None` for the worktree/index (always recomputed). Refs are resolved to
/// full commit ids first (one `rev-parse` each; a full hex id costs nothing),
/// so a branch that moves never serves a stale entry. A rev that doesn't
/// resolve falls through to the uncached path and its usual git error.
pub(crate) async fn immutable_diff_key(
    git: &LocalGit,
    target: &DiffTarget,
    opts: &crate::local::DiffOpts,
) -> Option<(DiffTarget, String)> {
    let (kind, resolved) = match target {
        DiffTarget::Commit(rev) => {
            LocalGit::guard_ref(rev).ok()?;
            let oid = if crate::local::is_full_oid(rev) {
                rev.to_ascii_lowercase()
            } else {
                match crate::plumbing::resolve_commits(git.path().to_path_buf(), vec![rev.clone()])
                    .await
                    .ok()
                    .and_then(|mut v| v.pop().flatten())
                {
                    Some(oid) => oid,
                    None => git.resolve_commit(rev).await.ok()?,
                }
            };
            ("commit", DiffTarget::Commit(oid))
        }
        DiffTarget::Range(a, b) | DiffTarget::MergeBase(a, b) => {
            LocalGit::guard_ref(a).ok()?;
            LocalGit::guard_ref(b).ok()?;
            let (ra, rb) = if crate::local::is_full_oid(a) && crate::local::is_full_oid(b) {
                (a.to_ascii_lowercase(), b.to_ascii_lowercase())
            } else {
                let resolved = crate::plumbing::resolve_commits(
                    git.path().to_path_buf(),
                    vec![a.clone(), b.clone()],
                )
                .await
                .ok();
                match resolved {
                    Some(mut v) if v.len() == 2 => {
                        let rb = v.pop().flatten();
                        let ra = v.pop().flatten();
                        match (ra, rb) {
                            (Some(ra), Some(rb)) => (ra, rb),
                            _ => (
                                git.resolve_commit(a).await.ok()?,
                                git.resolve_commit(b).await.ok()?,
                            ),
                        }
                    }
                    _ => (
                        git.resolve_commit(a).await.ok()?,
                        git.resolve_commit(b).await.ok()?,
                    ),
                }
            };
            match target {
                DiffTarget::Range(..) => ("range2", DiffTarget::Range(ra, rb)),
                DiffTarget::MergeBase(..) => ("range3", DiffTarget::MergeBase(ra, rb)),
                _ => unreachable!(),
            }
        }
        DiffTarget::Worktree | DiffTarget::Working | DiffTarget::Staged => return None,
    };
    let oids = match &resolved {
        DiffTarget::Commit(c) => c.clone(),
        DiffTarget::Range(a, b) | DiffTarget::MergeBase(a, b) => format!("{a}:{b}"),
        _ => return None,
    };
    let mode = diff_opts_mode(opts);
    let key = format!(
        "{}\0{kind}\0{oids}\0{}\0{}\0{mode}",
        git.path().display(),
        opts.path.as_deref().unwrap_or(""),
        opts.old_path.as_deref().unwrap_or(""),
    );
    Some((resolved, key))
}

async fn repo_diff(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<DiffQuery>,
) -> ApiResult<Response> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let target = match q.target.as_deref() {
        None => DiffTarget::Worktree,
        Some(t) => DiffTarget::parse(t)?,
    };
    let opts = q.opts();
    if let Some((resolved, key)) = immutable_diff_key(&git, &target, &opts).await {
        if let Some(body) = crate::diff_cache::get_body(&key) {
            return Ok(json_body(body, "hit"));
        }
        // One computation per key however many identical requests race; it is
        // dropped (git killed) only when every one of them has gone away.
        let repo_path = git.path().to_path_buf();
        let body = crate::diff_cache::diff_flights()
            .run(&key, || {
                let key = key.clone();
                async move {
                    let git = LocalGit::new(repo_path);
                    let body = diff_json(git.diff_with(&resolved, &opts).await?).await?;
                    crate::diff_cache::put_body(key, body.clone());
                    Ok(body)
                }
            })
            .await?;
        return Ok(json_body(body, "miss"));
    }
    // Coalesce concurrent mutable diffs and memoize `summary=true` under the
    // repo's invalidation generation so repeated clean/unchanged summary polls
    // share one computation instead of re-spawning `git diff`.
    let gen = crate::status_cache::generation(&id);
    let target_k = diff_target_key(&target);
    let mode = diff_opts_mode(&opts);
    let path_k = opts.path.as_deref().unwrap_or("");
    let old_path_k = opts.old_path.as_deref().unwrap_or("");
    let memo_key = format!("{id}\0{target_k}\0{path_k}\0{old_path_k}\0{mode}");
    if opts.summary {
        if let Some(body) = mutable_summary_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&memo_key)
            .filter(|(g, at, _)| *g == gen && at.elapsed() < MUTABLE_SUMMARY_TTL)
            .map(|(_, _, b)| b.clone())
        {
            return Ok(json_body(body, "hit"));
        }
    }
    let flight_key = format!("mut\0{id}\0{gen}\0{target_k}\0{path_k}\0{old_path_k}\0{mode}");
    let repo_id_owned = id.clone();
    let is_summary = opts.summary;
    let body = crate::diff_cache::diff_flights()
        .run(&flight_key, move || async move {
            let body = diff_json(git.diff_with(&target, &opts).await?).await?;
            if is_summary && crate::status_cache::generation(&repo_id_owned) == gen {
                let mut m = mutable_summary_cache()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if m.len() >= MUTABLE_SUMMARY_MAX && !m.contains_key(&memo_key) {
                    m.retain(|_, (_, at, _)| at.elapsed() < MUTABLE_SUMMARY_TTL);
                    if m.len() >= MUTABLE_SUMMARY_MAX {
                        if let Some(oldest) = m
                            .iter()
                            .min_by_key(|(_, (_, at, _))| *at)
                            .map(|(k, _)| k.clone())
                        {
                            m.remove(&oldest);
                        }
                    }
                }
                m.insert(memo_key, (gen, std::time::Instant::now(), body.clone()));
            }
            Ok(body)
        })
        .await?;
    Ok(json_body(body, "off"))
}

async fn repo_stage(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<StagePathsReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.stage(&req.paths).await?;
    status_after_release(&git, _g).await
}

async fn repo_unstage(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<StagePathsReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.unstage(&req.paths).await?;
    status_after_release(&git, _g).await
}

/// `POST /repos/{id}/discard` body: [`StagePathsReq`] plus `keep_staged`,
/// which discards only the unstaged side (the Unstaged list's Discard).
#[derive(Debug, serde::Deserialize)]
struct DiscardReq {
    paths: Vec<String>,
    #[serde(default)]
    keep_staged: bool,
}

async fn repo_discard(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<DiscardReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let backup = git.discard_backup(&req.paths).await?;
    git.discard_with(&req.paths, req.keep_staged).await?;
    let mut st = status_after_release(&git, _g).await?;
    st.0.backup_stash = backup;
    Ok(st)
}

async fn repo_commit(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CommitReq>,
) -> ApiResult<Json<serde_json::Value>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    if !req.allow_secrets {
        git.refuse_staged_secrets().await?;
    }
    let sha = git.commit_signed(&req.message, req.amend, req.sign).await?;
    Ok(Json(serde_json::json!({ "sha": sha })))
}

/// Optional push body: `branch` pushes THAT branch explicitly (Create-PR
/// pushes the selected source branch, not whatever happens to be checked out).
/// Absent/empty body keeps the current-branch behavior.
#[derive(Debug, Default, serde::Deserialize)]
struct PushReq {
    #[serde(default)]
    branch: Option<String>,
    /// Rewrite only the captured source/destination with an explicit OID lease
    /// and a reflog integration check. Sent after the user confirmed it in
    /// the UI; absent/false is a normal push that a diverged remote rejects
    /// with a 409.
    #[serde(default)]
    force_with_lease: bool,
    /// Captured before the original push; mandatory for a confirmed rewrite.
    #[serde(default)]
    expected_target: Option<crate::push::PushTarget>,
    /// The person saw the push safety check (and chose Push anyway on its
    /// findings); absent, the push is refused on a potential secret (G-009).
    #[serde(default)]
    preflight_ack: bool,
}

async fn repo_push_target(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<crate::push::PushTarget>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    Ok(Json(git.push_target().await?))
}

async fn repo_push_preflight(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    body: Option<Json<crate::preflight::PushPreflightReq>>,
) -> ApiResult<Json<crate::preflight::PushPreflightResp>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    Ok(Json(git.push_preflight(&req).await?))
}

async fn repo_push(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    body: Option<Json<PushReq>>,
) -> ApiResult<Json<RepoStatusResp>> {
    // The network-leg lock, NOT `repo_lock`: a slow push must not queue
    // stage/commit behind it (see `remote_lock`).
    let lock = remote_lock(&id);
    stop_background_fetch(&id);
    let _g = lock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let token = optional_token(&s, &user, &repo).await?;
    let branch = body.as_ref().and_then(|b| b.branch.clone());
    let branch = branch.as_deref().map(str::trim).filter(|b| !b.is_empty());
    let force = body.as_ref().is_some_and(|b| b.force_with_lease);
    if !body.as_ref().is_some_and(|b| b.preflight_ack) {
        git.refuse_secret_push(branch).await?;
    }
    if force {
        let target = body
            .as_ref()
            .and_then(|b| b.expected_target.as_ref())
            .ok_or_else(|| {
                Error::Conflict(
                    "force push requires a captured target — refresh and confirm again".into(),
                )
            })?;
        if branch.is_some_and(|b| b != target.branch) {
            return Err(Error::Conflict(
                "force push branch differs from the confirmed target".into(),
            )
            .into());
        }
        // Rewriting shared history is rare and consequential — leave a trace.
        tracing::info!(repo = %id, user = %user.0.username, branch = ?branch, "force push (with lease)");
        git.push_confirmed(token, target).await?;
    } else {
        // A failed push says why in the daemon log too (its message only
        // reached the toast: the three 93-128 s failures left no trace).
        git.push_with(token, branch, false)
            .await
            .inspect_err(|e| tracing::warn!(repo = %id, error = %e, "push failed"))?;
    }
    // Return the FRESH status so the UI's ahead/behind chip updates after push.
    status_after_release(&git, _g).await
}

/// Optional pull body: `auto_stash` wraps the pull in stash → pull → pop when
/// the tree is dirty (the retry the UI offers after a 409 "commit or stash
/// first" refusal). `mode` overrides how the pull reconciles for this call
/// only; absent, the repo's own git config decides (`pull.rebase` / `pull.ff`)
/// instead of a silent `--no-rebase`.
#[derive(Debug, Default, serde::Deserialize)]
struct PullReq {
    #[serde(default)]
    auto_stash: bool,
    #[serde(default)]
    mode: Option<crate::ops::PullMode>,
}

async fn repo_pull(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    body: Option<Json<PullReq>>,
) -> ApiResult<Json<serde_json::Value>> {
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let token = optional_token(&s, &user, &repo).await?;
    // G-034: download first, under the network lock only, so stage and
    // commit are not queued behind the transfer; the pull below then finds
    // nothing new to fetch. A failed download is the pull's failure.
    let rlock = remote_lock(&id);
    stop_background_fetch(&id);
    let t = token.clone();
    drop(fetch_coalesced(&id, &rlock, || async { git.fetch(t).await.map(drop) }).await?);
    // Pull writes the worktree AND the tracking refs: both locks, in the
    // fixed `repo_lock` → `remote_lock` order.
    let lock = repo_lock(&id);
    let _g = lock.lock_owned().await;
    let _rg = rlock.lock_owned().await;
    // Pull, then return the FRESH status so the UI's branch chip clears its
    // ahead/behind. (Previously returned `{output}`, which the UI consumed as a
    // RepoStatusResp — so the behind count never updated and pull looked like a
    // no-op even when it fast-forwarded.)
    //
    // A pull whose merge CONFLICTS is not a failure: the fetch landed and a
    // merge is now in progress. Return 200 with the conflicted status (the
    // unmerged paths are in `changes` as kind="conflicted") so the UI can route
    // the user into the conflict resolver instead of showing "Pull failed" and
    // leaving the incoming files looking like mystery WIP changes.
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let mode = match body.mode {
        Some(m) => m,
        None => git.pull_mode_default().await,
    };
    let before = crate::worktree_changes::before(&git).await;
    let (g, auto_stash) = (git.clone(), body.auto_stash);
    let note = run_to_end(async move {
        let _locks = (_g, _rg);
        if auto_stash {
            Ok(g.pull_autostash_mode(token, mode).await?.1)
        } else {
            g.pull_outcome_mode(token, mode).await.map(|_| None)
        }
    })
    .await?;
    let bg_s = Arc::clone(&s);
    let bg_git = git.clone();
    tokio::spawn(async move {
        let changed = crate::worktree_changes::changed_since(&bg_git, before).await;
        bg_s.worktree_files_changed(changed);
    });
    Ok(Json(serde_json::json!({
        "status": git.status_after_write().await,
        "note": note,
    })))
}

/// `POST /repos/{id}/api-collections/pull` — pull the repo, then read every
/// `collections/*.json` (Postman collection files) and return their contents
/// for the API client to import.
async fn repo_collections_pull(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<serde_json::Value>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let rlock = remote_lock(&id);
    let _rg = rlock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let token = optional_token(&s, &user, &repo).await?;
    let _ = git.pull(token).await; // best-effort; report read result regardless

    // Symlinked entries are skipped (data-integrity-5-01): see `collections`.
    let files: Vec<serde_json::Value> =
        crate::collections::read_collection_files(std::path::Path::new(&repo.path))
            .await
            .into_iter()
            .map(|(name, content)| serde_json::json!({ "name": name, "content": content }))
            .collect();
    Ok(Json(serde_json::json!({ "files": files })))
}

#[derive(serde::Deserialize)]
struct CollectionFile {
    name: String,
    content: String,
}

#[derive(serde::Deserialize)]
struct PushCollectionsReq {
    files: Vec<CollectionFile>,
    message: String,
    #[serde(default)]
    branch: Option<String>,
}

/// `POST /repos/{id}/api-collections/push` — write the given Postman collection
/// files into `collections/`, stage + commit, and push (optionally onto a new
/// branch so the user can open a PR).
async fn repo_collections_push(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PushCollectionsReq>,
) -> ApiResult<Json<serde_json::Value>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let rlock = remote_lock(&id);
    let _rg = rlock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    if let Some(branch) = req
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        // UX #78: idempotent retry after a failed push — if the target branch
        // already exists locally (or is already checked out), switch to it
        // instead of failing `checkout -b`.
        let on_branch = git
            .current_branch()
            .await
            .ok()
            .is_some_and(|cur| cur == branch);
        if !on_branch {
            let exists = git.branch_exists(branch).await;
            git.checkout(branch, !exists).await?;
        }
    }
    // Every target is confined + checked before any write (a committed
    // symlink is refused, never written through: data-integrity-5-01), and
    // local disk IO failing is OUR failure (500), not an upstream outage
    // (502) — a full disk must not raise the "git provider is down" banner.
    let files: Vec<(String, String)> = req
        .files
        .iter()
        .map(|f| (collection_rel_path(&f.name), f.content.clone()))
        .collect();
    git.write_collection_files(&files).await?;
    let staged: Vec<String> = files.into_iter().map(|(rel, _)| rel).collect();
    git.stage(&staged).await?;
    // ONLY the collection files: a plain `commit` took the whole index, so
    // the user's own staged work was committed and pushed as "collections".
    // UX #78: when retrying a push whose local commit already landed and the
    // collection files match HEAD, reuse HEAD instead of failing "nothing to
    // commit" and proceed directly to push.
    let sha = if !staged.is_empty() && git.staged_paths_match_head(&staged).await? {
        git.rev_parse("HEAD").await?
    } else {
        git.commit_only(&req.message, &staged).await?
    };
    let token = optional_token(&s, &user, &repo).await?;
    let push_out = git.push(token).await?;
    Ok(Json(
        serde_json::json!({ "commit": sha, "push": push_out, "files": staged.len() }),
    ))
}

/// `POST /repos/{id}/checkout` — switch branches. NEVER pulls, fetches or
/// merges: `auto_stash:true` only wraps the switch in stash -u → checkout →
/// pop so a dirty tree isn't a dead end. A conflicting pop comes back as a
/// normal 200 whose status carries `kind:"conflicted"` rows.
async fn repo_checkout(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CheckoutReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let branch = req.branch.trim();
    if branch.is_empty() {
        return Err(Error::Invalid("branch must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock_owned().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let before = crate::worktree_changes::before(&git).await;
    let (g, branch) = (git.clone(), branch.to_string());
    run_to_end(async move {
        let _g = _g;
        if req.auto_stash {
            g.checkout_autostash(&branch, req.create).await.map(drop)
        } else {
            g.checkout(&branch, req.create).await
        }
    })
    .await?;
    let bg_s = Arc::clone(&s);
    let bg_git = git.clone();
    tokio::spawn(async move {
        let changed = crate::worktree_changes::changed_since(&bg_git, before).await;
        bg_s.worktree_files_changed(changed);
    });
    Ok(Json(git.status_after_write().await))
}

// ---------------------------------------------------------------------------
// Graph context-menu ops (commit / branch / tag). All Editor; each returns the
// FRESH RepoStatusResp (via git.status()) so the UI refreshes ahead/behind +
// graph after the op. Remote ops resolve `optional_token` first (None for ssh).
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CherryPickReq {
    sha: String,
    /// The HEAD the person looked at; a HEAD that moved since is a 409 (G-020).
    #[serde(default)]
    expected_head: Option<String>,
    /// For a merge commit: the parent (1-based) its changes are taken
    /// against (G-171).
    #[serde(default)]
    mainline: Option<u32>,
}

/// "Changed since you looked" (G-020): `expected` is the HEAD the person saw.
async fn refuse_moved_head(git: &LocalGit, expected: Option<&str>) -> Result<()> {
    match expected {
        Some(e) if git.rev_parse("HEAD").await? != e.trim() => Err(Error::Conflict(
            "HEAD moved since you looked: refresh and try again".into(),
        )),
        _ => Ok(()),
    }
}

async fn repo_cherry_pick(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CherryPickReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    if req.sha.trim().is_empty() {
        return Err(Error::Invalid("sha must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    refuse_moved_head(&git, req.expected_head.as_deref()).await?;
    git.cherry_pick(req.sha.trim(), req.mainline).await?;
    status_after_release(&git, _g).await
}

#[derive(Deserialize)]
struct RevertReq {
    sha: String,
    /// As [`CherryPickReq::expected_head`].
    #[serde(default)]
    expected_head: Option<String>,
    /// As [`CherryPickReq::mainline`].
    #[serde(default)]
    mainline: Option<u32>,
}

async fn repo_revert(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RevertReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    if req.sha.trim().is_empty() {
        return Err(Error::Invalid("sha must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    refuse_moved_head(&git, req.expected_head.as_deref()).await?;
    git.revert(req.sha.trim(), req.mainline).await?;
    status_after_release(&git, _g).await
}

#[derive(Deserialize)]
struct CreateBranchReq {
    name: String,
    #[serde(default)]
    start_point: Option<String>,
    #[serde(default)]
    checkout: Option<bool>,
}

async fn repo_branch_create(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CreateBranchReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    if req.name.trim().is_empty() {
        return Err(Error::Invalid("branch name must not be empty".into()).into());
    }
    // Same per-repo lock as stage/commit/merge: a concurrent checkout or
    // merge must not interleave with this ref/worktree mutation.
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.create_branch(
        req.name.trim(),
        req.start_point
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        req.checkout.unwrap_or(false),
    )
    .await?;
    status_after_release(&git, _g).await
}

#[derive(Deserialize)]
struct RenameBranchReq {
    from: String,
    to: String,
}

async fn repo_branch_rename(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<RenameBranchReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    if req.from.trim().is_empty() || req.to.trim().is_empty() {
        return Err(Error::Invalid("from/to must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.rename_branch(req.from.trim(), req.to.trim()).await?;
    status_after_release(&git, _g).await
}

#[derive(Deserialize)]
struct DeleteBranchReq {
    name: String,
    /// Also delete `origin/<name>` (and acquire the account token for the push).
    #[serde(default)]
    remote: Option<bool>,
    /// Delete the LOCAL branch. Defaults to true; the remote-ref-row "Delete
    /// origin/<name>" sends `local:false` so only the origin copy is removed.
    #[serde(default)]
    local: Option<bool>,
    /// `-D` (drop unmerged) instead of `-d`. The UI escalates to this only
    /// after its own "not fully merged" confirm — the default is the SAFE
    /// `-d`, which refuses to drop unmerged work.
    #[serde(default)]
    force: Option<bool>,
    /// Which remote the `remote:true` delete targets. Defaults to `origin`.
    /// A remote-ref row such as `upstream/feature-x` sends
    /// `remote_name:"upstream"` so the push deletes THAT branch — previously the
    /// prefix was stripped and `origin/feature-x` was destroyed instead.
    #[serde(default)]
    remote_name: Option<String>,
}

async fn repo_branch_delete(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<DeleteBranchReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("branch name must not be empty".into()).into());
    }
    let want_local = req.local.unwrap_or(true);
    let want_remote = req.remote.unwrap_or(false);
    if !want_local && !want_remote {
        return Err(Error::Invalid("nothing to delete (set local and/or remote)".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    if want_local {
        // Never delete the checked-out branch — git refuses, and a half-done
        // local+remote delete is worse. Reject up front with a clear message.
        if git.current_branch().await? == name {
            return Err(Error::Invalid(format!(
                "cannot delete the checked-out branch '{name}'; switch branches first"
            ))
            .into());
        }
        git.delete_branch(name, req.force.unwrap_or(false)).await?;
    }
    if want_remote {
        drop(_g); // the network leg holds only the network lock (G-042)
        let lock = remote_lock(&id);
        let _g = lock.lock().await;
        let remote = req
            .remote_name
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("origin");
        // The bound account's token belongs to origin's host. Offer it to
        // another remote only when that remote points at the SAME host — a
        // fork's `upstream` on another forge must never receive it.
        let token = if remote == "origin" || remote_shares_origin_host(&git, remote).await {
            optional_token(&s, &user, &repo).await?
        } else {
            None
        };
        git.delete_remote_branch_on(remote, name, token).await?;
        return status_after_release(&git, _g).await;
    }
    status_after_release(&git, _g).await
}

/// True when `remote`'s push URL has the same host as origin's — the only
/// case where the repo's bound account token may be offered to it.
pub(super) async fn remote_shares_origin_host(git: &LocalGit, remote: &str) -> bool {
    let Ok(remotes) = git.remotes().await else {
        return false;
    };
    let host_of = |name: &str| {
        remotes
            .iter()
            .find(|r| r.name == name)
            .and_then(|r| url_host(&r.push_url))
    };
    matches!((host_of("origin"), host_of(remote)), (Some(a), Some(b)) if a == b)
}

/// Lower-cased host of a git remote URL — `https://host/…`,
/// `ssh://git@host:22/…` or scp-like `git@host:owner/repo`. `None` for local
/// paths and anything unparseable (so they never share a token).
fn url_host(url: &str) -> Option<String> {
    let rest = match url.split_once("://") {
        Some((_, rest)) => rest,
        None if url.contains(':') && !url.starts_with('/') => url,
        None => return None,
    };
    let authority = rest.split(['/']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = host_port.split(':').next()?.trim();
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[derive(Deserialize)]
struct CreateTagReq {
    name: String,
    sha: String,
    /// Annotated tag message; lightweight tag when absent/empty.
    #[serde(default)]
    message: Option<String>,
    /// Push the new tag after creating it.
    #[serde(default)]
    push: Option<bool>,
    /// Where `push` sends it (absent: the repository's push default).
    #[serde(default)]
    remote: Option<String>,
}

async fn repo_tag_create(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CreateTagReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("tag name must not be empty".into()).into());
    }
    if req.sha.trim().is_empty() {
        return Err(Error::Invalid("tag sha must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.create_tag(
        name,
        req.sha.trim(),
        req.message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty()),
    )
    .await?;
    if req.push.unwrap_or(false) {
        // The network leg holds only the network lock (G-042).
        drop(_g);
        let lock = remote_lock(&id);
        let _g = lock.lock().await;
        tag_push_to(&s, &user, &repo, &git, name, req.remote.as_deref(), false).await?;
        return status_after_release(&git, _g).await;
    }
    status_after_release(&git, _g).await
}

/// Push (or, with `delete`, delete) tag `name` on `remote` — the remote
/// the person picked, else the repository's push default (G-196). The bound
/// account's token goes only to a remote on origin's host.
async fn tag_push_to(
    s: &Arc<dyn GitCtx>,
    user: &AuthUser,
    repo: &Repo,
    git: &LocalGit,
    name: &str,
    remote: Option<&str>,
    delete: bool,
) -> Result<()> {
    let remote = match remote.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => r.to_string(),
        None => git.push_remote_for("").await,
    };
    let token = if remote == "origin" || remote_shares_origin_host(git, &remote).await {
        optional_token(s, user, repo).await?
    } else {
        None
    };
    match delete {
        true => git.delete_remote_tag(name, &remote, token).await,
        false => git.push_tag(name, &remote, token).await,
    }
    .map(drop)
}

#[derive(Deserialize)]
struct PushTagReq {
    name: String,
    /// The remote to push to (absent: the repository's push default).
    #[serde(default)]
    remote: Option<String>,
}

async fn repo_tag_push(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<PushTagReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("tag name must not be empty".into()).into());
    }
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let lock = remote_lock(&id);
    let _g = lock.lock().await;
    tag_push_to(&s, &user, &repo, &git, name, req.remote.as_deref(), false).await?;
    status_after_release(&git, _g).await
}

#[derive(Deserialize)]
struct DeleteTagReq {
    name: String,
    /// Also delete the tag on the remote (acquires the account token).
    #[serde(default)]
    remote: Option<bool>,
    /// Which remote `remote:true` deletes it on (absent: the push default).
    #[serde(default)]
    remote_name: Option<String>,
}

async fn repo_tag_delete(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<DeleteTagReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("tag name must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.delete_tag(name).await?;
    if req.remote.unwrap_or(false) {
        drop(_g); // the network leg holds only the network lock (G-042)
        let lock = remote_lock(&id);
        let _g = lock.lock().await;
        tag_push_to(&s, &user, &repo, &git, name, req.remote_name.as_deref(), true).await?;
        return status_after_release(&git, _g).await;
    }
    status_after_release(&git, _g).await
}

/// List stashes (read-only). Viewer role — no working-tree mutation.
async fn repo_stashes(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<StashInfo>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.stash_list_counted().await?))
}

/// `GET /repos/{id}/head/remotes` → `{remotes: string[]}`: remote-tracking
/// refs that already contain HEAD. Asked only when the user ticks "Amend" —
/// a `--contains` walk is too costly for every status poll.
async fn repo_head_remotes(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<serde_json::Value>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let remotes = git.head_remote_refs().await?;
    Ok(Json(serde_json::json!({ "remotes": remotes })))
}

#[derive(Deserialize, Default)]
struct WorktreesQuery {
    /// Porcelain-only worktree listing (1 git spawn, no per-worktree status
    /// probes or rev-list counts).
    #[serde(default)]
    light: bool,
}

const WORKTREES_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(5);
const WORKTREES_CACHE_MAX: usize = 64;

type WorktreesMemo = HashMap<String, (u64, std::time::Instant, Vec<WorktreeInfo>)>;

fn worktrees_cache() -> &'static StdMutex<WorktreesMemo> {
    static C: OnceLock<StdMutex<WorktreesMemo>> = OnceLock::new();
    C.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn worktrees_flights() -> &'static crate::diff_cache::SingleFlight<Vec<WorktreeInfo>> {
    static F: OnceLock<crate::diff_cache::SingleFlight<Vec<WorktreeInfo>>> = OnceLock::new();
    F.get_or_init(crate::diff_cache::SingleFlight::new)
}

fn insert_worktrees_cache(repo_id: String, gen: u64, rows: Vec<WorktreeInfo>) {
    let mut m = worktrees_cache().lock().unwrap_or_else(|p| p.into_inner());
    if m.len() >= WORKTREES_CACHE_MAX && !m.contains_key(&repo_id) {
        m.retain(|_, (_, at, _)| at.elapsed() < WORKTREES_CACHE_TTL);
        if m.len() >= WORKTREES_CACHE_MAX {
            if let Some(oldest) = m
                .iter()
                .min_by_key(|(_, (_, at, _))| *at)
                .map(|(k, _)| k.clone())
            {
                m.remove(&oldest);
            }
        }
    }
    m.insert(repo_id, (gen, std::time::Instant::now(), rows));
}

async fn worktrees_detailed_cached(repo_id: &str, git: &LocalGit) -> Result<Vec<WorktreeInfo>> {
    let gen = crate::status_cache::generation(repo_id);
    if let Some(hit) = worktrees_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(repo_id)
        .filter(|(g, at, _)| *g == gen && at.elapsed() < WORKTREES_CACHE_TTL)
        .map(|(_, _, rows)| rows.clone())
    {
        return Ok(hit);
    }
    let flight_key = format!("{repo_id}\0{gen}");
    let git = git.clone();
    let repo_id_owned = repo_id.to_string();
    worktrees_flights()
        .run(&flight_key, move || async move {
            let rows = git.worktree_list_detailed().await?;
            if crate::status_cache::generation(&repo_id_owned) == gen {
                insert_worktrees_cache(repo_id_owned, gen, rows.clone());
            }
            Ok(rows)
        })
        .await
}

async fn repo_worktrees(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<WorktreesQuery>,
) -> ApiResult<Json<Vec<WorktreeInfo>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    if q.light {
        return Ok(Json(git.worktree_list_light().await?));
    }
    Ok(Json(worktrees_detailed_cached(&id, &git).await?))
}

async fn repo_worktree_prune(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<WorktreeInfo>>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    git.worktree_prune().await?;
    Ok(Json(git.worktree_list_detailed().await?))
}

async fn repo_submodules(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<Vec<SubmoduleInfo>>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.submodule_list().await?))
}

#[derive(Deserialize)]
struct SubmoduleUpdateReq {
    /// Update just this submodule (repo-relative path); all when absent.
    #[serde(default)]
    path: Option<String>,
}

async fn repo_submodule_update(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<SubmoduleUpdateReq>,
) -> ApiResult<Json<Vec<SubmoduleInfo>>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    if let Some(p) = req.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        // Same containment rule as worktree remove: only known submodule paths.
        let known = git.submodule_list().await?;
        if !known.iter().any(|s| s.path == p) {
            return Err(Error::Invalid(format!("'{p}' is not a submodule of this repo")).into());
        }
        git.submodule_update(Some(p)).await?;
    } else {
        git.submodule_update(None).await?;
    }
    Ok(Json(git.submodule_list().await?))
}

#[derive(Deserialize)]
struct StashReq {
    op: String,
    /// Stash commit SHA for `apply`/`drop` (SHA-anchored so a renumbered stack
    /// can't hit the wrong entry). Required for those ops; optional for `pop`
    /// (absent = top of the stack); ignored by `save`.
    #[serde(default)]
    sha: Option<String>,
}

async fn repo_stash(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<StashReq>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let before = crate::worktree_changes::before(&git).await;
    match req.op.as_str() {
        "save" => {
            git.stash_save().await?;
        }
        // `pop` with a sha pops THAT stash (the stash browser); without one
        // it is git's positional top-of-stack pop (the toolbar button).
        "pop" => match req.sha.as_deref() {
            Some(sha) => {
                git.stash_pop_sha(sha).await?;
            }
            None => {
                git.stash_pop().await?;
            }
        },
        "apply" | "drop" => {
            let sha = req
                .sha
                .as_deref()
                .ok_or_else(|| Error::Invalid(format!("stash {} requires a sha", req.op)))?;
            if req.op == "apply" {
                git.stash_apply(sha).await?;
            } else {
                git.stash_drop(sha).await?;
            }
        }
        other => return Err(Error::Invalid(format!("bad stash op: {other}")).into()),
    }
    drop(_g);
    let bg_s = Arc::clone(&s);
    let bg_git = git.clone();
    tokio::spawn(async move {
        let changed = crate::worktree_changes::changed_since(&bg_git, before).await;
        bg_s.worktree_files_changed(changed);
    });
    Ok(Json(git.status_after_write().await))
}

// ---------------------------------------------------------------------------
// Local merge + conflict resolution (#4)
// ---------------------------------------------------------------------------

async fn repo_merge(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<MergeBranchReq>,
) -> ApiResult<Json<MergeResult>> {
    let lock = repo_lock(&id);
    let _g = lock.lock_owned().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    Ok(Json(
        run_to_end(async move {
            let _g = _g;
            git.merge_branch(&req.source, &req.target, req.strategy, req.auto_stash)
                .await
        })
        .await?,
    ))
}

/// `POST /repos/{id}/merge/preview` — dry-run merge conflict check (no mutation).
async fn repo_merge_preview(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<MergePreviewReq>,
) -> ApiResult<Json<MergePreview>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let (src, dst, base) = (&req.source, &req.target, req.base.as_deref());
    Ok(Json(git.merge_preview(src, dst, base).await?))
}

async fn repo_merge_status(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<MergeConflictStatus>> {
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    Ok(Json(git.merge_status().await?))
}

async fn repo_merge_abort(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<Json<RepoStatusResp>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    Ok(Json(git.merge_abort().await?))
}

async fn repo_merge_commit(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<MergeCommitReq>,
) -> ApiResult<Json<MergeResult>> {
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    Ok(Json(git.merge_commit(req.message).await?))
}

#[derive(Deserialize)]
struct ConflictQuery {
    path: String,
}

#[derive(Serialize)]
struct ConflictFileResp {
    #[serde(flatten)]
    file: ConflictFile,
    #[serde(skip_serializing_if = "Option::is_none")]
    worktree_fingerprint: Option<String>,
}

#[derive(Deserialize)]
struct ResolveConflictBody {
    #[serde(flatten)]
    inner: ResolveConflictReq,
    #[serde(default)]
    expected_fingerprint: Option<String>,
    /// "keep" a file that still holds conflict markers on purpose.
    #[serde(default)]
    allow_markers: bool,
}

async fn repo_conflict(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<ConflictQuery>,
) -> ApiResult<Json<ConflictFileResp>> {
    if q.path.trim().is_empty() {
        return Err(Error::Invalid("path must not be empty".into()).into());
    }
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let (file, worktree_fingerprint) = git.conflict_file_with_fingerprint(&q.path).await?;
    Ok(Json(ConflictFileResp {
        file,
        worktree_fingerprint,
    }))
}

async fn repo_conflict_resolve(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<ResolveConflictBody>,
) -> ApiResult<Json<RepoStatusResp>> {
    if req.inner.path.trim().is_empty() {
        return Err(Error::Invalid("path must not be empty".into()).into());
    }
    let lock = repo_lock(&id);
    let _g = lock.lock().await;
    let (_, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (fp, m) = (req.expected_fingerprint.as_deref(), req.allow_markers);
    match req.inner.side.as_deref() {
        Some(side) => git.resolve_take_side(&req.inner.path, side, fp, m).await?,
        None => {
            git.write_resolution_checked(
                &req.inner.path,
                &req.inner.content,
                req.expected_fingerprint.as_deref(),
            )
            .await?
        }
    }
    status_after_release(&git, _g).await
}

// ---------------------------------------------------------------------------
// PRs (#48–56)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct PrListQuery {
    state: Option<String>,
    page: Option<u32>,
    per_page: Option<u32>,
    /// `me`: only open PRs that ask the caller's forge account for a review.
    review: Option<String>,
    /// Bypass the 45 s provider GET cache (explicit manual Refresh).
    #[serde(default)]
    fresh: bool,
}

async fn pr_list(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<PrListQuery>,
) -> ApiResult<Json<otto_core::api::PrListResp>> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let state = match q.state.as_deref() {
        None | Some("open") => PrState::Open,
        Some("merged") => PrState::Merged,
        Some("declined") => PrState::Declined,
        Some("all") => PrState::All,
        Some(other) => return Err(Error::Invalid(format!("bad pr state: {other}")).into()),
    };
    // Clamp rather than reject: paging bounds are a UI detail, and a silly
    // `per_page=100000` must never become a URL we hand to a forge.
    let page = q.page.unwrap_or(1).clamp(1, 10_000);
    let per_page = q.per_page.unwrap_or(50).clamp(1, 100);
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    if q.fresh {
        provider.invalidate_repo_reads(&remote);
    }
    let p = match q.review.as_deref() {
        None | Some("") => provider.list_prs(&remote, state, page, per_page).await?,
        Some("me") => {
            provider
                .list_review_requested(&remote, page, per_page)
                .await?
        }
        Some(other) => return Err(Error::Invalid(format!("bad review filter: {other}")).into()),
    };
    Ok(Json(otto_core::api::PrListResp {
        items: p.items,
        has_more: p.has_more,
        page,
        per_page,
    }))
}

async fn pr_create(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(req): Json<CreatePrReq>,
) -> ApiResult<Json<PrSummary>> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    let summary = provider.create_pr(&remote, &req).await?;
    Ok(Json(summary))
}

/// Open a PR for `repo` on behalf of `user` **in-process** — the same path as the
/// `POST /repos/{id}/pr` route (provider resolution and create), without going
/// through HTTP. Exposed so the workflow engine's `git_pr` node can open a PR
/// once a review step has passed.
pub async fn create_pr_for_repo(
    s: &dyn GitCtx,
    user: &AuthUser,
    repo: &Repo,
    req: &CreatePrReq,
) -> Result<PrSummary> {
    let (provider, remote) = provider_ctx(s, user, repo).await?;
    provider.create_pr(&remote, req).await
}

/// Push `req.source_branch` from `checkout` with the repo's token, then open
/// the PR through [`create_pr_for_repo`]. `force_with_lease` replaces an
/// earlier push of that branch. The caller has checked the workspace role.
pub async fn push_and_create_pr(
    s: &dyn GitCtx,
    user: &AuthUser,
    repo: &Repo,
    checkout: &FsPath,
    req: &CreatePrReq,
    force_with_lease: bool,
) -> Result<PrSummary> {
    let token = optional_token(s, user, repo).await?;
    let git = LocalGit::new(checkout);
    git.refuse_secret_push(Some(&req.source_branch)).await?;
    git.push_with(token, Some(&req.source_branch), force_with_lease)
        .await?;
    create_pr_for_repo(s, user, repo, req).await
}

#[derive(Deserialize, Default)]
struct PrDetailQuery {
    /// Bypass the 45 s provider GET cache (explicit manual Refresh or
    /// eventual-consistency retry right after a write).
    #[serde(default)]
    fresh: bool,
}

async fn pr_detail(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
    Query(q): Query<PrDetailQuery>,
) -> ApiResult<Json<PrDetail>> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    if q.fresh {
        provider.invalidate_repo_reads(&remote);
    }
    Ok(Json(provider.get_pr(&remote, number).await?))
}

async fn pr_update(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
    Json(req): Json<UpdatePrReq>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider.update_pr(&remote, number, &req).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct PrDiffQuery {
    /// File list + counts only.
    summary: Option<bool>,
    /// One file (its current path; a deleted file's old path).
    path: Option<String>,
    /// A rename's origin, matched alongside `path`.
    old_path: Option<String>,
    /// With `path`: lift the per-file cap to the hard ceiling.
    full: Option<bool>,
    /// Opaque revision token (the UI passes `PrSummary.head_sha`): part of the
    /// memo key, so a push is a new key rather than a stale hit — and, the
    /// content being immutable then, a longer memo lifetime.
    rev: Option<String>,
    /// Leave whitespace-only changes out: by the forge (Bitbucket), else from
    /// the local clone when it has both PR commits (GitHub, GitLab); failing
    /// both, the normal diff comes back with `whitespace_ignored: false`.
    #[serde(default)]
    ignore_whitespace: bool,
}

async fn pr_diff(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
    Query(q): Query<PrDiffQuery>,
) -> ApiResult<Response> {
    use crate::diff_cache::{approx_size, pr_diffs, pr_flights};
    let (repo, git) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    // Access is decided per request (role + the caller's provider credential)
    // BEFORE the shared memo is consulted.
    let (provider, remote, account) = provider_ctx_with_account(&s, &user, &repo).await?;
    // Whitespace-ignoring reads come from the forge's own twin client; one
    // without that switch serves (and shares the memo of) its normal diff.
    let ignore_ws = q.ignore_whitespace;
    let ws_provider = if ignore_ws {
        provider.ignoring_whitespace()
    } else {
        None
    };
    let ws_applied = ws_provider.is_some();
    let opts = DiffQuery {
        target: None,
        path: q.path.clone(),
        old_path: q.old_path.clone(),
        summary: q.summary,
        full: q.full,
    }
    .opts();
    if ignore_ws && !ws_applied {
        // No forge switch (GitHub, GitLab): this repo's own clone answers
        // with `-w` when it holds both of the PR's commits.
        let local = crate::pr_ws::local_ws_diff(&git, &*provider, &remote, number, &opts);
        if let Some((body, cache)) = local.await {
            return Ok(json_body(body, cache));
        }
    }
    let provider = ws_provider.unwrap_or(provider);
    let rev = q.rev.as_deref().unwrap_or("");
    // A miss is pinned for long only when the forge agrees `rev` is the head.
    let rev_owned = rev.to_string();
    let ttl_for = crate::diff_cache::pr_diff_ttl_for;
    let key = format!(
        "{}\0{}\0{}\0{}\0{}\0{}/{}\0{number}\0{rev}{}",
        repo.id,
        account.provider.as_str(),
        account.api_base_url.as_deref().unwrap_or(""),
        account.id,
        account.token_ref,
        remote.owner,
        remote.repo,
        if ws_applied { "\0ws" } else { "" }
    );
    let cached = pr_diffs()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key);
    // Summary-first: unless the whole diff is memoized already, a summary or
    // one-file request goes to the provider's NARROW API (Bitbucket's
    // `diffstat` / `diff?path=`), memoized under its own key — the whole PR
    // diff is only downloaded by a caller that actually wants all of it, or
    // for a provider with no such API.
    let narrow_key = match (&cached, q.path.as_deref().filter(|p| !p.is_empty())) {
        (Some(_), _) => None,
        (None, Some(p)) => Some(format!(
            "{key}\0file\0{p}\0{}",
            q.old_path.as_deref().unwrap_or("")
        )),
        (None, None) if q.summary == Some(true) => Some(format!("{key}\0summary")),
        (None, None) => None,
    };
    let narrow = match narrow_key {
        None => None,
        Some(nk) => {
            let hit = pr_diffs()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&nk);
            match hit {
                Some(d) => Some((d, "hit")),
                None => {
                    let (provider, remote) = (provider.clone(), remote.clone());
                    let (path, old_path, rev) =
                        (q.path.clone(), q.old_path.clone(), rev_owned.clone());
                    crate::diff_cache::pr_narrow_flights()
                        .run(&nk, || {
                            let (nk, ttl_key) = (nk.clone(), key.clone());
                            async move {
                                let got = match path.as_deref().filter(|p| !p.is_empty()) {
                                    Some(p) => {
                                        let old = old_path.as_deref();
                                        provider.get_pr_file_diff(&remote, number, p, old).await?
                                    }
                                    None => provider.get_pr_diff_summary(&remote, number).await?,
                                };
                                // No narrow API (`None`, at once): the whole-diff
                                // path reads the TTL. Bitbucket, the one forge with
                                // narrow APIs, answers the TTL without a request.
                                let Some(mut d) = got else { return Ok(None) };
                                let ttl =
                                    ttl_for(&*provider, &remote, number, &rev, &ttl_key).await;
                                Ok(Some({
                                    for f in &mut d.files {
                                        crate::parse::fill_counts(f);
                                    }
                                    crate::parse::fill_totals(&mut d);
                                    let d = Arc::new(d);
                                    pr_diffs()
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner())
                                        .put_for(nk, d.clone(), approx_size(&d), ttl);
                                    d
                                }))
                            }
                        })
                        .await?
                        .map(|d| (d, "miss"))
                }
            }
        }
    };
    let (diff, cache) = match (narrow, cached) {
        (Some(n), _) => n,
        (None, Some(d)) => (d, "hit"),
        (None, None) => {
            let d = pr_flights()
                .run(&key, || {
                    let key = key.clone();
                    async move {
                        let (d, ttl) = tokio::join!(
                            provider.get_pr_diff(&remote, number),
                            ttl_for(&*provider, &remote, number, &rev_owned, &key)
                        );
                        let mut d = d?;
                        for f in &mut d.files {
                            crate::parse::fill_counts(f);
                        }
                        crate::parse::fill_totals(&mut d);
                        let d = Arc::new(d);
                        pr_diffs()
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .put_for(key, d.clone(), approx_size(&d), ttl);
                        Ok(d)
                    }
                })
                .await?;
            (d, "miss")
        }
    };
    // G11: O(1) path index + bounded encoded projection cache keyed by the
    // immutable `Arc<DiffResp>` identity (`Weak::ptr_eq` prevents ABA reuse).
    let proj_key = format!(
        "{key}\0{}\0{}\0{}\0{}\0{ignore_ws}\0{ws_applied}",
        opts.path.as_deref().unwrap_or(""),
        opts.old_path.as_deref().unwrap_or(""),
        opts.summary,
        q.full.unwrap_or(false),
    );
    let diff_weak = Arc::downgrade(&diff);
    if let Some((w, cached_bytes)) = crate::pr_ws::pr_proj_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&proj_key)
    {
        if std::sync::Weak::ptr_eq(&w, &diff_weak) {
            return Ok(json_body(cached_bytes, cache));
        }
    }
    let path_indices = opts
        .path
        .as_deref()
        .map(|p| crate::pr_ws::pr_diff_path_indices(&diff, p, opts.old_path.as_deref()));
    let size = if let Some(ref idxs) = path_indices {
        idxs.iter()
            .filter_map(|&i| diff.files.get(i))
            .map(|f| {
                f.path.len()
                    + 128
                    + f.hunks
                        .iter()
                        .flat_map(|h| h.lines.iter())
                        .map(|l| l.content.len() + 48)
                        .sum::<usize>()
            })
            .sum()
    } else if opts.summary {
        diff.files.len() * 192
    } else {
        approx_size(&diff)
    };
    let diff_for_work = Arc::clone(&diff);
    let body = crate::local::off_runtime(size, move || {
        let mut view = if let Some(idxs) = path_indices {
            crate::parse::capped_view_indices(
                &diff_for_work,
                &idxs,
                opts.caps.as_ref(),
                opts.summary,
            )
        } else {
            crate::parse::capped_view(&diff_for_work, |_| true, opts.caps.as_ref(), opts.summary)
        };
        if ignore_ws {
            view.whitespace_ignored = Some(ws_applied);
        }
        serde_json::to_vec(&view)
    })
    .await?
    .map_err(|e| Error::Internal(format!("diff json: {e}")))?;
    let body = axum::body::Bytes::from(body);
    let entry_size = body.len() + proj_key.len();
    crate::pr_ws::pr_proj_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .put(proj_key, (diff_weak, body.clone()), entry_size);
    Ok(json_body(body, cache))
}

async fn pr_comment(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
    Json(req): Json<NewPrCommentReq>,
) -> ApiResult<Json<PrComment>> {
    if req.body.trim().is_empty() {
        return Err(Error::Invalid("comment body must not be empty".into()).into());
    }
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    Ok(Json(provider.comment(&remote, number, &req).await?))
}

/// Replace the text of comment `{cid}` (a `PrComment.id`). The forge refuses
/// an edit of someone else's comment; `PrComment.can_edit` tells the UI first.
async fn pr_comment_edit(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number, cid)): Path<(Id, u64, String)>,
    Json(req): Json<EditPrCommentReq>,
) -> ApiResult<Json<PrComment>> {
    if req.body.trim().is_empty() {
        return Err(Error::Invalid("comment body must not be empty".into()).into());
    }
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    Ok(Json(
        provider
            .edit_comment(&remote, number, &cid, &req.body)
            .await?,
    ))
}

/// Delete comment `{cid}` (a `PrComment.id`).
async fn pr_comment_delete(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number, cid)): Path<(Id, u64, String)>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider.delete_comment(&remote, number, &cid).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Resolve (`{"resolved":true}`) or reopen (`false`) a review thread. `{cid}`
/// is the provider thread id surfaced as `PrComment.thread_id`.
async fn pr_resolve_thread(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number, cid)): Path<(Id, u64, String)>,
    Json(req): Json<ResolvePrThreadReq>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider
        .resolve_pr_thread(&remote, number, &cid, req.resolved)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pr_approve(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
    Query(pin): Query<otto_core::api::ApprovePrQuery>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider.approve_pinned(&remote, number, pin.head()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Withdraw the caller's approval (`DELETE …/approve`).
async fn pr_unapprove(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider.unapprove(&remote, number).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Withdraw the caller's change request (`DELETE …/request-changes`).
async fn pr_withdraw_request_changes(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider.withdraw_request_changes(&remote, number).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pr_merge(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
    Json(req): Json<MergePrReq>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    // Pinned to the head the user checked (S15-10): a push that landed while
    // the merge dialog was open is a 409 "PR changed — re-check", never a
    // merge of commits nobody reviewed or CI-checked.
    let pin = req
        .expected_head_sha
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    provider
        .merge_pinned(&remote, number, req.strategy, req.delete_source_branch, pin)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pr_decline(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider.decline(&remote, number).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pr_request_changes(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
    Json(req): Json<RequestChangesReq>,
) -> ApiResult<StatusCode> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Editor).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    provider
        .request_changes(&remote, number, req.body.as_deref())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pr_commits(
    State(s): State<Arc<dyn GitCtx>>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(Id, u64)>,
) -> ApiResult<Json<Vec<PrCommit>>> {
    let (repo, _) = repo_ctx(&s, &user, &id, WorkspaceRole::Viewer).await?;
    let (provider, remote) = provider_ctx(&s, &user, &repo).await?;
    Ok(Json(provider.list_pr_commits(&remote, number).await?))
}

// ---------------------------------------------------------------------------
// Tests — S4 credential ownership on the git use-paths
// ---------------------------------------------------------------------------

#[path = "http_file.rs"]
pub(crate) mod file_routes;
pub use file_routes::RepoFileResp;

#[path = "http_collaborators.rs"]
mod collaborators_routes;
use collaborators_routes::{collaborators_cache, repo_collaborators};
#[cfg(test)]
use collaborators_routes::{collaborators_key, CollaboratorsQuery};
#[path = "http_gitops.rs"]
mod gitops_routes;
#[path = "http_history_ops.rs"]
mod history_routes;

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
