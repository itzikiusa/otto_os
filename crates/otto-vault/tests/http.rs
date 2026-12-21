use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::{Extension, Router};
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id, Result};
use otto_vault::{VaultCtx, VaultEngine};
use serde_json::{json, Value};
use tower::ServiceExt;

const WS: &str = "ws-http";

struct FixedRoles(WorkspaceRole);

impl RoleChecker for FixedRoles {
    fn check<'a>(
        &'a self,
        _user: &'a User,
        _workspace_id: &'a Id,
        min: WorkspaceRole,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            if self.0 >= min {
                Ok(())
            } else {
                Err(Error::Forbidden("insufficient test role".into()))
            }
        })
    }
}

#[derive(Clone)]
struct TestCtx {
    vault: Arc<VaultEngine>,
    roles: Arc<dyn RoleChecker>,
}

impl VaultCtx for TestCtx {
    fn vault(&self) -> &Arc<VaultEngine> {
        &self.vault
    }

    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
}

fn user() -> User {
    User {
        id: "user-http".into(),
        username: "http".into(),
        display_name: "HTTP Test".into(),
        is_root: false,
        disabled: false,
        created_at: chrono::Utc::now(),
    }
}

async fn fixture(role: WorkspaceRole) -> (Router, tempfile::TempDir, i64) {
    let pool = otto_state::db::test_pool().await;
    let vault = Arc::new(VaultEngine::new(pool));
    let td = tempfile::tempdir().unwrap();
    let rec = vault
        .register(
            WS,
            "HTTP Vault",
            Some(td.path().to_string_lossy().into_owned()),
            false,
        )
        .await
        .unwrap();
    vault.scan(rec.id).await.unwrap();
    let ctx = TestCtx {
        vault,
        roles: Arc::new(FixedRoles(role)),
    };
    let app = otto_vault::router(Arc::new(ctx)).layer(Extension(AuthUser(user())));
    (app, td, rec.id)
}

async fn put_file(app: &Router, id: i64, body: Value) -> (StatusCode, Value) {
    let encoded = serde_json::to_vec(&body).unwrap();
    let req = Request::builder()
        .method(Method::PUT)
        .uri(format!("/workspaces/{WS}/vault/vaults/{id}/file"))
        .header("content-type", "application/json")
        .body(Body::from(encoded))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, body)
}

#[tokio::test]
async fn text_file_route_accepts_decoded_content_through_four_mib_and_rejects_next_byte() {
    let (app, td, id) = fixture(WorkspaceRole::Editor).await;

    for (name, size) in [
        ("over-two.json", 2 * 1024 * 1024 + 1),
        ("exactly-four.json", 4 * 1024 * 1024),
    ] {
        let content = "x".repeat(size);
        let request = json!({ "path": name, "content": content, "if_hash": "" });
        assert!(
            serde_json::to_vec(&request).unwrap().len() > size,
            "test must include JSON overhead"
        );
        let (status, response) = put_file(&app, id, request).await;
        assert_eq!(status, StatusCode::OK, "response: {response}");
        assert_eq!(response["path"], name);
        assert_eq!(response["size"], size);
        assert!(response["hash"].as_str().is_some_and(|h| !h.is_empty()));
        assert_eq!(
            std::fs::metadata(td.path().join(name)).unwrap().len(),
            size as u64
        );
    }

    let size = 4 * 1024 * 1024;
    let escaped = json!({
        "path": "escaped-exactly-four.json",
        "content": "\0".repeat(size),
        "if_hash": "",
    });
    assert!(
        serde_json::to_vec(&escaped).unwrap().len() >= size * 6,
        "test must exercise worst-case JSON string escaping"
    );
    let (status, response) = put_file(&app, id, escaped).await;
    assert_eq!(status, StatusCode::OK, "response: {response}");
    assert_eq!(response["size"], size);
    assert_eq!(
        std::fs::metadata(td.path().join("escaped-exactly-four.json"))
            .unwrap()
            .len(),
        size as u64
    );

    let size = 4 * 1024 * 1024 + 1;
    let request = json!({ "path": "too-large.json", "content": "x".repeat(size) });
    assert!(
        serde_json::to_vec(&request).unwrap().len() > size,
        "test must include JSON overhead"
    );
    let (status, response) = put_file(&app, id, request).await;
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "response: {response}"
    );
    assert_eq!(response["code"], "payload_too_large");
    assert!(!td.path().join("too-large.json").exists());
}

#[tokio::test]
async fn text_file_route_requires_editor_role() {
    let (app, td, id) = fixture(WorkspaceRole::Viewer).await;
    let (status, response) =
        put_file(&app, id, json!({ "path": "denied.json", "content": "{}" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "response: {response}");
    assert!(!td.path().join("denied.json").exists());
}

#[tokio::test]
async fn recovery_routes_require_editor_for_restore_and_allow_viewer_reads() {
    let (app, _td, id) = fixture(WorkspaceRole::Viewer).await;
    for suffix in ["trash", "history"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/workspaces/{WS}/vault/vaults/{id}/{suffix}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    for (suffix, body) in [
        ("trash/example/restore", json!({})),
        (
            "history/example/restore",
            json!({"version":"before", "if_hash":""}),
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/workspaces/{WS}/vault/vaults/{id}/{suffix}"))
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn note_wire_metadata_reports_index_limit_without_truncating_source() {
    use sha2::{Digest, Sha256};
    let (app, dir, id) = fixture(WorkspaceRole::Viewer).await;
    for (name, body, expected) in [
        ("small.md", "# Small\n#tag".to_string(), "full"),
        (
            "large.md",
            format!("[[small]] #tag\n{}", "x".repeat(4 * 1024 * 1024)),
            "size_limited",
        ),
    ] {
        std::fs::write(dir.path().join(name), &body).unwrap();
        let req = Request::builder()
            .uri(format!(
                "/workspaces/{WS}/vault/vaults/{id}/note?path={name}"
            ))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
            .await
            .unwrap();
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["raw"], body);
        assert_eq!(result["meta"]["content_index_status"], expected);
        assert_eq!(
            result["meta"]["hash"],
            hex::encode(Sha256::digest(body.as_bytes()))
        );
        if expected == "size_limited" {
            assert_eq!(result["meta"]["tags"], json!([]));
            assert_eq!(result["outgoing"], json!([]));
        }
    }
}

async fn send(
    app: &Router,
    method: Method,
    uri: String,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&b).unwrap())
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, body)
}

/// S7-01: a non-root Editor can't root a vault at `/`, `$HOME`, Otto's data
/// dir (or inside it), or an ancestor of it / of the credential dirs — that
/// would hand every Viewer the state DB, backups and the login Keychain.
#[tokio::test]
async fn non_root_register_refuses_root_home_data_dir_and_their_ancestors() {
    let (app, _td, _id) = fixture(WorkspaceRole::Editor).await;
    let home = std::env::var("HOME").expect("HOME");
    let data_dir = format!("{home}/Library/Application Support/Otto");
    let backups = format!("{data_dir}/backups-s7-01-probe");
    let backups_existed = std::path::Path::new(&backups).exists();
    for root in [
        "/".to_string(),
        "~".to_string(),
        home.clone(),
        format!("{home}/"),
        data_dir.clone(),
        backups.clone(),
        format!("{home}/Library"),
        format!("{home}/.ssh"),
        format!("{home}/Library/Keychains"),
        format!("{home}/Documents/../Library/Application Support/Otto"),
        "relative/vault".to_string(),
    ] {
        let (status, body) = send(
            &app,
            Method::POST,
            format!("/workspaces/{WS}/vault/vaults"),
            Some(json!({ "name": "Probe", "root_path": root })),
        )
        .await;
        assert!(
            status == StatusCode::FORBIDDEN || status == StatusCode::BAD_REQUEST,
            "{root}: {status} {body}"
        );
    }
    assert!(
        backups_existed || !std::path::Path::new(&backups).exists(),
        "a refused root must not be created"
    );
    let (status, list) = send(
        &app,
        Method::GET,
        format!("/workspaces/{WS}/vault/vaults"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list.as_array().unwrap().len(),
        1,
        "only the fixture vault: {list}"
    );

    // An ordinary directory still registers for a non-root Editor.
    let ok = tempfile::tempdir().unwrap();
    let (status, body) = send(
        &app,
        Method::POST,
        format!("/workspaces/{WS}/vault/vaults"),
        Some(json!({ "name": "Fine", "root_path": ok.path().join("notes") })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// S7-01: every canonical asset path is vetted — a key-like file inside a
/// vault is never streamed, even to an Editor.
#[tokio::test]
async fn asset_route_refuses_key_like_files() {
    let (app, td, id) = fixture(WorkspaceRole::Editor).await;
    std::fs::write(td.path().join("id_rsa"), b"-----BEGIN KEY-----").unwrap();
    std::fs::write(td.path().join("deploy.pem"), b"pem").unwrap();
    std::fs::write(td.path().join("logo.png"), b"png").unwrap();
    for (path, want) in [
        ("id_rsa", StatusCode::FORBIDDEN),
        ("deploy.pem", StatusCode::FORBIDDEN),
        ("logo.png", StatusCode::OK),
    ] {
        let (status, body) = send(
            &app,
            Method::GET,
            format!("/workspaces/{WS}/vault/vaults/{id}/asset?path={path}"),
            None,
        )
        .await;
        assert_eq!(status, want, "{path}: {body}");
    }
}

#[tokio::test]
async fn asset_route_hardens_active_content_headers() {
    use axum::http::header;
    use tower::ServiceExt;

    let (app, td, id) = fixture(WorkspaceRole::Viewer).await;
    std::fs::write(td.path().join("ok.png"), b"\x89PNG").unwrap();
    std::fs::write(td.path().join("doc.pdf"), b"%PDF-1.4").unwrap();
    std::fs::write(td.path().join("evil.html"), b"<script>alert(1)</script>").unwrap();
    std::fs::write(
        td.path().join("evil.svg"),
        b"<svg onload=alert(1) xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .unwrap();
    std::fs::write(td.path().join("evil.js"), b"alert(1)").unwrap();

    for (path, expect_sandbox) in [
        ("ok.png", false),
        ("doc.pdf", false),
        ("evil.html", true),
        ("evil.svg", true),
        ("evil.js", true),
    ] {
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!(
                "/workspaces/{WS}/vault/vaults/{id}/asset?path={path}"
            ))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
        assert_eq!(
            resp.headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff"),
            "{path}"
        );
        if expect_sandbox {
            assert_eq!(
                resp.headers()
                    .get(header::CONTENT_SECURITY_POLICY)
                    .and_then(|v| v.to_str().ok()),
                Some("sandbox; default-src 'none'"),
                "{path}"
            );
            assert_eq!(
                resp.headers()
                    .get(header::CONTENT_DISPOSITION)
                    .and_then(|v| v.to_str().ok()),
                Some("attachment"),
                "{path}"
            );
        } else {
            assert!(
                resp.headers()
                    .get(header::CONTENT_SECURITY_POLICY)
                    .is_none(),
                "{path}"
            );
            assert!(
                resp.headers().get(header::CONTENT_DISPOSITION).is_none(),
                "{path}"
            );
        }
    }
}

#[tokio::test]
async fn create_vault_refuses_home_when_root_authority_withheld() {
    use otto_core::auth::{with_request_credential, RequestCredential};

    let pool = otto_state::db::test_pool().await;
    let vault = Arc::new(VaultEngine::new(pool));
    let ctx = TestCtx {
        vault,
        roles: Arc::new(FixedRoles(WorkspaceRole::Admin)),
    };
    let mut root_user = user();
    root_user.is_root = true;
    let app = otto_vault::router(Arc::new(ctx)).layer(Extension(AuthUser(root_user)));

    let home = dirs::home_dir().expect("home dir");
    let cred = RequestCredential {
        agent: true,
        root_withheld: true,
    };
    for target in [home.clone(), home.join(".ssh")] {
        let (status, body) = with_request_credential(
            cred,
            send(
                &app,
                Method::POST,
                format!("/workspaces/{WS}/vault/vaults"),
                Some(json!({ "name": "Denied", "root_path": target })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{target:?}: {body}");
    }
}

#[tokio::test]
async fn p4_http_impact_bulk_conflicts_and_permission_checked_knowledge_search() {
    use otto_core::domain::{Capability, Feature};

    let pool = otto_state::db::test_pool().await;
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR IGNORE INTO workspaces (id, name, root_path, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(WS)
    .bind("HTTP WS")
    .bind("/tmp")
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO users (id, username, display_name, password_hash, is_root, disabled, created_at) \
         VALUES (?, ?, ?, '', 0, 0, ?)",
    )
    .bind("user-http")
    .bind("http")
    .bind("HTTP Test")
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    // Grant Product: View ONLY (no Design grant) to verify fail-closed source RBAC!
    otto_state::GrantsRepo::new(pool.clone())
        .set_grants("user-http", &[(Feature::Product, Capability::View)])
        .await
        .unwrap();

    let vault = Arc::new(VaultEngine::new(pool.clone()));
    let td = tempfile::tempdir().unwrap();
    let initial = "---\n\
type: Reference\n\
title: Checkout API\n\
status: superseded\n\
superseded_by: otto://design/art-checkout-v2@approved\n\
sources:\n\
  - resource: crates/otto-server/src/routes/checkout.rs\n\
    section: Response\n\
verified:\n\
  - by: human:alice\n\
    at: 2026-04-01T10:00:00Z\n\
    scope: Examples\n\
---\n\n\
## Response\n\
Returns `order_id` and `total_cents`.\n\n\
## Examples\n\
```json\n{\"ok\": true}\n```\n";
    std::fs::write(td.path().join("checkout.md"), initial).unwrap();

    // Seed a restricted Design decision that must NOT leak to a Product-only user.
    sqlx::query(
        "INSERT INTO design_artifacts \
         (id, workspace_id, studio, format, mime, title, status, approved_version_id, \
          meta_json, created_by, created_at, updated_at) \
         VALUES ('art-checkout-v2', ?, 'frames', 'html', 'text/html', \
                 'RESTRICTED_DESIGN_CHECKOUT_V2', 'approved', 'v2', \
                 '{\"summary\":\"RESTRICTED_DESIGN_SNIPPET\"}', 'user-admin', ?, ?)",
    )
    .bind(WS)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let rec = vault
        .register(
            WS,
            "HTTP Vault",
            Some(td.path().to_string_lossy().into_owned()),
            true,
        )
        .await
        .unwrap();
    vault.scan(rec.id).await.unwrap();
    let base_hash = vault
        .note(WS, rec.id, "checkout.md")
        .await
        .unwrap()
        .meta
        .hash;

    let ctx = TestCtx {
        vault: vault.clone(),
        roles: Arc::new(FixedRoles(WorkspaceRole::Editor)),
    };
    let app = otto_vault::router(Arc::new(ctx)).layer(Extension(AuthUser(user())));

    // 1. OT-31.01: POST .../okf/impact
    let (status, impact) = send(
        &app,
        Method::POST,
        format!("/workspaces/{WS}/vault/vaults/{}/okf/impact", rec.id),
        Some(json!({
            "changed_paths": ["crates/otto-server/src/routes/checkout.rs"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{impact}");
    assert_eq!(impact["impacted_docs"][0]["path"], "checkout.md");
    assert_eq!(
        impact["impacted_docs"][0]["affected_claims"][0]["heading"],
        "Response"
    );
    assert_eq!(
        impact["impacted_docs"][0]["unaffected_verified_sections"][0],
        "Examples"
    );

    // 2. OT-31.02: external edit overlaps agent update -> conflict queued via bulk-write
    let external_edit = initial.replace(
        "Returns `order_id` and `total_cents`.",
        "Returns `order_id`, `total_cents`, and human caveat.",
    );
    std::fs::write(td.path().join("checkout.md"), &external_edit).unwrap();
    let agent_edit = initial.replace(
        "Returns `order_id` and `total_cents`.",
        "Returns `order_id`, `total_cents`, and `tax_cents`.",
    );
    let (status, bulk) = send(
        &app,
        Method::POST,
        format!("/workspaces/{WS}/vault/vaults/{}/bulk-write", rec.id),
        Some(json!({
            "writes": [{
                "path": "checkout.md",
                "content": agent_edit,
                "base_hash": base_hash,
                "base_content": initial,
                "author": "docs-agent"
            }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{bulk}");
    assert_eq!(bulk["conflicts"], 1);
    let conflict_id = bulk["outcomes"][0]["conflict_id"].as_str().unwrap();

    let (status, queued) = send(
        &app,
        Method::GET,
        format!("/workspaces/{WS}/vault/vaults/{}/conflicts", rec.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{queued}");
    assert_eq!(queued[0]["id"], conflict_id);

    // 3. OT-31.26: POST .../knowledge/search enforces Product-only RBAC (Design restricted)
    let (status, kresp) = send(
        &app,
        Method::POST,
        format!("/workspaces/{WS}/vault/knowledge/search"),
        Some(json!({ "query": "checkout" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{kresp}");
    assert_eq!(kresp["restricted_sources"], json!(["design"]));
    let raw_json = serde_json::to_string(&kresp).unwrap();
    assert!(!raw_json.contains("RESTRICTED_DESIGN_CHECKOUT_V2"));
    assert!(!raw_json.contains("RESTRICTED_DESIGN_SNIPPET"));
}
