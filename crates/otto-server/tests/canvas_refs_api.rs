//! Integration tests for session ↔ Canvas scene references (Task B):
//!   GET    /api/v1/sessions/{sid}/canvas-refs
//!   POST   /api/v1/sessions/{sid}/canvas-refs
//!   DELETE /api/v1/sessions/{sid}/canvas-refs/{scene_id}
//!
//! Uses the same "real minimal ServerCtx" harness as `activity_isolation.rs`:
//! a real `SessionManager` (backed by an in-memory sqlite pool, sessions
//! inserted directly via `SessionsRepo` rather than spawned — no PTY needed)
//! plus stub `SecretStore`/`Spawner` for the handlers this test never touches.
//! `tower::ServiceExt::oneshot` drives requests through the real handlers with
//! the `AuthUser` extension injected exactly as the production auth
//! middleware does.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use otto_core::auth::AuthUser;
use otto_core::domain::User;
use otto_core::Id;
use otto_server::ServerCtx;
use otto_state::{CanvasRepo, DbPool, NewScene, NewSession, SessionsRepo};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tower::ServiceExt; // for `oneshot`

// ---------------------------------------------------------------------------
// Database pool + fixtures
// ---------------------------------------------------------------------------

async fn mem_pool() -> DbPool {
    let opts = SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("connect in-memory sqlite");
    otto_state::migrator()
        .run(&pool)
        .await
        .expect("run migrations");
    pool.into()
}

fn user(id: &str, is_root: bool) -> User {
    User {
        id: id.into(),
        username: id.into(),
        display_name: id.into(),
        is_root,
        disabled: false,
        created_at: Utc::now(),
    }
}

async fn seed_user(pool: &DbPool, id: &str, is_root: bool) {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, 'x', ?, ?, ?)",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .bind(is_root as i64)
    .bind(&now)
    .execute(pool)
    .await
    .expect("seed user");
}

async fn seed_workspace(pool: &DbPool, ws_id: &str) {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES (?, 'ws', '/tmp', '{}', 0, ?)",
    )
    .bind(ws_id)
    .bind(&now)
    .execute(pool)
    .await
    .expect("seed workspace");
}

async fn set_member(pool: &DbPool, ws_id: &str, user_id: &str, role: &str) {
    sqlx::query("INSERT INTO workspace_members (workspace_id, user_id, role) VALUES (?, ?, ?)")
        .bind(ws_id)
        .bind(user_id)
        .bind(role)
        .execute(pool)
        .await
        .expect("set member");
}

/// Insert a session row owned by `created_by` and return its id.
async fn insert_session(repo: &SessionsRepo, ws: &str, created_by: &str) -> Id {
    let s = repo
        .create(NewSession {
            workspace_id: ws.into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "shell".into(),
            title: "t".into(),
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: created_by.into(),
            meta: serde_json::Value::Null,
        })
        .await
        .expect("insert session");
    s.id
}

/// Create a canvas scene in the given workspace and return its id.
async fn insert_scene(repo: &CanvasRepo, ws: &str, created_by: &str, title: &str) -> Id {
    let scene = repo
        .create(NewScene {
            workspace_id: ws.into(),
            story_id: None,
            title: title.into(),
            doc_json: r#"{"schema":1,"nodes":[],"edges":[],"slides":[]}"#.into(),
            provider: "claude".into(),
            section: None,
            created_by: created_by.into(),
        })
        .await
        .expect("insert scene");
    scene.id
}

// ---------------------------------------------------------------------------
// Minimal ServerCtx construction (mirrors activity_isolation.rs::test_ctx)
// ---------------------------------------------------------------------------

async fn test_ctx(pool: &DbPool) -> ServerCtx {
    ServerCtx::for_tests(pool, "/tmp/otto-test-canvas-refs").await
}

/// Build a minimal router exposing only the canvas-refs endpoints under their
/// production paths.
fn canvas_refs_router(ctx: ServerCtx) -> Router {
    Router::new()
        .merge(otto_server::canvas_refs::canvas_refs_routes())
        .with_state(ctx)
}

async fn get_as(app: &Router, caller: &User, uri: &str) -> (StatusCode, Vec<u8>) {
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(AuthUser(caller.clone()));
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let body = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, body)
}

async fn post_json_as(
    app: &Router,
    caller: &User,
    uri: &str,
    body: serde_json::Value,
) -> StatusCode {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    req.extensions_mut().insert(AuthUser(caller.clone()));
    app.clone().oneshot(req).await.unwrap().status()
}

async fn delete_as(app: &Router, caller: &User, uri: &str) -> StatusCode {
    let mut req = Request::builder()
        .method(Method::DELETE)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(AuthUser(caller.clone()));
    app.clone().oneshot(req).await.unwrap().status()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Full happy-path lifecycle: GET empty → POST → GET has 1 → DELETE → GET empty.
#[tokio::test]
async fn list_add_list_remove_list_roundtrip() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;

    let sessions_repo = SessionsRepo::new(pool.clone());
    let sid = insert_session(&sessions_repo, "ws1", "alice").await;
    let canvas_repo = CanvasRepo::new(pool.clone());
    let scene_id = insert_scene(&canvas_repo, "ws1", "alice", "My Scene").await;

    let ctx = test_ctx(&pool).await;
    let app = canvas_refs_router(ctx);
    let alice = user("alice", false);

    // GET empty.
    let (status, body) = get_as(&app, &alice, &format!("/sessions/{sid}/canvas-refs")).await;
    assert_eq!(status, StatusCode::OK);
    let refs: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
    assert!(refs.is_empty(), "no refs yet");

    // POST attaches the scene.
    let post_status = post_json_as(
        &app,
        &alice,
        &format!("/sessions/{sid}/canvas-refs"),
        serde_json::json!({ "scene_id": scene_id }),
    )
    .await;
    assert_eq!(post_status, StatusCode::NO_CONTENT);

    // GET has 1.
    let (status, body) = get_as(&app, &alice, &format!("/sessions/{sid}/canvas-refs")).await;
    assert_eq!(status, StatusCode::OK);
    let refs: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0]["id"], scene_id.to_string());

    // DELETE detaches it.
    let del_status = delete_as(
        &app,
        &alice,
        &format!("/sessions/{sid}/canvas-refs/{scene_id}"),
    )
    .await;
    assert_eq!(del_status, StatusCode::NO_CONTENT);

    // GET empty again.
    let (status, body) = get_as(&app, &alice, &format!("/sessions/{sid}/canvas-refs")).await;
    assert_eq!(status, StatusCode::OK);
    let refs: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
    assert!(refs.is_empty(), "detached");
}

/// A scene from a DIFFERENT workspace cannot be attached to this session.
#[tokio::test]
async fn cross_workspace_attach_is_rejected() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    seed_workspace(&pool, "ws2").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    set_member(&pool, "ws2", "alice", "editor").await;

    let sessions_repo = SessionsRepo::new(pool.clone());
    let sid = insert_session(&sessions_repo, "ws1", "alice").await; // session in ws1
    let canvas_repo = CanvasRepo::new(pool.clone());
    let other_scene_id = insert_scene(&canvas_repo, "ws2", "alice", "Other WS Scene").await; // scene in ws2

    let ctx = test_ctx(&pool).await;
    let app = canvas_refs_router(ctx);
    let alice = user("alice", false);

    let post_status = post_json_as(
        &app,
        &alice,
        &format!("/sessions/{sid}/canvas-refs"),
        serde_json::json!({ "scene_id": other_scene_id }),
    )
    .await;
    assert_eq!(
        post_status,
        StatusCode::NOT_FOUND,
        "attaching a scene from a different workspace must be rejected"
    );

    // Confirm nothing was attached.
    let (status, body) = get_as(&app, &alice, &format!("/sessions/{sid}/canvas-refs")).await;
    assert_eq!(status, StatusCode::OK);
    let refs: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
    assert!(refs.is_empty());
}

/// A workspace Viewer can list refs but cannot attach/detach (403).
#[tokio::test]
async fn viewer_can_list_but_not_mutate() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await; // owner (editor)
    seed_user(&pool, "vince", false).await; // viewer
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    set_member(&pool, "ws1", "vince", "viewer").await;

    let sessions_repo = SessionsRepo::new(pool.clone());
    let sid = insert_session(&sessions_repo, "ws1", "alice").await;
    let canvas_repo = CanvasRepo::new(pool.clone());
    let scene_id = insert_scene(&canvas_repo, "ws1", "alice", "Viewer Test Scene").await;

    let ctx = test_ctx(&pool).await;
    let app = canvas_refs_router(ctx);
    let vince = user("vince", false);

    // Viewer can list (200, empty).
    let (status, _body) = get_as(&app, &vince, &format!("/sessions/{sid}/canvas-refs")).await;
    assert_eq!(status, StatusCode::OK, "viewer must be able to list refs");

    // Viewer cannot attach (403).
    let post_status = post_json_as(
        &app,
        &vince,
        &format!("/sessions/{sid}/canvas-refs"),
        serde_json::json!({ "scene_id": scene_id }),
    )
    .await;
    assert_eq!(
        post_status,
        StatusCode::FORBIDDEN,
        "viewer must not be able to attach a scene"
    );

    // Viewer cannot detach (403), even for a ref that doesn't exist yet — the
    // role check runs before the (idempotent) delete.
    let del_status = delete_as(
        &app,
        &vince,
        &format!("/sessions/{sid}/canvas-refs/{scene_id}"),
    )
    .await;
    assert_eq!(
        del_status,
        StatusCode::FORBIDDEN,
        "viewer must not be able to detach a scene"
    );
}

/// R2: a scene's pasted images live in the content-addressed file store; the
/// editor reads the doc with refs (`?files=ref`), fetches each file once from
/// the immutable `GET /canvas/files/{sha}`, and autosaves refs — while every
/// other caller still gets a self-contained (rehydrated) document. A file is
/// only visible through a workspace the caller can view.
#[tokio::test]
async fn canvas_files_are_served_once_and_scoped_to_the_workspace() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_user(&pool, "bob", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;

    let canvas_repo = CanvasRepo::new(pool.clone());
    let img = format!("data:image/png;base64,{}", "Q".repeat(3 * 1024 * 1024));
    let scene_src = serde_json::json!({
        "type": "excalidraw", "elements": [],
        "files": { "f1": { "id": "f1", "mimeType": "image/png", "dataURL": img } },
    });
    let scene = canvas_repo
        .create(NewScene {
            workspace_id: "ws1".into(),
            story_id: None,
            title: "Img".into(),
            doc_json: serde_json::json!({
                "type": "otto-canvas", "version": 1, "format": "excalidraw",
                "source": scene_src.to_string(),
            })
            .to_string(),
            provider: "claude".into(),
            section: None,
            created_by: "alice".into(),
        })
        .await
        .unwrap();
    let marker = "otto-canvas-file:";
    let at = scene.doc_json.find(marker).expect("stored with a ref");
    let sha = scene.doc_json[at + marker.len()..at + marker.len() + 64].to_string();

    let app: Router = otto_canvas::router(std::sync::Arc::new(test_ctx(&pool).await));
    let alice = user("alice", false);

    // The editor's read: refs only — small.
    let (st, body) = get_as(
        &app,
        &alice,
        &format!("/canvas/scenes/{}?files=ref", scene.id),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.len() < 10_000, "ref read is {} B", body.len());
    // Everyone else's read: self-contained.
    let (st, body) = get_as(&app, &alice, &format!("/canvas/scenes/{}", scene.id)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.len() > 3 * 1024 * 1024);

    // The file itself, immutable + revalidates to 304.
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(format!("/canvas/files/{sha}"))
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(AuthUser(alice.clone()));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cc = resp.headers()["cache-control"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(cc.contains("immutable"), "{cc}");
    let etag = resp.headers()["etag"].to_str().unwrap().to_string();
    let data = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(data.as_ref(), img.as_bytes());
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(format!("/canvas/files/{sha}"))
        .header("if-none-match", etag)
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(AuthUser(alice.clone()));
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::NOT_MODIFIED
    );

    // A non-member can't read it (nor learn it exists); a bad id is a 400.
    let (st, _) = get_as(&app, &user("bob", false), &format!("/canvas/files/{sha}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = get_as(&app, &alice, "/canvas/files/not-a-sha").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // An autosave that sends the ref back is tiny and keeps the image.
    let ref_doc = serde_json::json!({
        "type": "otto-canvas", "version": 1, "format": "excalidraw",
        "source": serde_json::json!({
            "type": "excalidraw", "elements": [{"id": "e1"}],
            "files": { "f1": { "id": "f1", "mimeType": "image/png",
                               "dataURL": format!("{marker}{sha}") } },
        }).to_string(),
    });
    let body = serde_json::to_vec(&serde_json::json!({ "doc": ref_doc })).unwrap();
    assert!(body.len() < 200 * 1024, "autosave PUT is {} B", body.len());
    let mut req = Request::builder()
        .method(Method::PUT)
        .uri(format!("/canvas/scenes/{}?summary=true", scene.id))
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    req.extensions_mut().insert(AuthUser(alice.clone()));
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::OK
    );
    let (st, body) = get_as(&app, &alice, &format!("/canvas/scenes/{}", scene.id)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        String::from_utf8_lossy(&body).contains("QQQQQQQQ"),
        "image still rehydrates"
    );
}

/// architecture-5-02: a canvas Ask AI turn resumes the scene's session only
/// for its owner. The scene names another user's session → 403 before any
/// agent runs (the check now lives in the shared turn runner, not a host
/// forwarder).
#[tokio::test]
async fn canvas_assist_refuses_to_resume_another_users_session() {
    let pool = mem_pool().await;
    seed_user(&pool, "carol", false).await;
    seed_user(&pool, "bob", false).await;
    seed_workspace(&pool, "ws-assist").await;
    set_member(&pool, "ws-assist", "carol", "editor").await;
    set_member(&pool, "ws-assist", "bob", "editor").await;
    let bobs = insert_session(&SessionsRepo::new(pool.clone()), "ws-assist", "bob").await;
    let canvas = CanvasRepo::new(pool.clone());
    let scene = canvas
        .create(NewScene {
            workspace_id: "ws-assist".into(),
            story_id: None,
            title: "Shared board".into(),
            doc_json: r#"{"format":"mermaid","source":"flowchart TD\n"}"#.into(),
            // A provider with no trust side effects on the developer's home.
            provider: "shell".into(),
            section: None,
            created_by: "carol".into(),
        })
        .await
        .expect("insert scene");
    canvas
        .set_session(&scene.id, &bobs)
        .await
        .expect("bind session");
    let app = Router::new()
        .route(
            "/api/v1/canvas/scenes/{id}/assist",
            axum::routing::post(otto_canvas::assist::assist_scene),
        )
        .with_state(std::sync::Arc::new(test_ctx(&pool).await)
            as std::sync::Arc<dyn otto_canvas::CanvasAssistCtx>);
    let status = post_json_as(
        &app,
        &user("carol", false),
        &format!("/api/v1/canvas/scenes/{}/assist", scene.id),
        serde_json::json!({ "prompt": "add a cache" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The refused turn left the scene bound to nothing new.
    let after = canvas.get(&scene.id).await.unwrap().unwrap();
    assert_eq!(after.session_id.as_ref(), Some(&bobs));
}
