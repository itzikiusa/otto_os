//! The `/jenkins/*` routes end to end against a stand-in controller on
//! loopback: the agent-credential refusal on every write (decision 8), the
//! token rule on an address change, and the build page / log / artefact
//! routes on the answers a real controller can give.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::{Extension, Router};
use chrono::Utc;
use otto_core::auth::{with_request_credential, AuthUser, RequestCredential};
use otto_core::domain::User;
use otto_core::secrets::SecretStore;
use otto_jenkins::console::AGENT_REFUSED;
use otto_jenkins::{controllers, CreateControllerReq, JenkinsCtx};
use otto_state::DbPool;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
pub(crate) struct MemSecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemSecrets {
    fn put(&self, key: &str, value: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Ctx {
    pub(crate) pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    /// The log cache, in a temp dir per test.
    logs: Arc<tempfile::TempDir>,
    /// Save to Downloads writes here.
    downloads: Arc<tempfile::TempDir>,
}

impl JenkinsCtx for Ctx {
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn data_dir(&self) -> &std::path::Path {
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
    }
    fn log_cache_root(&self) -> Option<std::path::PathBuf> {
        Some(self.logs.path().to_path_buf())
    }
    fn downloads_dir(&self) -> Option<std::path::PathBuf> {
        Some(self.downloads.path().to_path_buf())
    }
}

/// A stand-in controller: answers each request with `reply(request line)`
/// (a whole raw HTTP response) and records the request lines.
pub(crate) struct Fake {
    pub(crate) port: u16,
    pub(crate) seen: Arc<Mutex<Vec<String>>>,
}

pub(crate) async fn fake(reply: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> Fake {
    fake_async(move |line| std::future::ready(reply(&line))).await
}

pub(crate) async fn fake_async<F>(reply: impl Fn(String) -> F + Send + Sync + 'static) -> Fake
where
    F: std::future::Future<Output = Vec<u8>> + Send,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (log, reply) = (seen.clone(), Arc::new(reply));
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (log, reply) = (log.clone(), reply.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let mut n = 0;
                while !String::from_utf8_lossy(&buf[..n]).contains("\r\n\r\n") {
                    match s.read(&mut buf[n..]).await {
                        Ok(0) | Err(_) => return,
                        Ok(k) => n += k,
                    }
                }
                let line = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                log.lock().unwrap().push(line.clone());
                let _ = s.write_all(&reply(line).await).await;
            });
        }
    });
    Fake { port, seen }
}

pub(crate) fn http(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

/// Otto's routes for one person (`x-agent` makes the request an agent
/// session's), served on loopback; returns its base URL and a controller
/// pointing at `jenkins`.
pub(crate) async fn otto(jenkins: u16) -> (String, String, Ctx) {
    otto_with(jenkins, Arc::new(MemSecrets::default())).await
}

/// [`otto`] over the given secret store (a slow one models the Keychain).
pub(crate) async fn otto_with(
    jenkins: u16,
    secrets: Arc<dyn SecretStore>,
) -> (String, String, Ctx) {
    let pool = otto_state::db::test_pool().await;
    let user = User {
        id: "u1".into(),
        username: "person".into(),
        display_name: "Person".into(),
        is_root: true,
        disabled: false,
        created_at: Utc::now(),
    };
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('u1', 'person', 'x', 'Person', 1, ?)")
        .bind(Utc::now().to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    let ctx = Ctx {
        pool,
        secrets,
        logs: Arc::new(tempfile::tempdir().unwrap()),
        downloads: Arc::new(tempfile::tempdir().unwrap()),
    };
    let c = controllers::create(
        &ctx,
        &user.id,
        CreateControllerReq {
            name: "ci".into(),
            url: format!("http://127.0.0.1:{jenkins}/"),
            username: "otto".into(),
            token: "first-token".into(),
            allow_private: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    async fn caller(req: Request, next: Next) -> Response {
        let agent = req.headers().contains_key("x-agent");
        let cred = RequestCredential {
            agent,
            root_withheld: false,
        };
        with_request_credential(cred, next.run(req)).await
    }
    let app: Router = otto_jenkins::api_router(Arc::new(ctx.clone()))
        .layer(middleware::from_fn(caller))
        .layer(Extension(AuthUser(user)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, c.id, ctx)
}

/// Decision 8 at the routes: an agent session's credential is refused on
/// Build, Abort, Rebuild and Replay even with the right confirmation, before
/// anything reaches the controller.
#[tokio::test]
async fn an_agent_credential_cannot_build_abort_rebuild_or_replay() {
    let jenkins = fake(|_| http("200 OK", "", b"{}")).await;
    let (base, id, _) = otto(jenkins.port).await;
    let web = reqwest::Client::new();
    let run = json!({"job": "team/app", "number": 3, "confirm_name": "team/app"});
    let writes = [
        (
            "build",
            json!({"job": "team/app", "confirm_name": "team/app"}),
        ),
        ("abort", run.clone()),
        ("rebuild", run.clone()),
        (
            "replay",
            json!({"job": "team/app", "number": 3, "script": "pipeline {}", "confirm_name": "team/app"}),
        ),
    ];
    for (route, body) in writes {
        let r = web
            .post(format!("{base}/jenkins/controllers/{id}/{route}"))
            .header("x-agent", "1")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{route}");
        let v: Value = r.json().await.unwrap();
        assert!(
            v["message"]
                .as_str()
                .unwrap_or_default()
                .contains(AGENT_REFUSED),
            "{route}: {v}"
        );
    }
    assert!(
        jenkins.seen.lock().unwrap().is_empty(),
        "{:?}",
        jenkins.seen.lock().unwrap()
    );
}

/// Abort on a build that already finished says so plainly (409) and sends
/// no stop; a running build is stopped.
#[tokio::test]
async fn aborting_a_finished_build_says_nothing_was_aborted() {
    let jenkins = fake(|line| {
        if line.contains("/7/api/json") {
            http("200 OK", "", br#"{"building":false,"result":"SUCCESS"}"#)
        } else if line.contains("/8/api/json") {
            http("200 OK", "", br#"{"building":true,"result":null}"#)
        } else {
            http("200 OK", "", b"{}")
        }
    })
    .await;
    let (base, id, _) = otto(jenkins.port).await;
    let web = reqwest::Client::new();
    let abort = |n: u64| {
        web.post(format!("{base}/jenkins/controllers/{id}/abort"))
            .json(&json!({"job": "team/app", "number": n, "confirm_name": "team/app"}))
            .send()
    };
    let r = abort(7).await.unwrap();
    assert_eq!(r.status(), 409);
    let v: Value = r.json().await.unwrap();
    assert!(
        v["message"]
            .as_str()
            .unwrap_or_default()
            .ends_with("team/app #7 already finished (SUCCESS): nothing was aborted."),
        "{v}"
    );
    let stops = || {
        jenkins
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.contains("/stop"))
            .count()
    };
    assert_eq!(stops(), 0);
    assert_eq!(abort(8).await.unwrap().status(), 204);
    assert_eq!(stops(), 1);
}

/// B1: the stored token belongs to its address. Moving the controller to
/// another origin without a token is refused and changes nothing; the same
/// origin (another path) keeps it; a new origin with a new token is fine.
#[tokio::test]
async fn a_new_address_needs_the_token_again() {
    let (base, id, ctx) = otto(1).await;
    let web = reqwest::Client::new();
    let patch = |body: Value| {
        web.patch(format!("{base}/jenkins/controllers/{id}"))
            .json(&body)
            .send()
    };
    let r = patch(json!({"url": "http://127.0.0.1:2/"})).await.unwrap();
    assert_eq!(r.status(), 400);
    let v: Value = r.json().await.unwrap();
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("paste the API token again"),
        "{v}"
    );
    assert_eq!(
        controllers::get(&ctx.pool, &id).await.unwrap().url,
        "http://127.0.0.1:1/"
    );
    let r = patch(json!({"url": "http://127.0.0.1:1/jenkins", "token": ""}))
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = patch(
        json!({"url": "https://ci.example.com/", "token": "second-token", "allow_private": false}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let sref = || async {
        sqlx::query_scalar::<_, String>("SELECT secret_ref FROM jenkins_controllers WHERE id = ?")
            .bind(&id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap()
    };
    let first_ref = sref().await;
    let saved = otto_core::secrets::get_async(&ctx.secrets, &first_ref)
        .await
        .unwrap();
    assert_eq!(saved.as_deref(), Some("second-token"));

    // R8: a failed UPDATE after a new token leaves the row AND its token as
    // they were (the old URL is never paired with the new token).
    sqlx::query(
        "CREATE TRIGGER fail_upd BEFORE UPDATE ON jenkins_controllers BEGIN SELECT RAISE(ABORT, 'boom'); END",
    )
    .execute(&ctx.pool)
    .await
    .unwrap();
    let r = patch(json!({"url": "https://other.example.com/", "token": "third-token"}))
        .await
        .unwrap();
    assert!(!r.status().is_success());
    assert_eq!(sref().await, first_ref);
    let kept = otto_core::secrets::get_async(&ctx.secrets, &first_ref)
        .await
        .unwrap();
    assert_eq!(kept.as_deref(), Some("second-token"));
    sqlx::query("DROP TRIGGER fail_upd")
        .execute(&ctx.pool)
        .await
        .unwrap();
    // A successful token change retires the superseded key.
    let r = patch(json!({"token": "fourth-token"})).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_ne!(sref().await, first_ref);
    assert_eq!(
        otto_core::secrets::get_async(&ctx.secrets, &first_ref)
            .await
            .unwrap(),
        None
    );
}

const GH: &str = "ghp_1234567890abcdef1234567890abcdef1234";

/// B5 + B3: a test report or Graph View that fails leaves the header
/// standing with each part's own error, and the parameter value is redacted.
#[tokio::test]
async fn a_failed_stage_or_test_read_keeps_the_build_page() {
    let detail =
        json!({"number": 7, "result": "FAILURE", "building": false, "timestamp": 1, "duration": 2,
        "displayName": "#7", "actions": [{"_class": "hudson.model.ParametersAction", "parameters": [
            {"_class": "hudson.model.StringParameterValue", "name": "GREETING", "value": GH}]}]})
        .to_string();
    let jenkins = fake(move |line| {
        if line.starts_with("GET /job/team/job/app/7/api/json") {
            http("200 OK", "", detail.as_bytes())
        } else {
            http("500 Server Error", "", b"<title>boom</title>")
        }
    })
    .await;
    let (base, id, _) = otto(jenkins.port).await;
    let r = reqwest::get(format!(
        "{base}/jenkins/controllers/{id}/build?job=team/app&number=7"
    ))
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["detail"]["number"], 7);
    assert!(
        v["stages_error"].as_str().unwrap().contains("HTTP 500"),
        "{v}"
    );
    assert!(
        v["tests_error"].as_str().unwrap().contains("HTTP 500"),
        "{v}"
    );
    assert_eq!(v["stages"]["stages"], json!([]));
    assert!(!v.to_string().contains(GH), "{v}");
}

/// B4: the first read of a long log asks its size and reads only the tail
/// (a 40 MiB log never travels), dropping the partial first line.
#[tokio::test]
async fn the_first_log_read_starts_at_the_tail() {
    const SIZE: u64 = 40 * 1024 * 1024;
    let tail = SIZE - 1024 * 1024;
    let jenkins = fake(move |line| {
        let size = format!("X-Text-Size: {SIZE}\r\n");
        if line.starts_with("HEAD /job/team/job/app/7/logText/progressiveText?start=0 ") {
            format!("HTTP/1.1 200 OK\r\n{size}Content-Length: 0\r\nConnection: close\r\n\r\n")
                .into_bytes()
        } else if line.starts_with(&format!(
            "GET /job/team/job/app/7/logText/progressiveText?start={tail} "
        )) {
            http("200 OK", &size, b"rtial line\r\nlast line\r\n")
        } else {
            http("500 Server Error", "", b"")
        }
    })
    .await;
    let (base, id, _) = otto(jenkins.port).await;
    let v: Value = reqwest::get(format!(
        "{base}/jenkins/controllers/{id}/log?job=team/app&number=7&start=0"
    ))
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(v["text"], "last line\n");
    assert_eq!(v["truncated"], true);
    assert_eq!(v["next_offset"], SIZE);
    assert_eq!(v["dropped_lines"], 0);
}

/// B7: an artefact streams through whatever its size (the old 32 MiB cap
/// refused this one); the path rule still holds.
#[tokio::test]
async fn an_artefact_streams_past_the_old_cap() {
    const SIZE: usize = 40 * 1024 * 1024;
    let body = Arc::new(vec![b'x'; SIZE]);
    let served = Arc::new(AtomicUsize::new(0));
    let count = served.clone();
    let jenkins = fake(move |line| {
        if line.starts_with("GET /job/team/job/app/7/artifact/out/big.bin ") {
            count.fetch_add(1, Ordering::SeqCst);
            http("200 OK", "", &body)
        } else {
            http("404 Not Found", "", b"")
        }
    })
    .await;
    let (base, id, _) = otto(jenkins.port).await;
    let r = reqwest::get(format!(
        "{base}/jenkins/controllers/{id}/artifact?job=team/app&number=7&path=out/big.bin"
    ))
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.headers()["content-disposition"],
        "attachment; filename=\"big.bin\""
    );
    assert_eq!(r.bytes().await.unwrap().len(), SIZE);
    assert_eq!(served.load(Ordering::SeqCst), 1);
    let r = reqwest::get(format!(
        "{base}/jenkins/controllers/{id}/artifact?job=team/app&number=7&path=out/../x"
    ))
    .await
    .unwrap();
    assert_eq!(r.status(), 400);
}

/// B6: the job tree and the agents' job list read two levels unless asked
/// (the page opens deeper folders as they are expanded).
#[tokio::test]
async fn the_job_tree_reads_two_levels_by_default() {
    let jenkins = fake(|_| http("200 OK", "", br#"{"jobs":[]}"#)).await;
    let (base, id, _) = otto(jenkins.port).await;
    for path in ["jobs", "job-list"] {
        reqwest::get(format!("{base}/jenkins/controllers/{id}/{path}"))
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    // The same tree read twice within 5 s is asked once.
    let seen = jenkins.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    for line in seen {
        assert_eq!(
            line.matches("jobs%5B").count() + line.matches("jobs[").count(),
            2,
            "{line}"
        );
    }
}

/// U6: Diagnose gives an agent text, so every field of its context is
/// redacted: a remote's userinfo is dropped (any password, not only a token
/// pattern) and a token in a parameter, a cause, a log line or a test message
/// is replaced. Commit messages are not part of the context at all.
#[tokio::test]
async fn the_diagnosis_redacts_every_field() {
    let detail = json!({"number": 7, "result": "FAILURE", "building": false, "timestamp": 1, "duration": 2,
        "displayName": "#7", "actions": [
            {"causes": [{"shortDescription": format!("Started by a hook {GH}")}]},
            {"_class": "hudson.model.ParametersAction", "parameters": [
                {"_class": "hudson.model.StringParameterValue", "name": "GREETING", "value": GH}]},
            {"lastBuiltRevision": {"SHA1": "abc123", "branch": [{"name": "origin/main"}]}}],
        "changeSets": [{"items": [{"commitId": "abc123", "msg": format!("rotate {GH}"), "author": {"fullName": "a"}}]}]})
    .to_string();
    let remotes = json!({"actions": [{"remoteUrls": ["https://x-access-token:hunter2-plain@github.com/acme/app.git"]}]}).to_string();
    let stages =
        json!({"data": {"stages": [{"id": "6", "name": "Test", "state": "FAILED", "children": [
        {"id": "9", "name": "Unit", "state": "FAILED", "children": []}]}]}})
        .to_string();
    let tests = json!({"failCount": 1, "passCount": 0, "skipCount": 0, "suites": [{"cases": [
        {"className": "app.Math", "name": "divides", "status": "FAILED", "errorDetails": format!("token {GH} rejected")}]}]})
    .to_string();
    let jenkins = fake(move |line| {
        let body = if line.starts_with("GET /job/team/job/app/7/api/json")
            && line.contains("remoteUrls")
        {
            remotes.clone()
        } else if line.starts_with("GET /job/team/job/app/7/api/json") {
            detail.clone()
        } else if line.starts_with("GET /job/team/job/app/7/stages/tree") {
            stages.clone()
        } else if line.starts_with("GET /job/team/job/app/7/stages/log") {
            format!("+ curl -H 'Authorization: token {GH}' https://api\nnpm test failed\n")
        } else if line.starts_with("GET /job/team/job/app/7/testReport/") {
            tests.clone()
        } else {
            return http("404 Not Found", "", b"");
        };
        http("200 OK", "", body.as_bytes())
    })
    .await;
    let (base, id, _) = otto(jenkins.port).await;
    let r = reqwest::get(format!(
        "{base}/jenkins/controllers/{id}/diagnose?job=team/app&number=7"
    ))
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["failing_stage"], "Unit", "{v}");
    assert!(
        v["log"].as_str().unwrap().contains("npm test failed"),
        "{v}"
    );
    assert_eq!(v["remotes"], json!(["https://github.com/acme/app.git"]));
    let text = v.to_string();
    assert!(!text.contains(GH) && !text.contains("hunter2"), "{v}");
    assert!(v["redacted"].as_u64().unwrap() >= 4, "{v}");
}

// --- Log engine (/log/*) -------------------------------------------------------

/// A console as Jenkins sends it: timestamps, a hidden console note, CRLF.
fn console(lines: &[&str]) -> String {
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| format!("[2026-01-02T03:04:{:02}.000Z] {l}\r\n", i % 60))
        .collect::<String>()
        .replacen(
            "Started by",
            "\u{1b}[8mha:////4AmC+LCAA=\u{1b}[0mStarted by",
            1,
        )
}

const FAILED: &[&str] = &[
    "Started by user dev",
    "[Pipeline] Start of Pipeline",
    "[Pipeline] stage",
    "[Pipeline] { (Build)",
    "[Pipeline] sh",
    "+ make build TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789",
    "build ok",
    "[Pipeline] }",
    "[Pipeline] // stage",
    "[Pipeline] stage",
    "[Pipeline] { (Test)",
    "[Pipeline] sh",
    "+ go test ./...",
    "--- FAIL: TestCart (0.02s)",
    "ERROR: cart total is wrong",
    "[Pipeline] }",
    "[Pipeline] // stage",
    "[Pipeline] End of Pipeline",
    "ERROR: script returned exit code 1",
    "Finished: FAILURE",
];

fn progressive(start: u64, body: &str, total: u64, more: bool) -> Vec<u8> {
    let _ = start;
    http(
        "200 OK",
        &format!("X-Text-Size: {total}\r\nX-More-Data: {more}\r\nContent-Type: text/plain\r\n"),
        body.as_bytes(),
    )
}

async fn get_json(url: String) -> Value {
    let r = reqwest::get(&url).await.unwrap();
    let status = r.status();
    let v: Value = r.json().await.unwrap();
    assert!(status.is_success(), "{url}: {status} {v}");
    v
}

/// A finished build: read once from Jenkins, then every view (outline,
/// blocks, block body, lines, search, filter, download, agent outline)
/// answers from the cache without asking Jenkins again.
#[tokio::test]
async fn a_finished_log_is_fetched_once_and_served_from_the_cache() {
    let text = console(FAILED);
    let size = text.len() as u64;
    let body = text.clone();
    let jenkins = fake(move |line| {
        if line.starts_with("GET /job/team/job/app/7/logText/progressiveText?start=0 ") {
            progressive(0, &body, size, false)
        } else {
            http("500 Server Error", "", b"")
        }
    })
    .await;
    let (base, id, ctx) = otto(jenkins.port).await;
    let q = |route: &str, extra: &str| {
        format!("{base}/jenkins/controllers/{id}/log/{route}?job=team/app&number=7{extra}")
    };

    let o = get_json(q("outline", "")).await;
    assert_eq!(o["complete"], true, "{o}");
    assert_eq!(o["lines"], FAILED.len());
    assert_eq!(o["result"], "FAILURE");
    let names: Vec<&str> = o["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["", "Build", "Test"]);
    assert_eq!(o["stages"][2]["status"], "failed");
    assert_eq!(o["first_error"]["stage"], 2);

    let blocks = get_json(q("blocks", "&stage=2")).await;
    // The last page has no `next_offset` (a `null` read as "more" loops the page).
    assert!(blocks.get("next_offset").is_none(), "{blocks}");
    let sh = blocks["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] != "marker")
        .unwrap()
        .clone();
    assert_eq!(sh["status"], "failed", "{blocks}");
    let one = get_json(q("block", &format!("&block={}", sh["id"]))).await;
    assert_eq!(one["formatted"], true);
    assert!(
        one["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["kind"] == "command"),
        "{one}"
    );

    let lines = get_json(q("lines", "&from=0&count=2")).await;
    assert_eq!(
        lines["lines"][0]["text"], "Started by user dev",
        "the console note is gone"
    );
    assert_eq!(lines["lines"][0]["ts"], 1_767_323_040_000i64);
    let tail = get_json(q("lines", "&tail=1")).await;
    assert_eq!(tail["lines"][0]["text"], "Finished: FAILURE");
    assert_eq!(tail["from"], FAILED.len() - 1);

    let s = get_json(q("search", "&q=error:")).await;
    assert_eq!(s["count"], 2);
    assert!(s.get("next_offset").is_none(), "{s}");
    let s = get_json(q("search", "&q=error:&case=true")).await;
    assert_eq!(s["count"], 0, "match case");
    use otto_jenkins::joblog::parse::{level, Level};
    let errors = FAILED.iter().filter(|l| level(l) == Level::Error).count();
    let f = get_json(q("filter", "&errors=true")).await;
    assert_eq!(f["total"], errors, "{f}");
    assert!(f.get("next_offset").is_none(), "{f}");
    assert!(errors >= 3);
    let range = &o["stages"][1]["lines"];
    let (from, to) = (
        range[0].as_u64().unwrap() as usize,
        range[1].as_u64().unwrap() as usize,
    );
    let in_build = FAILED[from..to]
        .iter()
        .filter(|l| l.to_lowercase().contains("build"))
        .count();
    let f = get_json(q("filter", "&stage=1&contains=BUILD")).await;
    assert_eq!(f["total"], in_build, "{f}");
    assert!(f["hits"]
        .as_array()
        .unwrap()
        .iter()
        .all(|h| h["stage"] == 1));

    let d = reqwest::get(q("download", "")).await.unwrap();
    assert_eq!(
        d.headers()["content-disposition"],
        "attachment; filename=\"app-7.log\""
    );
    assert_eq!(
        d.text().await.unwrap(),
        text.replace("\r\n", "\n")
            .replacen("\u{1b}[8mha:////4AmC+LCAA=\u{1b}[0m", "", 1)
    );
    let d = reqwest::get(q("download", "&errors=true")).await.unwrap();
    assert_eq!(
        d.headers()["content-disposition"],
        "attachment; filename=\"app-7-filtered.log\""
    );
    assert_eq!(d.text().await.unwrap().lines().count(), errors);

    let a = get_json(q("agent-outline", &format!("&block={}", sh["id"]))).await;
    assert_eq!(a["failing"][0]["stage"], "Test", "{a}");
    assert!(a["failing"][0]["excerpt"]
        .as_str()
        .unwrap()
        .contains("cart total is wrong"));
    let build = get_json(q("blocks", "&stage=1")).await;
    let make = build["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] != "marker")
        .unwrap()["id"]
        .clone();
    let b1 = get_json(q("agent-outline", &format!("&block={make}"))).await;
    assert!(
        b1["block_text"]["text"]
            .as_str()
            .unwrap()
            .contains("make build"),
        "{b1}"
    );
    assert!(b1["redacted"].as_u64().unwrap() >= 1);
    assert!(
        !b1.to_string()
            .contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "{b1}"
    );

    assert_eq!(
        jenkins.seen.lock().unwrap().len(),
        1,
        "{:?}",
        jenkins.seen.lock().unwrap()
    );

    // Usage, then clear.
    let u = get_json(format!("{base}/jenkins/log-cache")).await;
    assert_eq!(u["builds"], 1);
    assert!(u["bytes"].as_u64().unwrap() > text.len() as u64 / 2);
    let c: Value = reqwest::Client::new()
        .delete(format!("{base}/jenkins/log-cache"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(c["removed_builds"], 1);
    assert!(!ctx.logs.path().join(&id).exists());
}

/// A running build is read in steps from Jenkins' raw offset (console notes
/// make it differ from the text's), and its outline grows until it is final.
#[tokio::test]
async fn a_running_log_continues_from_the_raw_offset() {
    let text = console(FAILED);
    let cut = text.find("[Pipeline] { (Test)").unwrap();
    let (a, b) = (text[..cut].to_string(), text[cut..].to_string());
    let total = text.len() as u64;
    let first = cut as u64;
    let jenkins = fake(move |line| {
        if line.starts_with("GET /job/team/job/app/7/logText/progressiveText?start=0 ") {
            progressive(0, &a, first, true)
        } else if line.starts_with(&format!(
            "GET /job/team/job/app/7/logText/progressiveText?start={first} "
        )) {
            progressive(first, &b, total, false)
        } else {
            http("500 Server Error", "", b"")
        }
    })
    .await;
    let (base, id, _) = otto(jenkins.port).await;
    let url = format!("{base}/jenkins/controllers/{id}/log/outline?job=team/app&number=7");
    let o = get_json(url.clone()).await;
    assert_eq!(o["complete"], false);
    assert_eq!(o["fetched"], first);
    assert_eq!(o["stages"][0]["status"], "running");
    let o = get_json(url.clone()).await;
    assert_eq!(o["complete"], true, "{o}");
    assert_eq!(o["fetched"], total);
    assert_eq!(o["lines"], FAILED.len());
    assert_eq!(o["stages"][2]["status"], "failed");
    let _ = get_json(url).await;
    assert_eq!(jenkins.seen.lock().unwrap().len(), 2);
}

/// Jenkins' `progressiveText` as a real controller answers it: the log
/// file's bytes from `start` with each LF sent as CRLF (Stapler's
/// `LineEndNormalizingWriter`; a CRLF already there stays), while
/// `X-Text-Size` counts the file; a `start` past the end starts over at 0.
fn jenkins_progressive(raw: &[u8], line: &str, more: bool) -> Vec<u8> {
    let start = line
        .split("start=")
        .nth(1)
        .and_then(|s| s.split(' ').next())
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let start = if start > raw.len() { 0 } else { start };
    let mut body = Vec::with_capacity((raw.len() - start) * 11 / 10);
    let mut cr = false;
    for &b in &raw[start..] {
        if b == b'\n' && !cr {
            body.push(b'\r');
        }
        body.push(b);
        cr = b == b'\r';
    }
    let more = if more { "X-More-Data: true\r\n" } else { "" };
    http(
        "200 OK",
        &format!(
            "X-Text-Size: {}\r\n{more}Content-Type: text/plain\r\n",
            raw.len()
        ),
        &body,
    )
}

/// A running build read in several steps from a controller that sends CRLF
/// for the file's LF: each step continues where the last ended — no line twice,
/// none lost — including a step that ends inside a line and one that ends
/// on a progress bar's lone CR.
#[tokio::test]
async fn a_running_log_read_in_steps_keeps_every_line_once() {
    let raw = console(FAILED).replace("\r\n", "\n").replacen(
        "[Pipeline] { (Test)",
        "progress 50%\rprogress 100%\n[Pipeline] { (Test)",
        1,
    );
    let mid_line = raw.find("[Pipeline] { (Build)").unwrap() + 5;
    let at_cr = raw.find("50%\r").unwrap() + 4;
    let cuts = [mid_line, at_cr, raw.len() - 3, raw.len()];
    let step = Arc::new(AtomicUsize::new(0));
    let (s, text) = (step.clone(), raw.clone().into_bytes());
    let jenkins = fake(move |line| {
        let n = cuts[s.load(Ordering::SeqCst)];
        jenkins_progressive(&text[..n], line, n < text.len())
    })
    .await;
    let (base, id, _) = otto(jenkins.port).await;
    let q = |route: &str, extra: &str| {
        format!("{base}/jenkins/controllers/{id}/log/{route}?job=team/app&number=7{extra}")
    };
    for (i, cut) in cuts.iter().enumerate() {
        step.store(i, Ordering::SeqCst);
        let o = get_json(q("outline", "")).await;
        // A lone CR at the end waits for what follows it.
        let held = u64::from(raw.as_bytes()[cut - 1] == b'\r');
        assert_eq!(o["fetched"], *cut as u64 - held, "step {i}: {o}");
    }
    let o = get_json(q("outline", "")).await;
    assert_eq!(o["complete"], true, "{o}");
    let names: Vec<&str> = o["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["", "Build", "Test"], "no stage read twice");
    let got = get_json(q("lines", "&from=0&count=2000")).await;
    let got: Vec<String> = got["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            format!(
                "{}{}",
                l.get("ts").map_or("", |_| "*"),
                l["text"].as_str().unwrap()
            )
        })
        .collect();
    let want: Vec<String> = raw
        .replace("\u{1b}[8mha:////4AmC+LCAA=\u{1b}[0m", "")
        .lines()
        .map(|l| match l.split_once("] ") {
            Some((_, rest)) if l.starts_with("[2026-") => format!("*{rest}"),
            _ => l.to_string(),
        })
        .collect();
    assert_eq!(got.len(), want.len(), "{got:#?}");
    for (g, w) in got.iter().zip(&want) {
        assert!(g.ends_with(w.trim_start_matches('*')), "{g:?} vs {w:?}");
    }
}

/// Following a running build costs one Jenkins request per outline poll: the
/// page's other views of it (blocks, block, lines, search, filter) read the
/// cache instead of each asking Jenkins again.
#[tokio::test]
async fn the_views_of_a_running_build_read_the_cache() {
    let raw = console(FAILED).replace("\r\n", "\n");
    let text = raw.clone().into_bytes();
    let jenkins = fake(move |line| jenkins_progressive(&text, line, true)).await;
    let (base, id, _) = otto(jenkins.port).await;
    let q = |route: &str, extra: &str| {
        format!("{base}/jenkins/controllers/{id}/log/{route}?job=team/app&number=7{extra}")
    };
    let o = get_json(q("outline", "")).await;
    assert_eq!(o["complete"], false);
    let seen = || jenkins.seen.lock().unwrap().len();
    assert_eq!(seen(), 1);
    for (route, extra) in [
        ("blocks", "&stage=0"),
        ("block", "&block=0"),
        ("lines", "&from=0&count=50"),
        ("search", "&q=error"),
        ("filter", "&errors=true"),
    ] {
        get_json(q(route, extra)).await;
        assert_eq!(seen(), 1, "{route} asked Jenkins");
    }
    get_json(q("outline", "")).await;
    assert_eq!(seen(), 2, "the next poll continues the download");
}

/// A finished log larger than one sync's byte budget, from a controller that
/// sends CRLF: the later steps start at the file offset where the earlier
/// ones stopped, so every line arrives once and in order.
#[tokio::test]
async fn a_finished_log_over_the_sync_budget_loses_no_line() {
    let n = 1_100_000;
    let raw: String = (0..n)
        .map(|i| format!("line {i:07} of the build\n"))
        .collect();
    assert!(raw.len() as u64 > otto_jenkins::joblog::cache::SYNC_MAX_BYTES);
    let text = raw.clone().into_bytes();
    let jenkins = fake(move |line| jenkins_progressive(&text, line, false)).await;
    let (base, id, _) = otto(jenkins.port).await;
    let q = |route: &str, extra: &str| {
        format!("{base}/jenkins/controllers/{id}/log/{route}?job=team/app&number=7{extra}")
    };
    let mut o = get_json(q("outline", "")).await;
    let mut calls = 1;
    while o["complete"] != true {
        o = get_json(q("outline", "")).await;
        calls += 1;
        assert!(calls < 50, "{o}");
    }
    assert!(calls > 1, "the log took more than one sync");
    assert_eq!(o["lines"], n, "{o}");
    assert_eq!(o["fetched"], raw.len());
    for from in [0, 600_000, 699_990, n - 10] {
        let got = get_json(q("lines", &format!("&from={from}&count=10"))).await;
        for (k, l) in got["lines"].as_array().unwrap().iter().enumerate() {
            assert_eq!(l["text"], format!("line {:07} of the build", from + k));
        }
    }
}

/// A bad request names what is wrong.
#[tokio::test]
async fn log_reads_refuse_unknown_blocks_and_kinds() {
    let text = console(FAILED);
    let size = text.len() as u64;
    let jenkins = fake(move |_| progressive(0, &text, size, false)).await;
    let (base, id, _) = otto(jenkins.port).await;
    let q = |route: &str, extra: &str| {
        format!("{base}/jenkins/controllers/{id}/log/{route}?job=team/app&number=7{extra}")
    };
    assert_eq!(
        reqwest::get(q("block", "&block=999"))
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        reqwest::get(q("filter", "&kind=nope"))
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        reqwest::get(q("search", "&q=")).await.unwrap().status(),
        400
    );
}

/// Save to Downloads (the desktop app's download): a multi-megabyte log is
/// written into the Downloads folder under the download's name, byte for
/// byte what GET …/log/download serves; a second save never overwrites; a
/// stage and an artefact keep their names (an artefact never as a dotfile).
#[tokio::test]
async fn save_writes_the_download_into_the_downloads_folder() {
    let mut lines: Vec<String> = FAILED.iter().map(|l| l.to_string()).collect();
    let filler: Vec<String> = (0..60_000)
        .map(|i| format!("build step {i} wrote some output to the console"))
        .collect();
    lines.splice(6..6, filler);
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let text = console(&refs);
    assert!(text.len() > 4 * 1024 * 1024, "{}", text.len());
    let size = text.len() as u64;
    let raw = text.clone();
    let jenkins = fake(move |line| {
        if line.starts_with("GET /job/team/job/app/7/logText/progressiveText?start=0 ") {
            progressive(0, &text, size, false)
        } else if line.starts_with("GET /job/team/job/app/7/consoleText ") {
            http("200 OK", "", raw.as_bytes())
        } else if line.starts_with("GET /job/team/job/app/7/artifact/out/.env ") {
            http("200 OK", "", b"artefact")
        } else {
            http("404 Not Found", "", b"")
        }
    })
    .await;
    let (base, id, ctx) = otto(jenkins.port).await;
    let web = reqwest::Client::new();
    let q = |route: &str, extra: &str| {
        format!("{base}/jenkins/controllers/{id}/{route}?job=team/app&number=7{extra}")
    };
    let save = |url: String| {
        let web = web.clone();
        async move {
            let r = web.post(&url).send().await.unwrap();
            let status = r.status();
            let v: Value = r.json().await.unwrap();
            assert!(status.is_success(), "{url}: {status} {v}");
            v
        }
    };
    let dl = ctx.downloads.path();

    // Not cached yet: straight from Jenkins' consoleText.
    let v = save(q("log/download/save", "")).await;
    assert_eq!(v["path"], dl.join("app-7.log").to_string_lossy().as_ref());
    assert_eq!(v["bytes"], size);
    std::fs::remove_file(dl.join("app-7.log")).unwrap();

    // Cached: the cleaned log, as GET …/log/download serves it.
    assert_eq!(get_json(q("log/outline", "")).await["complete"], true);
    let served = reqwest::get(q("log/download", ""))
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let v = save(q("log/download/save", "")).await;
    assert_eq!(v["path"], dl.join("app-7.log").to_string_lossy().as_ref());
    assert_eq!(v["bytes"], served.len());
    assert_eq!(std::fs::read(dl.join("app-7.log")).unwrap(), served);

    let v = save(q("log/download/save", "")).await;
    assert_eq!(
        v["path"],
        dl.join("app-7 (1).log").to_string_lossy().as_ref()
    );
    assert_eq!(std::fs::read(dl.join("app-7.log")).unwrap(), served, "kept");

    let v = save(q("log/download/save", "&stage=1")).await;
    assert_eq!(
        v["path"],
        dl.join("app-7-Build.log").to_string_lossy().as_ref()
    );
    let stage = std::fs::read_to_string(dl.join("app-7-Build.log")).unwrap();
    assert!(stage.contains("build step 59999 wrote"));
    assert!(!stage.contains("cart total is wrong"));

    let v = save(q("artifact/save", "&path=out/.env")).await;
    assert_eq!(v["path"], dl.join("_env").to_string_lossy().as_ref());
    assert_eq!(std::fs::read(dl.join("_env")).unwrap(), b"artefact");
}

/// Save to Downloads writes on the daemon host: an agent session's
/// credential is refused before anything is read or written.
#[tokio::test]
async fn an_agent_credential_cannot_save_to_downloads() {
    let jenkins = fake(|_| http("200 OK", "", b"x")).await;
    let (base, id, ctx) = otto(jenkins.port).await;
    let web = reqwest::Client::new();
    for route in ["log/download/save", "artifact/save"] {
        let r = web
            .post(format!(
                "{base}/jenkins/controllers/{id}/{route}?job=team/app&number=7&path=out/a.bin"
            ))
            .header("x-agent", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{route}");
        let v: Value = r.json().await.unwrap();
        assert!(
            v["message"]
                .as_str()
                .unwrap_or_default()
                .contains(otto_jenkins::save::AGENT_REFUSED),
            "{route}: {v}"
        );
    }
    assert!(jenkins.seen.lock().unwrap().is_empty());
    let mut left = tokio::fs::read_dir(ctx.downloads.path()).await.unwrap();
    assert!(left.next_entry().await.unwrap().is_none());
}
