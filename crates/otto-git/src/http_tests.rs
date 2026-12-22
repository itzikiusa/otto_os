use std::sync::Arc;

use chrono::Utc;
use otto_core::auth::{BoxFuture, RoleChecker};
use otto_core::domain::{GitProviderKind, User};
use otto_core::secrets::SecretStore;
use otto_state::DbPool;
use otto_state::{GitStore, NewGitAccount, NewRepo, WorkspacesRepo};

use super::gitops_routes::{
    repo_branches_delete, repo_worktree_remove, BranchesDeleteReq, WorktreeRemoveReq,
};
use super::*;
use otto_core::api::BranchDeleteItem;

/// S15-01: a non-origin remote only receives origin's account token when
/// it lives on the same host; local paths never match anything.
#[test]
fn url_host_parses_https_ssh_and_scp_forms() {
    assert_eq!(
        url_host("https://GitHub.com/o/r.git").as_deref(),
        Some("github.com")
    );
    assert_eq!(
        url_host("https://x@github.com:443/o/r").as_deref(),
        Some("github.com")
    );
    assert_eq!(
        url_host("ssh://git@gitlab.com:22/o/r").as_deref(),
        Some("gitlab.com")
    );
    assert_eq!(
        url_host("git@bitbucket.org:o/r.git").as_deref(),
        Some("bitbucket.org")
    );
    assert_eq!(url_host("/tmp/origin.git"), None);
    assert_eq!(url_host("relative/path"), None);
}

/// In-memory secret store that returns a fixed token for any ref.
struct FixedSecret;
impl SecretStore for FixedSecret {
    fn put(&self, _k: &str, _v: &str) -> Result<()> {
        Ok(())
    }
    fn get(&self, _k: &str) -> Result<Option<String>> {
        Ok(Some("token".into()))
    }
    fn delete(&self, _k: &str) -> Result<()> {
        Ok(())
    }
}

/// RoleChecker that always authorizes — proves the S4 guard is what blocks a
/// non-owner, independent of the workspace role-check.
struct AllowAll;
impl RoleChecker for AllowAll {
    fn check<'a>(
        &'a self,
        _u: &'a User,
        _w: &'a Id,
        _m: WorkspaceRole,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Clone)]
struct TestCtx {
    store: GitStore,
    workspaces: WorkspacesRepo,
    secrets: Arc<dyn SecretStore>,
    roles: Arc<dyn RoleChecker>,
    events: tokio::sync::broadcast::Sender<otto_core::event::Event>,
}

fn dyn_ctx(ctx: &TestCtx) -> Arc<dyn GitCtx> {
    Arc::new(ctx.clone())
}

impl GitCtx for TestCtx {
    fn store(&self) -> &GitStore {
        &self.store
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<otto_core::event::Event> {
        &self.events
    }
}

async fn mem_pool() -> DbPool {
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    pool.into()
}

async fn seed_user(pool: &DbPool, username: &str) -> Id {
    let uid = new_id();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, ?, ?, 0, ?)",
    )
    .bind(&uid)
    .bind(username)
    .bind("hash")
    .bind(username)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    uid
}

async fn seed_workspace(pool: &DbPool) -> Id {
    let wid = new_id();
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, ?, ?, ?)")
        .bind(&wid)
        .bind("ws")
        .bind("/tmp")
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    wid
}

fn auth(id: &Id, is_root: bool) -> AuthUser {
    AuthUser(User {
        id: id.clone(),
        username: id.clone(),
        display_name: id.clone(),
        is_root,
        disabled: false,
        created_at: Utc::now(),
    })
}

#[tokio::test]
async fn worktree_unknown_force_route_preserves_checkout_and_registration() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let canonical = dir.path().canonicalize().unwrap();
    let root = canonical.join("repo");
    let linked = canonical.join("linked");
    std::fs::create_dir(&root).unwrap();
    let git = |args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "fixture",
    ]);
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        linked.to_str().unwrap(),
    ]);
    // Keep a registered, non-prunable checkout whose status command fails.
    let gitdir = std::fs::read_to_string(linked.join(".git")).unwrap();
    let gitdir = std::path::Path::new(gitdir.trim().strip_prefix("gitdir: ").unwrap());
    std::fs::write(gitdir.join("index"), b"invalid fixture index").unwrap();
    std::fs::write(linked.join("keep.txt"), b"must survive").unwrap();
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "fixture".into(),
            path: root.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let error = repo_worktree_remove(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id),
        Json(WorktreeRemoveReq {
            path: linked.to_string_lossy().into_owned(),
            force: Some(true),
        }),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&error.0, Error::Conflict(message) if message.contains("unknown")),
        "{:?}",
        error.0
    );
    assert_eq!(error.into_response().status(), StatusCode::CONFLICT);
    assert_eq!(
        std::fs::read(linked.join("keep.txt")).unwrap(),
        b"must survive"
    );
    assert!(git(&["worktree", "list", "--porcelain"]).contains(linked.to_str().unwrap()));
}

/// A repo bound to user A's git account may have its credential *used* only by
/// A or root; a different workspace member is forbidden even though AllowAll
/// passes the workspace role-check. An unbound repo yields `None` (no leak).
#[tokio::test]
async fn repo_credential_use_is_owner_or_root_only() {
    let pool = mem_pool().await;
    let owner = seed_user(&pool, "owner").await;
    let other = seed_user(&pool, "other").await;
    let root = seed_user(&pool, "root").await;
    let ws = seed_workspace(&pool).await;

    let store = GitStore::new(pool.clone());
    let account = store
        .create_account(NewGitAccount {
            user_id: owner.clone(),
            provider: GitProviderKind::Github,
            label: "gh".into(),
            username: "octocat".into(),
            token_ref: "gitacct-1".into(),
            api_base_url: None,
            namespace: None,
            token_expires_at: None,
        })
        .await
        .unwrap();

    let bound_repo = store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "bound".into(),
            path: "/tmp/bound".into(),
            remote_url: Some("https://github.com/o/bound.git".into()),
            provider: Some(GitProviderKind::Github),
            git_account_id: Some(account.id.clone()),
        })
        .await
        .unwrap();

    let ctx = TestCtx {
        store: store.clone(),
        workspaces: WorkspacesRepo::new(pool.clone()),
        secrets: Arc::new(FixedSecret),
        roles: Arc::new(AllowAll),
        events: tokio::sync::broadcast::channel(8).0,
    };

    // Owner ✅
    assert!(
        authorized_repo_account(&ctx, &auth(&owner, false), &bound_repo)
            .await
            .unwrap()
            .is_some()
    );
    // Root ✅
    assert!(
        authorized_repo_account(&ctx, &auth(&root, true), &bound_repo)
            .await
            .unwrap()
            .is_some()
    );
    // Non-owner ⛔ — Forbidden, even with AllowAll roles.
    let err = authorized_repo_account(&ctx, &auth(&other, false), &bound_repo)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Forbidden(_)), "got {err:?}");

    // The token resolver enforces the same: owner gets a token, other is
    // forbidden (not silently `None`).
    assert!(optional_token(&ctx, &auth(&owner, false), &bound_repo)
        .await
        .unwrap()
        .is_some());
    assert!(matches!(
        optional_token(&ctx, &auth(&other, false), &bound_repo)
            .await
            .unwrap_err(),
        Error::Forbidden(_)
    ));

    // An unbound repo carries no credential → None for anyone (no leak path).
    let unbound = store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "unbound".into(),
            path: "/tmp/unbound".into(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    assert!(
        authorized_repo_account(&ctx, &auth(&other, false), &unbound)
            .await
            .unwrap()
            .is_none()
    );
    assert!(optional_token(&ctx, &auth(&other, false), &unbound)
        .await
        .unwrap()
        .is_none());
}

/// `git init` a throwaway repo under the temp dir and return its path.
async fn init_git_repo() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("otto-git-test-{}", new_id()));
    tokio::fs::create_dir_all(&dir).await.unwrap();
    let ok = otto_git_cmd::test_git()
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .expect("spawn git init")
        .success();
    assert!(ok, "git init failed");
    dir
}

fn reg_req(path: &str) -> AddRepoReq {
    AddRepoReq {
        path: Some(path.to_string()),
        clone_url: None,
        name: None,
        git_account_id: None,
        clone_dir: None,
    }
}

/// Re-registering the same local path (or any subdirectory of the repo) must
/// return the EXISTING repo rather than minting a duplicate row — otherwise
/// the Git page opens a second, identical tab for the same repository.
#[tokio::test]
async fn register_repo_is_idempotent_by_path() {
    let pool = mem_pool().await;
    let user = seed_user(&pool, "u").await;
    let ws = seed_workspace(&pool).await;
    let store = GitStore::new(pool.clone());
    let ctx = TestCtx {
        store: store.clone(),
        workspaces: WorkspacesRepo::new(pool.clone()),
        secrets: Arc::new(FixedSecret),
        roles: Arc::new(AllowAll),
        events: tokio::sync::broadcast::channel(8).0,
    };

    let dir = init_git_repo().await;
    let path = dir.to_string_lossy().into_owned();

    let first = register_repo(&ctx, &auth(&user, false), &ws, &path, &reg_req(&path))
        .await
        .unwrap();
    let second = register_repo(&ctx, &auth(&user, false), &ws, &path, &reg_req(&path))
        .await
        .unwrap();
    assert_eq!(
        first.id, second.id,
        "re-registering the same path must return the same repo"
    );

    // A subdirectory resolves to the same work-tree root → same repo, no dup.
    let sub = dir.join("nested");
    tokio::fs::create_dir_all(&sub).await.unwrap();
    let subpath = sub.to_string_lossy().into_owned();
    let third = register_repo(&ctx, &auth(&user, false), &ws, &subpath, &reg_req(&subpath))
        .await
        .unwrap();
    assert_eq!(
        first.id, third.id,
        "registering a subdirectory must dedup to the repo root"
    );

    // Exactly one row persisted.
    let repos = store.list_repos(&ws).await.unwrap();
    assert_eq!(repos.len(), 1, "expected one repo row, got {}", repos.len());

    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// Build a ctx over a fresh in-memory pool, plus a user and a workspace.
async fn fixture() -> (DbPool, TestCtx, Id, Id) {
    let pool = mem_pool().await;
    let user = seed_user(&pool, "u").await;
    let ws = seed_workspace(&pool).await;
    let ctx = TestCtx {
        store: GitStore::new(pool.clone()),
        workspaces: WorkspacesRepo::new(pool.clone()),
        secrets: Arc::new(FixedSecret),
        roles: Arc::new(AllowAll),
        events: tokio::sync::broadcast::channel(8).0,
    };
    (pool, ctx, user, ws)
}

async fn seed_account(
    ctx: &TestCtx,
    user: &Id,
    provider: GitProviderKind,
    label: &str,
) -> GitAccount {
    ctx.store
        .create_account(NewGitAccount {
            user_id: user.clone(),
            provider,
            label: label.into(),
            username: "who".into(),
            token_ref: format!("gitacct-{label}"),
            api_base_url: None,
            namespace: None,
            token_expires_at: None,
        })
        .await
        .unwrap()
}

/// A split Git/API mapping is a deliberate existing binding. Refreshing its
/// origin must retain that mapping only while the forge identity is unchanged.
#[tokio::test]
async fn credential_binding_preserves_split_hosts_but_rejects_changed_forge() {
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };
    let (_pool, ctx, user, ws) = fixture().await;
    let old_api = MockServer::start().await;
    let account = ctx
        .store
        .create_account(NewGitAccount {
            user_id: user.clone(),
            provider: GitProviderKind::Gitlab,
            label: "split".into(),
            username: "who".into(),
            token_ref: "split-token".into(),
            api_base_url: Some(old_api.uri()),
            namespace: None,
            token_expires_at: None,
        })
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .current_dir(dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "ssh://git@gitlab.ssh.example/team/app.git",
    ]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "split".into(),
            path: dir.path().to_string_lossy().into_owned(),
            remote_url: Some("ssh://git@gitlab.ssh.example/team/app.git".into()),
            provider: Some(GitProviderKind::Gitlab),
            git_account_id: Some(account.id.clone()),
        })
        .await
        .unwrap();
    Mock::given(method("PUT"))
        .and(path("/api/v4/projects/team%2Fapp/merge_requests/7"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&old_api)
        .await;
    let (provider, remote) = provider_ctx(&ctx, &auth(&user, false), &repo)
        .await
        .unwrap();
    provider
        .update_pr(
            &remote,
            7,
            &UpdatePrReq {
                title: Some("valid owner edit".into()),
                description: None,
            },
        )
        .await
        .unwrap();
    // Root must retain the same valid mapping and credential authority.
    assert!(provider_ctx(&ctx, &auth(&user, true), &repo).await.is_ok());
    // Trusted run-engine callers retain an explicit split-host association.
    assert!(bound_provider_ctx(&ctx, &repo).await.is_ok());
    assert_eq!(
        ctx.store.get_repo(&repo.id).await.unwrap().git_account_id,
        Some(account.id)
    );
    let requests_before = old_api.received_requests().await.unwrap().len();

    git(&[
        "remote",
        "set-url",
        "origin",
        "https://gitlab.new.example/team/app.git",
    ]);
    // The autonomous path must refresh the binding too, without any request
    // route first noticing the changed origin on its behalf.
    assert!(bound_provider_ctx(&ctx, &repo).await.is_err());
    assert!(provider_ctx(&ctx, &auth(&user, false), &repo)
        .await
        .is_err());
    // Repeat with the refreshed record: lazy account adoption must not restore
    // the old mapping merely because both servers are GitLab.
    let refreshed = ctx.store.get_repo(&repo.id).await.unwrap();
    assert!(refreshed.git_account_id.is_none());
    assert!(provider_ctx(&ctx, &auth(&user, true), &refreshed)
        .await
        .is_err());
    assert_eq!(
        old_api.received_requests().await.unwrap().len(),
        requests_before,
        "changed forge must make zero calls to the old API"
    );
}

#[tokio::test]
async fn credential_binding_refresh_cannot_restore_a_concurrently_changed_account() {
    let (_pool, ctx, user, ws) = fixture().await;
    let account = seed_account(&ctx, &user, GitProviderKind::Github, "old").await;
    let repo = seed_repo(&ctx, &ws, "race", Some("https://github.com/o/r")).await;
    let old = ctx
        .store
        .set_repo_account(&repo.id, Some(&account.id))
        .await
        .unwrap();
    ctx.store.set_repo_account(&repo.id, None).await.unwrap();
    assert!(matches!(
        ctx.store
            .refresh_repo_binding(
                &old,
                Some("https://github.com/o/new"),
                Some(GitProviderKind::Github),
                true
            )
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(ctx
        .store
        .get_repo(&repo.id)
        .await
        .unwrap()
        .git_account_id
        .is_none());
}

async fn seed_repo(ctx: &TestCtx, ws: &Id, name: &str, remote: Option<&str>) -> Repo {
    ctx.store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: name.into(),
            path: format!("/tmp/{name}"),
            remote_url: remote.map(str::to_string),
            provider: remote.and_then(detect).map(|(k, _)| k),
            git_account_id: None,
        })
        .await
        .unwrap()
}

/// `provider_ctx`'s Ok side holds a `dyn GitProvider` (not Debug), so error
/// cases can't use `unwrap_err`.
async fn expect_provider_err(ctx: &TestCtx, user: &Id, repo: &Repo) -> Error {
    match provider_ctx(ctx, &auth(user, false), repo).await {
        Ok(_) => panic!("expected provider_ctx to fail for an unbound repo"),
        Err(e) => e,
    }
}

/// The regression this whole path exists for: a repo registered BEFORE its
/// hosting account existed is unbound forever, and every provider call dies
/// with "repo has no git account". With exactly one candidate account the
/// repo adopts it on first use — and the binding is PERSISTED, so the other
/// call sites that read `git_account_id` directly (push tokens, run engine)
/// are healed too, not just this request.
#[tokio::test]
async fn unbound_repo_adopts_the_only_matching_account() {
    let (_pool, ctx, user, ws) = fixture().await;
    let repo = seed_repo(&ctx, &ws, "late", Some("https://github.com/o/late.git")).await;
    let account = seed_account(&ctx, &user, GitProviderKind::Github, "gh").await;

    provider_ctx(&ctx, &auth(&user, false), &repo)
        .await
        .unwrap();

    let stored = ctx.store.get_repo(&repo.id).await.unwrap();
    assert_eq!(
        stored.git_account_id.as_ref(),
        Some(&account.id),
        "the adopted account must be written back to the repo row"
    );
}

/// Grants Viewer and nothing above it.
struct ViewerOnly;
impl RoleChecker for ViewerOnly {
    fn check<'a>(
        &'a self,
        _u: &'a User,
        _w: &'a Id,
        m: WorkspaceRole,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            match m {
                WorkspaceRole::Viewer => Ok(()),
                _ => Err(Error::Forbidden("viewer".into())),
            }
        })
    }
}

/// A Viewer opening the PR tab may USE their own only account for that
/// request, but must not bind the shared repo to it (binding is Editor-
/// only, #36b — and once bound every push needs the binder's token).
#[tokio::test]
async fn viewer_adoption_is_per_request_and_never_persisted() {
    let (_pool, mut ctx, user, ws) = fixture().await;
    ctx.roles = Arc::new(ViewerOnly);
    let repo = seed_repo(&ctx, &ws, "seen", Some("https://github.com/o/seen.git")).await;
    seed_account(&ctx, &user, GitProviderKind::Github, "gh").await;

    provider_ctx(&ctx, &auth(&user, false), &repo)
        .await
        .unwrap();

    let stored = ctx.store.get_repo(&repo.id).await.unwrap();
    assert_eq!(
        stored.git_account_id, None,
        "a viewer must not bind the repo"
    );
}

/// The reviewer-typeahead cache must not let a non-owner read the list the
/// owner's credential fetched: S4 runs before the cache, every call.
#[tokio::test]
async fn collaborators_cache_hit_still_enforces_s4() {
    let (pool, ctx, owner, ws) = fixture().await;
    let other = seed_user(&pool, "other").await;
    let account = seed_account(&ctx, &owner, GitProviderKind::Github, "gh").await;
    let repo = seed_repo(&ctx, &ws, "collab", Some("https://github.com/o/collab.git")).await;
    ctx.store
        .set_repo_account(&repo.id, Some(&account.id))
        .await
        .unwrap();
    collaborators_cache().lock().unwrap().insert(
        collaborators_key(&repo.id, &account.id),
        (std::time::Instant::now(), Vec::new()),
    );

    // Owner: served from the cache (no provider call in a unit test).
    let ok = repo_collaborators(
        State(dyn_ctx(&ctx)),
        Extension(auth(&owner, false)),
        Path(repo.id.clone()),
        Query(CollaboratorsQuery { q: None }),
    )
    .await;
    assert!(ok.is_ok());
    // Non-owner: refused even though the slot is warm.
    let denied = repo_collaborators(
        State(dyn_ctx(&ctx)),
        Extension(auth(&other, false)),
        Path(repo.id.clone()),
        Query(CollaboratorsQuery { q: None }),
    )
    .await;
    assert!(denied.is_err(), "a cache hit must not bypass S4");
}

/// Two accounts on one provider is a real choice, not a coin flip: the call
/// fails with an actionable message and the repo stays unbound.
#[tokio::test]
async fn ambiguous_provider_accounts_are_never_guessed() {
    let (_pool, ctx, user, ws) = fixture().await;
    let repo = seed_repo(&ctx, &ws, "two", Some("https://github.com/o/two.git")).await;
    seed_account(&ctx, &user, GitProviderKind::Github, "work").await;
    seed_account(&ctx, &user, GitProviderKind::Github, "personal").await;

    let err = expect_provider_err(&ctx, &user, &repo).await;
    assert!(
        matches!(&err, Error::Invalid(m) if m.contains("link a github account")),
        "expected an actionable link hint, got {err:?}"
    );
    assert!(ctx
        .store
        .get_repo(&repo.id)
        .await
        .unwrap()
        .git_account_id
        .is_none());
}

/// Another user's account is not a candidate — adoption only ever reaches
/// for the caller's OWN credential (S4).
#[tokio::test]
async fn adoption_ignores_other_users_accounts() {
    let (pool, ctx, user, ws) = fixture().await;
    let stranger = seed_user(&pool, "stranger").await;
    let repo = seed_repo(&ctx, &ws, "theirs", Some("https://github.com/o/theirs.git")).await;
    seed_account(&ctx, &stranger, GitProviderKind::Github, "not-mine").await;

    let err = expect_provider_err(&ctx, &user, &repo).await;
    assert!(matches!(err, Error::Invalid(_)), "got {err:?}");
    assert!(ctx
        .store
        .get_repo(&repo.id)
        .await
        .unwrap()
        .git_account_id
        .is_none());
}

/// `PATCH /repos/{id}` binds explicitly (the multi-account escape hatch) and
/// unbinds on `null`.
#[tokio::test]
async fn patch_repo_binds_and_unbinds_the_account() {
    let (_pool, ctx, user, ws) = fixture().await;
    let repo = seed_repo(&ctx, &ws, "pick", Some("https://github.com/o/pick.git")).await;
    seed_account(&ctx, &user, GitProviderKind::Github, "work").await;
    let chosen = seed_account(&ctx, &user, GitProviderKind::Github, "personal").await;

    let bound = update_repo(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(UpdateRepoReq {
            git_account_id: Some(chosen.id.clone()),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(bound.git_account_id.as_ref(), Some(&chosen.id));

    let cleared = update_repo(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(UpdateRepoReq::default()),
    )
    .await
    .unwrap()
    .0;
    assert!(cleared.git_account_id.is_none(), "null must unbind");
}

/// A bitbucket token can't drive a github remote — binding one is rejected
/// rather than stored to fail later at request time.
#[tokio::test]
async fn patch_repo_rejects_provider_mismatch() {
    let (_pool, ctx, user, ws) = fixture().await;
    let repo = seed_repo(&ctx, &ws, "gh", Some("https://github.com/o/gh.git")).await;
    let bb = seed_account(&ctx, &user, GitProviderKind::Bitbucket, "bb").await;

    let err = update_repo(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(UpdateRepoReq {
            git_account_id: Some(bb.id),
        }),
    )
    .await
    .unwrap_err()
    .0;
    assert!(
        matches!(&err, Error::Invalid(m) if m.contains("github") && m.contains("bitbucket")),
        "got {err:?}"
    );
}

/// Binding someone else's credential to a repo would let the caller push
/// through it later — Forbidden, even with AllowAll workspace roles (S4).
#[tokio::test]
async fn patch_repo_refuses_a_foreign_account() {
    let (pool, ctx, user, ws) = fixture().await;
    let stranger = seed_user(&pool, "stranger").await;
    let repo = seed_repo(&ctx, &ws, "gh2", Some("https://github.com/o/gh2.git")).await;
    let theirs = seed_account(&ctx, &stranger, GitProviderKind::Github, "theirs").await;

    let err = update_repo(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(UpdateRepoReq {
            git_account_id: Some(theirs.id),
        }),
    )
    .await
    .unwrap_err()
    .0;
    assert!(matches!(err, Error::Forbidden(_)), "got {err:?}");
}

/// A bulk import whose `git remote get-url` spawn failed records the repo as
/// remote-less (the helper folds errors into `None`), which used to dead-end
/// every provider call with "repo has no git provider" — and with no
/// provider the UI won't even offer an account picker. Provider calls
/// re-read the remote from disk, so the row heals itself on first use.
#[tokio::test]
async fn provider_ctx_recovers_a_remote_that_was_never_recorded() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let ok = otto_git_cmd::test_git()
        .args(["remote", "add", "origin", "https://github.com/o/real.git"])
        .current_dir(&dir)
        .status()
        .expect("spawn git remote add")
        .success();
    assert!(ok, "git remote add failed");

    // The row as a failed bulk import left it: real checkout, no remote.
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "bulk".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    seed_account(&ctx, &user, GitProviderKind::Github, "gh").await;

    provider_ctx(&ctx, &auth(&user, false), &repo)
        .await
        .unwrap();

    let stored = ctx.store.get_repo(&repo.id).await.unwrap();
    assert_eq!(stored.provider, Some(GitProviderKind::Github));
    assert_eq!(
        stored.remote_url.as_deref(),
        Some("https://github.com/o/real.git")
    );
    assert!(
        stored.git_account_id.is_some(),
        "recovering the remote must also let the account adopt"
    );

    let _ = tokio::fs::remove_dir_all(&dir).await;
}

#[tokio::test]
async fn provider_ctx_tracks_changed_and_removed_origin() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let git = LocalGit::new(&dir);
    git.remote_op(
        crate::ops::RemoteOp::Add,
        "origin",
        Some("https://github.com/o/old.git"),
    )
    .await
    .unwrap();
    let account = seed_account(&ctx, &user, GitProviderKind::Github, "gh").await;
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "remote-identity".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: Some("https://github.com/o/old.git".into()),
            provider: Some(GitProviderKind::Github),
            git_account_id: Some(account.id),
        })
        .await
        .unwrap();
    // External CLI edits are not mediated by a server route.
    git.remote_op(
        crate::ops::RemoteOp::SetUrl,
        "origin",
        Some("https://github.com/o/new.git"),
    )
    .await
    .unwrap();
    let (_, remote) = provider_ctx(&ctx, &auth(&user, false), &repo)
        .await
        .unwrap();
    assert_eq!(remote.repo, "new");
    assert_eq!(
        ctx.store
            .get_repo(&repo.id)
            .await
            .unwrap()
            .remote_url
            .as_deref(),
        Some("https://github.com/o/new.git")
    );
    git.remote_op(
        crate::ops::RemoteOp::SetUrl,
        "origin",
        Some("https://gitlab.com/o/new.git"),
    )
    .await
    .unwrap();
    // The previous call changed the persisted origin. A caller retaining that
    // old snapshot must retry; it cannot overwrite a newer account binding.
    assert!(matches!(
        provider_ctx(&ctx, &auth(&user, false), &repo).await,
        Err(Error::Conflict(_))
    ));
    let repo = ctx.store.get_repo(&repo.id).await.unwrap();
    assert!(
        matches!(
            provider_ctx(&ctx, &auth(&user, false), &repo).await,
            Err(Error::Invalid(_))
        ),
        "old GitHub account cannot serve the new GitLab origin"
    );
    git.remote_op(crate::ops::RemoteOp::Remove, "origin", None)
        .await
        .unwrap();
    let repo = ctx.store.get_repo(&repo.id).await.unwrap();
    assert!(matches!(
        provider_ctx(&ctx, &auth(&user, false), &repo).await,
        Err(Error::Invalid(_))
    ));
    assert!(ctx
        .store
        .get_repo(&repo.id)
        .await
        .unwrap()
        .remote_url
        .is_none());
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

#[tokio::test]
async fn remote_edit_route_persists_origin_and_force_requires_a_target() {
    use tower::ServiceExt;
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "remote-edit".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let app = crate::ops::router()
        .layer(Extension(auth(&user, false)))
        .with_state(dyn_ctx(&ctx));
    let request = axum::http::Request::builder()
        .method("POST")
        .uri(format!("/repos/{}/remotes", repo.id))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(
            r#"{"op":"add","name":"origin","url":"https://github.com/o/new.git"}"#,
        ))
        .unwrap();
    assert_eq!(app.oneshot(request).await.unwrap().status(), StatusCode::OK);
    let stored = ctx.store.get_repo(&repo.id).await.unwrap();
    assert_eq!(
        stored.remote_url.as_deref(),
        Some("https://github.com/o/new.git")
    );
    // No outbound call: an unbound force request must fail before Git runs.
    let error = repo_push(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id),
        Some(Json(PushReq {
            force_with_lease: true,
            ..Default::default()
        })),
    )
    .await
    .unwrap_err();
    assert!(matches!(&error.0, Error::Conflict(message) if message.contains("captured target")));
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// The client's auto-fetch never queues behind a push (perf G6): while the
/// repo's network leg is held it returns the status at once, without fetching.
#[tokio::test]
async fn background_fetch_skips_while_a_push_holds_the_remote_leg() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "bg-fetch".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let lock = remote_lock(&repo.id);
    let _held = lock.lock().await;
    let fetched = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        repo_fetch(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Query(FetchQuery { background: true }),
        ),
    )
    .await
    .expect("a background fetch must not wait for the push");
    // G-074: a skip is 204, not a status that reads as a finished fetch.
    assert_eq!(fetched.unwrap().status(), StatusCode::NO_CONTENT);
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// Opening a repository reads ONE overview (perf G6): the status, the refs and
/// the side lists that used to be five requests, shaped as each route's own.
#[tokio::test]
async fn overview_bundles_status_refs_and_side_lists() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    tokio::fs::write(dir.join("dirty.txt"), "x\n")
        .await
        .unwrap();
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "overview".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let Json(resp) = repo_overview(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id),
    )
    .await
    .unwrap();
    let body = serde_json::to_value(resp).unwrap();
    assert!(
        body["status"]["changes"]
            .as_array()
            .is_some_and(|c| !c.is_empty()),
        "{body}"
    );
    assert!(body["refs"]["local"].is_array(), "{body}");
    for list in ["stashes", "worktrees", "submodules"] {
        assert!(body[list].is_array(), "{list}: {body}");
    }
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// A side list that can't be read says so (null), unlike "none" ([]), so
/// the client re-reads it on its own route (contract #37a).
#[tokio::test]
async fn overview_says_null_for_a_side_list_it_could_not_read() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    // A stash ref naming an object that does not exist: `git stash list` fails.
    tokio::fs::write(dir.join(".git/refs/stash"), format!("{}\n", "1".repeat(40)))
        .await
        .unwrap();
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "overview-broken-stash".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let Json(resp) = repo_overview(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id),
    )
    .await
    .unwrap();
    let body = serde_json::to_value(resp).unwrap();
    assert!(
        body["stashes"].is_null(),
        "a failed read is not \"no stashes\": {body}"
    );
    assert!(body["worktrees"].is_array(), "{body}");
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// A repo registered before its `origin` existed has no provider to bind
/// against. PATCH re-reads the remote from disk first, so adding the remote
/// later is enough — no unregister/re-add dance.
#[tokio::test]
async fn patch_repo_picks_up_a_remote_added_after_registration() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let path = dir.to_string_lossy().into_owned();
    let repo = register_repo(&ctx, &auth(&user, false), &ws, &path, &reg_req(&path))
        .await
        .unwrap();
    assert!(repo.provider.is_none(), "fixture starts with no remote");
    let account = seed_account(&ctx, &user, GitProviderKind::Github, "gh").await;

    // Binding is refused while the repo has nothing to talk to…
    let err = update_repo(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(UpdateRepoReq {
            git_account_id: Some(account.id.clone()),
        }),
    )
    .await
    .unwrap_err()
    .0;
    assert!(
        matches!(&err, Error::Invalid(m) if m.contains("no supported remote")),
        "got {err:?}"
    );

    // …and works once `origin` exists, without re-registering the repo.
    let ok = otto_git_cmd::test_git()
        .args(["remote", "add", "origin", "https://github.com/o/later.git"])
        .current_dir(&dir)
        .status()
        .expect("spawn git remote add")
        .success();
    assert!(ok, "git remote add failed");

    let bound = update_repo(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(UpdateRepoReq {
            git_account_id: Some(account.id.clone()),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(bound.provider, Some(GitProviderKind::Github));
    assert_eq!(
        bound.remote_url.as_deref(),
        Some("https://github.com/o/later.git")
    );
    assert_eq!(bound.git_account_id.as_ref(), Some(&account.id));

    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// R0: the switch endpoint NEVER pulls — `auto_stash` only clears a dirty
/// tree around it. A repo with a second branch and an uncommitted change
/// lands on that branch with the change restored, and no stash left over.
#[tokio::test]
async fn checkout_handler_honours_auto_stash() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        let ok = otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    sh(&["config", "user.email", "otto@test.local"]);
    sh(&["config", "user.name", "Otto Test"]);
    sh(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "shared\n").unwrap();
    std::fs::write(dir.join("b.txt"), "base\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "init"]);
    sh(&["checkout", "-q", "-b", "develop"]);
    std::fs::write(dir.join("b.txt"), "develop\n").unwrap();
    sh(&["commit", "-q", "-am", "develop edits b"]);
    sh(&["checkout", "-q", "-"]);
    // Uncommitted work the user must not lose across the switch.
    std::fs::write(dir.join("a.txt"), "work in progress\n").unwrap();

    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "switch".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();

    let st = repo_checkout(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(CheckoutReq {
            branch: "develop".into(),
            create: false,
            auto_stash: true,
        }),
    )
    .await
    .unwrap()
    .0;

    assert_eq!(st.branch, "develop");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "work in progress\n",
        "the stashed change is restored on the new branch"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "develop\n",
        "the switch actually happened"
    );
    assert_eq!(
        LocalGit::new(&dir).stash_list().await.unwrap().len(),
        1,
        "a successful restore retains its recovery backup"
    );
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-029: a request dropped between "stash" and "restore" (a slow
/// post-checkout hook) still ends with the user's change back in the tree.
#[tokio::test]
async fn dropped_auto_stash_checkout_still_restores_the_work() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        let ok = otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    sh(&["config", "user.email", "otto@test.local"]);
    sh(&["config", "user.name", "Otto Test"]);
    sh(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "shared\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "init"]);
    sh(&["branch", "develop"]);
    let hook = dir.join(".git/hooks/post-checkout");
    std::fs::write(&hook, "#!/bin/sh\nsleep 1\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("a.txt"), "work in progress\n").unwrap();
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "drop".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();

    let call = repo_checkout(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(CheckoutReq {
            branch: "develop".into(),
            create: false,
            auto_stash: true,
        }),
    );
    let dropped = tokio::time::timeout(std::time::Duration::from_millis(500), call).await;
    assert!(dropped.is_err(), "the request must be dropped mid-way");
    let mut restored = false;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if std::fs::read_to_string(dir.join("a.txt")).unwrap() == "work in progress\n" {
            restored = true;
            break;
        }
    }
    assert!(restored, "the stashed change is back in the tree");
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-020: cherry-pick and revert refuse a HEAD that moved since the person
/// looked (409, nothing changed) and run when it did not.
#[tokio::test]
async fn cherry_pick_and_revert_refuse_a_moved_head() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    sh(&["config", "user.email", "otto@test.local"]);
    sh(&["config", "user.name", "Otto Test"]);
    sh(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "init"]);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "second"]);
    let target = sh(&["rev-parse", "HEAD"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "moved-head".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let revert = |head: &str| {
        repo_revert(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Json(RevertReq {
                sha: target.clone(),
                expected_head: Some(head.to_string()),
                mainline: None,
            }),
        )
    };
    let stale = sh(&["rev-parse", "HEAD~1"]);
    let err = format!("{:?}", revert(&stale).await.unwrap_err());
    assert!(err.contains("HEAD moved"), "{err}");
    assert_eq!(sh(&["rev-parse", "HEAD"]), target, "nothing changed");
    let _ = revert(&target).await.unwrap();
    assert_ne!(sh(&["rev-parse", "HEAD"]), target);
    let err = repo_cherry_pick(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(CherryPickReq {
            sha: target.clone(),
            expected_head: Some(target.clone()),
            mainline: None,
        }),
    )
    .await
    .unwrap_err();
    assert!(format!("{err:?}").contains("HEAD moved"));
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-007: a commit whose staged changes hold a potential secret is a 409
/// naming path:line (never the value); "Commit anyway" commits.
#[tokio::test]
async fn commit_route_refuses_a_staged_secret_until_allowed() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    sh(&["config", "user.email", "otto@test.local"]);
    sh(&["config", "user.name", "Otto Test"]);
    sh(&["config", "commit.gpgsign", "false"]);
    sh(&["config", "diff.mnemonicPrefix", "true"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "init"]);
    let key = format!("AKIA{}", "Z".repeat(16));
    std::fs::write(
        dir.join("aws.env.txt"),
        format!("x\naws_access_key_id = {key}\n"),
    )
    .unwrap();
    sh(&["add", "-A"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "secret-commit".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let commit = |allow: bool| {
        repo_commit(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Json(CommitReq {
                message: "add config".into(),
                amend: false,
                sign: None,
                allow_secrets: allow,
            }),
        )
    };
    let msg = format!("{:?}", commit(false).await.unwrap_err());
    assert!(
        msg.contains("commit refused") && msg.contains("aws.env.txt:2"),
        "{msg}"
    );
    assert!(!msg.contains(&key));
    assert_eq!(
        sh(&["rev-list", "--count", "HEAD"]),
        "1",
        "nothing committed"
    );
    let _ = commit(true).await.unwrap();
    assert_eq!(sh(&["rev-list", "--count", "HEAD"]), "2");
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-009: the push route refuses a potential secret in the outgoing commits
/// unless the person acknowledged the safety check; nothing reaches the remote.
#[tokio::test]
async fn push_route_refuses_a_secret_without_the_acknowledgement() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let remote = dir.with_extension("remote.git");
    let sh = |cwd: &std::path::Path, args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    sh(&dir, &["config", "user.email", "otto@test.local"]);
    sh(&dir, &["config", "user.name", "Otto Test"]);
    sh(&dir, &["config", "commit.gpgsign", "false"]);
    sh(&dir, &["checkout", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    sh(&dir, &["add", "-A"]);
    sh(&dir, &["commit", "-q", "-m", "init"]);
    sh(
        dir.parent().unwrap(),
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    sh(&dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    sh(&dir, &["push", "-q", "-u", "origin", "main"]);
    let before = sh(&remote, &["rev-parse", "main"]);
    let tok = format!("ghp_{}", "Q".repeat(36));
    std::fs::write(dir.join("cfg.txt"), format!("token={tok}\n")).unwrap();
    sh(&dir, &["add", "-A"]);
    sh(&dir, &["commit", "-q", "-m", "leak"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "secret-push".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let push = |ack: bool| {
        repo_push(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Some(Json(PushReq {
                preflight_ack: ack,
                ..Default::default()
            })),
        )
    };
    let err = push(false).await.unwrap_err();
    let msg = format!("{err:?}");
    assert!(
        msg.contains("push refused") && msg.contains("cfg.txt:1"),
        "{msg}"
    );
    assert!(!msg.contains(&tok));
    assert_eq!(
        sh(&remote, &["rev-parse", "main"]),
        before,
        "nothing was pushed"
    );
    let _ = push(true).await.unwrap();
    assert_eq!(
        sh(&remote, &["rev-parse", "main"]),
        sh(&dir, &["rev-parse", "HEAD"])
    );
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let _ = tokio::fs::remove_dir_all(&remote).await;
}

/// R1: a push holds only the network-leg lock. A stage issued while a
/// push is stuck on a slow remote (a `pre-receive` hook that sleeps)
/// returns at once instead of queueing for the whole round-trip; the
/// push still lands and answers with the post-push status.
#[tokio::test]
async fn stage_is_not_blocked_by_a_slow_push() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let remote = dir.with_extension("remote.git");
    let sh = |cwd: &std::path::Path, args: &[&str]| {
        let ok = otto_git_cmd::test_git()
            .args(args)
            .current_dir(cwd)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    sh(&dir, &["config", "user.email", "otto@test.local"]);
    sh(&dir, &["config", "user.name", "Otto Test"]);
    sh(&dir, &["config", "commit.gpgsign", "false"]);
    sh(&dir, &["checkout", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    sh(&dir, &["add", "-A"]);
    sh(&dir, &["commit", "-q", "-m", "init"]);
    sh(
        dir.parent().unwrap(),
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    sh(&dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    sh(&dir, &["push", "-q", "-u", "origin", "main"]);
    // From now on every push parks in the remote until released, after
    // leaving a marker so the test knows the push is in flight.
    let marker = dir.with_extension("pushing");
    let release = dir.with_extension("release");
    let hook = remote.join("hooks/pre-receive");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\ntouch '{}'\nfor _ in $(seq 1 100); do [ -f '{}' ] && exit 0; sleep 0.05; done\n",
            marker.display(),
            release.display(),
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("a.txt"), "b\n").unwrap();
    sh(&dir, &["commit", "-q", "-am", "second"]);
    std::fs::write(dir.join("c.txt"), "new\n").unwrap();

    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "slow-push".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();

    let push = tokio::spawn(repo_push(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        None,
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !marker.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "push never reached the remote"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let t0 = std::time::Instant::now();
    let st = repo_stage(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(StagePathsReq {
            paths: vec!["c.txt".into()],
        }),
    )
    .await
    .unwrap()
    .0;
    let took = t0.elapsed();
    assert!(
        !push.is_finished(),
        "the push should still be parked in the hook"
    );
    assert!(
        took < std::time::Duration::from_secs(1),
        "stage waited {took:?} behind the push"
    );
    assert!(st.changes.iter().any(|c| c.path == "c.txt" && c.staged));

    std::fs::write(&release, b"go").unwrap();
    let after = push.await.unwrap().unwrap().0;
    assert_eq!(after.ahead, 0, "the push landed");
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let _ = tokio::fs::remove_dir_all(&remote).await;
    let _ = std::fs::remove_file(&marker);
    let _ = std::fs::remove_file(&release);
}

/// `/diff` end to end through the handler: summary, the cache (hit on
/// the second identical call, keyed by the RESOLVED commit so a branch
/// name and its sha share an entry), the worktree never memoized, and a
/// per-file rename request.
#[tokio::test]
async fn diff_route_summary_per_file_and_memo() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    sh(&["config", "user.email", "otto@test.local"]);
    sh(&["config", "user.name", "Otto Test"]);
    sh(&["config", "commit.gpgsign", "false"]);
    let body: String = (0..30).map(|i| format!("line {i}\n")).collect();
    std::fs::write(dir.join("old.txt"), &body).unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "init"]);
    std::fs::remove_file(dir.join("old.txt")).unwrap();
    std::fs::write(dir.join("new.txt"), format!("{body}tail\n")).unwrap();
    std::fs::write(dir.join("other.txt"), "x\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "move"]);
    let head = sh(&["rev-parse", "HEAD"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "diffs".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let call = |q: DiffQuery| {
        let (ctx, user, id) = (ctx.clone(), user.clone(), repo.id.clone());
        async move {
            let resp = repo_diff(
                State(dyn_ctx(&ctx)),
                Extension(auth(&user, false)),
                Path(id),
                Query(q),
            )
            .await
            .unwrap();
            let cache = resp.headers()["x-otto-diff-cache"]
                .to_str()
                .unwrap()
                .to_string();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            let d: DiffResp = serde_json::from_slice(&bytes).unwrap();
            (cache, d)
        }
    };
    let q = |target: &str, summary: bool, path: Option<&str>, old: Option<&str>| DiffQuery {
        target: Some(target.to_string()),
        path: path.map(str::to_string),
        old_path: old.map(str::to_string),
        summary: Some(summary),
        full: None,
        ignore_whitespace: None,
    };

    let (c1, s1) = call(q("commit:HEAD", true, None, None)).await;
    assert_eq!(c1, "miss");
    assert_eq!(s1.files.len(), 2);
    assert!(s1
        .files
        .iter()
        .all(|f| f.hunks.is_empty() && f.hunks_omitted == Some(true)));
    let ren = s1.files.iter().find(|f| f.path == "new.txt").unwrap();
    assert_eq!(ren.old_path.as_deref(), Some("old.txt"));
    assert_eq!(ren.status, Some(otto_core::api::FileChangeStatus::Renamed));
    assert_eq!(s1.total_added, Some(2));
    // Same commit by its full id → the same memo entry.
    let (c2, s2) = call(q(&format!("commit:{head}"), true, None, None)).await;
    assert_eq!(c2, "hit");
    assert_eq!(s2.files.len(), s1.files.len());

    // Per-file with old_path: the rename pairs, hunks present.
    let (_, one) = call(q("commit:HEAD", false, Some("new.txt"), Some("old.txt"))).await;
    assert_eq!(one.files.len(), 1);
    assert_eq!(one.files[0].old_path.as_deref(), Some("old.txt"));
    assert_eq!(one.files[0].hunks.len(), 1);
    assert_eq!(one.files[0].hunks_omitted, None);

    // The worktree is never memoized.
    let (c3, _) = call(q("worktree", true, None, None)).await;
    assert_eq!(c3, "off");

    // `ignore_whitespace` reaches git: an indentation-only edit has no hunks.
    std::fs::write(dir.join("other.txt"), "  x\n").unwrap();
    let ws = |on| DiffQuery {
        ignore_whitespace: Some(on),
        ..q("worktree", false, Some("other.txt"), None)
    };
    let hunks = |d: &DiffResp| d.files.iter().map(|f| f.hunks.len()).sum::<usize>();
    assert_eq!(hunks(&call(ws(false)).await.1), 1);
    assert_eq!(hunks(&call(ws(true)).await.1), 0);
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-177: restore one file from an older commit; restoring from the
/// returned backup stash (the toast's Undo) brings the edit back.
#[tokio::test]
async fn restore_file_from_a_commit_and_undo() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    for (k, v) in [
        ("user.email", "otto@test.local"),
        ("user.name", "Otto Test"),
        ("commit.gpgsign", "false"),
    ] {
        sh(&["config", k, v]);
    }
    let file = dir.join("a.txt");
    std::fs::write(&file, "one\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "one"]);
    let first = sh(&["rev-parse", "HEAD"]);
    std::fs::write(&file, "two\n").unwrap();
    sh(&["commit", "-q", "-am", "two"]);
    std::fs::write(&file, "my edit\n").unwrap();
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "restore".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let restore = |rev: Option<String>| {
        let (ctx, user, id) = (ctx.clone(), user.clone(), repo.id.clone());
        async move {
            let req = RestoreFileReq {
                path: "a.txt".into(),
                rev,
            };
            repo_restore_file(
                State(dyn_ctx(&ctx)),
                Extension(auth(&user, false)),
                Path(id),
                Json(req),
            )
            .await
            .unwrap()
            .0
        }
    };
    let st = restore(Some(first)).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");
    let backup = st.backup_stash.expect("the edit is backed up");
    restore(Some(backup)).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "my edit\n");
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// The route that pulled during a switch is GONE, not merely unused by the
/// UI: asserted against the real router so a stray client gets a 404 rather
/// than an unadvertised merge.
#[tokio::test]
async fn checkout_update_route_is_gone() {
    use tower::ServiceExt;
    let (_pool, ctx, _user, _ws) = fixture().await;
    let app = router(Arc::new(ctx));
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/repos/any/checkout-update")
        .header("content-type", "application/json")
        .body(axum::body::Body::from("{}"))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

/// Fetches queued behind a running one reuse its result; a later fetch
/// (or one after a failure) runs again.
#[tokio::test]
async fn concurrent_fetches_of_one_repo_share_a_single_run() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let id: Id = "repo-fetch-single-flight".into();
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    let runs = Arc::new(AtomicUsize::new(0));
    let spawn = |delay: u64| {
        let (id, lock, runs) = (id.clone(), lock.clone(), runs.clone());
        tokio::spawn(async move {
            let (_g, ran) = fetch_coalesced(&id, &lock, || async {
                runs.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                Ok(())
            })
            .await
            .unwrap();
            ran
        })
    };
    let first = spawn(80);
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let joined: Vec<_> = (0..3).map(|_| spawn(0)).collect();
    assert!(first.await.unwrap());
    for j in joined {
        assert!(!j.await.unwrap(), "a waiter must reuse the running fetch");
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // Arriving after it finished: a fresh fetch.
    assert!(spawn(0).await.unwrap());
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    // A failure is never shared with the next caller.
    let err = fetch_coalesced(&id, &lock, || async {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        Err(Error::Internal("offline".into()))
    });
    let (r, after) = tokio::join!(err, async {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        spawn(0).await.unwrap()
    });
    assert!(r.is_err());
    assert!(after);
    forget_repo_locks(&id);
}

/// Process-local secret store that remembers what is stored.
#[derive(Default)]
struct MemSecrets(std::sync::Mutex<HashMap<String, String>>);
impl SecretStore for MemSecrets {
    fn put(&self, k: &str, v: &str) -> Result<()> {
        self.0.lock().unwrap().insert(k.into(), v.into());
        Ok(())
    }
    fn get(&self, k: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(k).cloned())
    }
    fn delete(&self, k: &str) -> Result<()> {
        self.0.lock().unwrap().remove(k);
        Ok(())
    }
}

/// S2-313: a token rotation whose DB update fails keeps the OLD secret
/// (the row still names it) and drops the orphaned new one; a successful
/// rotation deletes the old secret only after the row points at the new.
#[tokio::test]
async fn token_rotation_never_strands_the_row_on_a_deleted_secret() {
    let (pool, mut ctx, user, _ws) = fixture().await;
    let secrets = Arc::new(MemSecrets::default());
    ctx.secrets = secrets.clone();
    let acct = seed_account(&ctx, &user, GitProviderKind::Github, "rot").await;
    secrets.put(&acct.token_ref, "old-token").unwrap();
    let req = || UpdateGitAccountReq {
        label: None,
        username: None,
        namespace: None,
        api_base_url: None,
        token: Some("new-token".into()),
        token_expires_at: None,
    };

    sqlx::query(
        "CREATE TRIGGER fail_acct_update BEFORE UPDATE ON git_accounts \
         BEGIN SELECT RAISE(FAIL, 'db down'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let r = update_account(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(acct.id.clone()),
        Json(req()),
    )
    .await;
    assert!(r.is_err());
    let held = secrets.0.lock().unwrap().clone();
    assert_eq!(
        held.get(&acct.token_ref).map(String::as_str),
        Some("old-token")
    );
    assert_eq!(
        held.len(),
        1,
        "the new secret must not be orphaned: {held:?}"
    );

    sqlx::query("DROP TRIGGER fail_acct_update")
        .execute(&pool)
        .await
        .unwrap();
    let Json(updated) = update_account(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(acct.id.clone()),
        Json(req()),
    )
    .await
    .unwrap();
    assert_ne!(updated.token_ref, acct.token_ref);
    let held = secrets.0.lock().unwrap().clone();
    assert!(!held.contains_key(&acct.token_ref), "old secret removed");
    assert_eq!(
        held.get(&updated.token_ref).map(String::as_str),
        Some("new-token")
    );
}

/// S2-311: `api_base_url` must be an https forge URL — never loopback,
/// link-local / metadata, credentials, a query or a fragment; private
/// ranges (self-hosted GitLab) stay allowed, http only with the opt-out.
#[test]
fn api_base_url_refuses_internal_targets() {
    for ok in [
        "https://gitlab.example.com",
        "https://10.0.0.5/gitlab",
        "https://192.168.1.20:8443",
    ] {
        assert!(api_base_url_shape(ok, false).is_ok(), "{ok}");
    }
    for bad in [
        "http://gitlab.example.com",
        "https://127.0.0.1",
        "https://localhost:7700",
        "https://169.254.169.254/latest",
        "https://[::1]",
        "https://[::ffff:127.0.0.1]",
        "https://0.0.0.0",
        "https://user:pw@gitlab.example.com",
        "https://gitlab.example.com/?x=1",
        "https://gitlab.example.com/#frag",
        "file:///etc/passwd",
        "ftp://gitlab.example.com",
    ] {
        assert!(api_base_url_shape(bad, false).is_err(), "{bad}");
    }
    assert!(api_base_url_shape("http://gitlab.corp", true).is_ok());
    assert!(api_base_url_shape("http://127.0.0.1", true).is_err());
}

fn acct(id: &str, kind: GitProviderKind, ns: Option<&str>) -> GitAccount {
    GitAccount {
        id: id.into(),
        user_id: "u".into(),
        provider: kind,
        label: id.into(),
        username: "me".into(),
        token_ref: format!("tok-{id}"),
        api_base_url: None,
        namespace: ns.map(str::to_string),
        token_expires_at: None,
        created_at: chrono::Utc::now(),
    }
}

#[test]
fn pick_account_never_guesses_between_two_accounts() {
    use GitProviderKind::{Bitbucket, Github, Gitlab};
    let pick = |accts: Vec<GitAccount>, kind, owner| pick_account(accts, kind, owner).map(|a| a.id);
    // The only account for the provider binds, whatever the owner.
    let one = vec![acct("bb", Bitbucket, None), acct("gh", Github, None)];
    assert_eq!(pick(one, Bitbucket, Some("acme")).as_deref(), Some("bb"));
    // Two Bitbucket accounts: the one whose workspace owns the remote.
    let two = || {
        vec![
            acct("old", Bitbucket, Some("other")),
            acct("new", Bitbucket, Some("Acme")),
        ]
    };
    assert_eq!(pick(two(), Bitbucket, Some("acme")).as_deref(), Some("new"));
    // …and no match / no owner / no namespaces → nothing (was: the oldest).
    assert_eq!(pick(two(), Bitbucket, Some("third")), None);
    assert_eq!(pick(two(), Bitbucket, None), None);
    let bare = vec![acct("a", Bitbucket, None), acct("b", Bitbucket, None)];
    assert_eq!(pick(bare, Bitbucket, Some("acme")), None);
    // GitLab nested groups match by prefix; two owners of one remote → none.
    let gl = vec![
        acct("g1", Gitlab, Some("grp")),
        acct("g2", Gitlab, Some("else")),
    ];
    assert_eq!(pick(gl, Gitlab, Some("grp/sub")).as_deref(), Some("g1"));
    // Two tokens of ONE login on the owning namespace → the oldest (first).
    let dup = || {
        vec![
            acct("x", Github, Some("acme")),
            acct("y", Github, Some("acme")),
        ]
    };
    assert_eq!(pick(dup(), Github, Some("acme")).as_deref(), Some("x"));
    // Two different logins owning one remote → none.
    let mut other = dup();
    other[1].username = "someone-else".into();
    assert_eq!(pick(other, Github, Some("acme")), None);
}

/// Bulk branch delete: each item runs independently — a merged branch goes
/// locally AND on origin, an unmerged one comes back `needs_force` (its
/// remote copy untouched), and the checked-out default branch is refused.
#[tokio::test]
async fn bulk_branch_delete_reports_per_branch_outcomes() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let origin = root.join("origin.git");
    let repo_dir = root.join("repo");
    std::fs::create_dir(&repo_dir).unwrap();
    let git = |cwd: &std::path::Path, args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    git(
        &root,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    git(&repo_dir, &["init", "-q", "-b", "main"]);
    for (k, v) in [
        ("user.name", "Fixture"),
        ("user.email", "fixture@example.test"),
        ("commit.gpgsign", "false"),
    ] {
        git(&repo_dir, &["config", k, v]);
    }
    git(&repo_dir, &["commit", "--allow-empty", "-qm", "init"]);
    git(
        &repo_dir,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo_dir, &["branch", "done"]);
    git(&repo_dir, &["push", "-q", "origin", "main", "done"]);
    git(&repo_dir, &["checkout", "-q", "-b", "wip"]);
    git(
        &repo_dir,
        &["commit", "--allow-empty", "-qm", "unmerged work"],
    );
    git(&repo_dir, &["push", "-q", "origin", "wip"]);
    git(&repo_dir, &["checkout", "-q", "main"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "bulk".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let item = |name: &str, remote: Option<&str>, force: bool| BranchDeleteItem {
        name: name.into(),
        local: None,
        remote: remote.map(str::to_string),
        remote_branch: None,
        force: Some(force),
    };
    let call = |items: Vec<BranchDeleteItem>| {
        repo_branches_delete(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Json(BranchesDeleteReq { items }),
        )
    };
    // The remote leg queues behind a fetch / push (the remote lock), not
    // holding the repo lock that stage / commit wait on.
    let remote = remote_lock(&repo.id);
    let held = remote.lock().await;
    let mut first = std::pin::pin!(call(vec![
        item("done", Some("origin"), false),
        item("wip", Some("origin"), false),
        item("main", Some("origin"), false),
    ]));
    let early = tokio::time::timeout(std::time::Duration::from_millis(300), &mut first).await;
    assert!(early.is_err(), "the push ran while a fetch held the remote");
    // Under heavy CI CPU contention the local git check may still be finishing
    // at 300ms; poll up to 3s while driving `first` so we prove `repo_lock` is
    // released before blocking on `remote_lock` (and still fail if held across
    // the network).
    let lock_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if repo_lock(&repo.id).try_lock().is_ok() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < lock_deadline,
            "the repo lock was held across the network"
        );
        let step = tokio::time::timeout(std::time::Duration::from_millis(25), &mut first).await;
        assert!(step.is_err(), "the push ran while a fetch held the remote");
    }
    drop(held);
    let Json(resp) = first.await.unwrap();
    let r = &resp.results;
    assert!(
        r[0].local_deleted && r[0].remote_deleted && r[0].error.is_none(),
        "{:?}",
        r[0]
    );
    assert!(!r[1].local_deleted && r[1].needs_force, "{:?}", r[1]);
    assert!(!r[2].local_deleted && r[2].error.as_deref() == Some("it is the checked-out branch"));
    let remote_heads = git(
        &origin,
        &["for-each-ref", "--format=%(refname)", "refs/heads"],
    );
    assert!(!remote_heads.contains("refs/heads/done") && remote_heads.contains("refs/heads/main"));
    // The unmerged local that stayed keeps its remote copy.
    assert!(remote_heads.contains("refs/heads/wip"), "{remote_heads}");

    let Json(resp) = call(vec![item("wip", None, true)]).await.unwrap();
    assert!(resp.results[0].local_deleted, "{:?}", resp.results[0]);
    assert!(git(&repo_dir, &["branch", "--list", "wip"])
        .trim()
        .is_empty());

    // Review R1-005: a qualified ref never slips past the protected names
    // to the default branch or a tag on the remote.
    git(&repo_dir, &["tag", "v1"]);
    git(&repo_dir, &["push", "-q", "origin", "v1"]);
    let remote_only = |name: &str, rb: Option<&str>| BranchDeleteItem {
        name: name.into(),
        local: Some(false),
        remote: Some("origin".into()),
        remote_branch: rb.map(str::to_string),
        force: None,
    };
    let Json(resp) = call(vec![
        remote_only("refs/heads/main", None),
        remote_only("x", Some("tags/v1")),
        remote_only("heads/main", None),
    ])
    .await
    .unwrap();
    assert!(
        resp.results
            .iter()
            .all(|r| !r.remote_deleted && r.error.is_some()),
        "{:?}",
        resp.results
    );
    let refs = git(&origin, &["for-each-ref", "--format=%(refname)"]);
    assert!(
        refs.contains("refs/heads/main") && refs.contains("refs/tags/v1"),
        "{refs}"
    );
}

#[tokio::test]
async fn pr_detail_fresh_query_bypasses_provider_get_cache() {
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    crate::providers::client::enable_cache_for_tests(&server.uri());

    let mr_json = json!({
        "iid": 101,
        "title": "PR 101",
        "state": "opened",
        "author": { "name": "Omer", "username": "omer" },
        "source_branch": "feature/GRV-5390",
        "target_branch": "release/26.11.08",
        "sha": "abc1234def01",
        "diff_refs": { "head_sha": "abc1234def01" },
        "merge_status": "can_be_merged",
        "updated_at": "2026-11-15T09:00:00Z",
        "web_url": "https://gitlab.ssh.example/acme/app/-/merge_requests/101"
    });

    Mock::given(method("GET"))
        .and(path("/api/v4/projects/acme%2Fapp/merge_requests/101"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mr_json))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(
            "/api/v4/projects/acme%2Fapp/merge_requests/101/approvals",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "approved_by": [] })))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(
            "/api/v4/projects/acme%2Fapp/merge_requests/101/approvals",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "approved_by": [{ "user": { "name": "Itzik", "username": "itzik" } }]
        })))
        .with_priority(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(
            "/api/v4/projects/acme%2Fapp/merge_requests/101/discussions",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(
            "/api/v4/projects/acme%2Fapp/merge_requests/101/pipelines",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/user"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "id": 1, "username": "itzik", "name": "Itzik" })),
        )
        .mount(&server)
        .await;

    let pool = mem_pool().await;
    let user = seed_user(&pool, "itzik").await;
    let ws = seed_workspace(&pool).await;
    let repo_dir = init_git_repo().await;
    LocalGit::new(&repo_dir)
        .remote_op(
            crate::ops::RemoteOp::Add,
            "origin",
            Some("ssh://git@gitlab.ssh.example/acme/app.git"),
        )
        .await
        .unwrap();
    let store = GitStore::new(pool.clone());
    let account = store
        .create_account(NewGitAccount {
            user_id: user.clone(),
            provider: GitProviderKind::Gitlab,
            label: "gl".into(),
            username: "itzik".into(),
            token_ref: "gl-1".into(),
            api_base_url: Some(server.uri()),
            namespace: Some("acme".into()),
            token_expires_at: None,
        })
        .await
        .unwrap();
    let repo = store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "app".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            remote_url: Some("ssh://git@gitlab.ssh.example/acme/app.git".into()),
            provider: Some(GitProviderKind::Gitlab),
            git_account_id: Some(account.id),
        })
        .await
        .unwrap();
    let ctx = TestCtx {
        store,
        workspaces: WorkspacesRepo::new(pool),
        secrets: Arc::new(FixedSecret),
        roles: Arc::new(AllowAll),
        events: tokio::sync::broadcast::channel(8).0,
    };

    let approval_gets = || async {
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| {
                r.method.as_str() == "GET"
                    && r.url.path() == "/api/v4/projects/acme%2Fapp/merge_requests/101/approvals"
            })
            .count()
    };

    let Json(first) = pr_detail(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path((repo.id.clone(), 101)),
        Query(PrDetailQuery { fresh: false }),
    )
    .await
    .unwrap();
    assert!(first.approved_by.is_empty());
    assert_eq!(approval_gets().await, 1);

    // Cached read within TTL still returns the first response without hitting upstream.
    let Json(cached) = pr_detail(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path((repo.id.clone(), 101)),
        Query(PrDetailQuery { fresh: false }),
    )
    .await
    .unwrap();
    assert!(cached.approved_by.is_empty());
    assert_eq!(approval_gets().await, 1);

    // Explicit `fresh=true` invalidates the repo GET cache and observes the approval immediately.
    let Json(refreshed) = pr_detail(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path((repo.id, 101)),
        Query(PrDetailQuery { fresh: true }),
    )
    .await
    .unwrap();
    assert_eq!(refreshed.approved_by, vec!["Itzik"]);
    assert_eq!(approval_gets().await, 2);
    let _ = tokio::fs::remove_dir_all(&repo_dir).await;
}

/// P1-027: a pinned PR diff (`rev` = the head) also reads the PR's head from
/// the forge to pick the memo lifetime. That read ran AFTER the diff, so a
/// cold open paid two forge round trips in series; it now runs beside it.
/// P3-014: the UI's `?summary=true` on a forge with no summary API (GitHub,
/// GitLab) falls back to the whole diff: one head read, one round trip.
#[tokio::test]
async fn pr_diff_reads_the_memo_lifetime_beside_the_diff() {
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let rtt = std::time::Duration::from_millis(300);
    let head = json!({"diff_refs": {"base_sha": "0123456789ab", "head_sha": "abc1234def01"}});
    let mr = |n: u64| format!("/api/v4/projects/acme%2Fapp/merge_requests/{n}");
    for (p, body) in [102, 103].into_iter().flat_map(|n| {
        let changes = (format!("{}/changes", mr(n)), json!({"changes": []}));
        [(mr(n), head.clone()), changes]
    }) {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(body)
                    .set_delay(rtt),
            )
            .mount(&server)
            .await;
    }
    let pool = mem_pool().await;
    let user = seed_user(&pool, "itzik").await;
    let ws = seed_workspace(&pool).await;
    let repo_dir = init_git_repo().await;
    let remote = "ssh://git@gitlab.ssh.example/acme/app.git";
    LocalGit::new(&repo_dir)
        .remote_op(crate::ops::RemoteOp::Add, "origin", Some(remote))
        .await
        .unwrap();
    let store = GitStore::new(pool.clone());
    let account = store
        .create_account(NewGitAccount {
            user_id: user.clone(),
            provider: GitProviderKind::Gitlab,
            label: "gl".into(),
            username: "itzik".into(),
            token_ref: "gl-1".into(),
            api_base_url: Some(server.uri()),
            namespace: Some("acme".into()),
            token_expires_at: None,
        })
        .await
        .unwrap();
    let repo = store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "app".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            remote_url: Some(remote.into()),
            provider: Some(GitProviderKind::Gitlab),
            git_account_id: Some(account.id),
        })
        .await
        .unwrap();
    let ctx = TestCtx {
        store,
        workspaces: WorkspacesRepo::new(pool),
        secrets: Arc::new(FixedSecret),
        roles: Arc::new(AllowAll),
        events: tokio::sync::broadcast::channel(8).0,
    };
    for (number, summary) in [(102, None), (103, Some(true))] {
        let started = std::time::Instant::now();
        let resp = pr_diff(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path((repo.id.clone(), number)),
            Query(PrDiffQuery {
                summary,
                path: None,
                old_path: None,
                full: None,
                rev: Some("abc1234def01".into()),
                ignore_whitespace: false,
            }),
        )
        .await
        .unwrap();
        let took = started.elapsed();
        assert!(resp.status().is_success());
        let reads = server.received_requests().await.unwrap();
        let heads = reads.iter().filter(|r| r.url.path() == mr(number)).count();
        assert_eq!(heads, 1, "PR {number}: the head is read once");
        let slow = 2 * rtt - std::time::Duration::from_millis(50);
        assert!(took < slow, "PR {number}: {took:?}");
    }
    let _ = tokio::fs::remove_dir_all(&repo_dir).await;
}

#[test]
fn clone_repo_name_validation_requires_single_safe_normal_segment() {
    for good in ["otto", "my-repo_1.0", "repo name"] {
        assert!(
            validate_clone_repo_name(good).is_ok(),
            "expected valid repo name: {good:?}"
        );
    }
    for bad in [
        "",
        "   ",
        ".",
        "..",
        "a/b",
        "a\\b",
        "/abs",
        "-flag",
        " -flag",
        "--upload-pack=sh",
        "bad\0name",
        "bad\nname",
        "bad\rname",
        "bad\x1bname",
    ] {
        let err = validate_clone_repo_name(bad).unwrap_err();
        assert!(
            matches!(err, Error::Invalid(_)),
            "expected Invalid for {bad:?}, got {err:?}"
        );
    }
}

#[tokio::test]
async fn clone_into_workspace_rejects_unsafe_names_and_broad_destinations_before_mkdir() {
    let (_pool, ctx, user, ws) = fixture().await;
    let ctx: Arc<dyn GitCtx> = Arc::new(ctx);
    let tmp = tempfile::tempdir().unwrap();
    let uncreated_base = tmp.path().join("should-not-be-created");

    // Explicit hostile req.name values must fail before creating `clone_dir`.
    for bad_name in ["..", ".", "a/b", "a\\b", "-evil", "", "bad\nname"] {
        let req = AddRepoReq {
            path: None,
            clone_url: Some("https://github.com/acme/good.git".into()),
            name: Some(bad_name.into()),
            git_account_id: None,
            clone_dir: Some(uncreated_base.to_string_lossy().into_owned()),
        };
        let err = clone_into_workspace(
            &ctx,
            &auth(&user, false),
            &ws,
            "https://github.com/acme/good.git",
            &req,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, Error::Invalid(_)),
            "name {bad_name:?}: expected Invalid, got {err:?}"
        );
        assert!(
            !uncreated_base.exists(),
            "name {bad_name:?} must not create clone_dir"
        );
    }

    // Derived hostile names from the URL must also be rejected.
    for bad_url in [
        "https://github.com/acme/..",
        "https://github.com/acme/..git",
        "https://github.com/acme/-dash.git",
    ] {
        let req = AddRepoReq {
            path: None,
            clone_url: Some(bad_url.into()),
            name: None,
            git_account_id: None,
            clone_dir: Some(uncreated_base.to_string_lossy().into_owned()),
        };
        let err = clone_into_workspace(&ctx, &auth(&user, false), &ws, bad_url, &req)
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Invalid(_)),
            "url {bad_url:?}: expected Invalid, got {err:?}"
        );
        assert!(
            !uncreated_base.exists(),
            "url {bad_url:?} must not create clone_dir"
        );
    }

    // A broad non-project destination (e.g. `/` + `tmp` -> `/tmp`, or parent traversal to `/tmp`)
    // must be refused before creating directories or cloning.
    for (clone_dir, name) in [
        ("/".to_string(), "tmp"),
        ("/otto-uncreated-parent/..".to_string(), "tmp"),
    ] {
        let req = AddRepoReq {
            path: None,
            clone_url: Some("https://github.com/acme/repo.git".into()),
            name: Some(name.into()),
            git_account_id: None,
            clone_dir: Some(clone_dir),
        };
        let err = clone_into_workspace(
            &ctx,
            &auth(&user, false),
            &ws,
            "https://github.com/acme/repo.git",
            &req,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, Error::Invalid(ref m) if m.contains("broad non-project")),
            "expected broad non-project error, got {err:?}"
        );
    }
    assert!(
        !std::path::Path::new("/otto-uncreated-parent").exists(),
        "broad destination check must run before create_dir_all"
    );
}

#[tokio::test]
async fn detached_git_writes_keep_the_callers_credential_and_root_restrictions() {
    use otto_core::auth::{
        request_credential, with_request_credential, RequestCredential, OUTSIDE_REQUEST,
    };
    use tower::ServiceExt;

    let person = RequestCredential::default();
    let agent = RequestCredential {
        agent: true,
        root_withheld: true,
    };
    for caller in [person, agent, OUTSIDE_REQUEST] {
        let app = Router::new()
            .route(
                "/repos/{id}/worktrees/setup",
                axum::routing::post(move || async move {
                    assert_eq!(request_credential(), caller);
                    StatusCode::NO_CONTENT
                }),
            )
            .layer(axum::middleware::from_fn(invalidate_status_after_write));
        let req = axum::http::Request::post("/repos/test-identity/worktrees/setup")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = with_request_credential(caller, app.oneshot(req))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
}

/// G-050: a write the client abandons still bumps the status generation once
/// its handler finishes, so the memo can't serve the tree from before it.
#[tokio::test]
async fn a_dropped_write_still_bumps_the_status_generation() {
    use tower::ServiceExt;
    let id = "g050-repo";
    let app = Router::new()
        .route(
            "/repos/{id}/slow",
            axum::routing::post(|| async {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }),
        )
        .layer(axum::middleware::from_fn(invalidate_status_after_write));
    let before = crate::status_cache::generation(id);
    let req = axum::http::Request::post(format!("/repos/{id}/slow"))
        .body(axum::body::Body::empty())
        .unwrap();
    let dropped =
        tokio::time::timeout(std::time::Duration::from_millis(20), app.oneshot(req)).await;
    assert!(dropped.is_err(), "the client gave up first");
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(crate::status_cache::generation(id) > before);
}

/// G-139: "Undo last commit" is a soft reset to the parent that keeps the
/// changes staged, refused once the commit is on a remote and when HEAD moved.
#[tokio::test]
async fn undo_last_commit_keeps_changes_and_refuses_published_or_moved_heads() {
    use super::history_routes::{repo_reset, ResetReq};
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    sh(&["config", "user.email", "otto@test.local"]);
    sh(&["config", "user.name", "Otto Test"]);
    sh(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "first"]);
    let first = sh(&["rev-parse", "HEAD"]);
    std::fs::write(dir.join("a.txt"), "two\n").unwrap();
    sh(&["commit", "-q", "-am", "second"]);
    let second = sh(&["rev-parse", "HEAD"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "undo2".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let undo = |expected: &str| {
        let req: ResetReq = serde_json::from_value(serde_json::json!({
            "sha": format!("{expected}~1"), "mode": "soft", "expected_head": expected, "unpublished_only": true,
        }))
        .unwrap();
        repo_reset(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Json(req),
        )
    };

    // A stale expected head is refused and moves nothing.
    assert!(
        undo(&first).await.is_err(),
        "stale expected_head must be refused"
    );
    assert_eq!(sh(&["rev-parse", "HEAD"]), second);

    // Published: a remote-tracking ref containing HEAD → 409, nothing moved.
    sh(&["update-ref", "refs/remotes/origin/main", &second]);
    let err = undo(&second)
        .await
        .expect_err("published commit must be refused");
    assert!(format!("{err:?}").contains("origin/main"), "{err:?}");
    assert_eq!(sh(&["rev-parse", "HEAD"]), second);

    // Unpublished: HEAD goes back to the parent, the change stays staged.
    sh(&["update-ref", "-d", "refs/remotes/origin/main"]);
    let r = undo(&second).await.unwrap().0;
    assert_eq!(r.old_head, second);
    assert_eq!(sh(&["rev-parse", "HEAD"]), first);
    assert_eq!(sh(&["diff", "--cached", "--name-only"]), "a.txt");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "two\n");
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-260: a file resolved through the resolver can be re-opened: the
/// restore route brings its conflict back from the index.
#[tokio::test]
async fn a_resolved_conflict_can_be_reopened() {
    use super::history_routes::{repo_conflict_restore, RestoreConflictReq};
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("spawn git")
    };
    for kv in [
        ["user.email", "otto@test.local"],
        ["user.name", "Otto Test"],
        ["commit.gpgsign", "false"],
    ] {
        sh(&["config", kv[0], kv[1]]);
    }
    std::fs::write(dir.join("a.txt"), "base\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "base"]);
    sh(&["checkout", "-q", "-b", "feature"]);
    std::fs::write(dir.join("a.txt"), "feature\n").unwrap();
    sh(&["commit", "-q", "-am", "feature"]);
    sh(&["checkout", "-q", "-"]);
    std::fs::write(dir.join("a.txt"), "main\n").unwrap();
    sh(&["commit", "-q", "-am", "main"]);
    assert!(
        !sh(&["merge", "feature"]).status.success(),
        "the merge must conflict"
    );
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "reopen".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let body: ResolveConflictBody =
        serde_json::from_value(serde_json::json!({ "path": "a.txt", "content": "mine\n" }))
            .unwrap();
    let _ = repo_conflict_resolve(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(body),
    )
    .await
    .unwrap();
    let git = LocalGit::new(&dir);
    assert!(git
        .merge_status()
        .await
        .unwrap()
        .conflicted_files
        .is_empty());

    let req: RestoreConflictReq =
        serde_json::from_value(serde_json::json!({ "path": "a.txt" })).unwrap();
    let _ = repo_conflict_restore(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(req),
    )
    .await
    .unwrap();
    assert_eq!(
        git.merge_status().await.unwrap().conflicted_files,
        vec!["a.txt".to_string()]
    );
    let file = git.conflict_file("a.txt").await.unwrap();
    assert!(
        file.segments
            .iter()
            .any(|s| matches!(s, otto_core::api::ConflictSegment::Conflict { .. })),
        "the conflict is back: {:?}",
        file.segments
    );
    // G-254: markers deleted by hand on a still-conflicted file come back too.
    std::fs::write(dir.join("a.txt"), "hand edit\n").unwrap();
    let req: RestoreConflictReq =
        serde_json::from_value(serde_json::json!({ "path": "a.txt" })).unwrap();
    let _ = repo_conflict_restore(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(req),
    )
    .await
    .unwrap();
    let text = std::fs::read_to_string(dir.join("a.txt")).unwrap();
    assert!(
        text.contains("<<<<<<<") && text.contains("feature"),
        "{text}"
    );
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-241: Save takes an optional message and can leave untracked files in
/// place; without either it stays `stash push --include-untracked`.
#[tokio::test]
async fn stash_save_takes_a_message_and_can_keep_untracked_files() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        let ok = otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    sh(&["config", "user.email", "otto@test.local"]);
    sh(&["config", "user.name", "Otto Test"]);
    sh(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "base\n").unwrap();
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "init"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "stash-save".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let save = |message: Option<&str>, include_untracked: Option<bool>| {
        repo_stash(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Json(StashReq {
                op: "save".into(),
                sha: None,
                message: message.map(str::to_owned),
                include_untracked,
            }),
        )
    };
    let git = LocalGit::new(&dir);

    // Named, tracked only: the scratch file stays.
    std::fs::write(dir.join("a.txt"), "edited\n").unwrap();
    std::fs::write(dir.join("scratch.txt"), "loose\n").unwrap();
    let _ = save(Some("half-done login"), Some(false)).await.unwrap();
    assert!(
        dir.join("scratch.txt").exists(),
        "untracked file left in place"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "base\n"
    );
    let list = git.stash_list().await.unwrap();
    assert!(
        list[0].message.contains("half-done login"),
        "{}",
        list[0].message
    );

    // Today's default: everything, including the untracked file.
    let _ = save(None, None).await.unwrap();
    assert!(
        !dir.join("scratch.txt").exists(),
        "default still sweeps untracked files"
    );
    assert_eq!(git.stash_list().await.unwrap().len(), 2);
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-041: a person's push or pull stops a running auto-fetch instead of
/// waiting out its remote budget.
#[tokio::test]
async fn a_person_s_push_stops_the_running_auto_fetch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let (remote, repo) = (root.join("remote.git"), root.join("repo"));
    for args in [
        vec!["init", "-q", "--bare", remote.to_str().unwrap()],
        vec!["init", "-q", "-b", "main", repo.to_str().unwrap()],
    ] {
        assert!(otto_git_cmd::test_git()
            .args(&args)
            .status()
            .unwrap()
            .success());
    }
    assert!(otto_git_cmd::test_git()
        .current_dir(&repo)
        .args(["remote", "add", "origin", remote.to_str().unwrap()])
        .status()
        .unwrap()
        .success());
    let relay = crate::git_relay::Relay::new(&root, "fetch");
    let git = LocalGit::new(&repo).with_git_bin(&relay.bin);
    let id = Id::from("bg-stop".to_string());
    let bg = BackgroundFetch::new(&id, &repo);
    let task = tokio::spawn(async move { git.fetch(None).await });
    relay.entered().await;
    stop_background_fetch(&id);
    let got = tokio::time::timeout(std::time::Duration::from_secs(3), task)
        .await
        .expect("the auto-fetch ends at once")
        .unwrap();
    assert!(
        matches!(&got, Err(Error::Conflict(m)) if m.starts_with("cancelled")),
        "{got:?}"
    );
    drop(bg);
    relay.open();
}

/// G-042: a tag delete's network leg waits on the network lock only — the
/// repo lock (stage, commit) is already free while it waits or pushes.
#[tokio::test]
async fn tag_delete_on_the_remote_does_not_hold_the_repo_lock() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    for args in [
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "c",
        ][..],
        &["tag", "v1"],
    ] {
        assert!(otto_git_cmd::test_git()
            .current_dir(&dir)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "tag-lock".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let rlock = remote_lock(&repo.id);
    let held = rlock.lock().await;
    let (s, u, id) = (dyn_ctx(&ctx), auth(&user, false), repo.id.clone());
    let task = tokio::spawn(async move {
        repo_tag_delete(
            State(s),
            Extension(u),
            Path(id),
            Json(DeleteTagReq {
                name: "v1".into(),
                remote: Some(true),
                remote_name: None,
            }),
        )
        .await
    });
    // The local delete runs, then the route queues on the network lock.
    let lock = repo_lock(&repo.id);
    for _ in 0..100 {
        if task.is_finished() {
            break;
        }
        if !dir.join(".git/refs/tags/v1").exists() && lock.try_lock().is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !dir.join(".git/refs/tags/v1").exists(),
        "the local tag is deleted"
    );
    assert!(
        lock.try_lock().is_ok(),
        "the repo lock is free while the push waits"
    );
    drop(held);
    let _ = task.await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// G-034: a pull downloads before it takes the repo lock — the new commits
/// are fetched while stage/commit still hold it.
#[tokio::test]
async fn pull_fetches_outside_the_repo_lock() {
    let (_pool, ctx, user, ws) = fixture().await;
    let root = init_git_repo().await;
    let run = |dir: &std::path::Path, args: &[&str]| {
        let out = otto_git_cmd::test_git()
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@e"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run(&root, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let clone = root.with_extension("clone");
    run(
        &root,
        &[
            "clone",
            "-q",
            root.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    run(&root, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let tip = run(&root, &["rev-parse", "HEAD"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "pull-lock".into(),
            path: clone.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let lock = repo_lock(&repo.id);
    let held = lock.lock().await;
    let (s, u, id) = (dyn_ctx(&ctx), auth(&user, false), repo.id.clone());
    let task = tokio::spawn(async move {
        repo_pull(State(s), Extension(u), Path(id), None)
            .await
            .map(drop)
    });
    let mut fetched = false;
    for _ in 0..250 {
        if run(&clone, &["rev-parse", "origin/HEAD"]) == tip {
            fetched = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(fetched, "the download ran while the repo lock was held");
    assert!(
        !task.is_finished(),
        "the integration waits for the repo lock"
    );
    drop(held);
    task.await.unwrap().expect("pull");
    assert_eq!(run(&clone, &["rev-parse", "HEAD"]), tip);
    let _ = tokio::fs::remove_dir_all(&root).await;
    let _ = tokio::fs::remove_dir_all(&clone).await;
}

/// G-043: after the remote half of "delete locally and on the remote"
/// failed, the same request again reaches the remote step instead of
/// failing on the local tag / branch that is already gone.
#[tokio::test]
async fn a_retried_local_and_remote_delete_reaches_the_remote() {
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    assert!(otto_git_cmd::test_git()
        .current_dir(&dir)
        .args(["remote", "add", "origin", "/nonexistent/otto-remote.git"])
        .status()
        .unwrap()
        .success());
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "retry-delete".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let tag = repo_tag_delete(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(DeleteTagReq {
            name: "gone".into(),
            remote: Some(true),
            remote_name: None,
        }),
    )
    .await
    .unwrap_err();
    let branch = repo_branch_delete(
        State(dyn_ctx(&ctx)),
        Extension(auth(&user, false)),
        Path(repo.id.clone()),
        Json(DeleteBranchReq {
            name: "gone".into(),
            remote: Some(true),
            local: None,
            force: None,
            remote_name: None,
        }),
    )
    .await
    .unwrap_err();
    for err in [tag, branch] {
        let msg = format!("{:?}", err.0);
        assert!(
            msg.contains("otto-remote") || msg.contains("repository"),
            "{msg}"
        );
        assert!(!msg.contains("not found"), "{msg}");
    }
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// Review4 #1: conflict/restore takes only a LITERAL path the operation in
/// progress has conflicted or resolved: never a glob, a folder, or any file
/// when no merge/rebase/cherry-pick is underway (each overwrote edits).
#[tokio::test]
async fn conflict_restore_refuses_globs_folders_and_idle_repos() {
    use super::history_routes::{repo_conflict_restore, RestoreConflictReq};
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let sh = |args: &[&str]| {
        otto_git_cmd::test_git()
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("spawn git")
    };
    for kv in [
        ["user.email", "otto@test.local"],
        ["user.name", "Otto Test"],
        ["commit.gpgsign", "false"],
    ] {
        sh(&["config", kv[0], kv[1]]);
    }
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for f in ["a.txt", "b.txt", "src/c.txt"] {
        std::fs::write(dir.join(f), "base\n").unwrap();
    }
    sh(&["add", "-A"]);
    sh(&["commit", "-q", "-m", "base"]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws.clone(),
            name: "restore-guard".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let restore = |path: &str| {
        let req: RestoreConflictReq =
            serde_json::from_value(serde_json::json!({ "path": path })).unwrap();
        repo_conflict_restore(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Json(req),
        )
    };
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    // Nothing in progress: an edited tracked file is not reverted.
    std::fs::write(dir.join("b.txt"), "edit\n").unwrap();
    std::fs::write(dir.join("src/c.txt"), "edit\n").unwrap();
    assert!(restore("b.txt").await.is_err());
    assert_eq!(read("b.txt"), "edit\n");

    // A merge whose a.txt conflict was resolved.
    sh(&["checkout", "-q", "-b", "feature"]);
    std::fs::write(dir.join("a.txt"), "feature\n").unwrap();
    sh(&["commit", "-q", "-m", "feature", "--", "a.txt"]);
    sh(&["checkout", "-q", "-"]);
    std::fs::write(dir.join("a.txt"), "main\n").unwrap();
    sh(&["commit", "-q", "-m", "main", "--", "a.txt"]);
    assert!(!sh(&["merge", "feature"]).status.success(), "must conflict");
    std::fs::write(dir.join("a.txt"), "mine\n").unwrap();
    sh(&["add", "a.txt"]);
    for path in ["*", "src", "b.txt", ":(top)a.txt"] {
        assert!(restore(path).await.is_err(), "{path} must be refused");
    }
    assert_eq!(read("b.txt"), "edit\n");
    assert_eq!(read("src/c.txt"), "edit\n");
    assert_eq!(read("a.txt"), "mine\n");
    // The resolved file itself still re-opens.
    let _ = restore("a.txt").await.unwrap();
    assert!(read("a.txt").contains("<<<<<<<"), "{}", read("a.txt"));
    assert_eq!(read("b.txt"), "edit\n");
    let _ = tokio::fs::remove_dir_all(&dir).await;
}

/// Review4 #2: tag push and tag delete go only to a configured remote,
/// never to a path or URL the caller names (another workspace's repo).
#[tokio::test]
async fn tag_push_and_delete_refuse_an_unconfigured_remote() {
    use super::remote_routes::PushTagReq;
    let (_pool, ctx, user, ws) = fixture().await;
    let dir = init_git_repo().await;
    let bare = std::env::temp_dir().join(format!("otto-git-test-bare-{}", new_id()));
    let git = |cwd: &std::path::Path, args: &[&str]| {
        assert!(
            otto_git_cmd::test_git()
                .current_dir(cwd)
                .args(args)
                .status()
                .unwrap()
                .success(),
            "git {args:?}"
        );
    };
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    let bare_s = bare.to_string_lossy().into_owned();
    git(
        &dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "c",
        ],
    );
    git(&dir, &["tag", "v1"]);
    git(&dir, &["remote", "add", "origin", &bare_s]);
    let repo = ctx
        .store
        .create_repo(NewRepo {
            workspace_id: ws,
            name: "tag-remote".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    let has_tag = || {
        otto_git_cmd::test_git()
            .current_dir(&bare)
            .args(["rev-parse", "--verify", "-q", "refs/tags/v1"])
            .status()
            .unwrap()
            .success()
    };
    let push = |remote: String| {
        let req: PushTagReq =
            serde_json::from_value(serde_json::json!({ "name": "v1", "remote": remote })).unwrap();
        repo_tag_push(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Json(req),
        )
    };
    for remote in [bare_s.clone(), format!("file://{bare_s}")] {
        assert!(
            push(remote.clone()).await.is_err(),
            "{remote} must be refused"
        );
    }
    assert!(!has_tag(), "nothing reached the unconfigured remote");
    let _ = push("origin".into()).await.unwrap();
    assert!(has_tag(), "a configured remote still receives the tag");
    let delete = |remote_name: String| {
        repo_tag_delete(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(repo.id.clone()),
            Json(DeleteTagReq {
                name: "v1".into(),
                remote: Some(true),
                remote_name: Some(remote_name),
            }),
        )
    };
    assert!(delete(bare_s.clone()).await.is_err());
    assert!(has_tag(), "the unconfigured delete changed nothing");
    let _ = delete("origin".into()).await.unwrap();
    assert!(!has_tag(), "a configured remote's tag is deleted");
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let _ = tokio::fs::remove_dir_all(&bare).await;
}

#[tokio::test]
async fn root_withheld_blocks_updating_or_deleting_another_users_account() {
    use otto_core::auth::{with_request_credential, RequestCredential};

    let (pool, ctx, alice, _ws) = fixture().await;
    let alice_acct = seed_account(&ctx, &alice, GitProviderKind::Github, "alice-gh").await;
    let root_user = otto_state::UsersRepo::new(pool)
        .create("root-user", "Root", "pw", true)
        .await
        .unwrap();
    let root_id = root_user.id;
    let root_acct = seed_account(&ctx, &root_id, GitProviderKind::Github, "root-gh").await;
    let root_auth = auth(&root_id, true);
    let cred = RequestCredential {
        agent: true,
        root_withheld: true,
    };

    with_request_credential(cred, async {
        let upd_req = UpdateGitAccountReq {
            label: Some("hijacked".into()),
            username: None,
            token: None,
            namespace: None,
            api_base_url: None,
            token_expires_at: None,
        };
        assert!(update_account(
            State(dyn_ctx(&ctx)),
            Extension(root_auth.clone()),
            Path(alice_acct.id.clone()),
            Json(upd_req),
        )
        .await
        .is_err());

        assert!(delete_account(
            State(dyn_ctx(&ctx)),
            Extension(root_auth.clone()),
            Path(alice_acct.id.clone()),
        )
        .await
        .is_err());

        // Root's own account remains accessible even when root_withheld = true.
        let own_upd = UpdateGitAccountReq {
            label: Some("root-renamed".into()),
            username: None,
            token: None,
            namespace: None,
            api_base_url: None,
            token_expires_at: None,
        };
        assert!(update_account(
            State(dyn_ctx(&ctx)),
            Extension(root_auth.clone()),
            Path(root_acct.id.clone()),
            Json(own_upd),
        )
        .await
        .is_ok());
    })
    .await;
}

#[test]
fn test_resp_scrubs_internal_errors_and_strips_public_sentinel() {
    let internal = test_resp(Err(Error::Internal("/secret/internal/path".into())));
    assert!(!internal.ok);
    let msg = internal.error.unwrap();
    assert!(!msg.contains("/secret/internal/path"), "leaked: {msg}");

    let public = test_resp(Err(Error::internal_public("safe operator hint")));
    assert!(!public.ok);
    assert_eq!(public.error.as_deref(), Some("safe operator hint"));
}

#[tokio::test]
async fn git_account_token_expiry_is_keep_clear_or_set() {
    let (_pool, ctx, user, _ws) = fixture().await;
    let acct = seed_account(&ctx, &user, GitProviderKind::Bitbucket, "exp").await;
    let patch =
        |v: serde_json::Value| -> UpdateGitAccountReq { serde_json::from_value(v).unwrap() };
    let run = |req: UpdateGitAccountReq| {
        update_account(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(acct.id.clone()),
            Json(req),
        )
    };
    let stored = || async {
        ctx.store
            .get_account(&acct.id)
            .await
            .unwrap()
            .token_expires_at
    };
    // set
    let Json(set) = run(patch(
        serde_json::json!({"token_expires_at": "2027-01-01T00:00:00Z"}),
    ))
    .await
    .unwrap();
    assert!(set.token_expires_at.is_some());
    assert!(stored().await.is_some());
    // absent → keep
    let Json(kept) = run(patch(serde_json::json!({"label": "renamed"})))
        .await
        .unwrap();
    assert_eq!(kept.token_expires_at, set.token_expires_at);
    assert!(stored().await.is_some());
    // explicit null → clear (EC-04)
    let Json(cleared) = run(patch(serde_json::json!({"token_expires_at": null})))
        .await
        .unwrap();
    assert_eq!(cleared.token_expires_at, None);
    assert_eq!(stored().await, None);
}

/// Finding a session's repository registers it (G3): every other window must
/// hear of the new row, once, and a repeat or a failed detect says nothing.
#[tokio::test]
async fn detect_announces_only_a_newly_registered_repo() {
    let pool = mem_pool().await;
    let user = seed_user(&pool, "owner").await;
    let ws = seed_workspace(&pool).await;
    let (events, mut rx) = tokio::sync::broadcast::channel(16);
    let ctx = TestCtx {
        store: GitStore::new(pool.clone()),
        workspaces: WorkspacesRepo::new(pool.clone()),
        secrets: Arc::new(FixedSecret),
        roles: Arc::new(AllowAll),
        events,
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&root).unwrap();
    let out = std::process::Command::new("git")
        .current_dir(&root)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let detect_in = |ws: &Id, path: std::path::PathBuf| {
        detect_repo(
            State(dyn_ctx(&ctx)),
            Extension(auth(&user, false)),
            Path(ws.clone()),
            Json(DetectRepoReq {
                path: path.to_string_lossy().into_owned(),
            }),
        )
    };
    let detect = |path| detect_in(&ws, path);
    assert!(detect(tmp.path().join("missing")).await.is_err());
    assert!(rx.try_recv().is_err(), "a failed detect announces nothing");

    let Json(repo) = detect(root.clone()).await.unwrap();
    match rx.try_recv().expect("the new row is announced") {
        otto_core::event::Event::ResourceChanged {
            kind,
            op,
            workspace_id,
            id,
            user_id,
            ..
        } => {
            assert_eq!(kind, "repo");
            assert_eq!(op, otto_core::event::ResourceOp::Created);
            assert_eq!(workspace_id.as_deref(), Some(ws.as_str()));
            assert_eq!(id.as_deref(), Some(repo.id.as_str()));
            assert_eq!(user_id, None);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(rx.try_recv().is_err(), "announced once");

    let Json(again) = detect(root.clone()).await.unwrap();
    assert_eq!(again.id, repo.id);
    assert!(rx.try_recv().is_err(), "a known repo announces nothing");

    // A folder has one row: another workspace gets that row, not a new one.
    let other = seed_workspace(&pool).await;
    let Json(theirs) = detect_in(&other, root).await.unwrap();
    assert_eq!(theirs.id, repo.id);
    assert!(rx.try_recv().is_err(), "nothing was added there");
}
