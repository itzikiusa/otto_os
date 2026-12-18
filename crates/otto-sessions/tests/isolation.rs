//! Per-session ownership isolation tests (Task 3.2, leaks #L1–#L7; Task 3.3,
//! leaks #L8–#L9).
//!
//! These drive the **real** sessions REST router (`api_router`) and the
//! terminal WebSocket router (`ws_router`) end-to-end via tower's `oneshot`,
//! with the `AuthUser` extension injected exactly as the production
//! `auth_middleware` does. No PTYs are spawned: sessions are inserted straight
//! into the migrated SQLite store (the manager's `get`/`list*` read from that
//! store), except the focused `resume_` lifecycle cases at the end, which use
//! disposable `/bin/cat` PTYs and explicitly remove them after inspection.
//!
//! The security property under test (Task 3.2): a workspace **editor** who is
//! *not* the session owner must get **403** on get/patch/delete/restart/
//! archive/unarchive of another user's session, and must not see that session
//! in the list — while the owner, a workspace **admin**, and **root** retain
//! full access.
//!
//! Task 3.3 additions:
//! - #L9: terminal attach (`GET /ws/term/{id}`) is now owner-only; a
//!   workspace editor who is not the owner gets 403 before the WS upgrade.
//! - #L8: `POST /app/kill-sessions` requires root; non-root gets 403.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::Utc;
use otto_core::auth::{AuthUser, RoleChecker};
use otto_core::domain::WorkspaceRole;
use otto_core::domain::{Session, SessionKind, User};
use otto_core::Id;
use otto_rbac::{tokens::AuthRepo, RbacAuthenticator, RbacRoleChecker};
use otto_sessions::{api_router, ws_router, ProviderRegistry, SessionManager, SessionsCtx};
use otto_state::{DbPool, SessionsRepo, WorkspacesRepo};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio::sync::broadcast;
use tower::ServiceExt; // for `oneshot`

// ---------------------------------------------------------------------------
// Test context implementing SessionsCtx
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Ctx {
    manager: Arc<SessionManager>,
    roles: Arc<dyn RoleChecker>,
    workspaces: WorkspacesRepo,
}

impl SessionsCtx for Ctx {
    fn check_resource<'a>(
        &'a self,
        _user: &'a User,
        session: &'a Session,
    ) -> otto_core::auth::BoxFuture<'a, otto_core::Result<()>> {
        Box::pin(async move {
            if session
                .meta
                .get("resource_denied")
                .and_then(|v| v.as_bool())
                == Some(true)
            {
                Err(otto_core::Error::Forbidden("resource revoked".into()))
            } else {
                Ok(())
            }
        })
    }
    fn manager(&self) -> &Arc<SessionManager> {
        &self.manager
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn workspaces(&self) -> &WorkspacesRepo {
        &self.workspaces
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

async fn mem_pool() -> DbPool {
    let opts = SqliteConnectOptions::new()
        .in_memory(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1) // one shared in-memory connection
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
    sqlx::query(
        "INSERT OR REPLACE INTO workspace_members (workspace_id, user_id, role) VALUES (?, ?, ?)",
    )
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
        .create(otto_state::NewSession {
            workspace_id: ws.into(),
            kind: SessionKind::Agent,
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

/// Build the router + context over a freshly seeded pool.
async fn app(pool: &DbPool) -> Router {
    let repo = SessionsRepo::new(pool.clone());
    let (events, _rx) = broadcast::channel(64);
    let providers = ProviderRegistry::new(None);
    let manager = Arc::new(SessionManager::new(repo, events, providers));
    let ctx = Ctx {
        manager,
        roles: Arc::new(RbacRoleChecker::new(pool.clone())),
        workspaces: WorkspacesRepo::new(pool.clone()),
    };
    api_router(Arc::new(ctx))
}

/// Issue a request as `caller` (AuthUser injected like the auth middleware) and
/// return the response status.
async fn status_as(app: &Router, caller: &User, method: Method, uri: &str) -> StatusCode {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    req.extensions_mut().insert(AuthUser(caller.clone()));
    app.clone().oneshot(req).await.unwrap().status()
}

/// The per-session control endpoints we gate (method, suffix path).
fn control_routes(id: &str) -> Vec<(Method, String)> {
    vec![
        (Method::GET, format!("/sessions/{id}")),
        (Method::PATCH, format!("/sessions/{id}")),
        (Method::DELETE, format!("/sessions/{id}")),
        (Method::POST, format!("/sessions/{id}/restart")),
        (Method::POST, format!("/sessions/{id}/archive")),
        (Method::POST, format!("/sessions/{id}/unarchive")),
    ]
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// #L2–#L7: a non-owner workspace **editor** is forbidden on every per-session
/// operation against another user's session.
#[tokio::test]
async fn non_owner_editor_forbidden_on_all_controls() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_user(&pool, "bob", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    set_member(&pool, "ws1", "bob", "editor").await;

    let repo = SessionsRepo::new(pool.clone());
    let sid = insert_session(&repo, "ws1", "alice").await; // alice owns it
    let app = app(&pool).await;
    let bob = user("bob", false);

    for (method, uri) in control_routes(&sid) {
        let status = status_as(&app, &bob, method.clone(), &uri).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "bob (editor, non-owner) must get 403 on {method} {uri}, got {status}"
        );
    }
}

/// The **owner** (holding at least `editor`) can act on their own session (not 403).
#[tokio::test]
async fn owner_can_control_own_session() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;

    let repo = SessionsRepo::new(pool.clone());
    let sid = insert_session(&repo, "ws1", "alice").await;
    let app = app(&pool).await;
    let alice = user("alice", false);

    // GET/PATCH/archive/unarchive should not be 403 for the owner. (restart and
    // delete touch the live PTY layer, which isn't spun up here; we assert the
    // ownership gate lets the owner through on the read/metadata ops.)
    for (method, uri) in [
        (Method::GET, format!("/sessions/{sid}")),
        (Method::PATCH, format!("/sessions/{sid}")),
        (Method::POST, format!("/sessions/{sid}/archive")),
        (Method::POST, format!("/sessions/{sid}/unarchive")),
    ] {
        let status = status_as(&app, &alice, method.clone(), &uri).await;
        assert_ne!(
            status,
            StatusCode::FORBIDDEN,
            "owner alice must not be forbidden on {method} {uri}"
        );
    }

    // Demoting the owner to `viewer` preserves read-only access (GET) while
    // blocking mutating routes (PATCH/archive/unarchive).
    set_member(&pool, "ws1", "alice", "viewer").await;
    assert_ne!(
        status_as(&app, &alice, Method::GET, &format!("/sessions/{sid}")).await,
        StatusCode::FORBIDDEN,
        "viewer-owner alice retains read access"
    );
    for (method, uri) in [
        (Method::PATCH, format!("/sessions/{sid}")),
        (Method::POST, format!("/sessions/{sid}/archive")),
        (Method::POST, format!("/sessions/{sid}/unarchive")),
    ] {
        let status = status_as(&app, &alice, method.clone(), &uri).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "demoted viewer-owner alice must get 403 on {method} {uri}"
        );
    }
}

/// A workspace **admin** (non-owner) and **root** retain full control.
#[tokio::test]
async fn admin_and_root_can_control_any_session() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_user(&pool, "carol", false).await; // workspace admin
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    set_member(&pool, "ws1", "carol", "admin").await;

    let repo = SessionsRepo::new(pool.clone());
    let sid = insert_session(&repo, "ws1", "alice").await; // alice owns it
    let app = app(&pool).await;

    for caller in [user("carol", false), user("root", true)] {
        let status = status_as(&app, &caller, Method::GET, &format!("/sessions/{sid}")).await;
        // (assert messages deliberately omit the caller identity — usernames
        // are credential-like and must not end up in test logs)
        assert_eq!(
            status,
            StatusCode::OK,
            "admin/root caller must read alice's session, got {status}"
        );
        let status = status_as(
            &app,
            &caller,
            Method::POST,
            &format!("/sessions/{sid}/archive"),
        )
        .await;
        assert_ne!(
            status,
            StatusCode::FORBIDDEN,
            "admin/root caller must control alice's session"
        );
    }
}

/// #L1: the session list is owner-scoped for a non-admin caller (B does not see
/// A's sessions), while admin/root see everyone's.
#[tokio::test]
async fn list_is_owner_scoped_for_non_admin() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_user(&pool, "bob", false).await;
    seed_user(&pool, "carol", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    set_member(&pool, "ws1", "bob", "editor").await;
    set_member(&pool, "ws1", "carol", "admin").await;

    let repo = SessionsRepo::new(pool.clone());
    let a1 = insert_session(&repo, "ws1", "alice").await;
    let b1 = insert_session(&repo, "ws1", "bob").await;
    let app = app(&pool).await;

    // bob (editor, non-admin) sees only his own.
    let bob_list = list_sessions(&app, &user("bob", false), "ws1").await;
    let bob_ids: Vec<&str> = bob_list.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        bob_ids,
        vec![b1.as_str()],
        "bob must see only his own session"
    );
    assert!(!bob_ids.contains(&a1.as_str()), "bob must not see alice's");

    // carol (workspace admin) and root see both.
    for caller in [user("carol", false), user("root", true)] {
        let list = list_sessions(&app, &caller, "ws1").await;
        assert_eq!(list.len(), 2, "admin/root caller must see all sessions");
    }
}

/// `GET /sessions` (#17b): one call answers every workspace the caller belongs
/// to, owner-scoped per workspace exactly like #17, live rows only by default,
/// and never a workspace the caller is not a member of.
#[tokio::test]
async fn cross_workspace_list_is_owner_scoped_per_workspace() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_user(&pool, "bob", false).await;
    seed_workspace(&pool, "ws1").await;
    seed_workspace(&pool, "ws2").await;
    seed_workspace(&pool, "ws3").await;
    set_member(&pool, "ws1", "alice", "editor").await; // own rows only
    set_member(&pool, "ws1", "bob", "editor").await;
    set_member(&pool, "ws2", "alice", "admin").await; // every row
    set_member(&pool, "ws2", "bob", "editor").await;
    set_member(&pool, "ws3", "bob", "editor").await; // alice is not a member

    let repo = SessionsRepo::new(pool.clone());
    let a1 = insert_session(&repo, "ws1", "alice").await;
    let _b1 = insert_session(&repo, "ws1", "bob").await;
    let a2 = insert_session(&repo, "ws2", "alice").await;
    let b2 = insert_session(&repo, "ws2", "bob").await;
    let _b3 = insert_session(&repo, "ws3", "bob").await;
    let archived = insert_session(&repo, "ws2", "alice").await;
    repo.set_archived(&archived, true).await.unwrap();
    let app = app(&pool).await;

    let get = |uri: &'static str, caller: User| {
        let app = app.clone();
        async move {
            let mut req = Request::builder()
                .method(Method::GET)
                .uri(uri)
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(AuthUser(caller));
            let resp = app.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = http_body_util::BodyExt::collect(resp.into_body())
                .await
                .unwrap()
                .to_bytes();
            let rows: Vec<Session> = serde_json::from_slice(&body).unwrap();
            let mut ids: Vec<String> = rows.into_iter().map(|s| s.id).collect();
            ids.sort();
            ids
        }
    };
    let mut want = vec![a1.clone(), a2.clone(), b2.clone()];
    want.sort();
    assert_eq!(
        get("/sessions", user("alice", false)).await,
        want,
        "live rows, owner-scoped per workspace"
    );
    assert_eq!(
        get("/sessions?archived=true", user("alice", false)).await,
        vec![archived.clone()]
    );
    assert_eq!(
        get("/sessions?status=exited", user("alice", false)).await,
        Vec::<String>::new()
    );
    // Root sees every live row in every workspace.
    assert_eq!(get("/sessions", user("root", true)).await.len(), 5);
}

/// GET the workspace session list as `caller`, returning the deserialized rows.
async fn list_sessions(app: &Router, caller: &User, ws: &str) -> Vec<Session> {
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(format!("/workspaces/{ws}/sessions"))
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(AuthUser(caller.clone()));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "list must be 200");
    let body = http_body_util::BodyExt::collect(resp.into_body())
        .await
        .unwrap()
        .to_bytes();
    serde_json::from_slice(&body).expect("decode session list")
}

// ---------------------------------------------------------------------------
// Task 3.3 helpers
// ---------------------------------------------------------------------------

/// Build the WS router (carries its own token authenticator) over the same
/// pool, sharing the manager+roles+workspaces with the HTTP app.
async fn ws_app(pool: &DbPool) -> Router {
    let repo = SessionsRepo::new(pool.clone());
    let (events, _rx) = broadcast::channel(64);
    let providers = ProviderRegistry::new(None);
    let manager = Arc::new(SessionManager::new(repo, events, providers));
    let ctx = Ctx {
        manager,
        roles: Arc::new(RbacRoleChecker::new(pool.clone())),
        workspaces: WorkspacesRepo::new(pool.clone()),
    };
    let auth = Arc::new(RbacAuthenticator::new(pool.clone()));
    ws_router(auth, Arc::new(ctx))
}

/// Issue a real bearer token for `user_id` via `AuthRepo` so the WS handler
/// can validate it via `RbacAuthenticator::authenticate`.
async fn mint_token(pool: &DbPool, user_id: &str) -> String {
    let repo = AuthRepo::new(pool.clone());
    repo.issue(&user_id.into()).await.expect("issue token")
}

/// Mint a real **share-link** (`kind='share'`) token scoped to `session_id` at
/// `role`, owned by `owner`. `authenticate` will attach the corresponding
/// `SessionScope`, exercising the scoped-attach branch of `ws_auth_gate`.
async fn mint_share(pool: &DbPool, owner: &str, session_id: &Id, role: WorkspaceRole) -> String {
    let repo = AuthRepo::new(pool.clone());
    let (raw, _info) = repo
        .issue_share_token(&owner.into(), session_id, role, 3600, None)
        .await
        .expect("issue share token");
    raw
}

/// Send a bare GET (no WS upgrade headers) to the terminal endpoint with the
/// given raw token in the `otto-bearer` subprotocol header (the only place it
/// is accepted — S11-312) and return the status code. When the
/// auth/owner gate fires the handler returns 403 *before* the upgrade, so this
/// lets us distinguish "forbidden" from "auth passed, upgrade rejected".
async fn term_ws_status(app: &Router, session_id: &Id, token: &str) -> StatusCode {
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("/ws/term/{session_id}"))
        .header("sec-websocket-protocol", format!("otto-bearer, {token}"))
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(req).await.unwrap().status()
}

// ---------------------------------------------------------------------------
// Task 3.3 tests — #L9 terminal attach
// ---------------------------------------------------------------------------

/// #L9: a workspace **editor** who is NOT the session owner must get 403 on
/// `GET /ws/term/{id}` before the WebSocket upgrade.
#[tokio::test]
async fn non_owner_editor_cannot_attach_terminal() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_user(&pool, "bob", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    set_member(&pool, "ws1", "bob", "editor").await;

    let repo = SessionsRepo::new(pool.clone());
    let sid = insert_session(&repo, "ws1", "alice").await; // alice owns it
    let app = ws_app(&pool).await;

    // Bob (editor, non-owner) must be rejected before the WS upgrade.
    let bob_token = mint_token(&pool, "bob").await;
    let status = term_ws_status(&app, &sid, &bob_token).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "bob (editor, non-owner) must get 403 on terminal attach, got {status}"
    );
}

/// #L9 complement: the **owner** and a workspace **admin** must pass the
/// attach gate (not get 403); root too. The request will fail the WS upgrade
/// (no Upgrade header) but that's 426 / 400, not 403.
#[tokio::test]
async fn owner_and_admin_can_attach_terminal() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_user(&pool, "carol", false).await;
    // "root_usr" is seeded as root (is_root = true)
    seed_user(&pool, "root_usr", true).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    set_member(&pool, "ws1", "carol", "admin").await;

    let repo = SessionsRepo::new(pool.clone());
    let sid = insert_session(&repo, "ws1", "alice").await; // alice owns it
    let app = ws_app(&pool).await;

    for (label, uid) in [
        ("owner alice", "alice"),
        ("ws-admin carol", "carol"),
        ("root", "root_usr"),
    ] {
        let token = mint_token(&pool, uid).await;
        let status = term_ws_status(&app, &sid, &token).await;
        assert_ne!(
            status,
            StatusCode::FORBIDDEN,
            "{label} must not be forbidden on terminal attach, got {status}"
        );
    }
}

// ---------------------------------------------------------------------------
// Task 3.3 tests — #L8 kill-all root gate
// ---------------------------------------------------------------------------

/// #L8: a non-root authenticated user must get 403 on `POST /app/kill-sessions`.
#[tokio::test]
async fn non_root_cannot_kill_all_sessions() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "admin").await; // give her the highest non-root role

    let app = app(&pool).await;
    let alice = user("alice", false);
    let status = status_as(&app, &alice, Method::POST, "/app/kill-sessions").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "non-root must get 403 on kill-all, got {status}"
    );
}

/// #L8 complement: root must be able to call `POST /app/kill-sessions` (not 403).
#[tokio::test]
async fn root_can_kill_all_sessions() {
    let pool = mem_pool().await;
    seed_user(&pool, "root_usr", true).await;

    let app = app(&pool).await;
    let root = user("root_usr", true);
    let status = status_as(&app, &root, Method::POST, "/app/kill-sessions").await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "root must not be forbidden on kill-all, got {status}"
    );
}

// ---------------------------------------------------------------------------
// Mobile plan Task 1.6 — share-token scope enforcement on /ws/term
// ---------------------------------------------------------------------------

/// A **viewer share** scoped to S1 may attach to `/ws/term/S1` (passes the gate,
/// not 403) but is REFUSED on `/ws/term/S2` with a pre-upgrade 403 — even though
/// the same owner created S2. The scope pins the token to exactly one session.
#[tokio::test]
async fn viewer_share_attaches_only_to_its_session() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;

    let repo = SessionsRepo::new(pool.clone());
    let s1 = insert_session(&repo, "ws1", "alice").await; // alice owns both
    let s2 = insert_session(&repo, "ws1", "alice").await;
    let app = ws_app(&pool).await;

    // viewer share for S1 → may attach to S1 (the WS upgrade then fails on the
    // missing Upgrade header → 400/426, never 403 from the auth gate).
    let share = mint_share(&pool, "alice", &s1, WorkspaceRole::Viewer).await;
    let s1_status = term_ws_status(&app, &s1, &share).await;
    assert_ne!(
        s1_status,
        StatusCode::FORBIDDEN,
        "viewer share must pass the scope gate on its own session, got {s1_status}"
    );

    // same share token → REFUSED on S2 (a share for S1 must never attach to S2).
    let s2_status = term_ws_status(&app, &s2, &share).await;
    assert_eq!(
        s2_status,
        StatusCode::FORBIDDEN,
        "a share scoped to S1 must get 403 on S2, got {s2_status}"
    );
}

/// An **editor share** scoped to S1 likewise passes the gate on S1 and is bound
/// to that one session (403 on S2). (The read-only vs read-write distinction —
/// `CanInput` — is asserted directly in the in-crate unit test in `ws.rs`, where
/// the extension set by the gate is observable without a real WS upgrade.)
#[tokio::test]
async fn editor_share_attaches_only_to_its_session() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;

    let repo = SessionsRepo::new(pool.clone());
    let s1 = insert_session(&repo, "ws1", "alice").await;
    let s2 = insert_session(&repo, "ws1", "alice").await;
    let app = ws_app(&pool).await;

    let share = mint_share(&pool, "alice", &s1, WorkspaceRole::Editor).await;
    assert_ne!(
        term_ws_status(&app, &s1, &share).await,
        StatusCode::FORBIDDEN,
        "editor share must pass the scope gate on its own session"
    );
    assert_eq!(
        term_ws_status(&app, &s2, &share).await,
        StatusCode::FORBIDDEN,
        "an editor share scoped to S1 must get 403 on S2"
    );
}

/// A scoped share BYPASSES the owner-or-admin gate: it attaches to its pinned
/// session even though the synthetic share principal holds no workspace
/// membership and is not the session's creator. (Here the share is minted by the
/// owner, but the gate path that authorizes the attach is the scope, not
/// ownership — proven by S2 being denied despite the same owner.)
#[tokio::test]
async fn scoped_share_bypasses_owner_gate_on_its_session() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    // alice is only a viewer in the workspace — irrelevant to the scoped path.
    set_member(&pool, "ws1", "alice", "viewer").await;

    let repo = SessionsRepo::new(pool.clone());
    let s1 = insert_session(&repo, "ws1", "alice").await;
    let app = ws_app(&pool).await;

    let share = mint_share(&pool, "alice", &s1, WorkspaceRole::Viewer).await;
    assert_ne!(
        term_ws_status(&app, &s1, &share).await,
        StatusCode::FORBIDDEN,
        "a scoped share must attach to its pinned session via the scope authority"
    );
}

#[tokio::test]
async fn governance_activation_blocks_pending_create_and_restart_before_configuration_lookup() {
    let pool = mem_pool().await;
    seed_user(&pool, "owner", true).await;
    seed_workspace(&pool, "workspace").await;
    let repo = SessionsRepo::new(pool.clone());
    let id = insert_session(&repo, "workspace", "owner").await;
    let (events, _rx) = broadcast::channel(64);
    let manager = SessionManager::new(repo, events, ProviderRegistry::new(None));
    let ws = WorkspacesRepo::new(pool)
        .get(&"workspace".into())
        .await
        .unwrap();
    let owner = "owner".to_string();
    let create = manager.create(
        &ws,
        &owner,
        otto_core::api::CreateSessionReq {
            kind: SessionKind::Agent,
            provider: Some("unknown-test-provider".into()),
            title: None,
            cwd: None,
            connection_id: None,
            meta: None,
            model: None,
        },
        None,
    );
    tokio::pin!(create);
    let restart = manager.restart(&id, None);
    tokio::pin!(restart);
    let exclusive = otto_sessions::mcp::activation_gate().write().await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut create)
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut restart)
            .await
            .is_err()
    );
    // No lookup or launch happened during retirement. Don't poll restart after
    // release: its shell provider could spawn a real process in this test.
    drop(exclusive);
    assert!(
        create.await.is_err(),
        "after activation completes the unknown provider should fail normally"
    );
}

#[tokio::test]
async fn bulk_session_actions_respect_resource_denial() {
    let pool = mem_pool().await;
    seed_user(&pool, "owner", false).await;
    seed_workspace(&pool, "ws").await;
    set_member(&pool, "ws", "owner", "editor").await;
    let repo = SessionsRepo::new(pool.clone());
    let id = insert_session(&repo, "ws", "owner").await;
    repo.merge_meta(&id, &serde_json::json!({"resource_denied":true}))
        .await
        .unwrap();
    let app = app(&pool).await;
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/sessions/bulk")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"action":"archive","ids":[id]}).to_string(),
        ))
        .unwrap();
    req.extensions_mut().insert(AuthUser(user("owner", false)));
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let data = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let outcomes: serde_json::Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(outcomes[0]["ok"], false);
    assert!(!repo.get(&id).await.unwrap().archived);
}

/// Send `body` to `uri` as `caller` carrying an agent session's OWN credential
/// (`managed_session_id = own`), the way the auth middleware resolves it.
async fn agent_status(
    app: &Router,
    caller: &User,
    own: &Id,
    method: Method,
    uri: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    req.extensions_mut().insert(AuthUser(caller.clone()));
    req.extensions_mut().insert(otto_core::auth::AuthContext {
        real_user: caller.clone(),
        effective_user: caller.clone(),
        scope: None,
        mcp_only: false,
        mcp_scope: None,
        mcp_internal: false,
        mcp_session_id: None,
        managed_session_id: Some(own.clone()),
        device_id: None,
    });
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let data = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&data).unwrap_or(serde_json::Value::Null),
    )
}

/// S1-303: an agent session's own token (its owner is root here, so only the
/// agent rule can refuse) controls its own session and the workers it opened
/// — never a sibling — and cannot rewrite its own confinement meta.
#[tokio::test]
async fn agent_token_controls_only_its_own_session_and_workers() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", true).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "admin").await;
    let repo = SessionsRepo::new(pool.clone());
    let me = insert_session(&repo, "ws1", "alice").await;
    let sibling = insert_session(&repo, "ws1", "alice").await;
    let worker = insert_session(&repo, "ws1", "alice").await;
    repo.merge_meta(&worker, &serde_json::json!({ "delegated_by": me }))
        .await
        .unwrap();
    let app = app(&pool).await;
    let alice = user("alice", true);
    let none = serde_json::json!({});

    for (method, uri) in [
        (Method::PATCH, format!("/sessions/{sibling}")),
        (Method::DELETE, format!("/sessions/{sibling}")),
        (Method::POST, format!("/sessions/{sibling}/restart")),
        (Method::POST, format!("/sessions/{sibling}/resume")),
        (Method::POST, format!("/sessions/{sibling}/kill")),
        (Method::POST, format!("/sessions/{sibling}/archive")),
        (Method::POST, format!("/sessions/{sibling}/unarchive")),
    ] {
        let (st, _) = agent_status(&app, &alice, &me, method.clone(), &uri, none.clone()).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "agent token on sibling: {method} {uri}"
        );
    }
    // Bulk skips the sibling rather than failing the batch.
    let (st, body) = agent_status(
        &app,
        &alice,
        &me,
        Method::POST,
        "/sessions/bulk",
        serde_json::json!({"action":"archive","ids":[sibling]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body[0]["ok"], false, "{body}");
    assert!(!repo.get(&sibling).await.unwrap().archived);

    // Its own session and its worker stay controllable.
    for target in [&me, &worker] {
        let (st, _) = agent_status(
            &app,
            &alice,
            &me,
            Method::PATCH,
            &format!("/sessions/{target}"),
            serde_json::json!({"title":"renamed"}),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "agent token on {target}");
    }
    // …but never its own (or a worker's) confinement keys.
    for key in [
        "read_only",
        "project_settings",
        "allow_subagents",
        "personal_agent",
        "account_id",
    ] {
        let (st, _) = agent_status(
            &app,
            &alice,
            &me,
            Method::PATCH,
            &format!("/sessions/{me}"),
            serde_json::json!({"meta": { key: true }}),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "PATCH meta.{key}");
    }
    let meta = repo.get(&me).await.unwrap().meta;
    assert!(meta.get("project_settings").is_none(), "{meta}");
    // A person's credential (no AuthContext agent binding) is unchanged.
    assert_ne!(
        status_as(
            &app,
            &alice,
            Method::POST,
            &format!("/sessions/{sibling}/archive")
        )
        .await,
        StatusCode::FORBIDDEN
    );
}

/// History's resume is an open-if-live operation, not a destructive restart.
#[tokio::test]
async fn resume_preserves_live_pty_and_checks_owner_and_resource() {
    let pool = mem_pool().await;
    for id in ["alice", "bob", "carol"] {
        seed_user(&pool, id, false).await;
    }
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    set_member(&pool, "ws1", "bob", "editor").await;
    set_member(&pool, "ws1", "carol", "admin").await;
    let repo = SessionsRepo::new(pool.clone());
    let (events, _rx) = broadcast::channel(64);
    let manager = Arc::new(SessionManager::new(
        repo.clone(),
        events,
        ProviderRegistry::new(None),
    ));
    let workspaces = WorkspacesRepo::new(pool.clone());
    let workspace = workspaces.get(&"ws1".into()).await.unwrap();
    let session = manager
        .create(
            &workspace,
            &"alice".into(),
            otto_core::api::CreateSessionReq {
                kind: SessionKind::Agent,
                provider: Some("shell".into()),
                title: Some("resume fixture".into()),
                cwd: Some("/tmp".into()),
                connection_id: None,
                model: None,
                meta: None,
            },
            Some(otto_pty::CommandSpec {
                program: "/bin/cat".into(),
                args: vec![],
                cwd: Some("/tmp".into()),
                env: vec![],
            }),
        )
        .await
        .unwrap();
    let original = manager.live_handle(&session.id).unwrap();
    let ctx = Ctx {
        manager: manager.clone(),
        roles: Arc::new(RbacRoleChecker::new(pool.clone())),
        workspaces,
    };
    let app = api_router(Arc::new(ctx));
    let uri = format!("/sessions/{}/resume", session.id);
    // All live statuses are non-destructive, including a stale exited row with
    // an authoritative live handle. Check the same Arc, not a reused PID.
    for state in [
        otto_core::domain::SessionStatus::Working,
        otto_core::domain::SessionStatus::Running,
        otto_core::domain::SessionStatus::Idle,
        otto_core::domain::SessionStatus::Exited,
    ] {
        repo.update_status(&session.id, state).await.unwrap();
        let result = status_as(&app, &user("alice", false), Method::POST, &uri).await;
        if result != StatusCode::OK {
            manager.remove(&session.id).await.unwrap();
            panic!("resume should return 200 for the existing PTY, got {result}");
        }
        assert!(Arc::ptr_eq(
            &original,
            &manager.live_handle(&session.id).unwrap()
        ));
    }
    assert_eq!(
        status_as(&app, &user("bob", false), Method::POST, &uri).await,
        StatusCode::FORBIDDEN
    );
    for caller in [user("carol", false), user("root", true)] {
        assert_eq!(
            status_as(&app, &caller, Method::POST, &uri).await,
            StatusCode::OK
        );
        assert!(Arc::ptr_eq(
            &original,
            &manager.live_handle(&session.id).unwrap()
        ));
    }
    manager
        .update_meta(&session.id, serde_json::json!({"resource_denied":true}))
        .await
        .unwrap();
    assert_eq!(
        status_as(&app, &user("alice", false), Method::POST, &uri).await,
        StatusCode::FORBIDDEN
    );
    assert!(Arc::ptr_eq(
        &original,
        &manager.live_handle(&session.id).unwrap()
    ));
    manager.remove(&session.id).await.unwrap();
}

#[tokio::test]
async fn resume_reports_unsupported_inactive_and_archived_sessions() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    let repo = SessionsRepo::new(pool.clone());
    let session = repo
        .create(otto_state::NewSession {
            workspace_id: "ws1".into(),
            kind: SessionKind::Agent,
            provider: "custom-unresumable".into(),
            title: "inactive fixture".into(),
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "alice".into(),
            meta: serde_json::Value::Null,
        })
        .await
        .unwrap();
    repo.update_status(&session.id, otto_core::domain::SessionStatus::Exited)
        .await
        .unwrap();
    let app = app(&pool).await;
    let uri = format!("/sessions/{}/resume", session.id);
    assert_eq!(
        status_as(&app, &user("alice", false), Method::POST, &uri).await,
        StatusCode::CONFLICT
    );
    repo.set_archived(&session.id, true).await.unwrap();
    assert_eq!(
        status_as(&app, &user("alice", false), Method::POST, &uri).await,
        StatusCode::CONFLICT
    );
    assert!(repo.get(&session.id).await.unwrap().archived);
}

#[tokio::test]
async fn resume_starts_inactive_fixture_and_serializes_concurrent_opens() {
    let pool = mem_pool().await;
    seed_user(&pool, "alice", false).await;
    seed_workspace(&pool, "ws1").await;
    set_member(&pool, "ws1", "alice", "editor").await;
    let repo = SessionsRepo::new(pool.clone());
    let session = repo
        .create(otto_state::NewSession {
            workspace_id: "ws1".into(),
            kind: SessionKind::Agent,
            provider: "resume-fixture".into(),
            title: "inactive resume fixture".into(),
            cwd: "/tmp".into(),
            provider_session_id: Some("recorded-fixture-id".into()),
            connection_id: None,
            created_by: "alice".into(),
            meta: serde_json::Value::Null,
        })
        .await
        .unwrap();
    repo.update_status(&session.id, otto_core::domain::SessionStatus::Exited)
        .await
        .unwrap();
    let providers = ProviderRegistry::new(Some(&serde_json::json!({
        "resume-fixture": {"cmd": "/bin/cat", "args": [], "resume_args": []}
    })));
    let (events, _rx) = broadcast::channel(64);
    let manager = Arc::new(SessionManager::new(repo.clone(), events, providers));
    assert!(!manager.is_live(&session.id));
    let app = api_router(Arc::new(Ctx {
        manager: manager.clone(),
        roles: Arc::new(RbacRoleChecker::new(pool.clone())),
        workspaces: WorkspacesRepo::new(pool.clone()),
    }));
    let uri = format!("/sessions/{}/resume", session.id);
    let owner = user("alice", false);
    let (first, second) = tokio::join!(
        async {
            let status = status_as(&app, &owner, Method::POST, &uri).await;
            (status, manager.live_handle(&session.id))
        },
        async {
            let status = status_as(&app, &owner, Method::POST, &uri).await;
            (status, manager.live_handle(&session.id))
        }
    );
    // Capture results before cleanup so an assertion failure leaves no fixture PTY.
    let handle = manager.live_handle(&session.id);
    let resumed = repo.get(&session.id).await.unwrap();
    let repeated = status_as(&app, &owner, Method::POST, &uri).await;
    let same_handle = handle
        .as_ref()
        .zip(manager.live_handle(&session.id).as_ref())
        .is_some_and(|(one, two)| Arc::ptr_eq(one, two));
    let concurrent_same_handle = first
        .1
        .as_ref()
        .zip(second.1.as_ref())
        .is_some_and(|(one, two)| Arc::ptr_eq(one, two));
    manager.remove(&session.id).await.unwrap();
    assert_eq!(
        (first.0, second.0, repeated),
        (StatusCode::OK, StatusCode::OK, StatusCode::OK)
    );
    assert!(same_handle);
    assert!(
        concurrent_same_handle,
        "concurrent inactive opens share the same process"
    );
    assert!(matches!(
        resumed.status,
        otto_core::domain::SessionStatus::Running
            | otto_core::domain::SessionStatus::Working
            | otto_core::domain::SessionStatus::Idle
    ));
    assert_eq!(
        resumed.provider_session_id.as_deref(),
        Some("recorded-fixture-id")
    );
}
