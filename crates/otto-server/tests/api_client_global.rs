//! The API client is app-wide (not per workspace), end to end through the
//! REAL daemon router: collections, requests, environments (with their
//! Keychain secrets), history and runs made in any workspace are listed and
//! usable whichever workspace the path names; a new row lands where its
//! collection lives; one environment is active across everything; and each
//! row keeps its origin `workspace_id`, so an older build (which reads one
//! workspace at a time) still shows every workspace its own rows. A member
//! of some workspaces sees only those, exactly as switching workspace did.

use chrono::Utc;
use otto_core::domain::{Capability, Feature};
use otto_rbac::AuthRepo;
use otto_state::{ApiClientRepo, DbPool, NewApiHistory};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

struct Daemon {
    base: String,
    http: reqwest::Client,
    pool: DbPool,
    alice: String,
    bob: String,
    _tmp: tempfile::TempDir,
}

impl Daemon {
    async fn send(
        &self,
        method: &str,
        token: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut req = self
            .http
            .request(m, format!("{}/api/v1{path}", self.base))
            .bearer_auth(token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// `POST`/`GET` that must succeed; the body.
    async fn ok(&self, method: &str, token: &str, path: &str, body: Option<Value>) -> Value {
        let (st, out) = self.send(method, token, path, body).await;
        assert!((200..300).contains(&st), "{method} {path}: {st} {out}");
        out
    }

    /// The `name`s (sorted) of `ws`'s list `what` as `token` sees it.
    async fn names(&self, token: &str, ws: &str, what: &str) -> Vec<String> {
        let list = self
            .ok(
                "GET",
                token,
                &format!("/workspaces/{ws}/api-client/{what}"),
                None,
            )
            .await;
        let mut names: Vec<String> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                r["name"]
                    .as_str()
                    .or(r["url"].as_str())
                    .unwrap()
                    .to_string()
            })
            .collect();
        names.sort();
        names
    }
}

async fn user(pool: &DbPool, id: &str, root: bool, member_of: &[(&str, &str)]) -> String {
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, 'x', ?, ?, ?)",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .bind(root as i64)
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .unwrap();
    for (ws, role) in member_of {
        sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES (?, ?, ?)")
            .bind(ws)
            .bind(id)
            .bind(role)
            .execute(pool)
            .await
            .unwrap();
    }
    otto_state::GrantsRepo::new(pool.clone())
        .set_grants(id, &[(Feature::ApiClient, Capability::Admin)])
        .await
        .unwrap();
    AuthRepo::new(pool.clone())
        .issue_api_token(&id.to_string(), Some("ui"))
        .await
        .unwrap()
        .0
}

/// Workspaces `wa`, `wb` (local targets allowed in both); alice is root,
/// bob an editor of `wb` only.
async fn boot() -> Daemon {
    let tmp = tempfile::tempdir().unwrap();
    let opts = SqliteConnectOptions::new()
        .filename(tmp.path().join("otto.db"))
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::from_secs(30));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    let pool: DbPool = pool.into();
    for ws in ["wa", "wb"] {
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
             VALUES (?, ?, '/tmp', '{\"api_client\":{\"allow_local\":true}}', 0, ?)",
        )
        .bind(ws)
        .bind(ws)
        .bind(Utc::now().to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut ctx = otto_server::ServerCtx::for_tests(&pool, tmp.path()).await;
    ctx.base_url = base.clone();
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api_extras, root_extras);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let alice = user(&pool, "alice", true, &[]).await;
    let bob = user(&pool, "bob", false, &[("wb", "editor")]).await;
    Daemon {
        base,
        http: reqwest::Client::new(),
        pool,
        alice,
        bob,
        _tmp: tmp,
    }
}

/// What each workspace held before the upgrade: a same-named collection,
/// request and environment (with a Keychain secret) in both, and history.
/// Returns (wa's environment id, wb's environment id).
async fn seed(d: &Daemon, upstream: &str) -> (String, String) {
    let mut envs = Vec::new();
    for ws in ["wa", "wb"] {
        let t = &d.alice;
        let col = d
            .ok(
                "POST",
                t,
                &format!("/workspaces/{ws}/api-client/collections"),
                Some(json!({"name": "Shop"})),
            )
            .await;
        d.ok(
            "POST",
            t,
            &format!("/workspaces/{ws}/api-client/requests"),
            Some(json!({"name": "List items", "method": "GET",
                "url": format!("{upstream}/{ws}"), "collection_id": col["id"]})),
        )
        .await;
        let env = d
            .ok(
                "POST",
                t,
                &format!("/workspaces/{ws}/api-client/environments"),
                Some(json!({"name": format!("dev-{ws}"), "variables": {"base": upstream},
                    "secret_keys": ["TOKEN"], "secret_values": {"TOKEN": format!("secret-of-{ws}")}})),
            )
            .await;
        envs.push(env["id"].as_str().unwrap().to_string());
        ApiClientRepo::new(d.pool.clone())
            .insert_history(NewApiHistory {
                workspace_id: ws.into(),
                method: "GET".into(),
                url: format!("https://example.com/{ws}"),
                status: Some(200),
                duration_ms: Some(1),
                request: json!({}),
                response: json!({}),
            })
            .await
            .unwrap();
    }
    (envs.remove(0), envs.remove(0))
}

/// Everything from either workspace is listed from the other, same-named
/// rows both stay, and an older build still finds each row in its own
/// workspace.
#[tokio::test]
async fn every_workspace_sees_every_row_and_each_row_keeps_its_origin() {
    let d = boot().await;
    seed(&d, "http://127.0.0.1:9").await;
    for ws in ["wa", "wb"] {
        assert_eq!(d.names(&d.alice, ws, "collections").await, ["Shop", "Shop"]);
        assert_eq!(
            d.names(&d.alice, ws, "requests/summaries").await,
            ["List items", "List items"]
        );
        assert_eq!(
            d.names(&d.alice, ws, "environments").await,
            ["dev-wa", "dev-wb"]
        );
        assert_eq!(
            d.names(&d.alice, ws, "history/summaries").await,
            ["https://example.com/wa", "https://example.com/wb"]
        );
        let overview = d
            .ok(
                "GET",
                &d.alice,
                &format!("/workspaces/{ws}/api-client/overview"),
                None,
            )
            .await;
        assert_eq!(
            overview["requests"].as_array().unwrap().len(),
            2,
            "{overview}"
        );
    }
    // The previous build reads one workspace at a time: each still has its own.
    let old = ApiClientRepo::new(d.pool.clone());
    for ws in ["wa", "wb"] {
        let ws = ws.to_string();
        assert_eq!(old.list_collections(&ws).await.unwrap().len(), 1);
        assert_eq!(old.list_requests(&ws, None).await.unwrap().len(), 1);
        assert_eq!(old.list_environments(&ws).await.unwrap().len(), 1);
        assert_eq!(old.list_history(&ws, 10).await.unwrap().len(), 1);
    }
}

/// A row made with workspace B active is listed with A active; filed under
/// A's collection it lives in A (where an older build's tree finds it), and
/// moving B's folder under A's carries its requests along.
#[tokio::test]
async fn creating_from_one_workspace_is_visible_in_the_other() {
    let d = boot().await;
    seed(&d, "http://127.0.0.1:9").await;
    let t = &d.alice;
    let top = d
        .ok(
            "POST",
            t,
            "/workspaces/wb/api-client/collections",
            Some(json!({"name": "New"})),
        )
        .await;
    assert_eq!(top["workspace_id"], "wb");
    assert!(d
        .names(t, "wa", "collections")
        .await
        .contains(&"New".to_string()));
    let cols = d
        .ok("GET", t, "/workspaces/wb/api-client/collections", None)
        .await;
    let shop_a = cols
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["workspace_id"] == "wa")
        .unwrap();
    let req = d
        .ok(
            "POST",
            t,
            "/workspaces/wb/api-client/requests",
            Some(
                json!({"name": "Filed in A", "method": "GET", "url": "https://example.com/x",
                "collection_id": shop_a["id"]}),
            ),
        )
        .await;
    assert_eq!(
        req["workspace_id"], "wa",
        "a request lives with its collection"
    );
    assert!(d
        .names(t, "wa", "requests/summaries")
        .await
        .contains(&"Filed in A".to_string()));

    // Move wb's "New" (with a request) under wa's "Shop": the subtree moves.
    let inner = d
        .ok(
            "POST",
            t,
            "/workspaces/wb/api-client/requests",
            Some(
                json!({"name": "Inner", "method": "GET", "url": "https://example.com/i",
                "collection_id": top["id"]}),
            ),
        )
        .await;
    let moved = d
        .ok(
            "PATCH",
            t,
            &format!(
                "/workspaces/wb/api-client/collections/{}",
                top["id"].as_str().unwrap()
            ),
            Some(json!({"name": "New", "parent_id": shop_a["id"]})),
        )
        .await;
    assert_eq!(moved["workspace_id"], "wa");
    let old = ApiClientRepo::new(d.pool.clone());
    let inner = old
        .get_request(&inner["id"].as_str().unwrap().into())
        .await
        .unwrap();
    assert_eq!(inner.workspace_id, "wa");
}

/// Each workspace had its own active environment; now one is active across
/// both, a send from either uses another workspace's environment and its
/// Keychain secret as stored (no re-entry), and history lands in the list.
#[tokio::test]
async fn one_active_environment_and_its_secrets_work_from_any_workspace() {
    use wiremock::matchers::{header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(header("authorization", "Bearer secret-of-wa"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .mount(&upstream)
        .await;
    let d = boot().await;
    let (env_a, env_b) = seed(&d, &upstream.uri()).await;
    sqlx::query("UPDATE api_environments SET is_active = 1")
        .execute(&d.pool)
        .await
        .unwrap();
    let t = &d.alice;
    let active = |list: Value| -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .filter(|e| e["is_active"] == true)
            .map(|e| e["id"].as_str().unwrap().to_string())
            .collect()
    };
    let list = d
        .ok("GET", t, "/workspaces/wb/api-client/environments", None)
        .await;
    assert_eq!(
        active(list),
        std::slice::from_ref(&env_a),
        "the first by name is the one active"
    );
    d.ok(
        "POST",
        t,
        &format!("/workspaces/wa/api-client/environments/{env_b}/activate"),
        Some(json!({})),
    )
    .await;
    let list = d
        .ok("GET", t, "/workspaces/wa/api-client/environments", None)
        .await;
    assert_eq!(active(list), std::slice::from_ref(&env_b));

    // Sent with wb active, through wa's environment and its stored secret.
    let resp = d
        .ok(
            "POST",
            t,
            "/workspaces/wb/api-client/execute",
            Some(
                json!({"method": "GET", "url": "{{base}}/wa", "environment_id": env_a,
                "headers": [{"key": "Authorization", "value": "Bearer {{TOKEN}}"}]}),
            ),
        )
        .await;
    assert_eq!(resp["status"], 200, "{resp}");
    let history = d.names(t, "wa", "history/summaries").await;
    assert_eq!(history.len(), 3, "{history:?}");
}

/// A member of wb only sees wb's rows, and can neither read, change nor
/// use wa's by id — what switching workspace showed them, no more.
#[tokio::test]
async fn a_member_reaches_only_their_workspaces() {
    let d = boot().await;
    let (env_a, _) = seed(&d, "http://127.0.0.1:9").await;
    let b = &d.bob;
    assert_eq!(d.names(b, "wb", "collections").await, ["Shop"]);
    assert_eq!(d.names(b, "wb", "environments").await, ["dev-wb"]);
    assert_eq!(
        d.names(b, "wb", "history/summaries").await,
        ["https://example.com/wb"]
    );
    let (st, _) = d
        .send("GET", b, "/workspaces/wa/api-client/collections", None)
        .await;
    assert_eq!(st, 403);
    let a_req = ApiClientRepo::new(d.pool.clone())
        .list_requests(&"wa".to_string(), None)
        .await
        .unwrap()
        .remove(0);
    let (st, _) = d
        .send(
            "GET",
            b,
            &format!("/workspaces/wb/api-client/requests/{}", a_req.id),
            None,
        )
        .await;
    assert_eq!(st, 403);
    let (st, _) = d
        .send(
            "PATCH",
            b,
            &format!("/workspaces/wb/api-client/environments/{env_a}"),
            Some(json!({"name": "x"})),
        )
        .await;
    assert_eq!(st, 403);
    let (st, _) = d
        .send(
            "POST",
            b,
            "/workspaces/wb/api-client/execute",
            Some(json!({"method": "GET", "url": "http://127.0.0.1:9/", "environment_id": env_a})),
        )
        .await;
    assert_eq!(st, 404, "another workspace's environment is not usable");
    let (st, _) = d
        .send(
            "POST",
            b,
            "/workspaces/wb/api-client/requests",
            Some(
                json!({"name": "x", "method": "GET", "url": "https://example.com",
                "collection_id": a_req.collection_id}),
            ),
        )
        .await;
    assert_eq!(st, 403, "nor file into its collection");
}

/// Removing a workspace (Otto's "delete": an archive, restorable from
/// "Removed workspaces…") loses no API item: its collections, requests,
/// environments (with Keychain secrets) and history stay listed and usable
/// from the remaining workspace — and, with none left, from the next one.
#[tokio::test]
async fn removing_a_workspace_loses_no_api_item() {
    use wiremock::matchers::{header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(header("authorization", "Bearer secret-of-wb"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .mount(&upstream)
        .await;
    let d = boot().await;
    let (_, env_b) = seed(&d, &upstream.uri()).await;
    let t = &d.alice;
    let (st, _) = d.send("DELETE", t, "/workspaces/wb", None).await;
    assert_eq!(st, 204);
    assert_eq!(d.names(t, "wa", "collections").await, ["Shop", "Shop"]);
    assert_eq!(
        d.names(t, "wa", "requests/summaries").await,
        ["List items", "List items"]
    );
    assert_eq!(d.names(t, "wa", "environments").await, ["dev-wa", "dev-wb"]);
    let resp = d
        .ok(
            "POST",
            t,
            "/workspaces/wa/api-client/execute",
            Some(
                json!({"method": "GET", "url": "{{base}}/wb", "environment_id": env_b,
                "headers": [{"key": "Authorization", "value": "Bearer {{TOKEN}}"}]}),
            ),
        )
        .await;
    assert_eq!(
        resp["status"], 200,
        "wb's stored secret still resolves: {resp}"
    );
    assert_eq!(d.names(t, "wa", "history/summaries").await.len(), 3);
    // wb's member keeps reaching what came from wb, as restoring it would show.
    assert_eq!(d.names(&d.bob, "wb", "collections").await, ["Shop"]);

    // The last workspace goes too: nothing is deleted, and the next
    // workspace the person adds lists all of it.
    let (st, _) = d.send("DELETE", t, "/workspaces/wa", None).await;
    assert_eq!(st, 204);
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES ('wc', 'wc', '/tmp', '{}', 0, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(&d.pool)
    .await
    .unwrap();
    assert_eq!(d.names(t, "wc", "collections").await, ["Shop", "Shop"]);
    assert_eq!(d.names(t, "wc", "environments").await, ["dev-wa", "dev-wb"]);
    assert_eq!(d.names(t, "wc", "history/summaries").await.len(), 3);
}

/// With Scratch active (no workspace open, or none left) the API client
/// still works: the Scratch path is served as the caller's API home — lists
/// show their whole reach, a new top-level item lands in their oldest
/// workspace (never in Scratch, which every user can write), and a send uses
/// any reachable environment's Keychain secret. With no workspace at all: 409.
#[tokio::test]
async fn the_scratch_path_serves_the_api_home() {
    use wiremock::matchers::{header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(header("authorization", "Bearer secret-of-wb"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .mount(&upstream)
        .await;
    let d = boot().await;
    let (_, env_b) = seed(&d, &upstream.uri()).await;
    let t = &d.alice;
    assert_eq!(d.names(t, "scratch", "collections").await, ["Shop", "Shop"]);
    assert_eq!(
        d.names(t, "scratch", "environments").await,
        ["dev-wa", "dev-wb"]
    );
    assert_eq!(d.names(t, "scratch", "history/summaries").await.len(), 2);
    let col = d
        .ok(
            "POST",
            t,
            "/workspaces/scratch/api-client/collections?x=1",
            Some(json!({"name": "From scratch"})),
        )
        .await;
    assert_eq!(
        col["workspace_id"], "wa",
        "filed in the oldest workspace, not Scratch"
    );
    let renamed = d
        .ok(
            "PATCH",
            t,
            &format!(
                "/workspaces/scratch/api-client/collections/{}",
                col["id"].as_str().unwrap()
            ),
            Some(json!({"name": "Renamed"})),
        )
        .await;
    assert_eq!(renamed["name"], "Renamed");
    let resp = d
        .ok(
            "POST",
            t,
            "/workspaces/scratch/api-client/execute",
            Some(
                json!({"method": "GET", "url": "{{base}}/wb", "environment_id": env_b,
                "headers": [{"key": "Authorization", "value": "Bearer {{TOKEN}}"}]}),
            ),
        )
        .await;
    assert_eq!(resp["status"], 200, "{resp}");
    assert_eq!(d.names(t, "wb", "history/summaries").await.len(), 3);
    let in_scratch: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM api_collections WHERE workspace_id = 'scratch')
              + (SELECT COUNT(*) FROM api_history WHERE workspace_id = 'scratch')",
    )
    .fetch_one(&d.pool)
    .await
    .unwrap();
    assert_eq!(in_scratch, 0);

    // A member: their own workspace is the home; they see only their reach.
    assert_eq!(d.names(&d.bob, "scratch", "collections").await, ["Shop"]);
    let mine = d
        .ok(
            "POST",
            &d.bob,
            "/workspaces/scratch/api-client/collections",
            Some(json!({"name": "Bob's"})),
        )
        .await;
    assert_eq!(mine["workspace_id"], "wb");

    // No workspace at all: nowhere safe to keep API items.
    let carol = user(&d.pool, "carol", false, &[]).await;
    let (st, body) = d
        .send(
            "GET",
            &carol,
            "/workspaces/scratch/api-client/collections",
            None,
        )
        .await;
    assert_eq!(st, 409, "{body}");
    // Every other family stays closed under Scratch.
    let (st, _) = d
        .send("GET", t, "/workspaces/scratch/connections", None)
        .await;
    assert_eq!(st, 404);
}
