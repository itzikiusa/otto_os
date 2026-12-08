//! Wiremock coverage for the forge-client batch GF1 (G-3xx items).

use serde_json::json;
use wiremock::matchers::{body_json, method, path, query_param};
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
