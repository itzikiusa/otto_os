//! "API from a repository", end to end through the REAL daemon router: a
//! folder is read in the background, the review comes first, applying makes
//! the collection, an update follows the code and keeps what the person
//! changed, the export answers the stored document, and trying refuses
//! production, asks when nobody can tell and never leaves the approved
//! address. No request leaves the daemon while a collection is built.

use std::path::Path;

use chrono::Utc;
use otto_core::domain::{Capability, Feature};
use otto_rbac::AuthRepo;
use otto_state::DbPool;
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const SPEC: &str = r##"openapi: 3.0.3
info: {title: Orders, version: "1"}
paths:
  /orders:
    get:
      summary: List orders
      parameters:
        - {name: limit, in: query, schema: {type: integer}}
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema: {type: array, items: {$ref: "#/components/schemas/Order"}}
  /orders/{id}:
    get:
      summary: One order
      parameters:
        - {name: id, in: path, required: true, schema: {type: string}}
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema: {$ref: "#/components/schemas/Order"}
components:
  schemas:
    Order: {type: object, properties: {id: {type: string}, total: {type: number}}}
"##;

struct Daemon {
    base: String,
    http: reqwest::Client,
    alice: String,
    bob: String,
    pool: DbPool,
    _tmp: tempfile::TempDir,
    code: tempfile::TempDir,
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
        let url = format!("{}/api/v1/workspaces/wa/api-client{path}", self.base);
        let mut req = self.http.request(m, url).bearer_auth(token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// As alice, and it must succeed.
    async fn ok(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (st, out) = self.send(method, &self.alice, path, body).await;
        assert!((200..300).contains(&st), "{method} {path}: {st} {out}");
        out
    }

    /// Start a reading and wait for its review.
    async fn read(&self, what: Value) -> Value {
        let job = self.ok("POST", "/repo/jobs", Some(what)).await;
        let path = format!("/repo/jobs/{}", job["id"].as_str().unwrap());
        for _ in 0..200 {
            let job = self.ok("GET", &path, None).await;
            match job["stage"].as_str().unwrap() {
                "ready" => return job,
                "failed" | "cancelled" => panic!("{job}"),
                _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
        panic!("the reading did not end");
    }

    async fn apply(&self, job: &Value, body: Value) -> Value {
        let path = format!("/repo/jobs/{}/apply", job["id"].as_str().unwrap());
        self.ok("POST", &path, Some(body)).await
    }

    /// A collection of the folder with one environment: `(collection, environment)`.
    async fn collection(&self, environment: &str, base_url: &str) -> (String, String) {
        let job = self.read(folder(self)).await;
        let body = json!({"environment": {"name": environment}, "base_url": base_url});
        let made = self.apply(&job, body).await;
        let id = |k: &str| made[k].as_str().unwrap().to_string();
        (id("collection_id"), id("environment_id"))
    }

    async fn try_plan(&self, collection: &str, environment: &str) -> Value {
        let path = format!("/collections/{collection}/repo/try?environment_id={environment}");
        self.ok("GET", &path, None).await
    }

    /// Send the plan's first sendable request, with `more` in the body.
    async fn try_send(&self, collection: &str, plan: &Value, more: Value) -> (u16, Value) {
        let rows = plan["requests"].as_array().unwrap();
        let row = rows
            .iter()
            .find(|r| r["skip"].is_null())
            .unwrap_or(&rows[0]);
        let mut body = json!({
            "environment_id": plan["environment_id"],
            "origin": plan["origin"],
            "request_ids": [row["request_id"]],
        });
        for (k, v) in more.as_object().unwrap() {
            body[k] = v.clone();
        }
        let path = format!("/collections/{collection}/repo/try");
        self.send("POST", &self.alice, &path, Some(body)).await
    }

    async fn requests(&self) -> Vec<Value> {
        let list = self.ok("GET", "/requests", None).await;
        list.as_array().unwrap().clone()
    }
}

async fn user(pool: &DbPool, id: &str, root: bool, grants: &[(Feature, Capability)]) -> String {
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
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('wa', ?, 'editor')",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    otto_state::GrantsRepo::new(pool.clone())
        .set_grants(id, grants)
        .await
        .unwrap();
    AuthRepo::new(pool.clone())
        .issue_api_token(&id.to_string(), Some("ui"))
        .await
        .unwrap()
        .0
}

/// Alice is root; bob edits the API client and may not run agents.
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
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES ('wa', 'wa', '/tmp', '{}', 0, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut ctx = otto_server::ServerCtx::for_tests(&pool, tmp.path()).await;
    ctx.base_url = base.clone();
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api_extras, root_extras);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let alice = user(
        &pool,
        "alice",
        true,
        &[(Feature::ApiClient, Capability::Admin)],
    )
    .await;
    let bob = user(
        &pool,
        "bob",
        false,
        &[(Feature::ApiClient, Capability::Edit)],
    )
    .await;
    let code = tempfile::tempdir().unwrap();
    write_spec(code.path(), SPEC);
    Daemon {
        base,
        http: reqwest::Client::new(),
        alice,
        bob,
        pool,
        _tmp: tmp,
        code,
    }
}

fn write_spec(root: &Path, text: &str) {
    std::fs::write(root.join("openapi.yaml"), text).unwrap();
}

fn folder(d: &Daemon) -> Value {
    json!({"path": d.code.path().to_str().unwrap()})
}

#[tokio::test]
async fn a_review_comes_before_anything_is_saved() {
    let d = boot().await;
    let job = d.read(folder(&d)).await;
    let keys: Vec<&str> = job["review"]["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["GET /orders", "GET /orders/{id}"]);
    assert!(d.requests().await.is_empty());

    // Bob did not start it, and may not read a bare folder.
    let path = format!("/repo/jobs/{}", job["id"].as_str().unwrap());
    assert_eq!(d.send("GET", &d.bob, &path, None).await.0, 404);
    let refused = d.send("POST", &d.bob, "/repo/jobs", Some(folder(&d))).await;
    assert_eq!(refused.0, 403, "{}", refused.1);
}

#[tokio::test]
async fn an_update_follows_the_code_and_keeps_the_persons_edits() {
    let d = boot().await;
    let job = d.read(folder(&d)).await;
    let made = d
        .apply(
            &job,
            json!({"name": "Orders", "environment": {"name": "Staging"},
                "base_url": "https://staging.example.com"}),
        )
        .await;
    let id = made["collection_id"].as_str().unwrap().to_string();
    let requests = d.requests().await;
    assert_eq!(requests.len(), 2);
    let list = requests
        .iter()
        .find(|r| r["name"] == "List orders")
        .unwrap();
    let list_id = list["id"].as_str().unwrap().to_string();

    // The export of an unedited collection is the stored document.
    let path = format!("/collections/{id}/openapi");
    let first = d.ok("GET", &path, None).await;
    assert_eq!(first["openapi"], "3.0.3");
    assert!(
        first["components"]["schemas"]["Order"].is_object(),
        "{first}"
    );
    assert_eq!(d.ok("GET", &path, None).await, first);

    // The person renames one; the code drops the other and adds a third.
    let mut edit = list.clone();
    edit["name"] = json!("My list");
    d.ok("PATCH", &format!("/requests/{list_id}"), Some(edit))
        .await;
    let next = SPEC
        .replace("/orders/{id}:", "/health:")
        .replace(
            "        - {name: id, in: path, required: true, schema: {type: string}}\n",
            "",
        )
        .replace(
            "      summary: One order\n      parameters:\n",
            "      summary: Health\n",
        )
        .replace("{name: limit,", "{name: page,");
    write_spec(d.code.path(), &next);
    let job = d.read(json!({ "collection_id": id })).await;
    let kinds: Vec<(&str, &str)> = job["review"]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["key"].as_str().unwrap(), c["kind"].as_str().unwrap()))
        .collect();
    assert!(kinds.contains(&("GET /health", "added")), "{kinds:?}");
    assert!(kinds.contains(&("GET /orders", "changed")), "{kinds:?}");
    assert!(
        kinds.contains(&("GET /orders/{id}", "removed")),
        "{kinds:?}"
    );
    assert_eq!(d.requests().await.len(), 2, "a preview writes nothing");

    let done = d.apply(&job, json!({})).await;
    assert_eq!(done["added"], 1);
    assert_eq!(done["changed"], 1);
    let after = d.requests().await;
    assert_eq!(after.len(), 3, "the removed route's request stays");
    let list = after.iter().find(|r| r["id"] == list_id.as_str()).unwrap();
    assert_eq!(list["name"], "My list");
    assert!(list["query"].to_string().contains("page"), "{list}");

    let view = d.ok("GET", &format!("/collections/{id}/repo"), None).await;
    let gone = view["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["key"] == "GET /orders/{id}")
        .unwrap();
    assert_eq!(gone["state"], "removed");
    let exported = d.ok("GET", &path, None).await;
    assert_eq!(exported["paths"]["/orders/{id}"]["get"]["deprecated"], true);
    assert_eq!(exported["paths"]["/orders"]["get"]["summary"], "My list");
}

/// What presets give a request is in the document, without the key; an update
/// from the code leaves the preset login alone.
#[tokio::test]
async fn presets_are_written_into_the_document_and_kept_by_an_update() {
    let d = boot().await;
    let (id, _) = d.collection("Dev", "https://dev.example.com").await;
    let login = json!({"kind": "auth", "name": "Internal", "data": {"auth": {
        "type": "jwt", "algorithm": "HS256", "signing_key": "invented-key-51",
        "key_encoding": "text", "subject": "", "expires_in_minutes": 5, "claims": "",
        "header": "x-internal-token", "prefix": ""}}});
    let headers = json!({"kind": "headers", "name": "Team", "data": {"headers": [
        {"key": "x-team", "value": "orders", "enabled": true}]}});
    for part in [login, headers] {
        let made = d.ok("POST", "/saved-parts", Some(part)).await;
        let path = format!("/saved-parts/{}/use", made["id"].as_str().unwrap());
        let body = json!({"collection_id": id, "replace": true});
        let used = d.ok("POST", &path, Some(body)).await;
        assert_eq!(used["changed"].as_array().unwrap().len(), 2, "{used}");
    }
    let path = format!("/collections/{id}/openapi");
    let document = d.ok("GET", &path, None).await;
    let op = &document["paths"]["/orders"]["get"];
    let team = op["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "x-team");
    assert_eq!(team.unwrap()["example"], "orders", "{op}");
    let scheme = op["security"][0]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap();
    assert_eq!(
        document["components"]["securitySchemes"][scheme],
        json!({"type": "apiKey", "in": "header", "name": "x-internal-token"})
    );
    let text = document.to_string();
    assert!(
        !text.contains("invented-key-51") && !text.contains("$secret"),
        "{text}"
    );

    // The code asks for another login: the preset stays.
    let before = d.requests().await;
    let next = SPEC.replace("{name: limit,", "{name: page,")
        + "  securitySchemes: {bearer: {type: http, scheme: bearer}}\nsecurity: [{bearer: []}]\n";
    write_spec(d.code.path(), &next);
    let job = d.read(json!({ "collection_id": id })).await;
    d.apply(&job, json!({})).await;
    let after = d.requests().await;
    assert_eq!(before.len(), after.len());
    for was in before {
        let now = after.iter().find(|r| r["id"] == was["id"]).unwrap();
        assert_eq!(now["auth"], was["auth"]);
        assert_eq!(now["extras"]["saved"], was["extras"]["saved"]);
    }
}

/// Two hosts for one path and two patterns for one place are four requests, and
/// stay four when the code is read again.
#[tokio::test]
async fn routes_that_differ_in_host_or_pattern_stay_apart() {
    const CODE: &str = r#"package main

import (
	"net/http"

	"github.com/gorilla/mux"
)

func answer(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/seeds/{word:popular|new}", answer).Methods("GET")
	r.HandleFunc("/seeds/{id:[0-9]+}", answer).Methods("GET")
	r.Host("www.a.example").Path("/offers").HandlerFunc(answer).Methods("GET")
	r.Host("www.b.example").Path("/offers").HandlerFunc(answer).Methods("GET")
	http.ListenAndServe(":8080", r)
}
"#;
    let d = boot().await;
    std::fs::remove_file(d.code.path().join("openapi.yaml")).unwrap();
    std::fs::write(
        d.code.path().join("go.mod"),
        "module seeds.example/shop\n\ngo 1.22\n\nrequire github.com/gorilla/mux v1.8.1\n",
    )
    .unwrap();
    let code = |text: &str| std::fs::write(d.code.path().join("main.go"), text).unwrap();
    let keys = |list: &Value| -> Vec<String> {
        let list = list.as_array().unwrap().iter();
        let mut keys: Vec<String> = list
            .map(|o| o["key"].as_str().unwrap().to_string())
            .collect();
        keys.sort();
        keys
    };
    code(CODE);
    let job = d.read(folder(&d)).await;
    let four = [
        "GET /offers [www.a.example]",
        "GET /offers [www.b.example]",
        "GET /seeds/{id} [id=[0-9]+]",
        "GET /seeds/{word} [word=popular|new]",
    ];
    assert_eq!(keys(&job["review"]["operations"]), four);
    let made = d
        .apply(
            &job,
            json!({"name": "Seeds", "environment": {"name": "Staging"},
                "base_url": "https://staging.example.com"}),
        )
        .await;
    let id = made["collection_id"].as_str().unwrap().to_string();
    let first = d.requests().await;
    assert_eq!(first.len(), 4);
    let of = |host: &str| {
        let has = |r: &&Value| r["extras"]["docs_md"].to_string().contains(host);
        first.iter().filter(has).count()
    };
    assert_eq!((of("www.a.example"), of("www.b.example")), (1, 1));

    // Nothing changed: nothing is merged, doubled or removed.
    let job = d.read(json!({ "collection_id": id })).await;
    assert_eq!(keys(&job["review"]["changes"]), [""; 0]);
    d.apply(&job, json!({})).await;
    assert_eq!(d.requests().await.len(), 4);

    // One pattern changes and one host goes; the others stay as they are.
    let next = CODE.replace("[0-9]+", "[0-9]{4}").replace(
        "	r.Host(\"www.b.example\")",
        "	// r.Host(\"www.b.example\")",
    );
    code(&next);
    let job = d.read(json!({ "collection_id": id })).await;
    assert_eq!(
        keys(&job["review"]["changes"]),
        [
            "GET /offers [www.b.example]",
            "GET /seeds/{id} [id=[0-9]{4}]"
        ]
    );
    d.apply(&job, json!({})).await;
    let after = d.requests().await;
    assert_eq!(after.len(), 4, "the changed route keeps its request");
    let ids = |list: &[Value]| -> std::collections::BTreeSet<String> {
        list.iter().map(|r| r["id"].to_string()).collect()
    };
    assert_eq!(ids(&after), ids(&first));
    let view = d.ok("GET", &format!("/collections/{id}/repo"), None).await;
    assert_eq!(view["operations"].as_array().unwrap().len(), 4);
    let exported = d
        .ok("GET", &format!("/collections/{id}/openapi"), None)
        .await;
    let offers = &exported["paths"]["/offers"];
    assert_eq!(offers["get"]["x-otto-match"]["host"], "www.a.example");
    assert_eq!(offers["x-otto-operations"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn trying_is_refused_on_production() {
    let d = boot().await;
    for (name, address) in [
        ("Production", "https://api.example.com"),
        ("Staging", "https://api.prod.example.com"),
    ] {
        let (id, env) = d.collection(name, address).await;
        let plan = d.try_plan(&id, &env).await;
        assert!(plan["refused"].is_string(), "{plan}");
        // No tick opens it.
        let (st, out) = d
            .try_send(&id, &plan, json!({"confirm_unknown": true}))
            .await;
        assert_eq!(st, 403, "{out}");
    }
    let history = d.ok("GET", "/history", None).await;
    assert_eq!(history, json!([]), "nothing was sent");
}

#[tokio::test]
async fn trying_asks_when_nobody_can_tell_whether_it_is_production() {
    let d = boot().await;
    // A private address: the daemon's own guard stops the send, so this test
    // reaches nothing even when it is confirmed.
    let (id, env) = d.collection("Orders EU", "http://10.0.0.7").await;
    let plan = d.try_plan(&id, &env).await;
    assert_eq!(plan["refused"], Value::Null, "{plan}");
    let unsure = plan["unsure"].as_str().unwrap();
    assert!(
        unsure.contains("can't tell whether this is production"),
        "{unsure}"
    );
    assert!(unsure.contains("10.0.0.7"), "{unsure}");

    let (st, out) = d.try_send(&id, &plan, json!({})).await;
    assert_eq!(st, 409, "{out}");
    let said = out["message"].as_str().unwrap();
    assert!(said.contains("needs_confirm=maybe_production"), "{said}");
    assert_eq!(d.ok("GET", "/history", None).await, json!([]));

    let (st, out) = d
        .try_send(&id, &plan, json!({"confirm_unknown": true}))
        .await;
    assert_eq!(st, 200, "{out}");
    assert_eq!(out[0]["status"], Value::Null, "{out}");

    // One of the two saying so is enough.
    let (id, env) = d.collection("Orders staging", "http://10.0.0.7").await;
    let plan = d.try_plan(&id, &env).await;
    assert_eq!(
        (&plan["refused"], &plan["unsure"]),
        (&Value::Null, &Value::Null)
    );
}

#[tokio::test]
async fn trying_never_leaves_the_approved_address() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let d = boot().await;
    sqlx::query("UPDATE workspaces SET settings_json = ? WHERE id = 'wa'")
        .bind(json!({"api_client": {"allow_local": true}}).to_string())
        .execute(&d.pool)
        .await
        .unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let beyond = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = beyond.local_addr().unwrap().port();
    let seen = hits.clone();
    tokio::spawn(async move {
        while beyond.accept().await.is_ok() {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });
    let front = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", front.local_addr().unwrap());
    let target = Arc::new(Mutex::new(String::new()));
    let to = target.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = front.accept().await {
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let reply = format!(
                "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                to.lock().unwrap()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });

    let (id, env) = d.collection("Staging", &base).await;
    // The request itself asks to follow redirects.
    for mut r in d.requests().await {
        r["extras"]["settings"] = json!({"follow_redirects": true});
        let path = format!("/requests/{}", r["id"].as_str().unwrap());
        d.ok("PATCH", &path, Some(r)).await;
    }
    let plan = d.try_plan(&id, &env).await;
    assert_eq!(plan["origin"], base.as_str(), "{plan}");
    assert_eq!(plan["unsure"], Value::Null, "{plan}");
    // Another host, and the same host on another port.
    for host in ["localhost", "127.0.0.1"] {
        *target.lock().unwrap() = format!("http://{host}:{port}/cb?token=s3cret");
        let (st, out) = d.try_send(&id, &plan, json!({})).await;
        assert_eq!(st, 200, "{out}");
        assert_eq!(out[0]["status"], 302, "{out}");
        assert_eq!(out[0]["redirects_to"], format!("{host}:{port}"), "{out}");
        assert!(!out.to_string().contains("s3cret"), "{out}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0, "no second hop");

    // An address the person did not approve is not sent to either.
    let other = json!({"origin": format!("http://127.0.0.1:{port}")});
    assert_eq!(d.try_send(&id, &plan, other).await.0, 409);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_openapi_file_import_follows_shared_schemas_in_yaml() {
    let d = boot().await;
    let text = r##"swagger: "2.0"
info: {title: Shop, version: "1"}
paths:
  /items:
    post:
      summary: Add item
      parameters:
        - {name: body, in: body, schema: {$ref: "#/definitions/Item"}}
      responses: {"200": {description: ok}}
definitions:
  Item: {type: object, properties: {sku: {type: string}}}
"##;
    let draft = d
        .ok("POST", "/import-openapi", Some(json!({ "text": text })))
        .await;
    assert_eq!(draft["name"], "Shop");
    assert!(
        draft["requests"][0]["body"]
            .as_str()
            .unwrap()
            .contains("sku"),
        "{draft}"
    );
    assert!(d.requests().await.is_empty(), "the page saves it");
}
