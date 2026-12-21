//! The `/gha/*` routes end to end against a stand-in GitHub on loopback (an
//! axum app answering with the shapes of GitHub's REST docs): each read's
//! requests, ETag revalidation, a job's log through the Jenkins engine (the
//! storage redirect followed without the token), a running job's pending
//! log, every action's exact request, the confirmation rule, dry runs, the
//! agent-credential refusal, audit rows, pins and GitHub's errors as plain
//! text. Nothing here talks to the real GitHub.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Router};
use base64::Engine;
use chrono::Utc;
use otto_core::auth::{with_request_credential, AuthUser, RequestCredential};
use otto_core::domain::User;
use otto_core::secrets::SecretStore;
use otto_gha::conns::{self, CreateConnectionReq};
use otto_gha::GhaCtx;
use otto_state::DbPool;
use serde_json::{json, Value};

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

struct Ctx {
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    dir: PathBuf,
    api: String,
}

impl GhaCtx for Ctx {
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn data_dir(&self) -> &Path {
        &self.dir
    }
    fn api_base(&self) -> String {
        self.api.clone()
    }
    fn downloads_dir(&self) -> Option<PathBuf> {
        Some(self.dir.join("Downloads"))
    }
}

/// One request the stand-in got.
#[derive(Debug, Clone)]
struct Seen {
    method: Method,
    uri: String,
    auth: String,
    if_none_match: String,
    body: Value,
}

impl Seen {
    fn path(&self) -> &str {
        self.uri.split('?').next().unwrap_or_default()
    }
}

const YAML_CI: &str = "name: CI
on: [push]
jobs:
  build:
    runs-on: ubuntu-latest
  test:
    needs: build
    strategy:
      matrix:
        os: [linux, mac]
";

const YAML_DEPLOY: &str = "name: Deploy
on:
  workflow_dispatch:
    inputs:
      target:
        type: choice
        options: [staging, production]
        required: true
      token:
        type: string
jobs:
  go:
    runs-on: ubuntu-latest
";

const LOG: &str = "2026-01-02T03:04:05.0000000Z Current runner version: '2.320.0'
2026-01-02T03:04:06.0000000Z ##[group]Run make test
2026-01-02T03:04:06.1000000Z make test
2026-01-02T03:04:06.2000000Z ##[endgroup]
2026-01-02T03:04:07.0000000Z FAIL shop/cart
2026-01-02T03:04:08.0000000Z ##[error]Process completed with exit code 2.
";

fn run_json(id: i64, status: &str, conclusion: Option<&str>, attempt: i64) -> Value {
    json!({"id":id,"name":"CI","display_title":"Fix the cart","run_number":id - 90,"run_attempt":attempt,
        "workflow_id":4,"event":"push","status":status,"conclusion":conclusion,"head_branch":"main",
        "head_sha":"abc123","path":".github/workflows/ci.yml","actor":{"login":"dev1"},
        "created_at":"2026-01-02T03:00:00Z","run_started_at":"2026-01-02T03:00:00Z",
        "updated_at":"2026-01-02T03:05:00Z","html_url":"https://github.example.com/run",
        "head_commit":{"id":"abc123","message":"Fix the cart","author":{"name":"Dev One"}}})
}

fn job_json(id: i64, name: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({"id":id,"run_id":101,"name":name,"status":status,"conclusion":conclusion,"run_attempt":2,
    "started_at":"2026-01-02T03:04:05Z","completed_at": if status == "completed" {json!("2026-01-02T03:04:08Z")} else {Value::Null},
    "labels":["ubuntu-latest"],"html_url":"https://github.example.com/job",
    "steps":[
        {"number":1,"name":"Set up job","status":"completed","conclusion":"success","started_at":"2026-01-02T03:04:05Z","completed_at":"2026-01-02T03:04:05Z"},
        {"number":2,"name":"Run make test","status":"completed","conclusion":"failure","started_at":"2026-01-02T03:04:06Z","completed_at":"2026-01-02T03:04:08Z"}
    ]})
}

static JOB_10_ASKS: AtomicUsize = AtomicUsize::new(0);

fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s)
}

fn reply(status: u16, v: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap(),
        [("content-type", "application/json")],
        v.to_string(),
    )
        .into_response()
}

/// The stand-in GitHub. `port`: its own, for the storage redirect (sent to
/// `localhost`, another origin than the API's `127.0.0.1`).
fn github(port: u16, m: &Method, uri: &str, inm: &str) -> Response {
    let path = uri.split('?').next().unwrap_or_default();
    let r = "/repos/acme/shop";
    match (m.as_str(), path) {
        ("GET", p) if p == format!("{r}/actions/runs/105") => {
            let mut current = run_json(105, "completed", Some("success"), 2);
            current["head_sha"] = json!("pr12headsha");
            current["pull_requests"] = json!([{ "number": 12 }]);
            reply(200, current)
        }
        ("GET", p) if p == format!("{r}/actions/runs/105/attempts/2/jobs") => {
            reply(200, json!({"jobs": [job_json(55502, "CI / test", "completed", Some("success"))]}))
        }
        ("GET", p) if p == format!("{r}/actions/runs/106") => {
            let mut current = run_json(106, "completed", Some("success"), 1);
            current["head_sha"] = json!("pr13headsha");
            current["pull_requests"] = json!([{ "number": 13 }]);
            reply(200, current)
        }
        ("GET", p) if p == format!("{r}/actions/runs/106/attempts/1/jobs") => {
            reply(200, json!({"jobs": [job_json(55503, "CI / test", "completed", Some("success"))]}))
        }
        ("GET", p) if p == format!("{r}/pulls/12") => reply(
            200,
            json!({ "number": 12, "head": { "sha": "pr12headsha" }, "base": { "ref": "main" } }),
        ),
        ("GET", p) if p == format!("{r}/pulls/13") => reply(
            200,
            json!({ "number": 13, "head": { "sha": "pr13headsha" }, "base": { "ref": "main" } }),
        ),
        ("GET", p) if p == format!("{r}/branches/main/protection/required_status_checks") => {
            reply(200, json!({ "contexts": ["CI / test"] }))
        }
        ("GET", p) if p == format!("{r}/actions/runs") && uri.contains("head_sha=pr12headsha") => {
            reply(
                200,
                json!({
                    "workflow_runs": [
                        { "id": 105, "run_attempt": 2, "head_sha": "pr12headsha" }
                    ]
                }),
            )
        }
        ("GET", p) if p == format!("{r}/commits/pr12headsha/check-runs") => reply(
            200,
            json!({
                "check_runs": [
                    {
                        "id": 55502,
                        "name": "CI / test",
                        "head_sha": "pr12headsha",
                        "status": "completed",
                        "conclusion": "success",
                        "details_url": "https://github.com/acme/shop/actions/runs/105/job/55502"
                    }
                ]
            }),
        ),
        ("GET", p) if p == format!("{r}/commits/pr13headsha/check-runs") => {
            reply(502, json!({ "message": "check-runs upstream error" }))
        }
        ("GET", p) if p == format!("{r}/actions/runs/104/artifacts") => {
            let ids = if uri.ends_with("&page=2") { 101..=101 } else { 1..=100 };
            let artifacts: Vec<_> = ids.map(|id| json!({"id":id,"name":format!("report-{id}")})).collect();
            reply(200,json!({"total_count":101,"artifacts":artifacts}))
        }
        ("GET", p) if p == format!("{r}/actions/runs/104/attempts/1/jobs") => {
            reply(200, json!({"jobs":[job_json(22,"checks","completed",Some("success"))]}))
        }
        ("GET", p) if p == format!("{r}/check-runs/22/annotations") => {
            let count = if uri.ends_with("per_page=51") {51} else {50};
            reply(200,json!(vec![json!({"annotation_level":"warning"});count]))
        }
        ("GET", p) if p == format!("{r}/actions/runs/104") => {
            let mut current = run_json(104,"completed",Some("success"),1);
            current["head_sha"] = json!("def456");
            reply(200,current)
        }
        ("GET", p) if p == format!("{r}/actions/workflows/6/runs") => {
            let ids = if uri.ends_with("&page=2") { 101..=102 } else { 102..=201 };
            let rows: Vec<_> = ids.rev().map(|id|run_json(id,"completed",Some("success"),1)).collect();
            reply(200,json!({"total_count":102,"workflow_runs":rows}))
        }
        ("GET", p) if p == format!("{r}/actions/workflows") => reply(200, json!({"total_count":2,"workflows":[
            {"id":5,"name":"Deploy","path":".github/workflows/deploy.yml","state":"active","html_url":"x"},
            {"id":4,"name":"CI","path":".github/workflows/ci.yml","state":"active","html_url":"y"}]})),
        ("GET", p) if p == format!("{r}/actions/workflows/4/runs") => {
            let mut newest = run_json(103, "completed", Some("failure"), 1);
            newest["head_sha"] = json!("def456");
            reply(200, json!({"total_count":45,"workflow_runs":[newest, run_json(102, "completed", Some("success"), 1)]}))
        }
        ("GET", p) if p == format!("{r}/actions/runs/103/attempts/1/jobs") => reply(200, json!({"total_count":1,"jobs":[
            job_json(21, "lint", "completed", Some("failure"))]})),
        ("GET", p) if p == format!("{r}/check-runs/21/annotations") => reply(200, json!([
            {"annotation_level":"warning","message":"unused import","path":"src/a.rs","start_line":3,"end_line":3},
            {"annotation_level":"failure","message":"token ghp_abcdefghijklmnopqrstuvwxyz0123456789 leaked","title":"Leak","path":"src/b.rs","start_line":9,"end_line":9}])),
        ("GET", p) if p == format!("{r}/actions/runs/103/artifacts") => reply(200, json!({"total_count":2,"artifacts":[
            {"id":61,"name":"report","size_in_bytes":4,"expired":false,"created_at":"2026-01-02T03:05:00Z"},
            {"id":62,"name":"old build","size_in_bytes":9,"expired":true}]})),
        ("GET", p) if p == format!("{r}/actions/artifacts/61") => reply(200, json!({"id":61,"name":"report","expired":false})),
        ("GET", p) if p == format!("{r}/actions/artifacts/62") => reply(200, json!({"id":62,"name":"old build","expired":true})),
        ("GET", p) if p == format!("{r}/actions/artifacts/61/zip") => (
            StatusCode::FOUND,
            [("location", format!("http://localhost:{port}/storage/a61.zip?sig=x"))],
        )
            .into_response(),
        ("GET", "/storage/a61.zip") => (StatusCode::OK, "PK\u{3}\u{4}").into_response(),
        ("GET", p) if p == format!("{r}/compare/abc123...def456") => reply(200, json!({"total_commits":2,"html_url":"cmp",
            "commits":[{"sha":"c1","commit":{"message":"First","author":{"name":"Dev One","date":"2026-01-01T00:00:00Z"}}},
                       {"sha":"def456","commit":{"message":"Second","author":{"name":"Dev Two","date":"2026-01-02T00:00:00Z"}}}]})),
        ("GET", p) if p == format!("{r}/actions/runs") => {
            if inm == "W/\"runs-1\"" {
                return StatusCode::NOT_MODIFIED.into_response();
            }
            let mut resp = reply(200, json!({"total_count":3,"workflow_runs":[
                run_json(100, "waiting", None, 1),
                run_json(101, "in_progress", None, 2),
                run_json(102, "completed", Some("success"), 1)]}));
            resp.headers_mut().insert("etag", "W/\"runs-1\"".parse().unwrap());
            resp.headers_mut().insert("x-ratelimit-remaining", "4990".parse().unwrap());
            resp.headers_mut().insert("x-ratelimit-limit", "5000".parse().unwrap());
            resp.headers_mut().insert("x-ratelimit-reset", "1767323045".parse().unwrap());
            resp
        }
        ("GET", "/repos/acme/gateway/actions/runs") => {
            let mut resp = reply(403, json!({"message":"API rate limit exceeded for user."}));
            resp.headers_mut().insert("x-ratelimit-remaining", "0".parse().unwrap());
            resp.headers_mut().insert("x-ratelimit-reset", "1767323045".parse().unwrap());
            resp
        }
        ("GET", "/repos/acme/hidden/actions/runs") => reply(404, json!({"message":"Not Found"})),
        ("GET", p) if p == format!("{r}/actions/runs/100") => reply(200, run_json(100, "waiting", None, 1)),
        ("GET", p) if p == format!("{r}/actions/runs/101") => reply(200, run_json(101, "in_progress", None, 2)),
        ("GET", p) if p == format!("{r}/actions/runs/102") => reply(200, run_json(102, "completed", Some("success"), 1)),
        ("GET", p) if p == format!("{r}/actions/runs/103") => {
            let mut v = run_json(103, "completed", Some("failure"), 1);
            v["head_sha"] = json!("def456");
            reply(200, v)
        }
        ("GET", p) if p == format!("{r}/actions/runs/101/attempts/2/jobs") => reply(200, json!({"total_count":3,"jobs":[
            job_json(7, "build", "completed", Some("failure")),
            job_json(8, "test (linux)", "in_progress", None),
            job_json(9, "test (mac)", "queued", None)]})),
        ("GET", p) if p.starts_with(&format!("{r}/actions/runs/")) && p.ends_with("/jobs") => {
            reply(200, json!({"total_count":0,"jobs":[]}))
        }
        ("GET", p) if p == format!("{r}/actions/runs/100/pending_deployments") => reply(200, json!([
            {"environment":{"id":31,"name":"production"},"wait_timer":0,"current_user_can_approve":true,
             "reviewers":[{"type":"User","reviewer":{"login":"dev2"}}]}])),
        ("GET", p) if p == format!("{r}/contents/.github/workflows/ci.yml") => reply(200, json!({"content": b64(YAML_CI)})),
        ("GET", p) if p == format!("{r}/contents/.github/workflows/deploy.yml") => reply(200, json!({"content": b64(YAML_DEPLOY)})),
        ("GET", p) if p == format!("{r}/actions/workflows/5") => reply(200, json!({"id":5,"name":"Deploy","path":".github/workflows/deploy.yml","state":"active"})),
        ("GET", p) if p == r => reply(200, json!({"default_branch":"main"})),
        ("GET", p) if p == format!("{r}/environments") => reply(200, json!({"environments":[{"name":"staging"},{"name":"production"}]})),
        ("GET", p) if p == format!("{r}/actions/jobs/7") => reply(200, job_json(7, "build", "completed", Some("failure"))),
        ("GET", p) if p == format!("{r}/actions/jobs/8") => reply(200, job_json(8, "test (linux)", "in_progress", None)),
        ("GET", p) if p == format!("{r}/actions/jobs/21") => reply(200, job_json(21, "lint", "completed", Some("failure"))),
        ("GET", p) if p == format!("{r}/actions/jobs/21/logs") => (
            StatusCode::FOUND,
            [("location", format!("http://localhost:{port}/storage/job-21.txt?sig=x"))],
        )
            .into_response(),
        ("GET", "/storage/job-21.txt") => (
            StatusCode::OK,
            "2026-01-02T03:04:05.0000000Z Current runner version: '2.320.0'\n\
2026-01-02T03:04:06.0000000Z ##[group]Run make test\n\
2026-01-02T03:04:06.1000000Z make test\n\
2026-01-02T03:04:06.2000000Z ##[endgroup]\n\
2026-01-02T03:04:07.0000000Z FAIL shop/cart token=ghp_abcdefghijklmnopqrstuvwxyz0123456789\n\
2026-01-02T03:04:08.0000000Z ##[error]Process completed with exit code 2.\n",
        )
            .into_response(),
        ("GET", p) if p == format!("{r}/actions/jobs/7/logs") => (
            StatusCode::FOUND,
            [("location", format!("http://localhost:{port}/storage/job-7.txt?sig=x"))],
        )
            .into_response(),
        ("GET", "/storage/job-7.txt") => (StatusCode::OK, LOG).into_response(),
        ("GET", p) if p == format!("{r}/actions/jobs/10") => reply(200, job_json(10, "build", "completed", Some("failure"))),
        ("GET", p) if p == format!("{r}/actions/jobs/10/logs") => (
            StatusCode::FOUND,
            [("location", format!("http://localhost:{port}/storage/job-10.txt?sig=x"))],
        )
            .into_response(),
        // The first ask comes a moment before GitHub released the log.
        ("GET", "/storage/job-10.txt") if JOB_10_ASKS.fetch_add(1, Ordering::SeqCst) == 0 => (
            StatusCode::NOT_FOUND,
            [("content-type", "application/xml")],
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><Error><Code>BlobNotFound</Code><Message>The specified blob does not exist.</Message></Error>",
        )
            .into_response(),
        ("GET", "/storage/job-10.txt") => (StatusCode::OK, LOG).into_response(),
        ("POST", p) if p == format!("{r}/actions/workflows/5/dispatches") => reply(200, json!({"workflow_run_id":555,"run_url":"x","html_url":"y"})),
        ("POST", p) if p == format!("{r}/actions/runs/103/rerun") => reply(403, json!({"message":"Resource not accessible by integration"})),
        ("POST", p) if p.starts_with(&format!("{r}/actions/runs/")) && p.ends_with("/cancel") => reply(202, json!({})),
        ("POST", p) if p.starts_with(&format!("{r}/actions/")) => reply(201, json!({})),
        _ => reply(404, json!({"message":"Not Found"})),
    }
}

struct Fake {
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.seen.lock().unwrap().clear();
    }
    fn posts(&self) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|s| s.method == Method::POST)
            .collect()
    }
}

async fn fake() -> (Fake, u16) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = seen.clone();
    let app = Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let log = log.clone();
            async move {
                let h = |n: &str| {
                    headers
                        .get(n)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string()
                };
                let pq = uri
                    .path_and_query()
                    .map(|p| p.to_string())
                    .unwrap_or_default();
                log.lock().unwrap().push(Seen {
                    method: method.clone(),
                    uri: pq.clone(),
                    auth: h("authorization"),
                    if_none_match: h("if-none-match"),
                    body: serde_json::from_slice(&body).unwrap_or(Value::Null),
                });
                github(port, &method, &pq, &h("if-none-match"))
            }
        },
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (Fake { seen }, port)
}

struct Otto {
    base: String,
    conn: String,
    ctx: Arc<Ctx>,
    fake: Fake,
    _dir: tempfile::TempDir,
}

impl Otto {
    /// `agent`: the request carries an agent session's credential.
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        agent: bool,
    ) -> (u16, Value) {
        let mut rb = reqwest::Client::new().request(method, format!("{}{path}", self.base));
        if agent {
            rb = rb.header("x-agent", "1");
        }
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let resp = rb.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }
    async fn get(&self, path: &str) -> (u16, Value) {
        self.call(
            Method::GET,
            &format!("/gha/connections/{}{path}", self.conn),
            None,
            false,
        )
        .await
    }
    async fn act(&self, body: Value, agent: bool) -> (u16, Value) {
        self.call(
            Method::POST,
            &format!("/gha/connections/{}/action", self.conn),
            Some(body),
            agent,
        )
        .await
    }
}

async fn user_row(pool: &DbPool, id: &str) {
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES (?, ?, 'x', 'Person', 1, ?)")
        .bind(id)
        .bind(format!("person-{id}"))
        .bind(Utc::now().to_rfc3339())
        .execute(pool)
        .await
        .unwrap();
}

/// A github.com git account of `user` with its token in the Keychain.
async fn account(ctx: &Ctx, user: &str, provider: &str, api: Option<&str>) -> String {
    let id = otto_core::new_id();
    let token_ref = format!("git-token-{id}");
    sqlx::query("INSERT INTO git_accounts (id, user_id, provider, label, username, token_ref, api_base_url, created_at) VALUES (?, ?, ?, 'work', 'dev1', ?, ?, ?)")
        .bind(&id)
        .bind(user)
        .bind(provider)
        .bind(&token_ref)
        .bind(api)
        .bind(Utc::now().to_rfc3339())
        .execute(&ctx.pool)
        .await
        .unwrap();
    ctx.secrets.put(&token_ref, "tok-1").unwrap();
    id
}

/// Otto's routes for person u1 (`x-agent`: an agent session's request) and
/// u1's connection to acme/shop, acme/gateway and acme/hidden.
async fn otto() -> Otto {
    let (fake, port) = fake().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::db::test_pool().await;
    user_row(&pool, "u1").await;
    user_row(&pool, "u2").await;
    let ctx = Arc::new(Ctx {
        pool,
        secrets: Arc::new(MemSecrets::default()),
        dir: dir.path().to_path_buf(),
        api: format!("http://127.0.0.1:{port}/"),
    });
    let acc = account(&ctx, "u1", "github", None).await;
    let c = conns::create(
        &ctx.pool,
        &"u1".to_string(),
        CreateConnectionReq {
            account_id: acc,
            name: Some("work".into()),
            repos: vec![
                "acme/shop".into(),
                "acme/gateway".into(),
                "acme/hidden".into(),
            ],
            prod_pattern: None,
        },
    )
    .await
    .unwrap();
    let user = User {
        id: "u1".into(),
        username: "person-u1".into(),
        display_name: "Person".into(),
        is_root: true,
        disabled: false,
        created_at: Utc::now(),
    };
    async fn caller(req: Request, next: Next) -> Response {
        let cred = RequestCredential {
            agent: req.headers().contains_key("x-agent"),
            root_withheld: false,
        };
        with_request_credential(cred, next.run(req)).await
    }
    let app: Router = otto_gha::api_router(ctx.clone())
        .layer(middleware::from_fn(caller))
        .layer(Extension(AuthUser(user)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Otto {
        base,
        conn: c.id,
        ctx,
        fake,
        _dir: dir,
    }
}

async fn audit(ctx: &Ctx) -> Vec<(String, Value)> {
    sqlx::query_as::<_, (String, String)>("SELECT action, detail FROM audit_log ORDER BY ts")
        .fetch_all(&ctx.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|(a, d)| (a, serde_json::from_str(&d).unwrap()))
        .collect()
}

#[tokio::test]
async fn the_pane_status_is_one_revalidated_request_per_repo_with_plain_errors() {
    let o = otto().await;
    let (st, v) = o.get("/status").await;
    assert_eq!(st, 200, "{v}");
    let seen = o.fake.seen();
    assert_eq!(seen.len(), 3, "one request per repo: {seen:?}");
    assert!(seen
        .iter()
        .all(|s| s.auth == "Bearer tok-1" && s.uri.ends_with("/actions/runs?per_page=30")));
    let shop = &v["repos"][0];
    assert_eq!(shop["repo"], "acme/shop");
    assert_eq!(shop["waiting"][0]["id"], 100);
    assert_eq!(shop["running"][0]["id"], 101);
    assert_eq!(shop["recent"][0]["id"], 102);
    assert_eq!(shop["recent"][0]["duration_ms"], 300_000);
    let gateway = v["repos"][1]["error"].as_str().unwrap();
    assert!(
        gateway.contains("rate limit") && gateway.contains("used up until"),
        "{gateway}"
    );
    let hidden = v["repos"][2]["error"].as_str().unwrap();
    assert!(hidden.contains("cannot see it"), "{hidden}");
    assert_eq!(v["rate"]["remaining"], 4990, "{v}");

    // The second poll asks with the ETag; a 304 answers it from the cache.
    o.fake.clear();
    let (_, again) = o.get("/status").await;
    let shop_req = o
        .fake
        .seen()
        .into_iter()
        .find(|s| s.path() == "/repos/acme/shop/actions/runs")
        .unwrap();
    assert_eq!(shop_req.if_none_match, "W/\"runs-1\"");
    assert_eq!(again["repos"][0], v["repos"][0]);
}

#[tokio::test]
async fn a_run_with_its_jobs_graph_and_pending_deployments() {
    let o = otto().await;
    let (st, v) = o.get("/run?repo=acme/shop&run_id=101").await;
    assert_eq!(st, 200, "{v}");
    let uris: Vec<String> = o.fake.seen().iter().map(|s| s.uri.clone()).collect();
    assert_eq!(
        uris,
        vec![
            "/repos/acme/shop/actions/runs/101",
            "/repos/acme/shop/actions/runs/101/attempts/2/jobs?per_page=100&page=1",
            "/repos/acme/shop/contents/.github/workflows/ci.yml?ref=abc123",
        ]
    );
    assert_eq!(v["run"]["attempts"], 2);
    assert_eq!(v["run"]["head_commit"]["author"], "Dev One");
    assert_eq!(v["jobs"][0]["log"], "available");
    assert_eq!(v["jobs"][1]["log"], "pending");
    assert_eq!(v["graph"]["source"], "workflow_file");
    assert_eq!(v["graph"]["nodes"][1]["key"], "test");
    assert_eq!(v["graph"]["nodes"][1]["needs"], json!(["build"]));
    assert_eq!(v["graph"]["nodes"][1]["jobs"], json!([8, 9]));
    assert_eq!(v["graph"]["nodes"][1]["matrix"], true);
    assert_eq!(v["graph"]["nodes"][1]["status"], "in_progress");
    assert_eq!(v["jobs"][2]["node"], "test");
    assert_eq!(v["pending"], json!([]));

    // A refresh reads the run and its jobs again, the workflow file at that commit once.
    o.fake.clear();
    let (_, again) = o.get("/run?repo=acme/shop&run_id=101").await;
    assert_eq!(again["graph"], v["graph"]);
    assert!(!o.fake.seen().iter().any(|s| s.uri.contains("/contents/")));

    let (_, w) = o.get("/run?repo=acme/shop&run_id=100").await;
    assert_eq!(w["pending"][0]["environment"]["name"], "production");
    assert_eq!(w["pending"][0]["production"], true);

    // A repository the connection does not show is never asked for.
    o.fake.clear();
    let (st, _) = o.get("/run?repo=acme/other&run_id=1").await;
    assert_eq!(st, 404);
    assert!(o.fake.seen().is_empty());
}

#[tokio::test]
async fn a_finished_jobs_log_goes_through_the_log_engine_and_a_running_one_waits() {
    let o = otto().await;
    let (st, v) = o.get("/log/outline?job=acme/shop&number=7").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["lines"], 6);
    assert_eq!(v["complete"], true);
    assert_eq!(v["result"], "FAILURE");
    assert_eq!(v["errors"], 1, "the ##[error] line: {v}");
    assert_eq!(v["first_error"], json!({"block":1,"line":5,"stage":2}));
    let names: Vec<&str> = v["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(&names[1..], ["Set up job", "Run make test"]);
    // The API is asked with the token; the signed storage address without it.
    let seen = o.fake.seen();
    let api = seen
        .iter()
        .find(|s| s.path() == "/repos/acme/shop/actions/jobs/7/logs")
        .unwrap();
    assert_eq!(api.auth, "Bearer tok-1");
    let storage = seen
        .iter()
        .find(|s| s.path() == "/storage/job-7.txt")
        .unwrap();
    assert_eq!(storage.auth, "", "the token never goes to the storage host");
    // Cached: the next read asks GitHub nothing.
    o.fake.clear();
    let (_, agent) = o.get("/log/agent-outline?job=acme/shop&number=7").await;
    assert!(o.fake.seen().is_empty(), "{:?}", o.fake.seen());
    assert!(agent.to_string().contains("exit 2"), "{agent}");

    let (st, p) = o.get("/log/outline?job=acme/shop&number=8").await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["log_pending"], true);
    assert_eq!(p["lines"], 0);
    assert_eq!(p["complete"], false);
    assert!(
        o.fake.seen().iter().all(|s| !s.path().ends_with("/logs")),
        "no log asked for a running job"
    );

    let (st, _) = o.get("/log/outline?job=acme/other&number=7").await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn every_action_sends_githubs_request_once_confirmed() {
    let o = otto().await;
    let shop = |v: Value| {
        let mut b = json!({"repo":"acme/shop"});
        b.as_object_mut()
            .unwrap()
            .extend(v.as_object().unwrap().clone());
        b
    };
    for (body, path, sent) in [
        (
            json!({"action":"dispatch","workflow_id":5,"inputs":{"target":"production","token":"ghp_abcdefghijklmnopqrstuvwxyz0123456789"},"confirm_name":"Deploy"}),
            "/repos/acme/shop/actions/workflows/5/dispatches",
            json!({"ref":"main","inputs":{"target":"production","token":"ghp_abcdefghijklmnopqrstuvwxyz0123456789"}}),
        ),
        (
            json!({"action":"rerun","run_id":101,"confirm_name":"CI"}),
            "/repos/acme/shop/actions/runs/101/rerun",
            json!({"enable_debug_logging":false}),
        ),
        (
            json!({"action":"rerun_failed","run_id":101,"debug":true,"confirm_name":"CI"}),
            "/repos/acme/shop/actions/runs/101/rerun-failed-jobs",
            json!({"enable_debug_logging":true}),
        ),
        (
            json!({"action":"rerun_job","job_id":7,"confirm_name":"CI"}),
            "/repos/acme/shop/actions/jobs/7/rerun",
            json!({"enable_debug_logging":false}),
        ),
        (
            json!({"action":"cancel","run_id":101,"confirm_name":"CI"}),
            "/repos/acme/shop/actions/runs/101/cancel",
            Value::Null,
        ),
        (
            json!({"action":"review","run_id":100,"state":"approved","comment":"ship it","confirm_name":"CI"}),
            "/repos/acme/shop/actions/runs/100/pending_deployments",
            json!({"environment_ids":[31],"state":"approved","comment":"ship it"}),
        ),
    ] {
        o.fake.clear();
        let (st, v) = o.act(shop(body.clone()), false).await;
        assert_eq!(st, 200, "{body}: {v}");
        assert_eq!(v["sent"], true, "{v}");
        let posts = o.fake.posts();
        assert_eq!(posts.len(), 1, "{body}");
        assert_eq!(posts[0].path(), path);
        assert_eq!(posts[0].auth, "Bearer tok-1");
        assert_eq!(posts[0].body, sent, "{body}");
    }
    let (_, v) = o.act(shop(json!({"action":"dispatch","workflow_id":5,"inputs":{"target":"staging"},"confirm_name":"Deploy"})), false).await;
    assert_eq!(v["run_id"], 555, "the dispatched run: {v}");
    let (_, v) = o
        .act(
            shop(json!({"action":"review","run_id":100,"state":"rejected","confirm_name":"CI"})),
            false,
        )
        .await;
    assert_eq!(v["production"], true);

    // Audit rows for each, input values redacted.
    let rows = audit(&o.ctx).await;
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[0].0, "gha.dispatch");
    let dumped = rows[0].1.to_string();
    assert!(
        !dumped.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "{dumped}"
    );
    assert!(rows.iter().any(|(a, _)| a == "gha.review"));
}

#[tokio::test]
async fn actions_need_the_workflows_name_and_refuse_agents_but_dry_runs_do_not() {
    let o = otto().await;
    let body = json!({"repo":"acme/shop","action":"rerun","run_id":101});
    let (st, v) = o.act(body.clone(), false).await;
    assert_eq!(st, 400);
    assert!(v["message"].as_str().unwrap().contains("\"CI\""), "{v}");
    let mut wrong = body.clone();
    wrong["confirm_name"] = json!("Deploy");
    assert_eq!(o.act(wrong, false).await.0, 400);
    assert!(o.fake.posts().is_empty());

    let mut confirmed = body.clone();
    confirmed["confirm_name"] = json!("CI");
    let (st, v) = o.act(confirmed.clone(), true).await;
    assert_eq!(st, 403, "an agent credential: {v}");
    assert!(o.fake.posts().is_empty());

    let mut dry = body.clone();
    dry["dry_run"] = json!(true);
    let (st, v) = o.act(dry, true).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["sent"], false);
    assert_eq!(v["plan"]["path"], "/repos/acme/shop/actions/runs/101/rerun");
    assert!(v["message"]
        .as_str()
        .unwrap()
        .starts_with("Nothing was sent."));
    assert!(o.fake.posts().is_empty());
    assert!(audit(&o.ctx).await.is_empty());

    // Checks before anything is sent.
    for (bad, code) in [
        (
            json!({"action":"cancel","run_id":102,"confirm_name":"CI"}),
            409,
        ),
        (
            json!({"action":"dispatch","workflow_id":5,"inputs":{"target":"moon"},"confirm_name":"Deploy"}),
            400,
        ),
        (
            json!({"action":"review","run_id":100,"state":"maybe","confirm_name":"CI"}),
            400,
        ),
        (
            json!({"action":"delete","run_id":100,"confirm_name":"CI"}),
            400,
        ),
    ] {
        let mut b = bad.clone();
        b["repo"] = json!("acme/shop");
        assert_eq!(o.act(b, false).await.0, code, "{bad}");
    }
    assert!(o.fake.posts().is_empty());

    // GitHub's refusal reads as what to fix.
    let (st, v) = o
        .act(
            json!({"repo":"acme/shop","action":"rerun","run_id":103,"confirm_name":"CI"}),
            false,
        )
        .await;
    assert_eq!(st, 502);
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("lacks the permission"),
        "{v}"
    );
}

#[tokio::test]
async fn the_dispatch_form_reads_the_inputs_at_the_ref() {
    let o = otto().await;
    let (st, v) = o.get("/dispatch-form?repo=acme/shop&workflow_id=5").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["dispatchable"], true);
    assert_eq!(v["ref"], "main");
    assert_eq!(v["inputs"][0]["name"], "target");
    assert_eq!(v["inputs"][0]["options"], json!(["staging", "production"]));
    assert_eq!(v["environments"], json!(["staging", "production"]));
    assert!(o
        .fake
        .seen()
        .iter()
        .any(|s| s.uri == "/repos/acme/shop/contents/.github/workflows/deploy.yml?ref=main"));
}

#[tokio::test]
async fn connections_are_per_person_and_written_by_a_person() {
    let o = otto().await;
    let (st, list) = o.call(Method::GET, "/gha/connections", None, false).await;
    assert_eq!(st, 200);
    assert_eq!(list[0]["account_login"], "dev1");
    // Another person's connection is not found, and so is its account.
    let theirs = account(&o.ctx, "u2", "github", None).await;
    let c2 = conns::create(
        &o.ctx.pool,
        &"u2".to_string(),
        CreateConnectionReq {
            account_id: theirs.clone(),
            name: None,
            repos: vec!["acme/shop".into()],
            prod_pattern: None,
        },
    )
    .await
    .unwrap();
    let (st, _) = o
        .call(
            Method::GET,
            &format!("/gha/connections/{}/status", c2.id),
            None,
            false,
        )
        .await;
    assert_eq!(st, 404);
    assert!(o.fake.seen().is_empty());
    let new = |acc: &str| json!({"account_id":acc,"repos":["acme/shop"]});
    assert_eq!(
        o.call(Method::POST, "/gha/connections", Some(new(&theirs)), false)
            .await
            .0,
        400
    );
    let gitlab = account(&o.ctx, "u1", "gitlab", None).await;
    assert_eq!(
        o.call(Method::POST, "/gha/connections", Some(new(&gitlab)), false)
            .await
            .0,
        400
    );
    let ghes = account(
        &o.ctx,
        "u1",
        "github",
        Some("https://ghe.example.com/api/v3"),
    )
    .await;
    assert_eq!(
        o.call(Method::POST, "/gha/connections", Some(new(&ghes)), false)
            .await
            .0,
        400
    );
    let mine = account(&o.ctx, "u1", "github", None).await;
    assert_eq!(
        o.call(Method::POST, "/gha/connections", Some(new(&mine)), true)
            .await
            .0,
        403,
        "agent"
    );
    let (st, c) = o
        .call(Method::POST, "/gha/connections", Some(new(&mine)), false)
        .await;
    assert_eq!(st, 201, "{c}");
    let bad = json!({"account_id":mine,"repos":["not a repo"]});
    assert_eq!(
        o.call(Method::POST, "/gha/connections", Some(bad), false)
            .await
            .0,
        400
    );
}

#[tokio::test]
async fn pins_are_kept_per_person() {
    let o = otto().await;
    let pin = |on: bool| json!({"repo":"acme/shop","workflow_id":5,"pinned":on});
    let path = format!("/gha/connections/{}/pins", o.conn);
    let (st, v) = o.call(Method::PUT, &path, Some(pin(true)), false).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v, json!([{"repo":"acme/shop","workflow_id":5}]));
    assert_eq!(
        o.call(Method::PUT, &path, Some(pin(true)), false)
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let (_, v) = o.call(Method::PUT, &path, Some(pin(false)), false).await;
    assert_eq!(v, json!([]));
    let other = json!({"repo":"acme/other","workflow_id":5,"pinned":true});
    assert_eq!(o.call(Method::PUT, &path, Some(other), false).await.0, 404);
}

#[tokio::test]
async fn a_log_github_has_not_released_yet_is_pending_and_read_once_it_is() {
    let o = otto().await;
    let (st, v) = o.get("/log/outline?job=acme/shop&number=10").await;
    assert_eq!(st, 200, "BlobNotFound is a state, not an error: {v}");
    assert_eq!(v["log_pending"], true);
    assert_eq!(v["lines"], 0);
    // Nothing was cached: the next ask fetches it again, and gets it.
    let (st, v) = o.get("/log/outline?job=acme/shop&number=10").await;
    assert_eq!(st, 200, "{v}");
    assert!(v.get("log_pending").is_none(), "{v}");
    assert_eq!(v["lines"], 6);
    assert_eq!(JOB_10_ASKS.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_other_reads_ask_github_what_its_docs_say() {
    let o = otto().await;
    let (st, w) = o.get("/workflows?repo=acme/shop").await;
    assert_eq!(st, 200, "{w}");
    assert_eq!(w[0]["name"], "CI", "sorted by name: {w}");
    assert_eq!(
        o.fake.seen()[0].uri,
        "/repos/acme/shop/actions/workflows?per_page=100"
    );

    o.fake.clear();
    let (_, runs) = o
        .get("/runs?repo=acme/shop&workflow_id=4&branch=main&status=failure&per_page=20&page=2")
        .await;
    assert_eq!(
        o.fake.seen()[0].uri,
        "/repos/acme/shop/actions/workflows/4/runs?branch=main&status=failure&per_page=20&page=2"
    );
    assert_eq!(runs["total"], 45);
    assert_eq!(runs["next_page"], 3);
    let (_, last) = o
        .get("/runs?repo=acme/shop&workflow_id=4&per_page=20&page=3")
        .await;
    assert!(
        last.get("next_page").is_none(),
        "no key on the last page: {last}"
    );

    let (st, a) = o.get("/run/annotations?repo=acme/shop&run_id=103").await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(
        a["annotations"][0]["level"], "failure",
        "failures first: {a}"
    );
    assert_eq!(a["annotations"][0]["job_name"], "lint");
    assert!(
        !a.to_string()
            .contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "redacted: {a}"
    );

    let (_, arts) = o.get("/run/artifacts?repo=acme/shop&run_id=103").await;
    assert_eq!(arts["artifacts"][1]["expired"], true);
    o.fake.clear();
    let resp = reqwest::get(format!(
        "{}/gha/connections/{}/artifact?repo=acme/shop&artifact_id=61",
        o.base, o.conn
    ))
    .await
    .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()["content-disposition"],
        "attachment; filename=\"report.zip\""
    );
    assert_eq!(resp.bytes().await.unwrap().as_ref(), b"PK\x03\x04");
    let storage = o
        .fake
        .seen()
        .into_iter()
        .find(|s| s.path() == "/storage/a61.zip")
        .unwrap();
    assert_eq!(storage.auth, "", "the token never goes to the storage host");
    let (st, e) = o.get("/artifact?repo=acme/shop&artifact_id=62").await;
    assert_eq!(st, 409, "expired: {e}");

    let (st, ch) = o.get("/run/changes?repo=acme/shop&run_id=103").await;
    assert_eq!(st, 200, "{ch}");
    assert_eq!(ch["base_sha"], "abc123");
    assert_eq!(ch["commits"][0]["sha"], "def456", "newest first: {ch}");
    assert_eq!(ch["commits"][1]["author"], "Dev One");

    let (st, h) = o.get("/history?repo=acme/shop&workflow_id=4").await;
    assert_eq!(st, 200, "{h}");
    assert_eq!(h["scanned"], 2);
    assert_eq!(h["success_rate"], 0.5);
    assert_eq!(
        h["most_failing_job"],
        json!({"name":"lint","failures":1,"of":1})
    );
    let (_, f) = o
        .get("/history?repo=acme/shop&workflow_id=4&status=success")
        .await;
    assert_eq!(f["total"], 1);
}

#[tokio::test]
async fn complete_artifacts_and_bounded_annotations() {
    let o = otto().await;
    let (st, a) = o.get("/run/artifacts?repo=acme/shop&run_id=104").await;
    assert_eq!(st, 200);
    assert_eq!(a["artifacts"][100]["id"], 101);
    let (st, n) = o.get("/run/annotations?repo=acme/shop&run_id=104").await;
    assert_eq!(st, 200);
    assert_eq!(n["annotations"].as_array().unwrap().len(), 50);
    assert_eq!(n["truncated"], true);
}

#[tokio::test]
async fn consecutive_runs_at_the_same_commit_have_no_changes() {
    let o = otto().await;
    let (st, c) = o.get("/run/changes?repo=acme/shop&run_id=104").await;
    assert_eq!(st, 200);
    assert_eq!(c["commits"], json!([]));
    assert_eq!(c["base_sha"], "def456");
}

#[tokio::test]
async fn history_deduplicates_overlapping_pages_before_limiting() {
    let o = otto().await;
    let (st, h) = o
        .get("/history?repo=acme/shop&workflow_id=6&limit=101")
        .await;
    assert_eq!(st, 200);
    assert_eq!(h["runs"][100]["id"], 101);
}

#[tokio::test]
async fn runs_do_not_wrap_a_large_page_number() {
    let o = otto().await;
    let (st, list) = o
        .get("/runs?repo=acme/shop&page=2147483648&per_page=30")
        .await;
    assert_eq!(st, 200);
    assert!(list.get("next_page").is_none());
}

#[tokio::test]
async fn diagnose_builds_redacted_evidence_packet_at_exact_revision() {
    let o = otto().await;
    o.fake.clear();
    let (st, pkt) = o
        .get("/diagnose?repo=acme/shop&run_id=103&job_id=21&attempt=1")
        .await;
    assert_eq!(st, 200, "{pkt}");
    assert_eq!(pkt["provider"], "github_actions");
    assert_eq!(pkt["repo"], "acme/shop");
    assert_eq!(pkt["run_id"], 103);
    assert_eq!(pkt["run_attempt"], 1);
    assert_eq!(pkt["job_id"], 21);
    assert_eq!(pkt["job_name"], "lint");
    assert_eq!(pkt["head_sha"], "def456");
    assert_eq!(pkt["workflow_path"], ".github/workflows/ci.yml");
    assert_eq!(pkt["failed_step"], "Run make test");
    assert_eq!(pkt["failed_command"], "make test");
    assert_eq!(pkt["log_source"], "step");
    assert_eq!(pkt["guard"]["mode"], "read_only");
    assert_eq!(pkt["guard"]["allow_checkout_mutation"], false);
    assert_eq!(pkt["guard"]["allow_pr_publish"], false);
    assert_eq!(pkt["guard"]["requires_approval_for_repro"], true);

    let digest = pkt["packet_digest"].as_str().unwrap_or_default();
    assert_eq!(digest.len(), 64, "SHA-256 hex packet digest: {pkt}");
    assert!(
        pkt["log"]
            .as_str()
            .unwrap_or_default()
            .contains("FAIL shop/cart"),
        "expected failing log line: {pkt}"
    );
    assert!(
        !pkt["log"]
            .as_str()
            .unwrap_or_default()
            .contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "log secret must be redacted: {pkt}"
    );
    assert!(
        !pkt["annotations"][0]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "annotation secret must be redacted: {pkt}"
    );
    assert!(
        pkt["redacted"].as_u64().unwrap_or(0) >= 2,
        "redacted count must reflect scrubbed secrets: {pkt}"
    );
    assert!(
        pkt["workflow_excerpt"]
            .as_str()
            .unwrap_or_default()
            .contains("name: CI"),
        "workflow at head_sha must be included: {pkt}"
    );

    // Strictly read-only: zero write requests sent to GitHub.
    assert!(
        o.fake.posts().is_empty(),
        "diagnose must never mutate GitHub: {:?}",
        o.fake.posts()
    );

    // Deterministic digest on a second identical read.
    let (st2, pkt2) = o
        .get("/diagnose?repo=acme/shop&run_id=103&job_id=21&attempt=1")
        .await;
    assert_eq!(st2, 200);
    assert_eq!(pkt2["packet_digest"], pkt["packet_digest"]);

    // Strict job_id binding: unknown job_id never silently falls back.
    let (st_missing, _) = o
        .get("/diagnose?repo=acme/shop&run_id=103&job_id=9999&attempt=1")
        .await;
    assert_eq!(st_missing, 404);
}

#[tokio::test]
async fn run_analysis_and_provenance_endpoints_are_read_only_and_structured() {
    let o = otto().await;
    o.fake.clear();

    // 1. Causal failure isolation & rerun advisory (OT-25.01 + OT-25.02) on run 101:
    //    `build` failed while `test (linux)` / `test (mac)` depend on `build`.
    let (st, analysis) = o
        .get("/run/analysis?repo=acme/shop&run_id=101&attempt=2")
        .await;
    assert_eq!(st, 200, "{analysis}");
    assert_eq!(analysis["repo"], "acme/shop");
    assert_eq!(analysis["run_id"], 101);
    assert_eq!(analysis["failure_isolation"]["origin_count"], 1);
    assert_eq!(
        analysis["failure_isolation"]["primary_origin"]["node_key"],
        "build"
    );
    assert_eq!(
        analysis["rerun_advisory"]["comparisons"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    // 2. Unified artifact provenance (OT-25.03) on run 103.
    let (st_p, prov) = o
        .get("/run/provenance?repo=acme/shop&run_id=103&attempt=1")
        .await;
    assert_eq!(st_p, 200, "{prov}");
    assert_eq!(prov["repo"], "acme/shop");
    assert_eq!(prov["run_id"], 103);
    let arts = prov["artifacts"].as_array().expect("artifacts array");
    assert_eq!(arts.len(), 2);
    assert_eq!(arts[0]["artifact_name"], "report");
    assert_eq!(arts[0]["provider"], "github_actions");
    assert_eq!(arts[0]["source_commit_sha"], "def456");

    // Strictly read-only: zero write requests sent to GitHub.
    assert!(
        o.fake.posts().is_empty(),
        "analysis/provenance must never mutate GitHub: {:?}",
        o.fake.posts()
    );
}

#[tokio::test]
async fn run_analysis_route_reports_pr_watch_retry_2_and_checks_unavailable_status() {
    let o = otto().await;
    o.fake.clear();

    // 1. Retry 2 on PR #12 through the full `/run/analysis?include_insights=true` route:
    //    must report workflow run_id = 105 (NOT check_run_id 55502) and attempt = 2 (NOT 1).
    let (st, body) = o
        .get("/run/analysis?repo=acme/shop&run_id=105&attempt=2&include_insights=true")
        .await;
    assert_eq!(st, 200, "{body}");
    let insights = &body["insights"];
    assert_eq!(insights["pr_watch_status"], "ok");
    assert_eq!(insights["pr_required_checks_verified"], true);
    let checks = insights["pr_watch"]["blocking_checks"]
        .as_array()
        .expect("blocking_checks");
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0]["check_name"], "CI / test");
    assert_eq!(checks[0]["run_id"], 105);
    assert_eq!(checks[0]["check_run_id"], 55502);
    assert_eq!(checks[0]["attempt"], 2);

    // 2. When check-runs retrieval fails on PR #13 (which HAS required checks in branch protection),
    //    the route must return `pr_watch_status = "checks_unavailable"`, NOT `"no_required_checks"`.
    let (st2, body2) = o
        .get("/run/analysis?repo=acme/shop&run_id=106&attempt=1&include_insights=true")
        .await;
    assert_eq!(st2, 200, "{body2}");
    let insights2 = &body2["insights"];
    assert!(insights2["pr_watch"].is_null());
    assert_eq!(insights2["pr_watch_status"], "checks_unavailable");
    assert_eq!(insights2["pr_required_checks_verified"], false);
}
