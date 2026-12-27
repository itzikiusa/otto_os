//! `otto_browser::pages` behind the daemon's own logins, roles, grants and
//! file rules. What needs none of them is tested in that crate.

use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::path::Path as FsPath;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use otto_browser::pages::{api_router, file_router};
use otto_core::auth::{AuthContext, AuthUser, BearerToken};
use otto_core::domain::{Capability, Feature, User};
use otto_core::Id;
use otto_state::{DbPool, GrantsRepo};
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt; // for `oneshot`

use crate::routes::browser::tests::{mem_pool, seed_workspace, test_ctx};

fn user(id: &str, is_root: bool) -> User {
    User {
        id: id.into(),
        username: id.into(),
        display_name: format!("{id} name"),
        is_root,
        disabled: false,
        created_at: Utc::now(),
    }
}

async fn seed_user(pool: &DbPool, id: &str, is_root: bool) {
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, 'x', ?, ?, ?)",
    )
    .bind(id)
    .bind(id)
    .bind(format!("{id} name"))
    .bind(is_root)
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .expect("seed user");
}

/// Someone who may see the Browser, and read no files.
async fn seed_viewer(pool: &DbPool, id: &str) -> User {
    seed_user(pool, id, false).await;
    set_member(pool, id, "viewer").await;
    GrantsRepo::new(pool.clone())
        .set_grants(id, &[(Feature::Browser, Capability::View)])
        .await
        .expect("grant");
    user(id, false)
}

async fn set_member(pool: &DbPool, user_id: &str, role: &str) {
    sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('w1', ?, ?)")
        .bind(user_id)
        .bind(role)
        .execute(pool)
        .await
        .expect("set member");
}

/// The page runs its scripts, in an origin that is nobody's.
const PAGE_CSP: &str = "sandbox allow-scripts";

struct Fixture {
    /// One real login per person.
    logins: tokio::sync::Mutex<HashMap<Id, String>>,
    /// Otto's data dir.
    _data: TempDir,
    /// A folder of the person's, with a page in it.
    dir: TempDir,
    pool: DbPool,
    app: Router,
}

impl Fixture {
    async fn new() -> Self {
        let data = TempDir::new().expect("tempdir");
        let dir = TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("page.html"), "<h1>one</h1>").unwrap();
        let pool = mem_pool().await;
        let ctx = Arc::new(test_ctx(&pool, data.path().to_path_buf()).await);
        seed_workspace(&pool, "w1").await;
        seed_user(&pool, "boss", true).await;
        let app = Router::new()
            .merge(api_router(ctx.clone()))
            .merge(file_router(ctx))
            .layer(axum::middleware::from_fn(
                crate::compression::gzip_responses,
            ));
        Self {
            logins: Default::default(),
            _data: data,
            dir,
            pool,
            app,
        }
    }

    fn page(&self) -> String {
        self.dir
            .path()
            .join("page.html")
            .to_string_lossy()
            .into_owned()
    }

    async fn login(&self, who: &User) -> String {
        let mut logins = self.logins.lock().await;
        if let Some(token) = logins.get(&who.id) {
            return token.clone();
        }
        let token = otto_rbac::AuthRepo::new(self.pool.clone())
            .issue(&who.id)
            .await
            .expect("login");
        logins.insert(who.id.clone(), token.clone());
        token
    }

    async fn call_as(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
        who: &User,
        session: Option<&str>,
    ) -> (StatusCode, Value) {
        let b = Request::builder().method(method).uri(uri);
        let mut req = match body {
            Some(v) => b
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&v).unwrap()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        };
        req.extensions_mut()
            .insert(BearerToken(self.login(who).await));
        req.extensions_mut().insert(AuthUser(who.clone()));
        req.extensions_mut().insert(AuthContext {
            real_user: who.clone(),
            effective_user: who.clone(),
            scope: None,
            mcp_only: false,
            mcp_scope: None,
            mcp_internal: false,
            mcp_session_id: None,
            managed_session_id: session.map(Into::into),
            device_id: None,
        });
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call_as(method, uri, body, &user("boss", true), None)
            .await
    }

    /// A file request as the frame sends it: no credential at all.
    async fn fetch(&self, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut b = Request::builder().uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let resp = self
            .app
            .clone()
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (status, headers) = (resp.status(), resp.headers().clone());
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, headers, bytes.to_vec())
    }

    async fn view(&self, page: &Value, who: &User) -> (StatusCode, Value) {
        let uri = format!(
            "/browser/status-pages/{}/view",
            page["id"].as_str().unwrap()
        );
        self.call_as(Method::POST, &uri, None, who, None).await
    }

    async fn ticket(&self) -> String {
        let (status, body) = self
            .call(
                Method::POST,
                "/browser/file-ticket",
                Some(json!({ "path": self.page() })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["url"].as_str().unwrap().to_string()
    }
}

// ---- history --------------------------------------------------------------

#[tokio::test]
async fn history_round_trips_and_an_agent_never_reads_it() {
    let f = Fixture::new().await;
    let uri = "/workspaces/w1/browser/history";
    let visit = json!({ "url": "https://a.example/board?token=s3cret", "title": "Board" });
    assert_eq!(
        f.call(Method::POST, uri, Some(visit)).await.0,
        StatusCode::NO_CONTENT
    );
    let (_, rows) = f.call(Method::GET, &format!("{uri}?q=board"), None).await;
    assert_eq!(rows[0]["url"], "https://a.example/board");
    assert!(!rows.to_string().contains("s3cret"));

    let boss = user("boss", true);
    for (method, target, body) in [
        (Method::GET, uri.to_string(), None),
        (
            Method::POST,
            uri.to_string(),
            Some(json!({"url":"https://b.example/"})),
        ),
        (Method::DELETE, uri.to_string(), None),
        (
            Method::DELETE,
            format!("/browser/history/{}", rows[0]["id"].as_str().unwrap()),
            None,
        ),
    ] {
        let (status, _) = f
            .call_as(method.clone(), &target, body, &boss, Some("s1"))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {target}");
    }

    assert_eq!(
        f.call(Method::DELETE, uri, None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(f.call(Method::GET, uri, None).await.1, json!([]));
}

// ---- local pages ----------------------------------------------------------

#[tokio::test]
async fn a_page_is_streamed_whole_and_in_ranges_sandboxed() {
    let f = Fixture::new().await;
    // Well past the 400 KiB of `/fs/read` and the 16 MiB of `/fs/raw`.
    let big = vec![b'x'; 17 * 1024 * 1024];
    std::fs::write(f.dir.path().join("page.html"), &big).unwrap();
    let url = f.ticket().await;
    let (status, headers, body) = f.fetch(&url, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.len(), big.len());
    assert_eq!(headers[header::VARY], "Sec-Fetch-Dest");
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        "sandbox allow-scripts"
    );
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());

    // An iframe request (`Sec-Fetch-Dest: iframe`) receives the scroll-sync bridge
    // while keeping the exact same opaque-origin sandbox CSP and Vary header.
    let (status, iframe_headers, iframe_body) =
        f.fetch(&url, &[("sec-fetch-dest", "iframe")]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(iframe_body.len() > big.len());
    assert!(String::from_utf8_lossy(&iframe_body[big.len()..]).contains("__ottoPageScroll"));
    assert_eq!(
        iframe_headers[header::CONTENT_SECURITY_POLICY],
        "sandbox allow-scripts"
    );
    assert_ne!(iframe_headers[header::ETAG], headers[header::ETAG]);

    let (status, headers, body) = f.fetch(&url, &[("range", "bytes=10-19")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body.len(), 10);
    assert_eq!(
        headers[header::CONTENT_RANGE],
        format!("bytes 10-19/{}", big.len())
    );
    let (status, ..) = f.fetch(&url, &[("range", "bytes=99999999-")]).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);

    let etag = headers[header::ETAG].to_str().unwrap();
    let (status, ..) = f.fetch(&url, &[("if-none-match", etag)]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    // A range asked of the version before this one gets the whole new file.
    let (status, ..) = f
        .fetch(&url, &[("range", "bytes=0-1"), ("if-range", "\"old\"")])
        .await;
    assert_eq!(status, StatusCode::OK);

    // The address is the key to the page, so no answer lets a browser pass it on.
    let unknown = format!("/browser/file/{}/page.html", "0".repeat(64));
    let missing = url.replace("page.html", "missing.css");
    for (uri, header, expected) in [
        (&url, ("range", "bytes=10-19"), 206),
        (&url, ("range", "bytes=99999999-"), 416),
        (&url, ("if-none-match", etag), 304),
        (&missing, ("accept", "*/*"), 404),
        (&unknown, ("accept", "*/*"), 401),
    ] {
        let (status, headers, _) = f.fetch(uri, &[header]).await;
        assert_eq!(status.as_u16(), expected);
        assert_eq!(
            headers[header::REFERRER_POLICY],
            "no-referrer",
            "{expected}"
        );
    }
}

#[tokio::test]
async fn files_beside_the_page_load_and_nothing_else_does() {
    let f = Fixture::new().await;
    let dir = f.dir.path();
    std::fs::create_dir_all(dir.join("img")).unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join("style.css"), "h1{}").unwrap();
    std::fs::write(dir.join("img/a b.png"), "png").unwrap();
    std::fs::write(dir.join(".git/config.txt"), "x").unwrap();
    std::fs::write(dir.join(".hidden.js"), "x").unwrap();
    std::fs::write(dir.join("id.pem"), "x").unwrap();
    std::fs::write(dir.join("app.sqlite"), "x").unwrap();
    let outside = TempDir::new().unwrap();
    std::fs::write(outside.path().join("other.html"), "secret").unwrap();
    std::os::unix::fs::symlink(outside.path().join("other.html"), dir.join("link.html")).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.join("way")).unwrap();
    std::os::unix::fs::symlink(dir.join(".hidden.js"), dir.join("shown.js")).unwrap();

    let url = f.ticket().await;
    let base = url.strip_suffix("page.html").unwrap();
    for ok in ["style.css", "img/a%20b.png"] {
        let (status, headers, _) = f.fetch(&format!("{base}{ok}"), &[]).await;
        assert_eq!(status, StatusCode::OK, "{ok}");
        assert_eq!(headers[header::CONTENT_SECURITY_POLICY], PAGE_CSP);
    }
    let other = outside.path().join("other.html");
    let absolute = other.to_string_lossy().replace('/', "%2F");
    for no in [
        ".git/config.txt",
        ".hidden.js",
        "id.pem",
        "app.sqlite",
        "link.html",
        "way/other.html",
        "shown.js",
        "%2E%2E/x.html",
        "..%2Fx.html",
        "missing.css",
        "img",
        absolute.as_str(),
    ] {
        let (status, _, body) = f.fetch(&format!("{base}{no}"), &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{no}");
        assert!(!String::from_utf8_lossy(&body).contains("secret"));
    }
    let (status, ..) = f.fetch("/browser/file/nope/page.html", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[cfg(target_os = "macos")]
#[allow(clippy::disallowed_methods)] // a short local command in a test
fn mark_downloaded(path: &FsPath) {
    let done = std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", "0081;00000000;Safari;"])
        .arg(path)
        .status()
        .unwrap();
    assert!(done.success());
}

/// The same rule as the Mac app: `otto_core::page_folder`.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_page_from_the_internet_is_served_alone_until_the_person_allows_its_folder() {
    let f = Fixture::new().await;
    std::fs::write(f.dir.path().join("private.csv"), "salary").unwrap();
    mark_downloaded(&f.dir.path().join("page.html"));
    let ask = |more: Value| {
        let mut body = json!({ "path": f.page() });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        f.call(Method::POST, "/browser/file-ticket", Some(body))
    };
    let beside = |body: &Value| {
        let url = body["url"].as_str().unwrap();
        format!("{}private.csv", url.strip_suffix("page.html").unwrap())
    };
    let (_, alone) = ask(json!({})).await;
    assert_eq!(
        (&alone["neighbours"], &alone["alone"]),
        (&json!(false), &json!("downloaded"))
    );
    assert_eq!(f.fetch(&beside(&alone), &[]).await.0, StatusCode::NOT_FOUND);

    let (_, allowed) = ask(json!({ "neighbours": true })).await;
    assert_eq!(
        (&allowed["neighbours"], &allowed["alone"]),
        (&json!(true), &Value::Null)
    );
    assert_ne!(allowed["url"], alone["url"]);
    assert_eq!(f.fetch(&beside(&allowed), &[]).await.0, StatusCode::OK);
    assert_eq!(f.fetch(&beside(&alone), &[]).await.0, StatusCode::NOT_FOUND);

    // Pinned to Home, nobody was asked: alone.
    let (_, page) = f
        .call(Method::POST, PAGES, Some(json!({ "path": f.page() })))
        .await;
    let (_, view) = f.view(&page, &user("boss", true)).await;
    assert_eq!(view["alone"], "downloaded");
    assert_eq!(f.fetch(&beside(&view), &[]).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn two_files_written_together_are_never_mixed_up() {
    let f = Fixture::new().await;
    let at = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let text = |word: &str| word.repeat(1_000);
    for (name, word) in [("a.css", "aaaa"), ("b.css", "bbbb")] {
        let path = f.dir.path().join(name);
        std::fs::write(&path, text(word)).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }
    let url = f.ticket().await;
    let base = url.strip_suffix("page.html").unwrap();
    let mut tags = Vec::new();
    for (name, word) in [("a.css", "aaaa"), ("b.css", "bbbb")] {
        let (_, headers, body) = f
            .fetch(&format!("{base}{name}"), &[("accept-encoding", "gzip")])
            .await;
        // A file is streamed, so today it is never compressed or kept.
        assert!(headers.get(header::CONTENT_ENCODING).is_none());
        assert!(body == text(word).into_bytes(), "{name} is the other file");
        tags.push(headers[header::ETAG].clone());
    }
    assert_ne!(tags[0], tags[1]);
}

#[test]
fn a_ticket_is_never_in_a_request_span() {
    #[derive(Clone, Default)]
    struct Log(std::sync::Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let log = Log::default();
    let to = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || to.clone())
        .finish();
    let secret = "0123456789abcdef".repeat(4);
    tracing::subscriber::with_default(subscriber, || {
        for uri in [
            format!("/browser/file/{secret}/a.html"),
            format!("/browser/proxy?url=x&ticket={secret}"),
            "/api/v1/health?a=1".to_string(),
        ] {
            let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
            crate::request_span(&req).in_scope(|| tracing::info!("answered"));
        }
    });
    let said = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(said.contains("/browser/file/…") && said.contains("/api/v1/health?a=1"));
    assert!(!said.contains(&secret), "{said}");
}

#[tokio::test]
async fn a_ticket_is_only_for_people_and_never_for_state_or_keys() {
    let f = Fixture::new().await;
    let boss = user("boss", true);
    let ask = |path: String| Some(json!({ "path": path }));
    let (status, _) = f
        .call_as(
            Method::POST,
            "/browser/file-ticket",
            ask(f.page()),
            &boss,
            Some("s1"),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an agent session");

    let state = f._data.path().join("notes.html");
    std::fs::write(&state, "x").unwrap();
    let key = f.dir.path().join("server.key");
    std::fs::write(&key, "x").unwrap();
    for path in [state, key] {
        let (status, _) = f
            .call(
                Method::POST,
                "/browser/file-ticket",
                ask(path.to_string_lossy().into_owned()),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}", path.display());
    }
    let (status, _) = f
        .call(
            Method::POST,
            "/browser/file-ticket",
            ask("page.html".into()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a relative path");
}

#[tokio::test]
async fn a_ticket_ends_with_the_persons_access() {
    let f = Fixture::new().await;
    let url = f.ticket().await;
    assert_eq!(f.fetch(&url, &[]).await.0, StatusCode::OK);
    sqlx::query("UPDATE users SET disabled = 1 WHERE id = 'boss'")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(f.fetch(&url, &[]).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_ticket_ends_with_the_login_that_asked_for_it() {
    let f = Fixture::new().await;
    let first = f.ticket().await;
    let token = f.logins.lock().await.remove("boss").unwrap();
    // The same person signed in again elsewhere: a ticket of its own.
    let second = f.ticket().await;
    assert_ne!(first, second);
    assert_eq!(f.fetch(&first, &[]).await.0, StatusCode::OK);
    otto_rbac::AuthRepo::new(f.pool.clone())
        .revoke(&token)
        .await
        .unwrap();
    assert_eq!(f.fetch(&first, &[]).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(f.fetch(&second, &[]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_pinned_pages_ticket_ends_when_it_is_unpinned_or_the_person_leaves() {
    let f = Fixture::new().await;
    let (boss, vi) = (user("boss", true), seed_viewer(&f.pool, "vi").await);
    let pin = || f.call(Method::POST, PAGES, Some(json!({ "path": f.page() })));
    let (_, page) = pin().await;
    let ticket = |v: &Value| v["url"].as_str().unwrap().to_string();
    let theirs = ticket(&f.view(&page, &vi).await.1);
    let mine = ticket(&f.view(&page, &boss).await.1);
    assert_ne!(theirs, mine);
    for url in [&theirs, &mine] {
        assert_eq!(f.fetch(url, &[]).await.0, StatusCode::OK);
    }

    sqlx::query("DELETE FROM workspace_members WHERE user_id = 'vi'")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(f.fetch(&theirs, &[]).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(f.fetch(&mine, &[]).await.0, StatusCode::OK);

    let uri = format!("/browser/status-pages/{}", page["id"].as_str().unwrap());
    f.call(Method::DELETE, &uri, None).await;
    assert_eq!(f.fetch(&mine, &[]).await.0, StatusCode::UNAUTHORIZED);
    // Pinned again it is another page, with another address.
    let (_, again) = pin().await;
    let next = ticket(&f.view(&again, &boss).await.1);
    assert_ne!(next, mine);
    assert_eq!(f.fetch(&mine, &[]).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(f.fetch(&next, &[]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn someone_who_only_sees_the_pinned_page_gets_its_parts_and_no_other_file() {
    let f = Fixture::new().await;
    let vi = seed_viewer(&f.pool, "vi").await;
    let parts = ["a.css", "a.js", "a.png", "a.woff2", "a.wasm"];
    let others = [
        "b.html", "b.json", "b.csv", "b.txt", "b.md", "b.log", "b.pdf", "b.xml",
    ];
    for name in parts.iter().chain(&others) {
        std::fs::write(f.dir.path().join(name), "x").unwrap();
    }
    let (_, page) = f
        .call(Method::POST, PAGES, Some(json!({ "path": f.page() })))
        .await;
    for (who, reads_files) in [(vi, false), (user("boss", true), true)] {
        let (_, view) = f.view(&page, &who).await;
        let url = view["url"].as_str().unwrap();
        let base = url.strip_suffix("page.html").unwrap();
        assert_eq!(f.fetch(url, &[]).await.0, StatusCode::OK);
        for name in parts {
            let (status, ..) = f.fetch(&format!("{base}{name}"), &[]).await;
            assert_eq!(status, StatusCode::OK, "{} {name}", who.id);
        }
        for name in others {
            let (status, ..) = f.fetch(&format!("{base}{name}"), &[]).await;
            assert_eq!(status == StatusCode::OK, reads_files, "{} {name}", who.id);
        }
    }
}

// ---- status pages ----------------------------------------------------------

const PAGES: &str = "/workspaces/w1/browser/status-pages";

#[tokio::test]
async fn an_agent_publishes_under_its_own_name_and_home_follows_the_file() {
    let f = Fixture::new().await;
    let boss = user("boss", true);
    let (status, page) = f
        .call_as(
            Method::POST,
            PAGES,
            Some(
                json!({ "path": f.page(), "title": "Nightly\nbuild", "publisher_name": "Someone" }),
            ),
            &boss,
            Some("s1"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["title"], "Nightly build");
    assert_eq!(page["publisher"], "agent");
    // The session is unknown here, so the plain word; never the caller's text.
    assert_eq!(page["publisher_name"], "Agent");
    assert_eq!(page["state"], "ready");
    let first = page["version"].clone();
    assert!(first.is_string());

    // Written again: a new version, without another call by the agent.
    std::fs::write(f.dir.path().join("page.html"), "<h1>two, longer</h1>").unwrap();
    let (_, list) = f.call(Method::GET, PAGES, None).await;
    assert_ne!(list[0]["version"], first);

    // An agent gets no ticket to the file's bytes.
    let view = format!(
        "/browser/status-pages/{}/view",
        page["id"].as_str().unwrap()
    );
    let (status, _) = f
        .call_as(Method::POST, &view, None, &boss, Some("s1"))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, seen) = f.call(Method::POST, &view, None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, headers, body) = f.fetch(seen["url"].as_str().unwrap(), &[]).await;
    assert_eq!(body, b"<h1>two, longer</h1>");
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], PAGE_CSP);

    // Gone from the disk: said, not hidden.
    std::fs::remove_file(f.dir.path().join("page.html")).unwrap();
    let (_, list) = f.call(Method::GET, PAGES, None).await;
    assert_eq!(
        (&list[0]["state"], &list[0]["version"]),
        (&json!("missing"), &Value::Null)
    );
}

async fn agent_session(f: &Fixture, title: &str) -> Id {
    otto_state::SessionsRepo::new(f.pool.clone())
        .create(otto_state::NewSession {
            workspace_id: "w1".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: title.into(),
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "boss".into(),
            meta: json!({}),
        })
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn an_agent_cannot_take_over_a_page_someone_else_pinned() {
    let f = Fixture::new().await;
    let boss = user("boss", true);
    let publish = |title: &str, session: Option<Id>| {
        let body = json!({ "path": f.page(), "title": title });
        let (f, boss) = (&f, &boss);
        async move {
            f.call_as(Method::POST, PAGES, Some(body), boss, session.as_deref())
                .await
        }
    };
    let monday = agent_session(&f, "Monday").await;
    let tuesday = agent_session(&f, "Tuesday").await;
    let (status, page) = publish("Build", Some(monday.clone())).await;
    assert_eq!(
        (status, &page["publisher_name"]),
        (StatusCode::OK, &json!("Monday"))
    );
    // Its own page again: yes. A running agent's: no.
    assert_eq!(
        publish("Build 2", Some(monday.clone())).await.0,
        StatusCode::OK
    );
    let (status, said) = publish("Mine", Some(tuesday.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{said}");
    // The run of the day before has ended: today's goes on with its page.
    sqlx::query("UPDATE sessions SET status = 'exited' WHERE id = ?")
        .bind(&monday)
        .execute(&f.pool)
        .await
        .unwrap();
    let (status, next) = publish("Build 3", Some(tuesday.clone())).await;
    assert_eq!((status, &next["id"]), (StatusCode::OK, &page["id"]));
    // A person's page stays theirs, title and name.
    assert_eq!(publish("Mine now", None).await.0, StatusCode::OK);
    assert_eq!(
        publish("No, mine", Some(tuesday)).await.0,
        StatusCode::CONFLICT
    );
    let (_, list) = f.call(Method::GET, PAGES, None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(
        (
            &list[0]["title"],
            &list[0]["publisher"],
            &list[0]["publisher_name"]
        ),
        (&json!("Mine now"), &json!("person"), &json!("boss name"))
    );
}

#[tokio::test]
async fn an_agent_removes_only_its_own_page_and_a_person_any() {
    let f = Fixture::new().await;
    let boss = user("boss", true);
    let (_, page) = f
        .call(Method::POST, PAGES, Some(json!({ "path": f.page() })))
        .await;
    assert_eq!(
        page["title"], "page.html",
        "the file's name when none is given"
    );
    assert_eq!(page["publisher_name"], "boss name");
    let uri = format!("/browser/status-pages/{}", page["id"].as_str().unwrap());
    let (status, _) = f
        .call_as(Method::DELETE, &uri, None, &boss, Some("s1"))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        f.call(Method::DELETE, &uri, None).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(f.dir.path().join("page.html").exists(), "the file stays");
    assert_eq!(f.call(Method::GET, PAGES, None).await.1, json!([]));
}

#[tokio::test]
async fn only_a_page_or_a_plain_web_address_can_be_pinned() {
    let f = Fixture::new().await;
    std::fs::write(f.dir.path().join("notes.txt"), "x").unwrap();
    let text = f
        .dir
        .path()
        .join("notes.txt")
        .to_string_lossy()
        .into_owned();
    for (body, want) in [
        (json!({ "path": text }), StatusCode::UNSUPPORTED_MEDIA_TYPE),
        (json!({ "path": "/nowhere/a.html" }), StatusCode::NOT_FOUND),
        (json!({}), StatusCode::BAD_REQUEST),
        (
            json!({ "path": f.page(), "url": "https://a.example" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "url": "file:///etc/hosts" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "url": "javascript:alert(1)" }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "url": "about:blank" }), StatusCode::BAD_REQUEST),
        (
            json!({ "url": "https://me:pw@a.example/" }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, _) = f.call(Method::POST, PAGES, Some(body.clone())).await;
        assert_eq!(status, want, "{body}");
    }
    let (status, page) = f
        .call(
            Method::POST,
            PAGES,
            Some(json!({ "url": "https://grafana.example/d/1" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&page["kind"], &page["title"]),
        (&json!("url"), &json!("grafana.example"))
    );
}

#[tokio::test]
async fn members_see_status_pages_by_role_and_grant() {
    let f = Fixture::new().await;
    seed_user(&f.pool, "ed", false).await;
    seed_user(&f.pool, "vi", false).await;
    seed_user(&f.pool, "out", false).await;
    set_member(&f.pool, "ed", "editor").await;
    set_member(&f.pool, "vi", "viewer").await;
    let (ed, vi, out) = (user("ed", false), user("vi", false), user("out", false));
    let pin = Some(json!({ "path": f.page() }));

    let (status, _) = f.call_as(Method::POST, PAGES, pin.clone(), &ed, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no agents:edit, no files");
    let (status, _) = f
        .call_as(
            Method::POST,
            PAGES,
            Some(json!({ "url": "https://a.example" })),
            &ed,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "an address needs no file access");
    let (status, _) = f.call_as(Method::POST, PAGES, pin, &vi, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        f.call_as(Method::GET, PAGES, None, &vi, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        f.call_as(Method::GET, PAGES, None, &out, None).await.0,
        StatusCode::FORBIDDEN
    );
}
