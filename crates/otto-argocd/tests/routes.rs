//! The `/argocd/*` routes end to end against a stand-in Argo CD server on
//! loopback (an axum app answering with the shapes of Argo CD's swagger):
//! every read's field mapping, each action's request, error mapping, the
//! confirmation rule and the agent-credential refusal. Nothing here talks to
//! a real Argo CD.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::{Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Router};
use chrono::Utc;
use otto_argocd::http::AGENT_REFUSED;
use otto_argocd::{connections, ArgoCdCtx, CreateConnectionReq, PatchConnectionReq};
use otto_core::auth::{with_request_credential, AuthUser, RequestCredential};
use otto_core::domain::{Environment, User};
use otto_core::secrets::SecretStore;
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

#[derive(Clone)]
struct Ctx {
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
}

impl ArgoCdCtx for Ctx {
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
}

/// One request the stand-in server got.
#[derive(Debug, Clone)]
struct Seen {
    method: Method,
    uri: String,
    auth: String,
    body: Value,
}

type Reply = Arc<dyn Fn(&Method, &str, &Value) -> (StatusCode, String) + Send + Sync>;

struct Fake {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    fn last(&self) -> Seen {
        self.seen().last().cloned().expect("a request")
    }
}

/// A stand-in Argo CD: `reply(method, path?query, json body)`.
async fn fake(
    reply: impl Fn(&Method, &str, &Value) -> (StatusCode, String) + Send + Sync + 'static,
) -> Fake {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let reply: Reply = Arc::new(reply);
    let (log, r) = (seen.clone(), reply.clone());
    let app = Router::new().fallback(
        move |method: Method, uri: Uri, headers: axum::http::HeaderMap, body: Bytes| {
            let (log, r) = (log.clone(), r.clone());
            async move {
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let pq = uri
                    .path_and_query()
                    .map(|p| p.to_string())
                    .unwrap_or_default();
                log.lock().unwrap().push(Seen {
                    method: method.clone(),
                    uri: pq.clone(),
                    auth: headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string(),
                    body: body.clone(),
                });
                let (status, text) = r(&method, &pq, &body);
                (status, [("content-type", "application/json")], text).into_response()
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Fake { port, seen }
}

fn ok(v: Value) -> (StatusCode, String) {
    (StatusCode::OK, v.to_string())
}

/// Otto's routes for one person (`x-agent` makes the request an agent
/// session's), and a connection to `argo` tagged `env`.
async fn otto(argo: u16, env: Environment) -> (String, String, Ctx) {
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
    let c = connections::create(
        &ctx,
        &user.id,
        CreateConnectionReq {
            name: "cd".into(),
            url: format!("http://127.0.0.1:{argo}/"),
            token: "tok-1".into(),
            environment: Some(env),
            allow_private: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    async fn caller(req: Request, next: Next) -> Response {
        let cred = RequestCredential {
            agent: req.headers().contains_key("x-agent"),
            root_withheld: false,
        };
        with_request_credential(cred, next.run(req)).await
    }
    let app: Router = otto_argocd::api_router(Arc::new(ctx.clone()))
        .layer(middleware::from_fn(caller))
        .layer(Extension(AuthUser(user)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, c.id, ctx)
}

/// An Application as Argo CD returns it (fields per swagger
/// `v1alpha1Application`).
fn application() -> Value {
    json!({
        "metadata": {"name": "shop", "namespace": "argocd"},
        "spec": {
            "project": "team",
            "source": {"repoURL": "https://git.example.com/acme/deploy.git", "path": "shop/prod", "targetRevision": "main"},
            "destination": {"server": "https://kubernetes.default.svc", "namespace": "shop"},
            "syncPolicy": {"automated": {"prune": true, "selfHeal": false}}
        },
        "status": {
            "sync": {"status": "OutOfSync", "revision": "abc123"},
            "health": {"status": "Degraded", "message": "1 pod failing"},
            "summary": {"images": ["registry.example.com/shop:1.4.2"], "externalURLs": ["https://shop.example.com"]},
            "reconciledAt": "2026-12-10T08:00:00Z",
            "history": [
                {"id": 3, "revision": "aaa", "deployedAt": "2026-12-08T10:00:00Z", "source": {"repoURL": "https://git.example.com/acme/deploy.git", "path": "shop/prod", "targetRevision": "main"}},
                {"id": 4, "revision": "abc123", "deployedAt": "2026-12-09T10:00:00Z", "deployStartedAt": "2026-12-09T09:59:00Z", "initiatedBy": {"username": "alice"}}
            ],
            "conditions": [{"type": "SyncError", "message": "boom", "lastTransitionTime": "2026-12-09T10:00:00Z"}],
            "resources": [{"group": "apps", "version": "v1", "kind": "Deployment", "namespace": "shop", "name": "web", "status": "OutOfSync", "health": {"status": "Degraded", "message": "x"}, "requiresPruning": true}],
            "operationState": {
                "phase": "Running", "message": "waiting", "startedAt": "2026-12-10T08:01:00Z",
                "operation": {"sync": {"revision": "abc123", "prune": true, "dryRun": false}, "initiatedBy": {"automated": true}},
                "syncResult": {"revision": "abc123", "resources": [{"kind": "Deployment", "group": "apps", "namespace": "shop", "name": "web", "status": "Synced", "message": "configured", "syncPhase": "Sync", "hookPhase": "Running"}]}
            }
        }
    })
}

/// A stand-in that knows one app, and answers every write with it.
fn argo(method: &Method, uri: &str, _body: &Value) -> (StatusCode, String) {
    let path = uri.split('?').next().unwrap_or_default();
    match (method.as_str(), path) {
        ("GET", "/api/version") => ok(json!({"Version": "v3.1.0"})),
        ("GET", "/api/v1/session/userinfo") => ok(json!({"loggedIn": true, "username": "otto"})),
        ("GET", p) if p.starts_with("/api/v1/account/can-i/") => ok(json!({"value": "yes"})),
        ("GET", "/api/v1/applications") => {
            let mut other = application();
            other["metadata"]["name"] = json!("billing");
            other["metadata"]["namespace"] = json!("team-ns");
            other["spec"] = json!({"project": "ops", "sources": [{"repoURL": "https://charts.example.com", "chart": "billing", "targetRevision": "2.0.0"}], "destination": {"name": "in-cluster", "namespace": "billing"}, "syncPolicy": {"automated": {"enabled": false}}});
            other["status"] = json!({"sync": {"status": "Synced", "revisions": ["2.0.0"]}, "health": {"status": "Healthy"}});
            ok(json!({"items": [application(), other], "metadata": {}}))
        }
        ("GET", "/api/v1/applications/shop") | ("POST", "/api/v1/applications/shop/sync") | ("POST", "/api/v1/applications/shop/rollback") => ok(application()),
        ("DELETE", "/api/v1/applications/shop/operation") => ok(json!({})),
        ("POST", "/api/v1/applications/shop/resource/actions/v2") => ok(json!({})),
        ("GET", "/api/v1/applications/shop/syncwindows") => ok(json!({"canSync": false, "assignedWindows": [{"kind":"allow", "schedule":"0 10 * * *","duration":"1h","timeZone":"UTC"}]})),
        ("GET", "/api/v1/applications/shop/resource") if uri.contains("kind=Pod") => ok(json!({"manifest": json!({
            "metadata":{"uid":"p1"},
            "spec":{"private":"unrelated"},
            "status":{"containerStatuses":[{"name":"shop","ready":true,"image":"shop:1.4.2","imageID":format!("shop@sha256:{}", "a".repeat(64))}]}
        }).to_string()})),
        ("GET", "/api/v1/applications/shop/resource-tree") => ok(json!({
            "nodes": [
                {"group": "argoproj.io", "version": "v1alpha1", "kind": "Rollout", "namespace": "shop", "name": "web", "uid": "r1", "health": {"status": "Suspended", "message": "Rollout is paused"}},
                {"group": "apps", "version": "v1", "kind": "ReplicaSet", "namespace": "shop", "name": "web-6d4", "uid": "rs1", "parentRefs": [{"uid": "r1", "kind": "Rollout", "name": "web"}], "info": [{"name": "Revision", "value": "Rev:2"}], "createdAt": "2026-12-09T10:00:00Z"},
                {"version": "v1", "kind": "Pod", "namespace": "shop", "name": "web-6d4-x", "uid": "p1", "parentRefs": [{"uid": "rs1"}], "images": ["registry.example.com/shop:1.4.2"], "health": {"status": "Healthy"}}
            ],
            "orphanedNodes": [{"version": "v1", "kind": "ConfigMap", "name": "stray", "uid": "o1"}]
        })),
        ("GET", "/api/v1/applications/shop/events") => ok(json!({"items": [
            {"type": "Normal", "reason": "OperationStarted", "message": "sync started", "count": 1, "firstTimestamp": "2026-12-10T08:00:00Z", "lastTimestamp": "2026-12-10T08:00:00Z", "involvedObject": {"kind": "Application", "name": "shop", "namespace": "argocd"}, "source": {"component": "argocd-server"}},
            {"type": "Warning", "reason": "SyncFailed", "message": "boom", "count": 3, "firstTimestamp": "2026-12-10T08:01:00Z", "lastTimestamp": "2026-12-10T08:05:00Z", "involvedObject": {"kind": "Application", "name": "shop"}}
        ]})),
        ("GET", "/api/v1/applications/shop/managed-resources") => ok(json!({"items": [
            {"kind": "Service", "namespace": "shop", "name": "web", "modified": false, "normalizedLiveState": "{\"a\":1}", "predictedLiveState": "{\"a\":1}"},
            {"group": "apps", "kind": "Deployment", "namespace": "shop", "name": "web", "modified": true, "normalizedLiveState": "{\"replicas\":2}", "predictedLiveState": "{\"replicas\":3}"},
            {"kind": "ConfigMap", "namespace": "shop", "name": "new", "modified": true, "liveState": "null", "targetState": "{\"data\":{}}"}
        ]})),
        ("GET", "/api/v1/applications/shop/manifests") => ok(json!({"manifests": ["{\"kind\":\"Service\"}"], "revision": "abc123", "sourceType": "Helm"})),
        ("GET", "/api/v1/applications/shop/pods/web-6d4-x/logs") => (StatusCode::OK, [
            json!({"result": {"content": "line one", "podName": "web-6d4-x", "timeStampStr": "2026-12-10T08:00:00Z"}}),
            json!({"result": {"content": "password=hunter2secret", "podName": "web-6d4-x"}}),
            json!({"result": {"content": "line three", "podName": "web-6d4-x"}}),
            json!({"result": {"last": true}}),
        ].iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n")),
        ("GET", "/api/v1/applications/shop/resource") => ok(json!({"manifest": json!({
            "spec": {"strategy": {"canary": {"steps": [{"setWeight": 20}, {"pause": {}}, {"setWeight": 100}]}}},
            "status": {"phase": "Paused", "message": "CanaryPauseStep", "pauseConditions": [{"reason": "CanaryPauseStep"}], "currentStepIndex": 1, "stableRS": "5c8", "currentPodHash": "6d4", "replicas": 3, "readyReplicas": 3, "updatedReplicas": 1, "availableReplicas": 3}
        }).to_string()})),
        ("GET", "/api/v1/applications/shop/resource/actions") => ok(json!({"actions": [{"name": "resume", "disabled": false}, {"name": "promote-full", "disabled": false}, {"name": "retry", "disabled": true}]})),
        _ => (StatusCode::NOT_FOUND, json!({"error": "not found", "code": 5, "message": "applications.argoproj.io \"x\" not found"}).to_string()),
    }
}

async fn get_json(url: &str) -> (u16, Value) {
    let r = reqwest::get(url).await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
}

async fn post(url: &str, body: Value, agent: bool) -> (u16, Value) {
    let mut req = reqwest::Client::new().post(url).json(&body);
    if agent {
        req = req.header("x-agent", "1");
    }
    let r = req.send().await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
}

#[tokio::test]
async fn reads_map_argo_cds_fields() {
    let f = fake(argo).await;
    let (base, id, _) = otto(f.port, Environment::Dev).await;
    let at = format!("{base}/argocd/connections/{id}");

    let (s, list) = get_json(&format!("{at}/apps?project=team")).await;
    assert_eq!(s, 200, "{list}");
    assert!(f.last().uri.contains("projects=team"), "{:?}", f.last());
    assert_eq!(f.last().auth, "Bearer tok-1");
    assert_eq!(list[0]["name"], "billing", "name-sorted");
    assert_eq!(list[0]["app_namespace"], "team-ns");
    assert_eq!(list[0]["chart"], "billing", "first of spec.sources");
    assert_eq!(
        list[0]["revision"], "2.0.0",
        "first of status.sync.revisions"
    );
    assert_eq!(list[0]["auto_sync"], false, "automated.enabled false");
    assert_eq!(
        list[0]["destination"],
        json!({"name": "in-cluster", "namespace": "billing"})
    );
    let shop = &list[1];
    assert_eq!(
        shop,
        &json!({
            "name": "shop", "app_namespace": "argocd", "project": "team", "sync": "OutOfSync",
            "health": "Degraded", "health_message": "1 pod failing", "revision": "abc123",
            "repo": "https://git.example.com/acme/deploy.git", "path": "shop/prod", "target_revision": "main",
            "images": ["registry.example.com/shop:1.4.2"],
            "destination": {"server": "https://kubernetes.default.svc", "namespace": "shop"},
            "auto_sync": true,
            "operation": {"phase": "Running", "message": "waiting", "started_at": "2026-12-10T08:01:00Z"},
            "reconciled_at": "2026-12-10T08:00:00Z"
        })
    );
    let (_, filtered) = get_json(&format!("{at}/apps?q=SHO")).await;
    assert_eq!(filtered.as_array().unwrap().len(), 1);

    let (s, d) = get_json(&format!("{at}/apps/shop?app_namespace=argocd")).await;
    assert_eq!(s, 200, "{d}");
    assert!(
        f.last()
            .uri
            .ends_with("/api/v1/applications/shop?appNamespace=argocd"),
        "{:?}",
        f.last()
    );
    assert_eq!(d["history"][0]["id"], 4, "newest first");
    assert_eq!(
        d["history"][0]["initiated_by"],
        json!({"username": "alice", "automated": false})
    );
    assert_eq!(d["history"][1]["source"]["path"], "shop/prod");
    assert_eq!(
        d["conditions"][0],
        json!({"type": "SyncError", "message": "boom", "last_transition": "2026-12-09T10:00:00Z"})
    );
    assert_eq!(d["resources"][0]["requires_pruning"], true);
    assert_eq!(d["resources"][0]["health"], "Degraded");
    assert_eq!(d["last_operation"]["phase"], "Running");
    assert_eq!(d["last_operation"]["prune"], true);
    assert_eq!(d["last_operation"]["initiated_by"]["automated"], true);
    assert_eq!(d["last_operation"]["results"][0]["hook_phase"], "Running");
    assert_eq!(d["external_urls"], json!(["https://shop.example.com"]));
    assert_eq!(
        d["sync_policy"],
        json!({"automated": true, "prune": true, "self_heal": false})
    );

    let (_, t) = get_json(&format!("{at}/apps/shop/tree")).await;
    let nodes = t["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 3, "orphaned nodes left out");
    assert_eq!(nodes[1]["parents"], json!(["r1"]));
    assert_eq!(
        nodes[1]["info"],
        json!([{"name": "Revision", "value": "Rev:2"}])
    );
    assert_eq!(
        nodes[2]["images"],
        json!(["registry.example.com/shop:1.4.2"])
    );
    assert!(nodes[2].get("group").is_none(), "core group");

    assert!(t.get("observations").is_none());
    let (_, sample) = get_json(&format!("{at}/apps/shop/tree?inspect=true")).await;
    let pod = &sample["observations"][0];
    assert_eq!(pod["uid"], "p1");
    assert_eq!(
        pod["containers"][0]["digest"],
        format!("sha256:{}", "a".repeat(64))
    );
    assert!(!sample.to_string().contains("unrelated"));
    let (_, policy) = get_json(&format!("{at}/apps/shop?windows=true")).await;
    assert_eq!(policy["windows"]["can_sync"], false);
    assert_eq!(policy["windows"]["assigned"][0]["timezone"], "UTC");

    let (_, ev) = get_json(&format!("{at}/apps/shop/events?resource_name=web")).await;
    assert!(f.last().uri.contains("resourceName=web"), "{:?}", f.last());
    assert_eq!(ev[0]["reason"], "SyncFailed", "newest first");
    assert_eq!(ev[0]["count"], 3);
    assert_eq!(ev[1]["source"], "argocd-server");
    assert_eq!(
        ev[1]["object"],
        json!({"kind": "Application", "name": "shop", "namespace": "argocd"})
    );

    let (_, diff) = get_json(&format!("{at}/apps/shop/diff")).await;
    assert_eq!(diff.as_array().unwrap().len(), 3);
    assert_eq!(diff[0]["kind"], "ConfigMap", "modified first, then kind");
    assert!(diff[0].get("live").is_none(), "absent live side");
    assert_eq!(diff[0]["desired"], "{\"data\":{}}");
    assert_eq!(diff[1]["live"], "{\"replicas\":2}");
    assert_eq!(diff[1]["desired"], "{\"replicas\":3}");
    let (_, only) = get_json(&format!("{at}/apps/shop/diff?modified_only=true")).await;
    assert_eq!(only.as_array().unwrap().len(), 2);

    let (_, m) = get_json(&format!("{at}/apps/shop/manifests?revision=abc123")).await;
    assert!(f.last().uri.contains("revision=abc123"));
    assert_eq!(
        m,
        json!({"revision": "abc123", "source_type": "Helm", "manifests": ["{\"kind\":\"Service\"}"]})
    );

    let (s, logs) = get_json(&format!(
        "{at}/apps/shop/logs?pod=web-6d4-x&namespace=shop&tail=2"
    ))
    .await;
    assert_eq!(s, 200, "{logs}");
    let seen = f.last().uri;
    assert!(
        seen.contains("tailLines=2")
            && seen.contains("follow=false")
            && seen.contains("namespace=shop"),
        "{seen}"
    );
    assert_eq!(logs["truncated"], true);
    assert_eq!(logs["lines"].as_array().unwrap().len(), 2);
    assert!(
        !logs["lines"][0]["text"]
            .as_str()
            .unwrap()
            .contains("hunter2secret"),
        "redacted: {logs}"
    );
    assert_eq!(logs["lines"][1]["text"], "line three");
    let (s, _) = get_json(&format!("{at}/apps/shop/logs")).await;
    assert_eq!(s, 400, "pod is required");

    let (_, ro) = get_json(&format!("{at}/apps/shop/rollouts")).await;
    assert_eq!(
        ro,
        json!([{
            "namespace": "shop", "name": "web", "health": "Suspended", "health_message": "Rollout is paused",
            "strategy": "canary", "phase": "Paused", "message": "CanaryPauseStep", "paused": true, "aborted": false,
            "step": 1, "steps": 3, "stable_rs": "5c8", "current_rs": "6d4", "replicas": 3, "ready": 3,
            "updated": 1, "available": 3, "next_weight": 100,
            "actions": [{"name": "resume", "disabled": false}, {"name": "promote-full", "disabled": false}, {"name": "retry", "disabled": true}]
        }])
    );
    assert!(f.seen().iter().any(|x| x.uri.contains("/resource?")
        && x.uri.contains("kind=Rollout")
        && x.uri.contains("group=argoproj.io")
        && x.uri.contains("resourceName=web")));
}

#[tokio::test]
async fn each_action_sends_argo_cds_request() {
    let f = fake(argo).await;
    let (base, id, ctx) = otto(f.port, Environment::Dev).await;
    let app = format!("{base}/argocd/connections/{id}/apps/shop");

    let (s, r) = post(
        &format!("{app}/sync"),
        json!({"confirm_name": "shop", "revision": "v2", "prune": true, "dry_run": true}),
        false,
    )
    .await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(f.last().method, Method::POST);
    assert_eq!(
        f.last().body,
        json!({"name": "shop", "revision": "v2", "prune": true, "dryRun": true})
    );
    assert_eq!(r["app"]["name"], "shop");

    let (s, _) = post(&format!("{app}/refresh"), json!({"hard": true}), false).await;
    assert_eq!(s, 200);
    assert!(
        f.last()
            .uri
            .ends_with("/api/v1/applications/shop?refresh=hard"),
        "{:?}",
        f.last()
    );
    post(&format!("{app}/refresh"), json!({}), false).await;
    assert!(f.last().uri.ends_with("refresh=normal"));

    let (s, _) = post(
        &format!("{app}/rollback?app_namespace=argocd"),
        json!({"confirm_name": "shop", "id": 3}),
        false,
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(
        f.last().body,
        json!({"name": "shop", "id": 3, "prune": false, "dryRun": false, "appNamespace": "argocd"})
    );

    let (s, r) = post(
        &format!("{app}/stop"),
        json!({"confirm_name": "shop"}),
        false,
    )
    .await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(f.last().method, Method::DELETE);
    assert!(f
        .last()
        .uri
        .ends_with("/api/v1/applications/shop/operation"));
    assert!(r.get("app").is_none());

    // promote = Argo CD's "resume"; Rollout's group/version filled in.
    let (s, _) = post(&format!("{app}/resource-action"), json!({"confirm_name": "shop", "action": "resume", "kind": "Rollout", "name": "web", "namespace": "shop"}), false).await;
    assert_eq!(s, 200);
    assert_eq!(
        f.last().body,
        json!({"name": "shop", "action": "resume", "kind": "Rollout", "group": "argoproj.io", "version": "v1alpha1", "namespace": "shop", "resourceName": "web"})
    );
    let (s, r) = post(
        &format!("{app}/resource-action"),
        json!({"confirm_name": "shop", "action": "restart", "kind": "Widget", "name": "w"}),
        false,
    )
    .await;
    assert_eq!(s, 400, "{r}");

    // Every action is audited with what was sent.
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT action, detail FROM audit_log WHERE action LIKE 'argocd.%' ORDER BY rowid",
    )
    .fetch_all(&ctx.pool)
    .await
    .unwrap();
    let actions: Vec<&str> = rows.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "argocd.sync",
            "argocd.refresh",
            "argocd.refresh",
            "argocd.rollback",
            "argocd.stop",
            "argocd.resource_action"
        ]
    );
    assert!(rows[0].1.contains("\"dryRun\":true"), "{}", rows[0].1);
}

/// A server without the v2 action route (Argo CD < 3.1): the deprecated v1
/// route gets the action name as its body and the resource in the query.
#[tokio::test]
async fn resource_actions_fall_back_to_the_v1_route() {
    let f = fake(|m, uri, b| {
        if uri.starts_with("/api/v1/applications/shop/resource/actions?") && m == Method::POST {
            ok(json!({}))
        } else {
            argo(m, uri.split("/v2").next().map_or(uri, |_| "/none"), b)
        }
    })
    .await;
    let (base, id, _) = otto(f.port, Environment::Dev).await;
    let (s, r) = post(&format!("{base}/argocd/connections/{id}/apps/shop/resource-action"), json!({"confirm_name": "shop", "action": "restart", "kind": "Deployment", "name": "web", "namespace": "shop"}), false).await;
    assert_eq!(s, 200, "{r}");
    let last = f.last();
    assert_eq!(last.body, json!("restart"));
    for part in [
        "namespace=shop",
        "resourceName=web",
        "version=v1",
        "group=apps",
        "kind=Deployment",
    ] {
        assert!(last.uri.contains(part), "{part}: {}", last.uri);
    }
}

/// An agent session's credential is refused on every action, with the right
/// confirmation, before anything reaches Argo CD; reads stay open to it.
#[tokio::test]
async fn an_agent_credential_cannot_act() {
    let f = fake(argo).await;
    let (base, id, _) = otto(f.port, Environment::Prod).await;
    let app = format!("{base}/argocd/connections/{id}/apps/shop");
    for (route, body) in [
        ("sync", json!({"confirm_name": "shop"})),
        ("refresh", json!({})),
        ("rollback", json!({"confirm_name": "shop", "id": 3})),
        ("stop", json!({"confirm_name": "shop"})),
        (
            "resource-action",
            json!({"confirm_name": "shop", "action": "restart", "kind": "Rollout", "name": "web"}),
        ),
    ] {
        let (s, v) = post(&format!("{app}/{route}"), body, true).await;
        assert_eq!(s, 403, "{route}: {v}");
        assert!(
            v["message"]
                .as_str()
                .unwrap_or_default()
                .contains(AGENT_REFUSED),
            "{route}: {v}"
        );
    }
    assert!(f.seen().is_empty(), "{:?}", f.seen());
}

/// The person's confirmation: the application's name, asked for by name on
/// a prod connection.
#[tokio::test]
async fn actions_need_the_application_name() {
    let f = fake(argo).await;
    let (base, id, _) = otto(f.port, Environment::Prod).await;
    let app = format!("{base}/argocd/connections/{id}/apps/shop");
    for (route, body) in [
        ("sync", json!({})),
        ("rollback", json!({"id": 3, "confirm_name": "shop2"})),
        ("stop", json!({"confirm_name": ""})),
    ] {
        let (s, v) = post(&format!("{app}/{route}"), body, false).await;
        assert_eq!(s, 400, "{route}");
        assert!(
            v["message"]
                .as_str()
                .unwrap()
                .contains("production connection"),
            "{v}"
        );
    }
    assert!(f.seen().is_empty());
    let (s, _) = post(
        &format!("{app}/sync"),
        json!({"confirm_name": " shop "}),
        false,
    )
    .await;
    assert_eq!(s, 200);
}

#[tokio::test]
async fn argo_cd_errors_map_to_problems_with_the_next_step() {
    let f = fake(|_, uri, _| {
        let path = uri.split('?').next().unwrap_or_default();
        match path {
            "/api/v1/applications" => (
                StatusCode::UNAUTHORIZED,
                json!({"error": "invalid session: token has invalid claims", "code": 16})
                    .to_string(),
            ),
            "/api/v1/applications/locked" => (
                StatusCode::FORBIDDEN,
                json!({"message": "permission denied: applications, get, team/locked", "code": 7})
                    .to_string(),
            ),
            "/api/v1/applications/busy/sync" => (
                StatusCode::BAD_REQUEST,
                json!({"message": "another operation is already in progress", "code": 9})
                    .to_string(),
            ),
            _ => (
                StatusCode::NOT_FOUND,
                json!({"message": "applications.argoproj.io \"gone\" not found", "code": 5})
                    .to_string(),
            ),
        }
    })
    .await;
    let (base, id, _) = otto(f.port, Environment::Dev).await;
    let at = format!("{base}/argocd/connections/{id}");
    let (s, v) = get_json(&format!("{at}/apps")).await;
    assert_eq!(s, 502, "Argo CD's 401 is never Otto's own 401");
    assert!(
        v["message"].as_str().unwrap().contains("generate-token"),
        "{v}"
    );
    let (s, v) = get_json(&format!("{at}/apps/locked")).await;
    assert_eq!(s, 502);
    assert!(
        v["message"].as_str().unwrap().contains("argocd-rbac-cm"),
        "{v}"
    );
    let (s, v) = get_json(&format!("{at}/apps/gone/tree")).await;
    assert_eq!(s, 404, "{v}");
    let (s, v) = post(
        &format!("{at}/apps/busy/sync"),
        json!({"confirm_name": "busy"}),
        false,
    )
    .await;
    assert_eq!(s, 409);
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("already in progress"),
        "{v}"
    );
    let (s, _) = get_json(&format!("{base}/argocd/connections/nope/apps")).await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn the_connection_test_proves_the_token() {
    let f = fake(argo).await;
    let (base, id, _) = otto(f.port, Environment::Dev).await;
    let (s, t) = post(
        &format!("{base}/argocd/connections/{id}/test"),
        json!({}),
        false,
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(t["ok"], true, "{t}");
    assert_eq!(t["version"], "v3.1.0");
    assert_eq!(t["username"], "otto");
    assert_eq!(t["can_sync"], "yes");
    assert!(
        f.seen()
            .iter()
            .any(|x| x.uri == "/api/v1/account/can-i/applications/sync/*"),
        "{:?}",
        f.seen()
    );

    // An anonymous answer is a token Argo CD did not accept.
    let anon = fake(|m, uri, b| {
        if uri == "/api/v1/session/userinfo" {
            ok(json!({"loggedIn": false}))
        } else {
            argo(m, uri, b)
        }
    })
    .await;
    let (base, id, _) = otto(anon.port, Environment::Dev).await;
    let (_, t) = post(
        &format!("{base}/argocd/connections/{id}/test"),
        json!({}),
        false,
    )
    .await;
    assert_eq!(t["ok"], false);
    assert_eq!(t["problem"], "auth");
}

#[tokio::test]
async fn connections_keep_the_token_to_its_address() {
    let f = fake(argo).await;
    let (base, id, ctx) = otto(f.port, Environment::Dev).await;
    let (_, list) = get_json(&format!("{base}/argocd/connections")).await;
    assert_eq!(list[0]["has_token"], true);
    assert!(
        list[0].get("secret_ref").is_none() && !list.to_string().contains("tok-1"),
        "{list}"
    );
    assert_eq!(
        ctx.secrets.get(&format!("argocd-{id}")).unwrap().as_deref(),
        Some("tok-1")
    );

    let e = connections::update(
        &ctx,
        &id,
        PatchConnectionReq {
            url: Some("http://127.0.0.2:1/".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("paste the API token again"), "{e}");
    let c = connections::update(
        &ctx,
        &id,
        PatchConnectionReq {
            name: Some("cd-prod".into()),
            environment: Some(Environment::Prod),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        (c.name.as_str(), c.environment),
        ("cd-prod", Environment::Prod)
    );
    let e = connections::create(
        &ctx,
        &"u1".to_string(),
        CreateConnectionReq {
            name: "x".into(),
            url: "https://cd.example.com".into(),
            token: " ".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("API token is required"), "{e}");
    let e = connections::create(
        &ctx,
        &"u1".to_string(),
        CreateConnectionReq {
            name: "x".into(),
            url: "http://169.254.169.254/".into(),
            token: "t".into(),
            allow_private: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(e, otto_core::Error::Invalid(_)), "{e}");

    connections::delete(&ctx, &id).await.unwrap();
    assert_eq!(
        ctx.secrets.get(&format!("argocd-{id}")).unwrap(),
        None,
        "Keychain item removed"
    );
}

#[test]
fn route_capabilities() {
    use otto_argocd::route_capability as cap;
    use otto_core::domain::Capability::{Admin, Edit, View};
    assert_eq!(cap("/argocd/connections", true), Some(View));
    assert_eq!(cap("/argocd/connections", false), Some(Admin));
    assert_eq!(cap("/argocd/connections/{id}", false), Some(Admin));
    assert_eq!(cap("/argocd/connections/{id}/test", false), Some(View));
    assert_eq!(
        cap("/argocd/connections/{id}/apps/{app}/tree", true),
        Some(View)
    );
    assert_eq!(
        cap("/argocd/connections/{id}/apps/{app}/sync", false),
        Some(Edit)
    );
    assert_eq!(
        cap("/argocd/connections/{id}/apps/{app}/refresh", false),
        Some(Edit)
    );
    assert_eq!(cap("/jenkins/controllers", true), None);
}

#[tokio::test]
async fn selective_sync_cannot_expand_an_empty_selection_to_every_resource() {
    let f = fake(argo).await;
    let (base, id, _ctx) = otto(f.port, Environment::Dev).await;
    let url = format!("{base}/argocd/connections/{id}/apps/shop/sync");
    for invalid in [json!([]), json!([{"kind":"Pod","name":"*"}])] {
        let (status, _) = post(
            &url,
            json!({"confirm_name":"shop","resources":invalid}),
            false,
        )
        .await;
        assert_eq!(status, 400);
    }
    let selected = json!([{"group":"apps","kind":"Deployment","namespace":"shop","name":"web"}]);
    let (status, _) = post(
        &url,
        json!({"confirm_name":"shop","resources":selected}),
        false,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(f.last().body["resources"], selected);
}
