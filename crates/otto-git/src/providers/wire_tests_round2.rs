//! Wiremock coverage for the round-2 PR features: "review requested from
//! you" (each forge's own filter, or GitHub's `requested_reviewers` rows) and
//! adding / removing reviewers on an existing PR.

use serde_json::json;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{GitProvider, RemoteRef};

fn rr(owner: &str) -> RemoteRef {
    RemoteRef {
        owner: owner.into(),
        repo: "app".into(),
    }
}

async fn ok_json(server: &MockServer, verb: &str, at: &str, body: serde_json::Value) {
    Mock::given(method(verb))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn gh_pr(number: u64, reviewers: serde_json::Value) -> serde_json::Value {
    json!({
        "number": number, "title": format!("pr {number}"), "state": "open",
        "user": { "login": "author", "id": 1 },
        "head": { "ref": "feat", "sha": "abc1234def" }, "base": { "ref": "main" },
        "updated_at": "2026-11-12T10:00:00Z", "html_url": "https://x/1",
        "requested_reviewers": reviewers,
    })
}

#[tokio::test]
/// G-361: one search request returns exactly the PRs asking this account
/// (or one of its teams); the open-PR list is never paged through.
async fn github_review_requested_comes_from_one_search() {
    let server = MockServer::start().await;
    ok_json(&server, "GET", "/user", json!({ "login": "me", "id": 7 })).await;
    Mock::given(method("GET"))
        .and(path("/search/issues"))
        .and(query_param(
            "q",
            "is:pr is:open review-requested:@me repo:acme/app",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "total_count": 2, "items": [{ "number": 1 }, { "number": 4 }],
        })))
        .expect(1)
        .mount(&server)
        .await;
    // A team request: the row names no person, still asks you.
    ok_json(
        &server,
        "GET",
        "/repos/acme/app/pulls/1",
        gh_pr(1, json!([{ "login": "me", "id": 7 }])),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme/app/pulls/4",
        gh_pr(4, json!([])),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/app/pulls"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(0)
        .mount(&server)
        .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    let page = gh.list_review_requested(&rr("acme"), 1, 50).await.unwrap();
    let rows: Vec<(u64, bool)> = page.items.iter().map(|p| (p.number, p.asks_me)).collect();
    assert_eq!(rows, vec![(1, true), (4, true)]);
    assert!(!page.has_more);
}

#[tokio::test]
async fn bitbucket_review_requested_filters_by_the_uuid() {
    let server = MockServer::start().await;
    ok_json(&server, "GET", "/user", json!({ "uuid": "{U-1}" })).await;
    Mock::given(method("GET"))
        .and(path("/repositories/acme/app/pullrequests"))
        .and(query_param(
            "q",
            r#"reviewers.uuid="{u-1}" AND state="OPEN""#,
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "values": [], "next": "x" })),
        )
        .mount(&server)
        .await;
    let bb = super::bitbucket::Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    let page = bb.list_review_requested(&rr("acme"), 1, 50).await.unwrap();
    assert!(page.items.is_empty());
    assert!(page.has_more, "Bitbucket's `next` cursor is the signal");
}

#[tokio::test]
async fn gitlab_review_requested_sends_reviewer_id() {
    let server = MockServer::start().await;
    ok_json(&server, "GET", "/api/v4/user", json!({ "id": 42 })).await;
    Mock::given(method("GET"))
        .and(path("/api/v4/projects/acme%2Fapp/merge_requests"))
        .and(query_param("reviewer_id", "42"))
        .and(query_param("state", "opened"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    let page = gl.list_review_requested(&rr("acme"), 1, 50).await.unwrap();
    assert!(page.items.is_empty());
}

#[tokio::test]
async fn github_set_reviewers_posts_additions_and_deletes_removals() {
    let server = MockServer::start().await;
    let at = "/repos/acme/app/pulls/5/requested_reviewers";
    Mock::given(method("POST"))
        .and(path(at))
        .and(body_json(json!({ "reviewers": ["ann"] })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "number": 5 })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(at))
        .and(body_json(json!({ "reviewers": ["bob"] })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "number": 5 })))
        .expect(1)
        .mount(&server)
        .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    gh.set_reviewers(&rr("acme"), 5, &["ann".into()], &["bob".into()])
        .await
        .unwrap();
}

#[tokio::test]
async fn bitbucket_set_reviewers_puts_the_whole_new_list() {
    let server = MockServer::start().await;
    // An owner of its own: the workspace-member list is memoised per process.
    let pr = "/repositories/acme-round2/app/pullrequests/9";
    ok_json(
        &server,
        "GET",
        pr,
        json!({ "reviewers": [
            { "uuid": "{a}", "display_name": "Ann Lee", "nickname": "ann" },
            { "uuid": "{b}", "display_name": "Bob", "nickname": "bob" },
        ] }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/workspaces/acme-round2/members",
        json!({ "values": [{ "user": { "uuid": "{c}", "nickname": "carl", "display_name": "Carl" } }] }),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path(pr))
        .and(body_json(
            json!({ "reviewers": [{ "uuid": "{a}" }, { "uuid": "{c}" }] }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 9 })))
        .expect(1)
        .mount(&server)
        .await;
    let bb = super::bitbucket::Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    bb.set_reviewers(&rr("acme-round2"), 9, &["carl".into()], &["Bob".into()])
        .await
        .unwrap();
}

#[tokio::test]
async fn bitbucket_set_reviewers_refuses_an_unknown_name_before_writing() {
    let server = MockServer::start().await;
    let pr = "/repositories/acme-round2b/app/pullrequests/9";
    ok_json(&server, "GET", pr, json!({ "reviewers": [] })).await;
    Mock::given(method("PUT"))
        .and(path(pr))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let bb = super::bitbucket::Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    let err = bb
        .set_reviewers(&rr("acme-round2b"), 9, &[], &["nobody".into()])
        .await
        .expect_err("unknown reviewer");
    assert!(err.to_string().contains("nobody"), "{err}");
}

#[tokio::test]
async fn ot14_09_github_create_and_edit_send_team_reviewers_and_pin_head() {
    let server = MockServer::start().await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-team/app/pulls/12",
        json!({
            "number": 12, "title": "team pr", "state": "open",
            "user": { "login": "author", "id": 1 },
            "head": { "ref": "feat", "sha": "bbbbbbb9999999" },
            "base": { "ref": "main", "sha": "1111111aaaaaaa" },
            "updated_at": "2026-11-12T10:00:00Z", "html_url": "https://x/12",
            "requested_reviewers": []
        }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-team/app/pulls/12/reviews",
        json!([]),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-team/app/commits/bbbbbbb9999999/check-runs",
        json!({ "check_runs": [] }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-team/app/commits/bbbbbbb9999999/status",
        json!({ "statuses": [] }),
    )
    .await;
    ok_json(&server, "GET", "/user", json!({ "login": "me", "id": 7 })).await;
    Mock::given(method("POST"))
        .and(path("/repos/acme-team/app/pulls/12/requested_reviewers"))
        .and(body_json(
            json!({ "reviewers": ["alice"], "team_reviewers": ["platform"] }),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "number": 12 })))
        .expect(1)
        .mount(&server)
        .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    // Drift: expected head A while live is B -> refused before write.
    let err = gh
        .set_reviewers_pinned(
            &rr("acme-team"),
            12,
            &["@alice".into(), "@org/platform".into()],
            &[],
            Some("aaaaaaa1111111"),
        )
        .await
        .expect_err("head drift must be rejected");
    assert!(err.to_string().contains("PR changed"), "{err}");
    // Matching head B -> sends both individual and team_reviewers.
    gh.set_reviewers_pinned(
        &rr("acme-team"),
        12,
        &["@alice".into(), "@org/platform".into()],
        &[],
        Some("bbbbbbb9999999"),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn ot14_17_github_bodyless_dismissal_is_propagated_alongside_changes_requested() {
    let server = MockServer::start().await;
    ok_json(&server, "GET", "/user", json!({ "login": "me", "id": 7 })).await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-dismiss/app/pulls/21",
        json!({
            "number": 21, "title": "dismiss test", "state": "open",
            "user": { "login": "author", "id": 1 },
            "head": { "ref": "feat", "sha": "head2222222" },
            "base": { "ref": "main", "sha": "base1111111" },
            "updated_at": "2026-11-12T10:00:00Z", "html_url": "https://x/21",
            "requested_reviewers": []
        }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-dismiss/app/pulls/21/reviews",
        json!([
            { "id": 101, "user": { "login": "alice", "id": 2 }, "state": "APPROVED", "body": "", "submitted_at": "2026-11-12T10:00:00Z" },
            { "id": 102, "user": { "login": "alice", "id": 2 }, "state": "DISMISSED", "body": "", "submitted_at": "2026-11-12T11:00:00Z" },
            { "id": 103, "user": { "login": "bob", "id": 3 }, "state": "CHANGES_REQUESTED", "body": "Fix null guard", "submitted_at": "2026-11-12T11:05:00Z" }
        ]),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-dismiss/app/pulls/21/comments",
        json!([]),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-dismiss/app/issues/21/comments",
        json!([]),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-dismiss/app/commits/head2222222/check-runs",
        json!({ "check_runs": [] }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-dismiss/app/commits/head2222222/status",
        json!({ "statuses": [] }),
    )
    .await;
    ok_json(&server, "POST", "/graphql", json!({ "data": { "repository": { "pullRequest": { "reviewThreads": { "nodes": [], "pageInfo": { "hasNextPage": false, "endCursor": null } } } } } })).await;

    let gh = super::github::Github::with_base("tok".into(), server.uri());
    let detail = gh.get_pr(&rr("acme-dismiss"), 21).await.unwrap();
    let alice_dismiss = detail
        .comments
        .iter()
        .find(|c| c.author == "alice" && c.review_state.as_deref() == Some("dismissed"));
    assert!(
        alice_dismiss.is_some(),
        "bodyless DISMISSED review must be preserved in comments: {:?}",
        detail.comments
    );
    let bob = detail.reviewers.iter().find(|r| r.name == "bob").unwrap();
    assert!(bob.changes_requested);
}

#[tokio::test]
async fn ot14_19_github_checks_snapshot_reports_synthetic_merge_ref_and_head() {
    let server = MockServer::start().await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-ci/app/pulls/42",
        json!({
            "number": 42, "title": "merge ref ci", "state": "open",
            "user": { "login": "author", "id": 1 },
            "head": { "ref": "feat", "sha": "head42424242" },
            "base": { "ref": "main", "sha": "base42424242" },
            "merge_commit_sha": "merge9999999",
            "updated_at": "2026-11-12T10:00:00Z", "html_url": "https://x/42"
        }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-ci/app/commits/head42424242/check-runs",
        json!({ "check_runs": [] }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-ci/app/commits/head42424242/status",
        json!({ "statuses": [] }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-ci/app/commits/merge9999999/check-runs",
        json!({
            "check_runs": [
                { "name": "ci/build", "status": "completed", "conclusion": "success", "html_url": "https://x/run/1" }
            ]
        }),
    )
    .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    let snap = gh.pr_checks_snapshot(&rr("acme-ci"), 42).await.unwrap();
    assert_eq!(snap.head_sha.as_deref(), Some("head42424242"));
    assert_eq!(snap.base_sha.as_deref(), Some("base42424242"));
    assert_eq!(snap.merge_commit_sha.as_deref(), Some("merge9999999"));
    assert_eq!(snap.tested_sha.as_deref(), Some("merge9999999"));
    assert_eq!(snap.ci_ref.as_deref(), Some("refs/pull/42/merge"));
    assert_eq!(snap.ci.state, "success");
    assert_eq!(snap.checks.len(), 1);
    assert_eq!(snap.checks[0].target_sha.as_deref(), Some("merge9999999"));
}

#[tokio::test]
async fn ot14_19_same_name_check_preserves_target_sha_and_reports_failed_merge_verdict() {
    let server = MockServer::start().await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-ci2/app/pulls/43",
        json!({
            "number": 43, "title": "same-name ci merge failure", "state": "open",
            "user": { "login": "author", "id": 1 },
            "head": { "ref": "feat", "sha": "head43434343" },
            "base": { "ref": "main", "sha": "base43434343" },
            "merge_commit_sha": "merge8888888",
            "updated_at": "2026-11-12T10:00:00Z", "html_url": "https://x/43"
        }),
    )
    .await;
    // Head commit H2 has a PASSING check named "CI".
    ok_json(
        &server,
        "GET",
        "/repos/acme-ci2/app/commits/head43434343/check-runs",
        json!({
            "check_runs": [
                { "name": "CI", "status": "completed", "conclusion": "success", "html_url": "https://x/run/head" }
            ]
        }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/repos/acme-ci2/app/commits/head43434343/status",
        json!({ "statuses": [] }),
    )
    .await;
    // Synthetic merge commit has a FAILING check with the SAME name "CI".
    ok_json(
        &server,
        "GET",
        "/repos/acme-ci2/app/commits/merge8888888/check-runs",
        json!({
            "check_runs": [
                { "name": "CI", "status": "completed", "conclusion": "failure", "html_url": "https://x/run/merge" }
            ]
        }),
    )
    .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    let snap = gh.pr_checks_snapshot(&rr("acme-ci2"), 43).await.unwrap();
    assert_eq!(snap.tested_sha.as_deref(), Some("merge8888888"));
    assert_eq!(snap.ci_ref.as_deref(), Some("refs/pull/43/merge"));
    // Aggregate verdict MUST reflect the failing synthetic merge commit, NEVER green head CI.
    assert_eq!(snap.ci.state, "failure");
    assert_eq!(snap.ci.failed, 1);
    assert_eq!(snap.ci.passed, 0);
    // Both same-name checks are preserved with distinct `target_sha` identity.
    assert_eq!(snap.checks.len(), 2);
    let merge_ci = snap
        .checks
        .iter()
        .find(|c| c.target_sha.as_deref() == Some("merge8888888"))
        .expect("merge-target CI row preserved");
    assert_eq!(merge_ci.name, "CI");
    assert_eq!(merge_ci.state, "failure");
    let head_ci = snap
        .checks
        .iter()
        .find(|c| c.target_sha.as_deref() == Some("head43434343"))
        .expect("head-target CI row preserved");
    assert_eq!(head_ci.name, "CI");
    assert_eq!(head_ci.state, "success");
}

#[tokio::test]
async fn ot14_26_bitbucket_file_diff_checked_rejects_head_and_base_drift_and_github_reports_5000_total(
) {
    let server = MockServer::start().await;
    // Bitbucket PR moved to head B and base M2 while caller still holds A / M1.
    ok_json(
        &server,
        "GET",
        "/repositories/acme-bb26/app/pullrequests/7",
        json!({
            "id": 7,
            "source": { "commit": { "hash": "bbbbbbb22222" } },
            "destination": { "commit": { "hash": "mmmmmmm22222" } }
        }),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/repositories/acme-bb26/app/pullrequests/7/diff"))
        .respond_with(ResponseTemplate::new(200).set_body_string("diff --git a/a.rs b/a.rs\n"))
        .expect(0)
        .mount(&server)
        .await;
    let bb = super::bitbucket::Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    let head_err = bb
        .get_pr_file_diff_checked(
            &rr("acme-bb26"),
            7,
            "a.rs",
            None,
            Some("aaaaaaa11111"),
            Some("mmmmmmm22222"),
        )
        .await
        .expect_err("head drift must fail before fetching file diff");
    assert!(head_err.to_string().contains("PR changed"), "{head_err}");
    let base_err = bb
        .get_pr_file_diff_checked(
            &rr("acme-bb26"),
            7,
            "a.rs",
            None,
            Some("bbbbbbb22222"),
            Some("mmmmmmm11111"),
        )
        .await
        .expect_err("base drift must fail before fetching file diff");
    assert!(base_err.to_string().contains("PR changed"), "{base_err}");

    // GitHub 5000-file PR reports authoritative total_files=5000 via pr_diff_meta.
    ok_json(
        &server,
        "GET",
        "/repos/acme-gh26/app/pulls/50",
        json!({
            "number": 50, "title": "huge", "state": "open",
            "user": { "login": "author", "id": 1 },
            "head": { "ref": "feat", "sha": "head50005000" },
            "base": { "ref": "main", "sha": "base50005000" },
            "changed_files": 5000,
            "updated_at": "2026-11-12T10:00:00Z", "html_url": "https://x/50"
        }),
    )
    .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    let meta = gh.pr_diff_meta(&rr("acme-gh26"), 50).await.unwrap();
    assert_eq!(meta.head_sha.as_deref(), Some("head50005000"));
    assert_eq!(meta.base_sha.as_deref(), Some("base50005000"));
    assert_eq!(meta.total_files, Some(5000));
}
