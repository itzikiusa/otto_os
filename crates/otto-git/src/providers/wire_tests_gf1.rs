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
    gh.merge(&rr("gf1-stack"), 7, otto_core::api::MergeStrategy::Merge, true)
        .await
        .unwrap();
}

/// G-366: the newest pipeline is the previous head's (the new head started
/// none yet): never green for code nobody built, and no jobs are read.
#[tokio::test]
async fn gitlab_ci_ignores_a_pipeline_of_an_older_head() {
    let server = MockServer::start().await;
    ok_json(&server, "GET", "/api/v4/projects/gf1-head%2Fapp/merge_requests/5", json!({ "iid": 5, "sha": "bbb2222" })).await;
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
    ok_json(&server, "GET", "/api/v4/projects/gf1-jobs%2Fapp/merge_requests/5", json!({ "iid": 5, "sha": "ccc3333" })).await;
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
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{ "name": "e2e", "status": "failed" }])))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(jobs))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("link", format!(r#"<{}{jobs}?per_page=100&page=2>; rel="next""#, server.uri()).as_str())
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
    let got: Vec<(&str, &str)> = rows.iter().map(|c| (c.name.as_str(), c.state.as_str())).collect();
    assert_eq!(got, [("build", "success"), ("e2e", "failure"), ("deploy-child", "failure")]);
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
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({ "error": { "message": "bad auth" } })))
        .mount(&server)
        .await;
    let bb = super::bitbucket::Bitbucket::with_base("u".into(), "tok".into(), server.uri());
    let err = bb
        .merge(&rr("gf1-403"), 9, otto_core::api::MergeStrategy::Merge, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("branch restriction"), "{err}");
    let posts = server.received_requests().await.unwrap().iter().filter(|r| r.method.as_str() == "POST").count();
    assert_eq!(posts, 1);
}
