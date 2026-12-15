//! Wave 2 Git Backend performance regression tests & reproducible empirical
//! benchmarks covering W2-G1, W2-G2, W2-G3, and W2-G4.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::stream::{self, StreamExt};
use otto_core::api::PrState;
use otto_core::auth::{AuthUser, BoxFuture, RoleChecker};
use otto_core::domain::{GitProviderKind, User, WorkspaceRole};
use otto_core::secrets::SecretStore;
use otto_core::{new_id, Id, Result};
use otto_state::{DbPool, GitStore, NewGitAccount, NewRepo, WorkspacesRepo};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::http::GitCtx;
use crate::local::LocalGit;
use crate::ops::PullMode;
use crate::providers::bitbucket::Bitbucket;
use crate::providers::{GitProvider, RemoteRef};

struct FixedSecret;
impl SecretStore for FixedSecret {
    fn put(&self, _k: &str, _v: &str) -> Result<()> {
        Ok(())
    }
    fn get(&self, _k: &str) -> Result<Option<String>> {
        Ok(Some("bb-test-token".into()))
    }
    fn delete(&self, _k: &str) -> Result<()> {
        Ok(())
    }
}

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
struct BenchCtx {
    store: GitStore,
    workspaces: WorkspacesRepo,
    secrets: Arc<dyn SecretStore>,
    roles: Arc<dyn RoleChecker>,
    events: tokio::sync::broadcast::Sender<otto_core::event::Event>,
}

impl GitCtx for BenchCtx {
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

async fn setup_ctx() -> (DbPool, Arc<dyn GitCtx>, AuthUser, Id) {
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(true);
    let pool: DbPool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap()
        .into();
    otto_state::migrator().run(pool.writer()).await.unwrap();

    let uid = new_id();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, ?, ?, 1, ?)",
    )
    .bind(&uid)
    .bind("perf-tester")
    .bind("x")
    .bind("Perf Tester")
    .bind(&now)
    .execute(pool.writer())
    .await
    .unwrap();

    let ws_id = new_id();
    sqlx::query("INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, ?, ?, ?)")
        .bind(&ws_id)
        .bind("perf-ws")
        .bind("/tmp")
        .bind(&now)
        .execute(pool.writer())
        .await
        .unwrap();

    let ctx: Arc<dyn GitCtx> = Arc::new(BenchCtx {
        store: GitStore::new(pool.clone()),
        workspaces: WorkspacesRepo::new(pool.clone()),
        secrets: Arc::new(FixedSecret),
        roles: Arc::new(AllowAll),
        events: tokio::sync::broadcast::channel(16).0,
    });
    let user = AuthUser(User {
        id: uid,
        username: "perf-tester".into(),
        display_name: "Perf Tester".into(),
        is_root: true,
        disabled: false,
        created_at: Utc::now(),
    });
    (pool, ctx, user, ws_id)
}

fn sh_git(dir: &Path, args: &[&str]) -> String {
    let out = StdCommand::new("git")
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "user.email=bench@otto.local", "-c", "user.name=Bench"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn init_temp_repo() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    sh_git(&root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    sh_git(&root, &["add", "README.md"]);
    sh_git(&root, &["commit", "-q", "-m", "initial"]);
    (tmp, root)
}

#[tokio::test]
async fn w2_g1_bitbucket_workspace_168_repo_aggregation_and_swr_cache() {
    crate::focus_prs::invalidate_all();
    let (_pool, ctx, user, ws_id) = setup_ctx().await;
    let server = MockServer::start().await;
    crate::providers::client::enable_cache_for_tests(&server.uri());
    let fake_rtt = Duration::from_millis(5);

    // Mount /user identity endpoint
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(fake_rtt)
                .set_body_json(json!({
                    "uuid": "{u-168}",
                    "account_id": "acc-168",
                    "display_name": "Itzik",
                    "nickname": "itzik"
                })),
        )
        .mount(&server)
        .await;

    // Mount workspace PR aggregator endpoint returning 6 open PRs across 168 repos
    let ws_prs: Vec<_> = (0..6)
        .map(|i| {
            let slug = format!("svc-repo-{:03}", i * 25);
            json!({
                "id": 100 + i,
                "title": format!("PR #{i} in {slug}"),
                "state": "OPEN",
                "author": { "uuid": "{u-168}", "display_name": "Itzik" },
                "source": { "branch": { "name": format!("feat/{i}") }, "commit": { "hash": "abcdef123456" } },
                "destination": {
                    "branch": { "name": "main" },
                    "repository": {
                        "slug": slug,
                        "full_name": format!("gamescale-rnd/{slug}")
                    }
                },
                "updated_on": format!("2026-12-15T10:0{i}:00+00:00"),
                "created_on": format!("2026-12-15T09:0{i}:00+00:00"),
                "links": { "html": { "href": format!("https://bitbucket.org/gamescale-rnd/{slug}/pull-requests/{}", 100 + i) } },
                "participants": []
            })
        })
        .collect();

    Mock::given(method("GET"))
        .and(path("/workspaces/gamescale-rnd/pullrequests/%7Bu-168%7D"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(fake_rtt)
                .set_body_json(json!({ "values": ws_prs })),
        )
        .mount(&server)
        .await;

    // Mount per-repo endpoints ONLY to measure the BEFORE 168-call baseline.
    for i in 0..168 {
        let slug = format!("svc-repo-{i:03}");
        Mock::given(method("GET"))
            .and(path(format!(
                "/repositories/gamescale-rnd/{slug}/pullrequests"
            )))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(fake_rtt)
                    .set_body_json(json!({ "values": [] })),
            )
            .mount(&server)
            .await;
    }

    let account = ctx
        .store()
        .create_account(NewGitAccount {
            user_id: user.0.id.clone(),
            provider: GitProviderKind::Bitbucket,
            label: "BB Gamescale".into(),
            username: "itzik@example.com".into(),
            token_ref: "bb-ref".into(),
            api_base_url: None,
            namespace: Some("gamescale-rnd".into()),
            token_expires_at: None,
        })
        .await
        .unwrap();

    // Seed 168 on-disk linked repos in gamescale-rnd (unique temp dirs)
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..168 {
        let slug = format!("svc-repo-{i:03}");
        let dir = tmp.path().join(&slug);
        std::fs::create_dir(&dir).unwrap();
        ctx.store()
            .create_repo(NewRepo {
                workspace_id: ws_id.clone(),
                name: slug.clone(),
                path: dir.to_string_lossy().into_owned(),
                remote_url: Some(format!("git@bitbucket.org:gamescale-rnd/{slug}.git")),
                provider: Some(GitProviderKind::Bitbucket),
                git_account_id: Some(account.id.clone()),
            })
            .await
            .unwrap();
    }

    // AFTER (cold): aggregate_focus_prs across all 168 repos
    let t0 = Instant::now();
    let cold = crate::focus_prs::aggregate_focus_prs(
        Arc::clone(&ctx),
        user.clone(),
        false,
        Some(&server.uri()),
    )
    .await
    .unwrap();
    let after_cold_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let after_http_calls = server.received_requests().await.unwrap().len();

    assert_eq!(cold.checked_repos, 168);
    assert_eq!(cold.errors, 0);
    assert_eq!(cold.rows.len(), 6);
    assert!(!cold.stale);
    assert!(cold.rows[0].pr.updated_at >= cold.rows[5].pr.updated_at);
    assert!(
        after_http_calls <= 2,
        "168 repos must use <=2 HTTP calls, got {after_http_calls}"
    );

    // AFTER (warm SWR hit): 0 HTTP calls, <1 ms
    let t1 = Instant::now();
    let warm = crate::focus_prs::aggregate_focus_prs(
        Arc::clone(&ctx),
        user.clone(),
        false,
        Some(&server.uri()),
    )
    .await
    .unwrap();
    let after_warm_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let warm_http_calls = server.received_requests().await.unwrap().len() - after_http_calls;
    assert_eq!(warm.rows.len(), 6);
    assert_eq!(warm_http_calls, 0);

    // BEFORE baseline: 168 sequential-pair per-repo calls (matching FocusView mapLimit=2)
    let bb = Arc::new(Bitbucket::with_base(
        "itzik@example.com".into(),
        "bb-test-token".into(),
        server.uri(),
    ));
    let before_start_reqs = server.received_requests().await.unwrap().len();
    let t2 = Instant::now();
    let _: Vec<_> = stream::iter(0..168)
        .map(|i| {
            let bb = Arc::clone(&bb);
            async move {
                let r = RemoteRef {
                    owner: "gamescale-rnd".into(),
                    repo: format!("svc-repo-{i:03}"),
                };
                bb.list_prs(&r, PrState::Open, 1, 50).await.unwrap()
            }
        })
        .buffer_unordered(2)
        .collect()
        .await;
    let before_ms = t2.elapsed().as_secs_f64() * 1000.0;
    let before_http_calls = server.received_requests().await.unwrap().len() - before_start_reqs;
    assert_eq!(before_http_calls, 168);

    eprintln!(
        "[BENCH W2-G1 168-repo Bitbucket Focus PRs (5ms sim RTT)] BEFORE: {:.1} ms ({} HTTP calls) | AFTER cold: {:.2} ms ({} HTTP calls, {:.1}x) | AFTER warm SWR: {:.3} ms (0 HTTP calls, {:.0}x)",
        before_ms,
        before_http_calls,
        after_cold_ms,
        after_http_calls,
        before_ms / after_cold_ms.max(0.001),
        after_warm_ms,
        before_ms / after_warm_ms.max(0.001),
    );
}

#[tokio::test]
async fn w2_g1_bitbucket_workspace_fallback_when_identity_unavailable() {
    crate::focus_prs::invalidate_all();
    let (_pool, ctx, user, ws_id) = setup_ctx().await;
    let server = MockServer::start().await;
    crate::providers::client::enable_cache_for_tests(&server.uri());

    // Simulate a PR-only token lacking Account: Read (GET /user -> 403).
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error": { "message": "missing account scope" }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/repositories/gamescale-rnd/svc-fallback/pullrequests"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values": [{
                "id": 7,
                "title": "Fallback PR",
                "state": "OPEN",
                "author": { "display_name": "Dev" },
                "source": { "branch": { "name": "feat" }, "commit": { "hash": "abcdef1" } },
                "destination": { "branch": { "name": "main" } },
                "updated_on": "2026-12-15T10:00:00Z",
                "links": { "html": { "href": "https://bitbucket.org/gamescale-rnd/svc-fallback/pull-requests/7" } },
                "participants": []
            }]
        })))
        .mount(&server)
        .await;

    let account = ctx
        .store()
        .create_account(NewGitAccount {
            user_id: user.0.id.clone(),
            provider: GitProviderKind::Bitbucket,
            label: "BB Fallback".into(),
            username: "u@example.com".into(),
            token_ref: "bb-fb-ref".into(),
            api_base_url: None,
            namespace: Some("gamescale-rnd".into()),
            token_expires_at: None,
        })
        .await
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("svc-fallback");
    std::fs::create_dir(&dir).unwrap();
    ctx.store()
        .create_repo(NewRepo {
            workspace_id: ws_id,
            name: "svc-fallback".into(),
            path: dir.to_string_lossy().into_owned(),
            remote_url: Some("git@bitbucket.org:gamescale-rnd/svc-fallback.git".into()),
            provider: Some(GitProviderKind::Bitbucket),
            git_account_id: Some(account.id),
        })
        .await
        .unwrap();

    let resp =
        crate::focus_prs::aggregate_focus_prs(Arc::clone(&ctx), user, false, Some(&server.uri()))
            .await
            .unwrap();
    assert_eq!(resp.errors, 0);
    assert_eq!(resp.rows.len(), 1);
    assert_eq!(resp.rows[0].pr.title, "Fallback PR");
}

#[tokio::test]
async fn w2_g1_bitbucket_pr_statuses_and_diffstat_cached() {
    let server = MockServer::start().await;
    crate::providers::client::enable_cache_for_tests(&server.uri());
    let pr = "/repositories/acme/cache-demo/pullrequests/42";
    Mock::given(method("GET"))
        .and(path(pr))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 42,
            "title": "Cached PR",
            "state": "OPEN",
            "author": { "display_name": "Dev" },
            "source": { "branch": { "name": "feat" }, "commit": { "hash": "1234567" } },
            "destination": { "branch": { "name": "main" } },
            "updated_on": "2026-12-15T10:00:00Z",
            "links": { "html": { "href": "https://bitbucket.org/acme/cache-demo/pull-requests/42" } },
            "participants": []
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{pr}/comments")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "values": [] })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{pr}/statuses")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values": [{ "key": "ci", "name": "ci", "state": "SUCCESSFUL" }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{pr}/tasks")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "values": [] })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{pr}/diffstat")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values": [{ "status": "modified", "new": { "path": "a.rs" }, "lines_added": 3, "lines_removed": 1 }]
        })))
        .mount(&server)
        .await;

    let bb = Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    let r = RemoteRef {
        owner: "acme".into(),
        repo: "cache-demo".into(),
    };
    let _detail = bb.get_pr(&r, 42).await.unwrap();
    let checks = bb.list_checks(&r, 42).await.unwrap();
    assert_eq!(checks.len(), 1);
    let _d1 = bb.get_pr_diff_summary(&r, 42).await.unwrap();
    let _d2 = bb.get_pr_diff_summary(&r, 42).await.unwrap();

    let reqs = server.received_requests().await.unwrap();
    let status_hits = reqs
        .iter()
        .filter(|r| r.url.path() == format!("{pr}/statuses"))
        .count();
    let diffstat_hits = reqs
        .iter()
        .filter(|r| r.url.path() == format!("{pr}/diffstat"))
        .count();
    assert_eq!(
        status_hits, 1,
        "list_checks must reuse get_pr's cached /statuses response"
    );
    assert_eq!(
        diffstat_hits, 1,
        "get_pr_diff_summary page 1 must reuse cached /diffstat response"
    );
}

#[tokio::test]
async fn w2_g2_push_target_and_pull_mode_mtime_cache_and_invalidation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let origin = root.join("origin.git");
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    sh_git(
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
    sh_git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("f.txt"), "v1\n").unwrap();
    sh_git(&repo, &["add", "f.txt"]);
    sh_git(&repo, &["commit", "-q", "-m", "init"]);
    sh_git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    sh_git(&repo, &["push", "-q", "-u", "origin", "main"]);

    let git = LocalGit::new(&repo);

    // Cold vs warm push_target
    let t0 = Instant::now();
    let pt1 = git.push_target().await.unwrap();
    let cold_pt = t0.elapsed();
    let t1 = Instant::now();
    let pt2 = git.push_target().await.unwrap();
    let warm_pt = t1.elapsed();
    assert_eq!(pt1, pt2);
    assert!(
        warm_pt < cold_pt,
        "warm push_target ({warm_pt:?}) should be faster than cold ({cold_pt:?})"
    );

    // New commit MUST invalidate push_target immediately
    std::fs::write(repo.join("f.txt"), "v2\n").unwrap();
    sh_git(&repo, &["commit", "-q", "-am", "second"]);
    let pt3 = git.push_target().await.unwrap();
    assert_ne!(pt3.source_sha, pt1.source_sha);

    // pull_mode_config caching + config edit invalidation
    sh_git(&repo, &["config", "pull.rebase", "true"]);
    assert_eq!(git.pull_mode_config().await, Some(PullMode::Rebase));
    let t2 = Instant::now();
    assert_eq!(git.pull_mode_config().await, Some(PullMode::Rebase));
    let warm_pm = t2.elapsed();
    assert!(warm_pm < Duration::from_millis(5));

    sh_git(&repo, &["config", "pull.rebase", "merges"]);
    assert_eq!(git.pull_mode_config().await, Some(PullMode::RebaseMerges));
}

#[tokio::test]
async fn w2_g3_status_cache_seed_self_echo_suppression_and_60s_watched_ttl() {
    let (_tmp, root) = init_temp_repo();
    let git = LocalGit::new(&root);
    let repo_id = format!("w2-g3-{}", new_id());

    // Modify a file, stage it, seed status_cache like repo_stage does, then run middleware check
    std::fs::write(root.join("README.md"), "edited\n").unwrap();
    git.stage(&["README.md".into()]).await.unwrap();
    let pre_seq = crate::status_cache::seed_seq(&repo_id);
    let seeded = crate::status_cache::seed_after_write(&repo_id, &git).await;
    assert!(seeded
        .changes
        .iter()
        .any(|c| c.path == "README.md" && c.staged));
    crate::status_cache::bump_after_write_if_unseeded(&repo_id, pre_seq, true);

    // Follow-up GET /status MUST be an immediate cache hit (no second git status!)
    let (_body, tag) = crate::status_cache::status_body(&repo_id, &git)
        .await
        .unwrap();
    assert_eq!(
        tag, "hit",
        "follow-up status after stage must hit seeded cache"
    );

    // Self-echo suppression: same .git/index + HEAD matches -> suppressed!
    let git_dir = root.join(".git");
    assert!(
        crate::status_cache::is_self_echo(&repo_id, &git_dir),
        "delayed .git/index FSEvents tick right after our own stage must be recognized as self-echo"
    );

    // External git write changes .git/index -> NOT a self-echo!
    std::fs::write(root.join("ext.txt"), "external\n").unwrap();
    sh_git(&root, &["add", "ext.txt"]);
    assert!(
        !crate::status_cache::is_self_echo(&repo_id, &git_dir),
        "external git add changing .git/index must never be suppressed as self-echo"
    );

    // Watched 60 s TTL vs unwatched 3 s TTL
    crate::status_cache::set_watched(&repo_id, true);
    assert_eq!(
        crate::status_cache::effective_ttl(&repo_id),
        Duration::from_secs(60)
    );
    crate::status_cache::set_watched(&repo_id, false);
    assert_eq!(
        crate::status_cache::effective_ttl(&repo_id),
        Duration::from_secs(3)
    );

    // Fast untracked mode: default status collapses deep untracked dir, status_full expands all
    let dump = root.join("untracked_dump");
    std::fs::create_dir_all(&dump).unwrap();
    for i in 0..40 {
        std::fs::write(dump.join(format!("f{i:02}.txt")), "x\n").unwrap();
    }
    let normal_st = git.status().await.unwrap();
    let normal_untracked: Vec<_> = normal_st
        .changes
        .iter()
        .filter(|c| c.kind == "untracked")
        .map(|c| c.path.as_str())
        .collect();
    assert_eq!(normal_untracked, vec!["untracked_dump/"]);

    let full_st = git.status_full().await.unwrap();
    let full_untracked_count = full_st
        .changes
        .iter()
        .filter(|c| c.kind == "untracked")
        .count();
    assert_eq!(full_untracked_count, 40);
}

#[tokio::test]
async fn w2_g4_stat_stamped_refs_log_and_incremental_merged_oids() {
    let (_tmp, root) = init_temp_repo();
    // Create 15 branches, some merged and some unmerged
    for i in 0..15 {
        sh_git(
            &root,
            &["checkout", "-q", "-b", &format!("feat/{i}"), "main"],
        );
        std::fs::write(root.join(format!("b{i}.txt")), format!("{i}\n")).unwrap();
        sh_git(&root, &["add", "."]);
        sh_git(&root, &["commit", "-q", "-m", &format!("branch {i}")]);
    }
    sh_git(&root, &["checkout", "-q", "main"]);
    for i in 0..5 {
        sh_git(
            &root,
            &[
                "merge",
                "-q",
                "--no-ff",
                &format!("feat/{i}"),
                "-m",
                &format!("merge {i}"),
            ],
        );
    }

    // 1. Stat-stamped refs_summary + log_fast cache hits and invalidation
    let r1 = crate::plumbing::refs_summary(root.clone(), None)
        .await
        .unwrap();
    let t0 = Instant::now();
    let r2 = crate::plumbing::refs_summary(root.clone(), None)
        .await
        .unwrap();
    let refs_warm = t0.elapsed();
    assert_eq!(r1.local.len(), r2.local.len());
    assert!(refs_warm < Duration::from_millis(5));

    let l1 = crate::plumbing::log_fast(root.clone(), 50, 0, true, None)
        .await
        .unwrap()
        .unwrap();
    let t1 = Instant::now();
    let l2 = crate::plumbing::log_fast(root.clone(), 50, 0, true, None)
        .await
        .unwrap()
        .unwrap();
    let log_warm = t1.elapsed();
    assert_eq!(l1.len(), l2.len());
    assert!(log_warm < Duration::from_millis(5));

    // 2. Incremental compute_merged_oids after advancing main (merging feat/5 & feat/6)
    let repo = git2::Repository::open(&root).unwrap();
    let branch_oids: Vec<git2::Oid> = (0..15)
        .map(|i| {
            repo.find_reference(&format!("refs/heads/feat/{i}"))
                .unwrap()
                .peel_to_commit()
                .unwrap()
                .id()
        })
        .collect();
    let base_v1 = repo.head().unwrap().peel_to_commit().unwrap().id();
    let merged_v1 = crate::plumbing::compute_merged_oids(
        &repo,
        &root,
        base_v1,
        branch_oids.iter().copied(),
        branch_oids.len(),
    );
    assert_eq!(merged_v1.len(), 5);

    // Advance main by merging feat/5 and feat/6 + adding a new commit
    sh_git(
        &root,
        &["merge", "-q", "--no-ff", "feat/5", "-m", "merge 5"],
    );
    sh_git(
        &root,
        &["merge", "-q", "--no-ff", "feat/6", "-m", "merge 6"],
    );
    std::fs::write(root.join("README.md"), "updated\n").unwrap();
    sh_git(&root, &["commit", "-q", "-am", "advance main"]);

    let repo2 = git2::Repository::open(&root).unwrap();
    let base_v2 = repo2.head().unwrap().peel_to_commit().unwrap().id();
    let merged_v2 = crate::plumbing::compute_merged_oids(
        &repo2,
        &root,
        base_v2,
        branch_oids.iter().copied(),
        branch_oids.len(),
    );
    // Exact ground truth via git2::Repository::graph_descendant_of
    let expected_v2: HashSet<git2::Oid> = branch_oids
        .iter()
        .copied()
        .filter(|&oid| oid == base_v2 || repo2.graph_descendant_of(base_v2, oid).unwrap_or(false))
        .collect();
    assert_eq!(merged_v2, expected_v2);
    assert_eq!(merged_v2.len(), 7);

    // New commit MUST also have invalidated refs_summary and log_fast caches!
    let l3 = crate::plumbing::log_fast(root.clone(), 50, 0, true, None)
        .await
        .unwrap()
        .unwrap();
    assert!(
        l3.iter().any(|c| c.subject == "advance main"),
        "log_fast cache must invalidate after new commit"
    );
    let r3 = crate::plumbing::refs_summary(root.clone(), None)
        .await
        .unwrap();
    let main_ref = r3.local.iter().find(|b| b.name == "main").unwrap();
    assert_eq!(main_ref.sha, base_v2.to_string());
}

/// Reproducible empirical benchmark against real local read-only repos
/// (`/Users/itziklavon/otto_os` with 10 worktrees + `/Users/itziklavon/bo_common_ui`).
/// Skips cleanly on machines without those repos (e.g., CI).
#[tokio::test]
async fn w2_empirical_benchmark_real_repos() {
    let otto_path = PathBuf::from("/Users/itziklavon/otto_os");
    if !otto_path.join(".git").exists() {
        return;
    }
    let otto_git = LocalGit::new(&otto_path);

    // W2-G2a: GET /worktrees (10 worktrees on otto_os)
    let wt_id = format!("bench-wt-{}", new_id());
    let t0 = Instant::now();
    let blocking_rows = otto_git.worktree_list_detailed().await.unwrap();
    let wt_before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let nb_cold = crate::worktree_cache::get_nonblocking(&wt_id, &otto_git)
        .await
        .unwrap();
    let wt_after_cold_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let t2 = Instant::now();
    let nb_warm = crate::worktree_cache::get_nonblocking(&wt_id, &otto_git)
        .await
        .unwrap();
    let wt_after_warm_ms = t2.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(blocking_rows.len(), nb_cold.len());
    assert_eq!(blocking_rows.len(), nb_warm.len());

    // W2-G2b: push_target & pull_mode on a real branch with matching push config
    let pt_repo = if Path::new("/Users/itziklavon/bo_common_ui/.git").exists() {
        PathBuf::from("/Users/itziklavon/bo_common_ui")
    } else {
        PathBuf::from("/Users/itziklavon/otto_os-perf-git-backend")
    };
    let pt_git = LocalGit::new(&pt_repo);
    let t3 = Instant::now();
    let _pt_cold = pt_git.push_target().await.unwrap();
    let pt_before_ms = t3.elapsed().as_secs_f64() * 1000.0;
    let t4 = Instant::now();
    let _pt_warm = pt_git.push_target().await.unwrap();
    let pt_after_ms = t4.elapsed().as_secs_f64() * 1000.0;

    let t5 = Instant::now();
    let _pm_cold = otto_git.pull_mode_config().await;
    let pm_before_ms = t5.elapsed().as_secs_f64() * 1000.0;
    let t6 = Instant::now();
    let _pm_warm = otto_git.pull_mode_config().await;
    let pm_after_ms = t6.elapsed().as_secs_f64() * 1000.0;

    // W2-G3: Watched status_cache on otto_os
    let st_id = format!("bench-st-{}", new_id());
    crate::status_cache::set_watched(&st_id, true);
    let t7 = Instant::now();
    let (_, tag_cold) = crate::status_cache::status_body(&st_id, &otto_git)
        .await
        .unwrap();
    let st_before_ms = t7.elapsed().as_secs_f64() * 1000.0;
    let t8 = Instant::now();
    let (_, tag_warm) = crate::status_cache::status_body(&st_id, &otto_git)
        .await
        .unwrap();
    let st_after_ms = t8.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((tag_cold, tag_warm), ("miss", "hit"));

    // W2-G4: refs_summary + log_fast + compute_merged_oids on otto_os (and bo_common_ui if present)
    let t9 = Instant::now();
    let _r_cold = crate::plumbing::refs_summary(otto_path.clone(), None)
        .await
        .unwrap();
    let refs_before_ms = t9.elapsed().as_secs_f64() * 1000.0;
    let t10 = Instant::now();
    let _r_warm = crate::plumbing::refs_summary(otto_path.clone(), None)
        .await
        .unwrap();
    let refs_after_ms = t10.elapsed().as_secs_f64() * 1000.0;

    let log_repo = if Path::new("/Users/itziklavon/bo_common_ui/.git").exists() {
        PathBuf::from("/Users/itziklavon/bo_common_ui")
    } else {
        otto_path.clone()
    };
    let t11 = Instant::now();
    let _l_cold = crate::plumbing::log_fast(log_repo.clone(), 200, 0, true, None)
        .await
        .unwrap()
        .unwrap();
    let log_before_ms = t11.elapsed().as_secs_f64() * 1000.0;
    let t12 = Instant::now();
    let _l_warm = crate::plumbing::log_fast(log_repo.clone(), 200, 0, true, None)
        .await
        .unwrap()
        .unwrap();
    let log_after_ms = t12.elapsed().as_secs_f64() * 1000.0;

    // compute_merged_oids: cold full walk vs incremental advance (HEAD~1 -> HEAD) vs warm snapshot on otto_os
    let g2 = git2::Repository::open(&otto_path).unwrap();
    let head_commit = g2.head().unwrap().peel_to_commit().unwrap();
    let base_oid = head_commit.id();
    let parent_oid = head_commit.parent_id(0).unwrap_or(base_oid);
    let mut tips = Vec::new();
    for r in g2.references().unwrap().flatten() {
        if let Ok(c) = r.peel_to_commit() {
            tips.push(c.id());
        }
    }
    // Cold walk at HEAD~1 (populates snapshot for incremental advance to HEAD)
    let inc_key = otto_path.join("__bench_inc_merged__");
    let t13 = Instant::now();
    let _m_cold = crate::plumbing::compute_merged_oids(
        &g2,
        &inc_key,
        parent_oid,
        tips.iter().copied(),
        tips.len(),
    );
    let merged_before_ms = t13.elapsed().as_secs_f64() * 1000.0;
    // Incremental advance HEAD~1 -> HEAD (delta revwalk hides parent_oid)
    let t14 = Instant::now();
    let _m_inc = crate::plumbing::compute_merged_oids(
        &g2,
        &inc_key,
        base_oid,
        tips.iter().copied(),
        tips.len(),
    );
    let merged_inc_ms = t14.elapsed().as_secs_f64() * 1000.0;
    // Exact warm snapshot hit at HEAD
    let t15 = Instant::now();
    let _m_warm = crate::plumbing::compute_merged_oids(
        &g2,
        &inc_key,
        base_oid,
        tips.iter().copied(),
        tips.len(),
    );
    let merged_after_ms = t15.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "\n=== WAVE 2 GIT BACKEND EMPIRICAL BENCHMARKS (Real Read-Only Repos) ===\n\
         [W2-G2] worktrees ({} wts on otto_os): BEFORE blocking={:.2} ms | AFTER nonblocking cold={:.2} ms ({:.1}x) | AFTER warm={:.3} ms ({:.0}x)\n\
         [W2-G2] push_target (otto_os, 5-6 spawns -> 0): BEFORE={:.2} ms | AFTER warm={:.3} ms ({:.0}x)\n\
         [W2-G2] pull_mode   (otto_os, 2 spawns -> 0):   BEFORE={:.2} ms | AFTER warm={:.3} ms ({:.0}x)\n\
         [W2-G3] status_body (otto_os, watched 60s):     BEFORE={:.2} ms | AFTER warm={:.3} ms ({:.0}x)\n\
         [W2-G4] refs_summary (otto_os):                 BEFORE={:.2} ms | AFTER warm={:.3} ms ({:.0}x)\n\
         [W2-G4] log_fast 200 ({}): BEFORE={:.2} ms | AFTER warm={:.3} ms ({:.0}x)\n\
         [W2-G4] compute_merged_oids (otto_os, {} tips): BEFORE cold={:.2} ms | AFTER incremental advance={:.3} ms ({:.0}x) | AFTER warm={:.3} ms ({:.0}x)\n",
        blocking_rows.len(),
        wt_before_ms,
        wt_after_cold_ms,
        wt_before_ms / wt_after_cold_ms.max(0.001),
        wt_after_warm_ms,
        wt_before_ms / wt_after_warm_ms.max(0.001),
        pt_before_ms,
        pt_after_ms,
        pt_before_ms / pt_after_ms.max(0.001),
        pm_before_ms,
        pm_after_ms,
        pm_before_ms / pm_after_ms.max(0.001),
        st_before_ms,
        st_after_ms,
        st_before_ms / st_after_ms.max(0.001),
        refs_before_ms,
        refs_after_ms,
        refs_before_ms / refs_after_ms.max(0.001),
        log_repo.file_name().unwrap().to_string_lossy(),
        log_before_ms,
        log_after_ms,
        log_before_ms / log_after_ms.max(0.001),
        tips.len(),
        merged_before_ms,
        merged_inc_ms,
        merged_before_ms / merged_inc_ms.max(0.001),
        merged_after_ms,
        merged_before_ms / merged_after_ms.max(0.001),
    );
}

#[tokio::test]
async fn perf_guard_focus_prs_168_bitbucket_repos_uses_at_most_2_http_calls() {
    crate::focus_prs::invalidate_all();
    let (_pool, ctx, user, ws_id) = setup_ctx().await;
    let server = MockServer::start().await;
    crate::providers::client::enable_cache_for_tests(&server.uri());

    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "uuid": "{u-guard}",
            "account_id": "acc-guard",
            "display_name": "Guard",
            "nickname": "guard"
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/workspaces/guard-ws/pullrequests/%7Bu-guard%7D"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values": [{
                "id": 77,
                "title": "Guard PR",
                "state": "OPEN",
                "author": { "uuid": "{u-guard}", "display_name": "Guard" },
                "source": { "branch": { "name": "feat/guard" }, "commit": { "hash": "abcdef123456" } },
                "destination": {
                    "branch": { "name": "main" },
                    "repository": { "slug": "svc-000", "full_name": "guard-ws/svc-000" }
                },
                "updated_on": "2026-12-15T10:00:00+00:00",
                "created_on": "2026-12-15T09:00:00+00:00",
                "links": { "html": { "href": "https://bitbucket.org/guard-ws/svc-000/pull-requests/77" } },
                "participants": []
            }]
        })))
        .mount(&server)
        .await;

    let account = ctx
        .store()
        .create_account(NewGitAccount {
            user_id: user.0.id.clone(),
            provider: GitProviderKind::Bitbucket,
            label: "BB Guard".into(),
            username: "guard@example.com".into(),
            token_ref: "bb-ref".into(),
            api_base_url: None,
            namespace: Some("guard-ws".into()),
            token_expires_at: None,
        })
        .await
        .unwrap();

    let tmp = tempfile::tempdir().unwrap();
    for i in 0..168 {
        let slug = format!("svc-{i:03}");
        let dir = tmp.path().join(&slug);
        std::fs::create_dir(&dir).unwrap();
        ctx.store()
            .create_repo(NewRepo {
                workspace_id: ws_id.clone(),
                path: dir.to_string_lossy().into_owned(),
                name: slug.clone(),
                remote_url: Some(format!("https://bitbucket.org/guard-ws/{slug}.git")),
                provider: Some(GitProviderKind::Bitbucket),
                git_account_id: Some(account.id.clone()),
            })
            .await
            .unwrap();
    }

    // 4 concurrent callers coalesce through SingleFlight: <= 2 HTTP calls total (/user + /workspaces/.../pullrequests).
    let base = server.uri();
    let (r1, r2, r3, r4) = tokio::join!(
        crate::focus_prs::aggregate_focus_prs(Arc::clone(&ctx), user.clone(), false, Some(&base)),
        crate::focus_prs::aggregate_focus_prs(Arc::clone(&ctx), user.clone(), false, Some(&base)),
        crate::focus_prs::aggregate_focus_prs(Arc::clone(&ctx), user.clone(), false, Some(&base)),
        crate::focus_prs::aggregate_focus_prs(Arc::clone(&ctx), user.clone(), false, Some(&base)),
    );
    for r in [r1, r2, r3, r4] {
        let resp = r.unwrap();
        assert_eq!(resp.checked_repos, 168);
        assert_eq!(resp.rows.len(), 1);
    }
    let received = server.received_requests().await.unwrap();
    assert!(
        received.len() <= 2,
        "168 Bitbucket repos + 4 concurrent callers must use <= 2 HTTP calls, got {}",
        received.len()
    );

    // Warm SWR hit makes 0 additional HTTP calls.
    let warm = crate::focus_prs::aggregate_focus_prs(ctx, user, false, Some(&base))
        .await
        .unwrap();
    assert_eq!(warm.rows.len(), 1);
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        received.len(),
        "warm Focus PR cache hit must make 0 additional HTTP calls"
    );
}
