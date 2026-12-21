//! `post_one` with a workflow review (stored as PR 0) and the run's real PR
//! number: the forge is a wiremock GitLab, the review of MR `!7`.
#![allow(clippy::disallowed_methods)] // test fixtures: a git checkout and an in-memory secret
use super::*;
use otto_core::domain::{CommentSeverity, GitProviderKind};
use otto_state::{NewGitAccount, NewRepo};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MR: &str = "/api/v4/projects/team%2Fapp/merge_requests/7";

struct Rig {
    ctx: ServerCtx,
    user: otto_core::domain::User,
    review_id: Id,
    checkout: std::path::PathBuf,
    gitlab: MockServer,
    _tmp: tempfile::TempDir,
}

async fn rig() -> Rig {
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = otto_state::db::test_pool().await;
    let ctx = ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("owner", "unused", "Owner", true)
        .await
        .unwrap();
    let ws = ctx
        .workspaces
        .create("Post", tmp.path().to_str().unwrap(), &user.id)
        .await
        .unwrap();
    let gitlab = MockServer::start().await;
    ctx.secrets.put("gl-post-one", "glpat-test").unwrap();
    let account = ctx
        .git_store
        .create_account(NewGitAccount {
            user_id: user.id.clone(),
            provider: GitProviderKind::Gitlab,
            label: "gitlab".into(),
            username: "owner".into(),
            token_ref: "gl-post-one".into(),
            api_base_url: Some(gitlab.uri()),
            namespace: None,
            token_expires_at: None,
        })
        .await
        .unwrap();
    let remote = "ssh://git@gitlab.ssh.example/team/app.git";
    let checkout = tmp.path().join("repo");
    std::fs::create_dir_all(&checkout).unwrap();
    for args in [
        &["init", "-q"][..],
        &["remote", "add", "origin", remote][..],
    ] {
        let out = otto_git::hardened_std_command()
            .current_dir(&checkout)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    let repo = ctx
        .git_store
        .create_repo(NewRepo {
            workspace_id: ws.id.clone(),
            name: "app".into(),
            path: checkout.to_string_lossy().into_owned(),
            remote_url: Some(remote.into()),
            provider: Some(GitProviderKind::Gitlab),
            git_account_id: Some(account.id.clone()),
        })
        .await
        .unwrap();
    // A workflow review: stored as the local sentinel, its PR comes from the run.
    let review = ctx
        .reviews_store
        .create_review(&repo.id, LOCAL_REVIEW_PR_NUMBER)
        .await
        .unwrap();
    Rig {
        ctx,
        user,
        review_id: review.id,
        checkout,
        gitlab,
        _tmp: tmp,
    }
}

impl Rig {
    async fn comment(&self) -> Id {
        self.ctx
            .reviews_store
            .add_comment(
                &self.review_id,
                None,
                None,
                CommentSeverity::Warn,
                "unchecked error",
            )
            .await
            .unwrap()
            .id
    }
    async fn post(&self, id: &Id) -> PostOutcome {
        post_one(&self.ctx, &self.user, id, 7, false).await.unwrap()
    }
    async fn posts(&self) -> usize {
        let all = self.gitlab.received_requests().await.unwrap_or_default();
        all.iter().filter(|r| r.method.as_str() == "POST").count()
    }
}

fn note(status: u16) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(serde_json::json!({"id": 11, "body": "x"}))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workflow_review_posts_to_the_runs_pr_once_without_learning() {
    let r = rig().await;
    Mock::given(method("POST"))
        .and(path(format!("{MR}/notes")))
        .respond_with(note(201))
        .mount(&r.gitlab)
        .await;
    let id = r.comment().await;
    let PostOutcome::Posted(c) = r.post(&id).await else {
        panic!("posted to PR 7 although the review is stored as PR 0");
    };
    assert!(c.posted && c.state == CommentState::Approved);
    assert!(matches!(r.post(&id).await, PostOutcome::AlreadyPosted(_)));
    assert_eq!(r.posts().await, 1, "never re-posted");
    // An automated post is not a person's approval: no review file appended.
    assert!(!r.checkout.join(".otto").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_post_returns_the_forge_error_and_can_be_posted_later() {
    let r = rig().await;
    let refused = Mock::given(method("POST"))
        .and(path(format!("{MR}/notes")))
        .respond_with(note(500))
        .mount_as_scoped(&r.gitlab)
        .await;
    let id = r.comment().await;
    let PostOutcome::Failed(c, why) = r.post(&id).await else {
        panic!("a 500 is not posted");
    };
    assert!(!c.posted && c.state == CommentState::Approved);
    assert!(
        !why.trim().is_empty(),
        "the forge's error text reaches the caller"
    );
    drop(refused);
    Mock::given(method("POST"))
        .and(path(format!("{MR}/notes")))
        .respond_with(note(201))
        .mount(&r.gitlab)
        .await;
    assert!(
        matches!(r.post(&id).await, PostOutcome::Posted(_)),
        "the claim was released"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_comment_is_never_posted() {
    let r = rig().await;
    let id = r.comment().await;
    r.ctx
        .reviews_store
        .set_comment_state(&id, CommentState::Declined, false)
        .await
        .unwrap();
    assert!(matches!(r.post(&id).await, PostOutcome::Declined));
    assert_eq!(r.posts().await, 0);
}

/// The author pushed after the review (MR head `def5678…`, reviewed
/// `abc1234…`): GitLab refuses the pinned anchor, and the general-comment
/// fallback says which commit the cited `path:line` refers to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_moved_head_falls_back_to_a_general_comment_noting_the_reviewed_commit() {
    let r = rig().await;
    let plan: otto_core::domain::ReviewScopePlan = serde_json::from_value(serde_json::json!({
        "head_sha": "abc1234def0000", "summary": "", "lenses": []
    }))
    .unwrap();
    r.ctx
        .reviews_store
        .set_scope_plan(&r.review_id, &plan)
        .await
        .unwrap();
    Mock::given(method("GET"))
        .and(path(MR))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "iid": 7, "diff_refs": { "head_sha": "def5678aaaa0000", "base_sha": "b", "start_sha": "s" }
        })))
        .mount(&r.gitlab)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{MR}/notes")))
        .and(wiremock::matchers::body_string_contains(
            "Reviewed at abc1234",
        ))
        .respond_with(note(201))
        .expect(1)
        .mount(&r.gitlab)
        .await;
    let id = r
        .ctx
        .reviews_store
        .add_comment(
            &r.review_id,
            Some("src/x.rs"),
            Some(12),
            CommentSeverity::Warn,
            "bug",
        )
        .await
        .unwrap()
        .id;
    assert!(matches!(r.post(&id).await, PostOutcome::Posted(_)));
    let all = r.gitlab.received_requests().await.unwrap_or_default();
    assert!(
        !all.iter().any(|q| q.url.path().ends_with("/discussions")),
        "never anchored on the moved head"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reviewed_note_marks_only_anchored_fallbacks() {
    let r = rig().await;
    let mut c = r
        .ctx
        .reviews_store
        .add_comment(
            &r.review_id,
            Some("a.rs"),
            Some(3),
            CommentSeverity::Warn,
            "x",
        )
        .await
        .unwrap();
    assert!(with_reviewed_note("b".into(), &c, Some("abc1234ffff"))
        .starts_with("_Reviewed at abc1234_"));
    assert_eq!(with_reviewed_note("b".into(), &c, None), "b");
    c.path = None;
    assert_eq!(with_reviewed_note("b".into(), &c, Some("abc1234ffff")), "b");
}

/// A file-level comment (path, no line) refused for its anchor (Bitbucket's
/// Conflict after a push) is retried as a general comment naming the file
/// and the reviewed commit, like a line comment; one with no path is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_comment_refused_after_a_push_falls_back_to_a_general_comment() {
    let r = rig().await;
    let mut c = r
        .ctx
        .reviews_store
        .add_comment(
            &r.review_id,
            Some("src/x.rs"),
            None,
            CommentSeverity::Warn,
            "x",
        )
        .await
        .unwrap();
    let moved = Error::Conflict("PR changed — re-check".into());
    assert!(falls_back_to_general(&c, &moved));
    assert!(!falls_back_to_general(
        &c,
        &Error::Upstream("502: bad gateway".into())
    ));
    let body = with_reviewed_note(general_comment_body(&c), &c, Some("abc1234ffff"));
    assert!(body.starts_with("_Reviewed at abc1234_"), "{body}");
    assert!(body.contains("**`src/x.rs`**"), "{body}");
    c.path = None;
    assert!(!falls_back_to_general(&c, &moved));
}
