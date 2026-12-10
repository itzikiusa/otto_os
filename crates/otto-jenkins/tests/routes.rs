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
struct MemSecrets(Mutex<HashMap<String, String>>);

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
}

/// A stand-in controller: answers each request with `reply(request line)`
/// (a whole raw HTTP response) and records the request lines.
pub(crate) struct Fake {
    pub(crate) port: u16,
    pub(crate) seen: Arc<Mutex<Vec<String>>>,
}

pub(crate) async fn fake(reply: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> Fake {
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
                let _ = s.write_all(&reply(&line)).await;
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
        secrets: Arc::new(MemSecrets::default()),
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
    let saved = otto_core::secrets::get_async(&ctx.secrets, &format!("jenkins-{id}"))
        .await
        .unwrap();
    assert_eq!(saved.as_deref(), Some("second-token"));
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
    let seen = jenkins.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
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
