//! The client against a stand-in v2 site. Every v1 content path answers
//! `410 Gone`, as Confluence Cloud does.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use super::super::ConfluenceClient;
use otto_core::Error;

type Log = Arc<Mutex<Vec<(String, Value)>>>;

fn page(kind: &str) -> Value {
    json!({
        "id": "10", "status": "current", "title": "Plan", "spaceId": "7", "parentId": "5",
        "version": {"number": 4, "authorId": "u1", "createdAt": "2026-01-01T00:00:00.000Z"},
        "body": {"storage": {"representation": "storage", "value": "<p>hello</p>"}},
        "_links": {"webui": format!("/spaces/alias/{kind}/10/Plan"), "base": "https://x.example/wiki"}
    })
}

fn comment(id: &str, author: &str, number: i64, created: &str) -> Value {
    json!({
        "id": id, "status": "current", "pageId": "10",
        "version": {"number": number, "authorId": author, "createdAt": created},
        "body": {"storage": {"value": format!("<p>{id}</p>")}}
    })
}

async fn site(
    State(log): State<Log>,
    method: Method,
    uri: Uri,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    log.lock()
        .unwrap()
        .push((format!("{method} {}", uri.path()), sent.clone()));
    let Some(path) = uri.path().strip_prefix("/wiki/api/v2") else {
        return (
            StatusCode::GONE,
            "This deprecated endpoint has been removed.",
        )
            .into_response();
    };
    let storage = q.get("body-format").map(String::as_str) == Some("storage");
    let ok = |mut v: Value| {
        if !storage {
            v["body"] = json!({});
        }
        Json(v).into_response()
    };
    match (method.as_str(), path) {
        ("GET", "/pages/10") => ok(page("pages")),
        ("GET", "/blogposts/20") => ok(page("blog")),
        ("GET", "/spaces/7") => Json(json!({"id": "7", "key": "ENG", "name": "E"})).into_response(),
        ("GET", "/spaces") if q.get("keys").map(String::as_str) == Some("ENG") => {
            Json(json!({"results": [{"id": "7", "key": "ENG"}], "_links": {}})).into_response()
        }
        ("GET", "/spaces") => Json(json!({"results": [], "_links": {}})).into_response(),
        ("POST", "/pages") => ok(page("pages")),
        ("PUT", "/pages/10") if sent["version"]["number"] == 5 => ok(page("pages")),
        ("PUT", "/pages/10") => (StatusCode::CONFLICT, "Version must be incremented").into_response(),
        ("POST", "/pages/10/properties") => Json(json!({})).into_response(),
        ("POST", "/footer-comments") => (
            StatusCode::CREATED,
            Json(json!({"id": "c9", "_links": {"webui": "/spaces/ENG/pages/10?focusedCommentId=c9"}})),
        )
            .into_response(),
        ("GET", "/pages/10/footer-comments") => Json(json!({"results": [
            comment("c1", "u1", 1, "2026-01-01T00:00:00.000Z"),
            // Written on 2 January, edited by someone else on 9 January.
            comment("c2", "u2", 3, "2026-01-09T00:00:00.000Z"),
            comment("c3", "gone", 1, "2026-01-05T00:00:00.000Z"),
        ], "_links": {}}))
        .into_response(),
        ("GET", "/blogposts/20/footer-comments") => Json(json!({"results": [
            comment("b1", "u1", 1, "2026-01-01T00:00:00.000Z"),
        ], "_links": {}}))
        .into_response(),
        ("GET", "/footer-comments/c2/versions/1") => {
            Json(json!({"number": 1, "authorId": "u1", "createdAt": "2026-01-02T00:00:00.000Z"}))
                .into_response()
        }
        ("POST", "/users-bulk") => Json(json!({"results": [
            {"accountId": "u1", "displayName": "Ann"}, {"accountId": "u2", "displayName": "Bo"},
        ]}))
        .into_response(),
        _ => (StatusCode::NOT_FOUND, "no such content").into_response(),
    }
}

async fn client() -> (ConfluenceClient, Log) {
    let log = Log::default();
    let app = axum::Router::new()
        .fallback(site)
        .with_state(Arc::clone(&log));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (ConfluenceClient::new(&base, "e", "t"), log)
}

#[tokio::test]
async fn a_page_is_read_with_its_body_and_space_key() {
    let (c, log) = client().await;
    let p = c.get_page("10").await.unwrap();
    assert_eq!(
        (p.id.as_str(), p.title.as_str(), p.version),
        ("10", "Plan", 4)
    );
    assert_eq!(p.body_storage, "<p>hello</p>");
    // The real key, not the alias in the link.
    assert_eq!(p.space_key, "ENG");
    assert_eq!(p.url, "https://x.example/wiki/spaces/alias/pages/10/Plan");
    let m = c.get_page_meta("10").await.unwrap();
    assert_eq!((m.version, m.space_key.as_str()), (4, "ENG"));
    let lookups = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(r, _)| r == "GET /wiki/api/v2/spaces/7")
        .count();
    assert_eq!(lookups, 1, "the space key is looked up once");
}

#[tokio::test]
async fn a_blog_post_id_still_reads() {
    let (c, _) = client().await;
    assert_eq!(c.get_page("20").await.unwrap().title, "Plan");
    assert_eq!(c.list_comments("20").await.unwrap().len(), 1);
    for e in [
        c.get_page("404").await.unwrap_err(),
        c.list_comments("404").await.unwrap_err(),
    ] {
        assert!(super::is_not_found(&e), "{e:?}");
    }
}

#[tokio::test]
async fn create_resolves_the_space_id_and_keeps_the_parent() {
    let (c, log) = client().await;
    let p = c
        .create_page("ENG", "Plan", "<p>x</p>", Some("5"))
        .await
        .unwrap();
    assert_eq!((p.id.as_str(), p.space_key.as_str()), ("10", "ENG"));
    assert_eq!(
        p.body_storage, "<p>x</p>",
        "the sent body when none is returned"
    );
    let log = log.lock().unwrap();
    let sent = &log
        .iter()
        .find(|(r, _)| r == "POST /wiki/api/v2/pages")
        .unwrap()
        .1;
    assert_eq!(
        *sent,
        json!({"spaceId": "7", "status": "current", "title": "Plan", "parentId": "5",
               "body": {"representation": "storage", "value": "<p>x</p>"}})
    );
    let props = log
        .iter()
        .filter(|(r, _)| r == "POST /wiki/api/v2/pages/10/properties")
        .count();
    assert_eq!(props, 2, "published + draft width");
}

#[tokio::test]
async fn create_in_an_unknown_space_writes_nothing() {
    let (c, log) = client().await;
    let e = c
        .create_page("NOPE", "Plan", "<p/>", None)
        .await
        .unwrap_err();
    assert!(
        matches!(&e, Error::Invalid(m) if m.contains("NOPE")),
        "{e:?}"
    );
    assert!(log
        .lock()
        .unwrap()
        .iter()
        .all(|(r, _)| r.starts_with("GET ")));
}

#[tokio::test]
async fn update_sends_the_next_version_and_reports_a_conflict() {
    let (c, log) = client().await;
    c.update_page("10", "Plan", "<p>y</p>", 4).await.unwrap();
    let sent = log.lock().unwrap()[0].clone();
    assert_eq!(sent.0, "PUT /wiki/api/v2/pages/10");
    assert_eq!(
        sent.1,
        json!({"id": "10", "status": "current", "title": "Plan", "version": {"number": 5},
               "body": {"representation": "storage", "value": "<p>y</p>"}})
    );
    let e = c
        .update_page("10", "Plan", "<p>y</p>", 3)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Conflict(_)), "{e:?}");
}

#[tokio::test]
async fn a_comment_is_posted_to_its_page() {
    let (c, log) = client().await;
    let r = c.add_comment("10", "<p>hi</p>").await.unwrap();
    assert_eq!(r.id, "c9");
    assert!(r
        .url
        .unwrap()
        .ends_with("/wiki/spaces/ENG/pages/10?focusedCommentId=c9"));
    assert_eq!(
        log.lock().unwrap()[0].1,
        json!({"pageId": "10", "body": {"representation": "storage", "value": "<p>hi</p>"}})
    );
}

#[tokio::test]
async fn comments_carry_names_and_their_original_date() {
    let (c, _) = client().await;
    let got: Vec<_> = c
        .list_comments("10")
        .await
        .unwrap()
        .into_iter()
        .map(|c| (c.id, c.author, c.created))
        .collect();
    let row = |a: &str, b: &str, d: &str| (a.to_string(), b.to_string(), d.to_string());
    assert_eq!(
        got,
        [
            row("c1", "Ann", "2026-01-01T00:00:00.000Z"),
            row("c2", "Ann", "2026-01-02T00:00:00.000Z"),
            // An author that can't be resolved shows as the account id.
            row("c3", "gone", "2026-01-05T00:00:00.000Z"),
        ]
    );
    // An edit after the cursor does not make an old comment new.
    let new = c
        .list_comments_since("10", "2026-01-04T00:00:00.000Z")
        .await
        .unwrap();
    assert_eq!(
        new.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        ["c3"]
    );
}
