//! Wiremock coverage for the forge-client batch GF1 (G-3xx items).

use serde_json::json;
use wiremock::matchers::{body_json, method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{GitProvider, RemoteRef};
use otto_core::api::UpdatePrReq;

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

/// G-352: Bitbucket's PUT replaces the PR — a description-only edit must
/// carry the current title and reviewers, or it un-requests every reviewer.
#[tokio::test]
async fn bitbucket_description_edit_keeps_title_and_reviewers() {
    let server = MockServer::start().await;
    let pr = "/repositories/gf1-edit/app/pullrequests/9";
    ok_json(
        &server,
        "GET",
        pr,
        json!({ "title": "Fix login", "description": "old",
                "reviewers": [{ "uuid": "{a}", "display_name": "Ann" }] }),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path(pr))
        .and(body_json(json!({
            "title": "Fix login", "description": "new",
            "reviewers": [{ "uuid": "{a}" }],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 9 })))
        .expect(1)
        .mount(&server)
        .await;
    let bb = super::bitbucket::Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    let req = UpdatePrReq {
        title: None,
        description: Some("new".into()),
    };
    bb.update_pr(&rr("gf1-edit"), 9, &req).await.unwrap();
}

/// G-359: merging the bottom of a stack with "delete source branch" must not
/// delete the base of another open PR (the API delete closes that PR).
#[tokio::test]
async fn github_keeps_a_source_branch_another_open_pr_is_based_on() {
    let server = MockServer::start().await;
    let pulls = "/repos/gf1-stack/app/pulls";
    ok_json(
        &server,
        "GET",
        &format!("{pulls}/7"),
        json!({ "number": 7, "head": { "ref": "feat", "sha": "abc1234",
                "repo": { "full_name": "gf1-stack/app" } } }),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path(format!("{pulls}/7/merge")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "merged": true })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(pulls))
        .and(query_param("base", "feat"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{ "number": 8 }])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
        .mount(&server)
        .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    gh.merge(
        &rr("gf1-stack"),
        7,
        otto_core::api::MergeStrategy::Merge,
        true,
    )
    .await
    .unwrap();
}

/// G-366: the newest pipeline is the previous head's (the new head started
/// none yet): never green for code nobody built, and no jobs are read.
#[tokio::test]
async fn gitlab_ci_ignores_a_pipeline_of_an_older_head() {
    let server = MockServer::start().await;
    ok_json(
        &server,
        "GET",
        "/api/v4/projects/gf1-head%2Fapp/merge_requests/5",
        json!({ "iid": 5, "sha": "bbb2222" }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/api/v4/projects/gf1-head%2Fapp/merge_requests/5/pipelines",
        json!([{ "id": 9, "sha": "aaa1111", "status": "success" }]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path_regex(r"/pipelines/9/(jobs|bridges)$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(0)
        .mount(&server)
        .await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    let ci = gl.fetch_ci_status(&rr("gf1-head"), 5).await;
    assert_ne!(ci.state, "success");
    assert!(gl.list_checks(&rr("gf1-head"), 5).await.unwrap().is_empty());
}

/// G-365: a failing job on page 2 of the jobs list, and a failing
/// downstream pipeline (bridge), both show as failures.
#[tokio::test]
async fn gitlab_checks_read_every_job_page_and_bridges() {
    let server = MockServer::start().await;
    ok_json(
        &server,
        "GET",
        "/api/v4/projects/gf1-jobs%2Fapp/merge_requests/5",
        json!({ "iid": 5, "sha": "ccc3333" }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/api/v4/projects/gf1-jobs%2Fapp/merge_requests/5/pipelines",
        json!([{ "id": 9, "sha": "ccc3333", "status": "failed" }]),
    )
    .await;
    let jobs = "/api/v4/projects/gf1-jobs%2Fapp/pipelines/9/jobs";
    Mock::given(method("GET"))
        .and(path(jobs))
        .and(query_param("page", "2"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{ "name": "e2e", "status": "failed" }])),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(jobs))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header(
                    "link",
                    format!(
                        r#"<{}{jobs}?per_page=100&page=2>; rel="next""#,
                        server.uri()
                    )
                    .as_str(),
                )
                .set_body_json(json!([{ "name": "build", "status": "success" }])),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    ok_json(
        &server,
        "GET",
        "/api/v4/projects/gf1-jobs%2Fapp/pipelines/9/bridges",
        json!([{ "name": "deploy-child", "status": "failed" }]),
    )
    .await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    let rows = gl.list_checks(&rr("gf1-jobs"), 5).await.unwrap();
    let got: Vec<(&str, &str)> = rows
        .iter()
        .map(|c| (c.name.as_str(), c.state.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("build", "success"),
            ("e2e", "failure"),
            ("deploy-child", "failure")
        ]
    );
}

/// G-385: a write Bitbucket refuses with 403 (a branch restriction) is not
/// re-sent with the other auth scheme, and the 403's own reason is returned.
#[tokio::test]
async fn bitbucket_403_on_a_write_keeps_its_reason_and_is_sent_once() {
    let server = MockServer::start().await;
    let merge = "/repositories/gf1-403/app/pullrequests/9/merge";
    Mock::given(method("POST"))
        .and(path(merge))
        .respond_with(ResponseTemplate::new(403).set_body_json(
            json!({ "error": { "message": "You can't merge into main: branch restriction" } }),
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(merge))
        .respond_with(
            ResponseTemplate::new(401).set_body_json(json!({ "error": { "message": "bad auth" } })),
        )
        .mount(&server)
        .await;
    let bb = super::bitbucket::Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    let err = bb
        .merge(
            &rr("gf1-403"),
            9,
            otto_core::api::MergeStrategy::Merge,
            false,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("branch restriction"), "{err}");
    let posts = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST")
        .count();
    assert_eq!(posts, 1);
}

fn file_comment(line: Option<u32>, commit_id: Option<&str>) -> otto_core::api::NewPrCommentReq {
    otto_core::api::NewPrCommentReq {
        body: "should not be committed".into(),
        path: Some("secrets.env".into()),
        line,
        in_reply_to: None,
        side: None,
        old_line: None,
        commit_id: commit_id.map(str::to_string),
    }
}

/// G-386: a comment with a path and no line stays on the file — GitHub's
/// file-level review comment, a GitLab note that names the file.
#[tokio::test]
async fn a_file_comment_keeps_its_file_on_github_and_gitlab() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/repos/gf1-file/app/pulls/7/comments"))
        .and(body_json(json!({
            "body": "should not be committed", "commit_id": "abc1234",
            "path": "secrets.env", "subject_type": "file",
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "id": 1, "body": "should not be committed", "path": "secrets.env",
            "user": { "login": "me" }, "created_at": "2026-12-01T00:00:00Z",
        })))
        .expect(1)
        .mount(&server)
        .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    let c = gh
        .comment(&rr("gf1-file"), 7, &file_comment(None, Some("abc1234")))
        .await
        .unwrap();
    assert_eq!(c.path.as_deref(), Some("secrets.env"));

    Mock::given(method("POST"))
        .and(path(
            "/api/v4/projects/gf1-file%2Fapp/merge_requests/5/notes",
        ))
        .and(body_json(
            json!({ "body": "`secrets.env`\n\nshould not be committed" }),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": 2, "body": "x" })))
        .expect(1)
        .mount(&server)
        .await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    gl.comment(&rr("gf1-file"), 5, &file_comment(None, None))
        .await
        .unwrap();
}

/// G-387: GitLab anchored a line comment to whatever the MR head is now; a
/// push while the reviewer typed is a 409, and nothing is posted.
#[tokio::test]
async fn gitlab_inline_comment_on_a_moved_head_is_a_conflict() {
    let server = MockServer::start().await;
    ok_json(
        &server,
        "GET",
        "/api/v4/projects/gf1-moved%2Fapp/merge_requests/5",
        json!({ "iid": 5, "diff_refs": { "base_sha": "b", "start_sha": "s", "head_sha": "newhead1234" } }),
    )
    .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({})))
        .expect(0)
        .mount(&server)
        .await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    let err = gl
        .comment(
            &rr("gf1-moved"),
            5,
            &file_comment(Some(40), Some("oldhead1234")),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Conflict(_)), "{err}");
}

/// G-389: a requested GitLab reviewer who has not answered is listed (not
/// approved); one who approved is listed once.
#[tokio::test]
async fn gitlab_lists_requested_reviewers_who_have_not_answered() {
    let server = MockServer::start().await;
    let mr = "/api/v4/projects/gf1-rev%2Fapp/merge_requests/5";
    ok_json(
        &server,
        "GET",
        mr,
        json!({ "iid": 5, "state": "opened", "sha": "abc1234",
                "reviewers": [{ "id": 2, "name": "Bea" }, { "id": 3, "name": "Cy" }] }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        &format!("{mr}/approvals"),
        json!({ "approved_by": [{ "user": { "id": 3, "name": "Cy" } }] }),
    )
    .await;
    ok_json(&server, "GET", &format!("{mr}/discussions"), json!([])).await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    let d = gl.get_pr(&rr("gf1-rev"), 5).await.unwrap();
    let rows: Vec<(&str, bool)> = d
        .reviewers
        .iter()
        .map(|r| (r.name.as_str(), r.approved))
        .collect();
    assert_eq!(rows, [("Cy", true), ("Bea", false)]);
    assert_eq!(d.approved_by, ["Cy"]);
}

/// G-368: an approval is tied to the commit the reviewer read — GitHub's
/// `commit_id`, GitLab's `sha` (its 409 reads "PR changed"), and Bitbucket
/// compares the head first and approves nothing on a moved head.
#[tokio::test]
async fn approvals_are_pinned_to_the_read_head() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/repos/gf1-pin/app/pulls/7/reviews"))
        .and(body_json(
            json!({ "event": "APPROVE", "commit_id": "abc1234" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 1 })))
        .expect(1)
        .mount(&server)
        .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    gh.approve_pinned(&rr("gf1-pin"), 7, Some("abc1234"))
        .await
        .unwrap();

    Mock::given(method("POST"))
        .and(path(
            "/api/v4/projects/gf1-pin%2Fapp/merge_requests/5/approve",
        ))
        .and(body_json(json!({ "sha": "abc1234" })))
        .respond_with(ResponseTemplate::new(409).set_body_json(
            json!({ "message": "SHA does not match HEAD of source branch: def5678" }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    let err = gl
        .approve_pinned(&rr("gf1-pin"), 5, Some("abc1234"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("PR changed"), "{err}");

    ok_json(
        &server,
        "GET",
        "/repositories/gf1-pin/app/pullrequests/9",
        json!({ "id": 9, "source": { "commit": { "hash": "def5678abcd" } } }),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/repositories/gf1-pin/app/pullrequests/9/approve"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(0)
        .mount(&server)
        .await;
    let bb = super::bitbucket::Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    let err = bb
        .approve_pinned(&rr("gf1-pin"), 9, Some("abc1234"))
        .await
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Conflict(_)), "{err}");
}

/// G-373: the token's own namespace lists its private repos (`/user/repos`),
/// GitLab groups include subgroups, and a rate limit is not retried as a
/// user namespace.
#[tokio::test]
async fn repo_picker_reaches_private_repos_and_subgroups() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orgs/octo/repos"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({ "message": "Not Found" })))
        .mount(&server)
        .await;
    ok_json(&server, "GET", "/user", json!({ "login": "Octo" })).await;
    ok_json(
        &server,
        "GET",
        "/user/repos",
        json!([{ "full_name": "octo/secret", "name": "secret", "private": true }]),
    )
    .await;
    let gh = super::github::Github::with_base("tok".into(), server.uri());
    let repos = gh.list_repos("octo", None).await.unwrap();
    assert_eq!(
        (repos[0].full_name.as_str(), repos[0].private),
        ("octo/secret", true)
    );

    Mock::given(method("GET"))
        .and(path("/api/v4/groups/acme/projects"))
        .and(query_param("include_subgroups", "true"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{ "path_with_namespace": "acme/team/app", "name": "app" }])),
        )
        .mount(&server)
        .await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    assert_eq!(
        gl.list_repos("acme", None).await.unwrap()[0].full_name,
        "acme/team/app"
    );

    Mock::given(method("GET"))
        .and(path("/api/v4/groups/busy/projects"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "120")
                .set_body_json(json!({ "message": "slow down" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/users/busy/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(0)
        .mount(&server)
        .await;
    assert!(gl.list_repos("busy", None).await.is_err());
}

/// G-382: GitLab's test reports the PAT's scopes, and a read-only token is
/// named as such (GitHub's classic token without `repo` too).
#[tokio::test]
async fn token_test_reports_scopes_and_a_missing_write_scope() {
    use otto_core::domain::GitProviderKind;
    let server = MockServer::start().await;
    ok_json(&server, "GET", "/api/v4/user", json!({ "username": "dev" })).await;
    ok_json(
        &server,
        "GET",
        "/api/v4/personal_access_tokens/self",
        json!({ "scopes": ["read_api"] }),
    )
    .await;
    let gl = super::gitlab::Gitlab::new("tok".into(), Some(server.uri()));
    let t = gl.verify_token().await.unwrap();
    assert_eq!(
        (t.login.as_str(), t.scopes.clone()),
        ("dev", vec!["read_api".to_string()])
    );
    let w = super::write_scope_warning(GitProviderKind::Gitlab, &t.scopes).unwrap();
    assert!(w.contains("`api`"), "{w}");
    assert!(super::write_scope_warning(GitProviderKind::Gitlab, &["api".into()]).is_none());
    assert!(super::write_scope_warning(GitProviderKind::Github, &["public_repo".into()]).is_some());
    assert!(super::write_scope_warning(
        GitProviderKind::Github,
        &["repo".into(), "read:org".into()]
    )
    .is_none());
    assert!(
        super::write_scope_warning(GitProviderKind::Github, &[]).is_none(),
        "fine-grained: unknown"
    );
}
