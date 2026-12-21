//! `post_one`, `post_one_with_options`, `preview_batch_post`, and `post_batch`
//! against a wiremock GitLab MR `!7`: workflow reviews, anchor preservation
//! (deletion + addition on the same file, reviewed commit SHA), explicit
//! general-comment fallback confirmation, and 5-comment partial delivery with
//! interruption after 3 acknowledgements + idempotent thread reconciliation.
#![allow(clippy::disallowed_methods)] // test fixtures: a git checkout and an in-memory secret
use super::*;
use crate::modules::review::LOCAL_REVIEW_PR_NUMBER;
use otto_core::api::{PrComment, PrCommentSide};
use otto_core::domain::CommentState;
use otto_core::domain::{CommentSeverity, GitProviderKind};
use otto_core::Error;
use otto_review::delivery::{post_batch_with_control, AckHook, BatchControl};
use otto_review::engine::general_comment_body;
use otto_state::{NewGitAccount, NewRepo, ReviewRunContext};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MR: &str = "/api/v4/projects/team%2Fapp/merge_requests/7";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_NEW: &str = "cccccccccccccccccccccccccccccccccccccccc";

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
        self.add_comment(None, None, "unchecked error").await
    }
    async fn add_comment(&self, p: Option<&str>, line: Option<u32>, body: &str) -> Id {
        self.ctx
            .reviews_store
            .add_comment(&self.review_id, p, line, CommentSeverity::Warn, body)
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
    async fn post_bodies(&self, suffix: &str) -> Vec<serde_json::Value> {
        self.gitlab
            .received_requests()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.method.as_str() == "POST" && r.url.path().ends_with(suffix))
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect()
    }
    async fn mount_mr_get(&self, head_sha: &str, discussions: serde_json::Value) {
        Mock::given(method("GET"))
            .and(path(MR))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "iid": 7,
                "title": "PR",
                "state": "opened",
                "source_branch": "feat",
                "target_branch": "main",
                "updated_at": "2026-12-20T00:00:00Z",
                "web_url": "https://gitlab.example/team/app/-/merge_requests/7",
                "diff_refs": {"base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "start_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "head_sha": head_sha}
            })))
            .mount(&self.gitlab)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{MR}/discussions")))
            .respond_with(ResponseTemplate::new(200).set_body_json(discussions))
            .mount(&self.gitlab)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{MR}/approvals")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&self.gitlab)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 1})))
            .mount(&self.gitlab)
            .await;
    }
}

fn note(status: u16) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({"id": 11, "body": "x"}))
}

fn discussion(id: &str, body: &str) -> ResponseTemplate {
    ResponseTemplate::new(201).set_body_json(json!({
        "id": id,
        "notes": [{
            "id": 100,
            "body": body,
            "author": {"name": "owner"},
            "created_at": "2026-12-20T00:00:00Z"
        }]
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mixed_review_batch_is_rejected_before_any_forge_request_or_claim() {
    let r = rig().await;
    let store = &r.ctx.reviews_store;
    let local = r.comment().await;
    let review = store.get_review(&r.review_id).await.unwrap();
    let other = store.create_review(&review.repo_id, 8).await.unwrap();
    let foreign = store
        .add_comment(
            &other.id,
            None,
            None,
            CommentSeverity::Warn,
            "private draft",
        )
        .await
        .unwrap();
    let req = BatchPostReq {
        items: [&local, &foreign.id]
            .into_iter()
            .map(|id| BatchCommentItemReq {
                comment_id: id.clone(),
                anchor: CommentAnchorOverride::default(),
                allow_general_fallback: false,
            })
            .collect(),
        allow_general_fallback: false,
    };
    assert!(matches!(
        preview_batch_post(&r.ctx, &r.user, &r.review_id, Some(7), &req).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        post_batch(&r.ctx, &r.user, &r.review_id, Some(7), &req, false, None).await,
        Err(Error::NotFound(_))
    ));
    assert!(r.gitlab.received_requests().await.unwrap().is_empty());
    for id in [&local, &foreign.id] {
        let row = store.get_comment(id).await.unwrap();
        assert_eq!(row.state, CommentState::Draft);
        assert!(!row.posted);
    }
}

#[test]
fn content_matches_require_forge_ownership_for_inline_fallback_and_general_comments() {
    let mut draft = ReviewComment {
        id: "draft".into(),
        review_id: "review".into(),
        path: Some("src/app.rs".into()),
        line: Some(2),
        severity: CommentSeverity::Warn,
        body: "Finding".into(),
        state: CommentState::Draft,
        posted: false,
        created_at: chrono::Utc::now(),
    };
    let anchor = CommentAnchor {
        path: draft.path.clone(),
        line: draft.line,
        ..Default::default()
    };
    let mut root: PrComment = serde_json::from_value(json!({
        "id": "thread", "author": "owner", "created_at": "2026-12-20T00:00:00Z",
        "body": draft.body, "path": draft.path, "line": draft.line, "replies": []
    }))
    .unwrap();
    let check = |draft: &ReviewComment, anchor: &CommentAnchor, root: &mut PrComment| {
        for owned in [false, true] {
            root.can_edit = owned;
            assert_eq!(
                match_existing_thread(draft, anchor, std::slice::from_ref(root), None).is_some(),
                owned
            );
        }
    };
    check(&draft, &anchor, &mut root);
    root.path = None;
    root.line = None;
    root.body = general_comment_body(&draft);
    check(&draft, &anchor, &mut root);
    draft.path = None;
    draft.line = None;
    root.body = draft.body.clone();
    check(&draft, &CommentAnchor::default(), &mut root);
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
    let PostOutcome::Posted(c, _) = r.post(&id).await else {
        panic!("posted to PR 7 although the review is stored as PR 0");
    };
    assert!(c.posted && c.state == CommentState::Approved);
    assert!(matches!(
        r.post(&id).await,
        PostOutcome::AlreadyPosted(_, _)
    ));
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
        matches!(r.post(&id).await, PostOutcome::Posted(_, _)),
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

/// OT-15.26: Preview and post a deletion (`Old`/LEFT) and an addition
/// (`New`/RIGHT) on the SAME file and line number, preserving side and
/// reviewed commit SHA.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_and_post_deletion_and_addition_on_same_file_preserves_side_and_commit() {
    let r = rig().await;
    let diff = "\
diff --git a/src/auth.rs b/src/auth.rs
--- a/src/auth.rs
+++ b/src/auth.rs
@@ -10,3 +10,3 @@
 fn check() {
-    allow_all();
+    require_token();
 }
";
    r.ctx
        .reviews_store
        .set_diff(&r.review_id, diff)
        .await
        .unwrap();
    r.ctx
        .reviews_store
        .set_run_context(
            &r.review_id,
            &ReviewRunContext {
                source_branch: Some("feat".into()),
                cwd: None,
                head_sha: Some(SHA_B.into()),
            },
        )
        .await
        .unwrap();
    r.mount_mr_get(SHA_B, json!([])).await;
    Mock::given(method("POST"))
        .and(path(format!("{MR}/discussions")))
        .respond_with(discussion("disc-1", "ok"))
        .mount(&r.gitlab)
        .await;

    let c_del = r
        .add_comment(Some("src/auth.rs"), Some(11), "Why remove allow_all?")
        .await;
    let c_add = r
        .add_comment(
            Some("src/auth.rs"),
            Some(11),
            "Check require_token error path",
        )
        .await;

    let req = BatchPostReq {
        items: vec![
            BatchCommentItemReq {
                comment_id: c_del.clone(),
                anchor: CommentAnchorOverride {
                    side: Some(PrCommentSide::Old),
                    ..Default::default()
                },
                allow_general_fallback: false,
            },
            BatchCommentItemReq {
                comment_id: c_add.clone(),
                anchor: CommentAnchorOverride {
                    side: Some(PrCommentSide::New),
                    ..Default::default()
                },
                allow_general_fallback: false,
            },
        ],
        allow_general_fallback: false,
    };

    // 1. Preview preserves both sides and the reviewed commit SHA.
    let preview = preview_batch_post(&r.ctx, &r.user, &r.review_id, Some(7), &req)
        .await
        .unwrap();
    assert!(!preview.head_moved);
    assert_eq!(preview.reviewed_head_sha.as_deref(), Some(SHA_B));
    assert_eq!(preview.items.len(), 2);
    assert_eq!(preview.items[0].status, PreviewCommentStatus::Ready);
    assert_eq!(preview.items[0].anchor.side, Some(PrCommentSide::Old));
    assert_eq!(preview.items[0].anchor.old_line, Some(11));
    assert_eq!(preview.items[0].anchor.commit_id.as_deref(), Some(SHA_B));
    assert_eq!(preview.items[1].status, PreviewCommentStatus::Ready);
    assert_eq!(preview.items[1].anchor.side, Some(PrCommentSide::New));
    assert_eq!(preview.items[1].anchor.old_line, None);
    assert_eq!(preview.items[1].anchor.commit_id.as_deref(), Some(SHA_B));

    // 2. Submit sends distinct LEFT (old_line) and RIGHT (new_line) payloads.
    let report = post_batch(&r.ctx, &r.user, &r.review_id, Some(7), &req, false, None)
        .await
        .unwrap();
    assert_eq!(report.acknowledged, 2);
    let sent = r.post_bodies("/discussions").await;
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["position"]["old_line"], 11);
    assert!(sent[0]["position"].get("new_line").is_none());
    assert_eq!(sent[1]["position"]["new_line"], 11);
    assert!(sent[1]["position"].get("old_line").is_none());

    // Delivery receipts are persisted for both comments.
    let receipts = load_delivery_receipts(&r.ctx, &r.review_id).await;
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[&c_del].anchor.side, Some(PrCommentSide::Old));
    assert_eq!(receipts[&c_add].anchor.side, Some(PrCommentSide::New));
}

/// OT-15.26: Submit 5 draft comments, interrupt after 3 acknowledgements,
/// then retry: match existing threads (including a comment whose local DB flag
/// wasn't saved before crash), preserve remaining drafts, retry ONLY the
/// missing valid comment, and mark outdated lines for re-anchoring.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batch_five_drafts_interrupt_after_three_reconciles_existing_and_marks_outdated() {
    let r = rig().await;
    let diff = "\
diff --git a/src/app.rs b/src/app.rs
--- a/src/app.rs
+++ b/src/app.rs
@@ -1,2 +1,6 @@
 fn a() {}
+fn b() {}
+fn c() {}
+fn d() {}
+fn e() {}
 fn end() {}
";
    r.ctx
        .reviews_store
        .set_diff(&r.review_id, diff)
        .await
        .unwrap();
    r.ctx
        .reviews_store
        .set_run_context(
            &r.review_id,
            &ReviewRunContext {
                source_branch: Some("feat".into()),
                cwd: None,
                head_sha: Some(SHA_B.into()),
            },
        )
        .await
        .unwrap();

    let c1 = r
        .add_comment(Some("src/app.rs"), Some(2), "Finding 1")
        .await;
    let c2 = r
        .add_comment(Some("src/app.rs"), Some(3), "Finding 2")
        .await;
    let c3 = r
        .add_comment(Some("src/app.rs"), Some(4), "Finding 3")
        .await;
    let c4 = r
        .add_comment(Some("src/app.rs"), Some(5), "Finding 4")
        .await;
    // Outdated line (99 is not in the diff).
    let c5 = r
        .add_comment(Some("src/app.rs"), Some(99), "Finding 5 outdated")
        .await;

    let req = BatchPostReq {
        items: [&c1, &c2, &c3, &c4, &c5]
            .into_iter()
            .map(|id| BatchCommentItemReq {
                comment_id: id.clone(),
                anchor: CommentAnchorOverride::default(),
                allow_general_fallback: false,
            })
            .collect(),
        allow_general_fallback: false,
    };

    // Attempt 1: empty PR discussions, interrupt right after 3 acknowledgements.
    let scope1 = Mock::given(method("GET"))
        .and(path(format!("{MR}/discussions")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount_as_scoped(&r.gitlab)
        .await;
    Mock::given(method("GET"))
        .and(path(MR))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "iid": 7,
            "title": "PR",
            "state": "opened",
            "source_branch": "feat",
            "target_branch": "main",
            "updated_at": "2026-12-20T00:00:00Z",
            "web_url": "https://gitlab.example/team/app/-/merge_requests/7",
            "diff_refs": {"base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "start_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "head_sha": SHA_B}
        })))
        .mount(&r.gitlab)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{MR}/approvals")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&r.gitlab)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 1})))
        .mount(&r.gitlab)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{MR}/discussions")))
        .respond_with(discussion("disc-ack", "ok"))
        .mount(&r.gitlab)
        .await;

    let interrupt = Arc::new(AtomicBool::new(false));
    let flag_for_hook = Arc::clone(&interrupt);
    let hook: AckHook = Arc::new(move |ack_count, _| {
        if ack_count == 3 {
            flag_for_hook.store(true, Ordering::SeqCst);
        }
    });

    let first = post_batch_with_control(
        &r.ctx,
        &r.user,
        &r.review_id,
        Some(7),
        &req,
        false,
        BatchControl {
            interrupt: Some(interrupt),
            on_ack: Some(hook),
        },
    )
    .await
    .unwrap();
    assert!(first.interrupted);
    assert_eq!(first.acknowledged, 3);
    assert_eq!(first.remaining_drafts, 2);
    assert_eq!(r.post_bodies("/discussions").await.len(), 3);

    // Remaining comments c4 and c5 are preserved as Draft (posted == false).
    for remaining in [&c4, &c5] {
        let row = r.ctx.reviews_store.get_comment(remaining).await.unwrap();
        assert_eq!(row.state, CommentState::Draft);
        assert!(!row.posted);
    }

    // Simulate c3 having been acknowledged on the forge right as local state crashed
    // before committing `posted = 1`, while live PR discussions now carry c1..c3.
    r.ctx
        .reviews_store
        .set_comment_state(&c3, CommentState::Draft, false)
        .await
        .unwrap();
    drop(scope1);
    Mock::given(method("GET"))
        .and(path(format!("{MR}/discussions")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "d1", "notes": [{"id": 1, "body": "Finding 1", "author": {"id": 1, "name": "owner"}, "created_at": "2026-12-20T00:00:00Z", "position": {"new_path": "src/app.rs", "new_line": 2}}]},
            {"id": "d2", "notes": [{"id": 2, "body": "Finding 2", "author": {"id": 1, "name": "owner"}, "created_at": "2026-12-20T00:00:00Z", "position": {"new_path": "src/app.rs", "new_line": 3}}]},
            {"id": "d3", "notes": [{"id": 3, "body": "Finding 3", "author": {"id": 1, "name": "owner"}, "created_at": "2026-12-20T00:00:00Z", "position": {"new_path": "src/app.rs", "new_line": 4}}]},
            // Same display name and content as c4, different account than /user.
            {"id": "d4", "notes": [{"id": 4, "body": "Finding 4", "author": {"id": 2, "name": "owner"}, "created_at": "2026-12-20T00:00:00Z", "position": {"new_path": "src/app.rs", "new_line": 5}}]}
        ])))
        .mount(&r.gitlab)
        .await;

    // Attempt 2 (retry): c1 & c2 already posted, c3 matched existing thread,
    // ONLY c4 is posted (1 new POST), and c5 is marked outdated for re-anchoring!
    let retry = post_batch(&r.ctx, &r.user, &r.review_id, Some(7), &req, false, None)
        .await
        .unwrap();
    assert!(!retry.interrupted);
    assert_eq!(retry.already_posted, 2);
    assert_eq!(retry.matched_existing, 1);
    assert_eq!(retry.acknowledged, 1);
    assert_eq!(retry.outdated, 1);
    assert_eq!(retry.remaining_drafts, 1);

    assert_eq!(
        retry.items[0].outcome,
        BatchCommentOutcomeKind::AlreadyPosted
    );
    assert_eq!(
        retry.items[1].outcome,
        BatchCommentOutcomeKind::AlreadyPosted
    );
    assert_eq!(
        retry.items[2].outcome,
        BatchCommentOutcomeKind::MatchedExisting
    );
    assert_eq!(retry.items[2].thread_id.as_deref(), Some("d3"));
    assert_eq!(retry.items[3].outcome, BatchCommentOutcomeKind::Posted);
    assert_eq!(
        retry.items[4].outcome,
        BatchCommentOutcomeKind::OutdatedNeedsReanchor
    );
    assert!(retry.items[4].anchor.outdated);

    // Exactly 1 new POST on retry (total 4 discussions across both attempts).
    assert_eq!(r.post_bodies("/discussions").await.len(), 4);
    assert_eq!(r.post_bodies("/notes").await.len(), 0, "no silent fallback");

    // c3 was reconciled to posted=true; c5 stays preserved as Draft for re-anchoring.
    let c3_row = r.ctx.reviews_store.get_comment(&c3).await.unwrap();
    assert!(c3_row.posted && c3_row.state == CommentState::Approved);
    let c5_row = r.ctx.reviews_store.get_comment(&c5).await.unwrap();
    assert!(!c5_row.posted && c5_row.state == CommentState::Draft);
}

/// OT-15.26: A rejected inline anchor MUST require explicit confirmation
/// (`allow_general_fallback: true`) before posting a general comment, and a
/// moved PR head MUST be marked outdated without ever falling back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_anchor_requires_confirmation_and_moved_head_never_falls_back() {
    let r = rig().await;
    r.ctx
        .reviews_store
        .set_run_context(
            &r.review_id,
            &ReviewRunContext {
                source_branch: Some("feat".into()),
                cwd: None,
                head_sha: Some(SHA_B.into()),
            },
        )
        .await
        .unwrap();

    let scope_b = Mock::given(method("GET"))
        .and(path(MR))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "iid": 7,
            "diff_refs": {"base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "start_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "head_sha": SHA_B}
        })))
        .mount_as_scoped(&r.gitlab)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{MR}/discussions")))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(json!({"message": "400 Bad request - line_code is invalid"})),
        )
        .mount(&r.gitlab)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{MR}/notes")))
        .and(body_string_contains("a.rs:3"))
        .respond_with(note(201))
        .mount(&r.gitlab)
        .await;

    let cid = r.add_comment(Some("a.rs"), Some(3), "check null").await;

    // 1. Without confirmation → NeedsFallbackConfirmation, 0 general notes, stays Draft.
    let unconfirmed = post_one_with_options(
        &r.ctx,
        &r.user,
        &cid,
        7,
        false,
        &PostOptions {
            allow_general_fallback: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        unconfirmed,
        PostOutcome::NeedsFallbackConfirmation { .. }
    ));
    assert_eq!(r.post_bodies("/notes").await.len(), 0);
    let stored = r.ctx.reviews_store.get_comment(&cid).await.unwrap();
    assert!(!stored.posted && stored.state == CommentState::Draft);

    // 2. With explicit confirmation → posts ONE general note citing a.rs:3.
    let confirmed = post_one_with_options(
        &r.ctx,
        &r.user,
        &cid,
        7,
        false,
        &PostOptions {
            allow_general_fallback: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let PostOutcome::Posted(c, receipt) = confirmed else {
        panic!("confirmed fallback should post");
    };
    assert!(c.posted && receipt.posted_as_general_fallback);
    assert_eq!(r.post_bodies("/notes").await.len(), 1);

    // 3. Moved PR head → OutdatedNeedsReanchor even when allow_general_fallback=true.
    drop(scope_b);
    Mock::given(method("GET"))
        .and(path(MR))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "iid": 7,
            "diff_refs": {"base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "start_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "head_sha": SHA_NEW}
        })))
        .mount(&r.gitlab)
        .await;
    let cid2 = r.add_comment(Some("a.rs"), Some(4), "on stale head").await;
    let stale = post_one_with_options(
        &r.ctx,
        &r.user,
        &cid2,
        7,
        false,
        &PostOptions {
            allow_general_fallback: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(matches!(stale, PostOutcome::OutdatedNeedsReanchor { .. }));
    assert_eq!(
        r.post_bodies("/notes").await.len(),
        1,
        "moved head never falls back"
    );
}

/// OT-15.26: Retrying a deletion (`Old`/LEFT) MUST NOT reconcile against an
/// addition (`New`/RIGHT), an unspecified-side inline comment, or an unrelated
/// author's comment (`can_edit: false`) with identical path, line, and body.
#[test]
fn match_existing_thread_rejects_opposite_side_unspecified_side_and_unrelated_author() {
    let comment = ReviewComment {
        id: "c-del".into(),
        review_id: "r1".into(),
        path: Some("src/auth.rs".into()),
        line: Some(11),
        severity: CommentSeverity::Bug,
        body: "Missing expiry check".into(),
        state: CommentState::Approved,
        posted: false,
        created_at: chrono::Utc::now(),
    };
    let anchor = CommentAnchor {
        path: Some("src/auth.rs".into()),
        line: Some(11),
        side: Some(PrCommentSide::Old),
        old_line: Some(11),
        old_path: None,
        commit_id: Some(SHA_B.into()),
        outdated: false,
        outdated_reason: None,
    };
    let mk = |id: &str, side: Option<PrCommentSide>, can_edit: bool| PrComment {
        id: id.into(),
        author: if can_edit {
            "me".into()
        } else {
            "stranger".into()
        },
        body: "Missing expiry check".into(),
        path: Some("src/auth.rs".into()),
        line: Some(11),
        side,
        created_at: chrono::Utc::now(),
        replies: vec![],
        resolved: false,
        thread_id: Some(format!("t-{id}")),
        review_state: None,
        in_reply_to: None,
        reactions: vec![],
        can_react: false,
        can_edit,
        outdated: false,
    };

    // 1. Owned New-side addition on same path/line/body -> MUST NOT match deletion!
    assert!(match_existing_thread(
        &comment,
        &anchor,
        &[mk("1", Some(PrCommentSide::New), true)],
        None
    )
    .is_none());
    // 2. Owned inline comment with unspecified side -> MUST NOT match deletion!
    assert!(match_existing_thread(&comment, &anchor, &[mk("2", None, true)], None).is_none());
    // 3. Unrelated author's Old-side deletion -> MUST NOT match without receipt!
    assert!(match_existing_thread(
        &comment,
        &anchor,
        &[mk("3", Some(PrCommentSide::Old), false)],
        None
    )
    .is_none());
    // 4. Owned Old-side deletion -> DOES match!
    assert_eq!(
        match_existing_thread(
            &comment,
            &anchor,
            &[mk("4", Some(PrCommentSide::Old), true)],
            None
        )
        .map(|c| c.id.as_str()),
        Some("4")
    );
    // 5. Explicit server delivery receipt matches by external_id/thread_id.
    let receipt = StoredDeliveryReceipt {
        external_id: Some("3".into()),
        thread_id: Some("t-3".into()),
        anchor: anchor.clone(),
        posted_as_general_fallback: false,
        matched_existing: false,
        posted_at: String::new(),
    };
    assert_eq!(
        match_existing_thread(
            &comment,
            &anchor,
            &[mk("3", Some(PrCommentSide::Old), false)],
            Some(&receipt),
        )
        .map(|c| c.id.as_str()),
        Some("3")
    );
}
