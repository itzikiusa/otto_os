//! Phone access through the REAL daemon router (docs/features/phone-access.md):
//! a paired phone's device token is the owner's credential minus credential
//! minting / listing, administration and Phone access itself; it only works
//! from the tailnet or this Mac; the public claim route refuses non-tailnet
//! peers; agent credentials can never create or approve a pairing; revoking a
//! device closes its live sockets.
//!
//! The daemon is served with `ConnectInfo`, so the host guard classifies each
//! request's peer exactly as production does. A `tailscale serve` request is
//! simulated the way tailscaled sends it: from 127.0.0.1, with the phone's
//! `Host` (`*.ts.net`) and `X-Forwarded-For` set to the tailnet address.

use std::net::SocketAddr;
use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use otto_rbac::devices::{DevicesRepo, PollOutcome};
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{DbPool, NewSession, SessionsRepo};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio_tungstenite::tungstenite::Message;

async fn file_pool(dir: &std::path::Path) -> DbPool {
    let opts = SqliteConnectOptions::new()
        .filename(dir.join("otto.db"))
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(30));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .expect("connect sqlite");
    otto_state::migrator()
        .run(&pool)
        .await
        .expect("run migrations");
    pool.into()
}

async fn seed(pool: &DbPool) {
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES ('alice', 'alice', 'x', 'Alice', 1, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES ('ws1', 'ws', '/tmp', '{}', 0, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', 'alice', 'admin')",
    )
    .execute(pool)
    .await
    .unwrap();
}

pub(crate) struct Daemon {
    pub(crate) base: String,
    ws_base: String,
    pub(crate) human: String,
    pub(crate) agent: String,
    pub(crate) pool: DbPool,
    pub(crate) http: reqwest::Client,
    /// The phones' Cloudflare tunnel, opened as if cloudflared had connected.
    door: otto_phone::tunnel::Door,
    _tmp: tempfile::TempDir,
}

const TS_HOST: &str = "mac.tail0test.ts.net";
const PHONE_IP: &str = "100.111.7.125";
const TUNNEL_HOST: &str = "otto.example.com";

pub(crate) async fn boot() -> Daemon {
    let tmp = tempfile::tempdir().unwrap();
    let pool = file_pool(tmp.path()).await;
    seed(&pool).await;
    let s = SessionsRepo::new(pool.clone())
        .create(NewSession {
            workspace_id: "ws1".into(),
            kind: otto_core::domain::SessionKind::Agent,
            provider: "claude".into(),
            title: "agent".into(),
            cwd: "/tmp".into(),
            provider_session_id: None,
            connection_id: None,
            created_by: "alice".into(),
            meta: json!({}),
        })
        .await
        .unwrap();
    let repo = AuthRepo::new(pool.clone());
    let (human, _) = repo
        .issue_api_token(&"alice".to_string(), Some("ui"))
        .await
        .unwrap();
    let (agent, _) = repo
        .issue_session_api_token(&"alice".to_string(), &s.id)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let mut ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
    ctx.base_url = base.clone();
    let door = ctx.phone_tunnel.door();
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api_extras, root_extras);
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    Daemon {
        base,
        ws_base: format!("ws://{addr}"),
        human,
        agent,
        pool,
        http: reqwest::Client::new(),
        door,
        _tmp: tmp,
    }
}

/// How a request reaches the daemon.
#[derive(Clone, Copy)]
pub(crate) enum Via {
    /// The desktop app on this Mac.
    Mac,
    /// `tailscale serve` from a tailnet phone.
    Tailnet,
    /// A non-tailnet client behind a loopback proxy (a public address).
    Public,
    /// A Funnel request (public, even with a tailnet-looking address).
    Funnel,
    /// Anyone on the internet, through the person's own Cloudflare tunnel.
    Tunnel,
    /// The same, with the Host header rewritten to a loopback name.
    TunnelAsLocalhost,
}

#[tokio::test]
async fn browser_status_reflects_paired_phone_install_policy() {
    use reqwest::Method as M;

    let d = boot().await;
    let (phone, _) = d.paired_phone().await;
    let (code, device) = d
        .send(
            Via::Tailnet,
            M::GET,
            "/browser/live/status",
            Some(&phone),
            None,
        )
        .await;
    assert_eq!(code, 200, "{device}");
    assert_eq!(device["install_allowed"], false);
    let (code, desktop) = d
        .send(
            Via::Mac,
            M::GET,
            "/browser/live/status",
            Some(&d.human),
            None,
        )
        .await;
    assert_eq!(code, 200, "{desktop}");
    assert_eq!(desktop["install_allowed"], desktop["download_supported"]);
    assert!(device["ready"].is_boolean());
    assert_eq!(device["ready"], desktop["ready"]);
    let (code, _) = d
        .send(
            Via::Tailnet,
            M::POST,
            "/browser/live/install",
            Some(&phone),
            None,
        )
        .await;
    assert_eq!(code, 403);
}

#[tokio::test]
#[ignore = "requires OTTO_CHROME_BIN pointing to an installed Chromium-family executable"]
async fn paired_phone_opens_and_streams_a_local_page_through_real_browser_routes() {
    use futures_util::SinkExt;
    use reqwest::Method as M;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let d = boot().await;
    let (phone, _) = d.paired_phone().await;
    let dev = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", dev.local_addr().unwrap());
    let fixture = tokio::spawn(async move {
        axum::serve(
            dev,
            axum::Router::new().route(
                "/",
                axum::routing::get(|| async {
                    axum::response::Html(
                        "<!doctype html><title>Paired phone fixture</title><h1>Remote browser</h1>",
                    )
                }),
            ),
        )
        .await
        .unwrap();
    });
    let (code, status) = d
        .send(
            Via::Tailnet,
            M::GET,
            "/browser/live/status",
            Some(&phone),
            None,
        )
        .await;
    assert_eq!(code, 200, "{status}");
    assert_eq!(status["ready"], true);
    assert_eq!(status["install_allowed"], false);
    let (code, tab) = d
        .send(
            Via::Tailnet,
            M::POST,
            "/workspaces/ws1/browser/tabs",
            Some(&phone),
            Some(json!({ "url": url })),
        )
        .await;
    assert_eq!(code, 200, "{tab}");
    let id = tab["id"].as_str().unwrap();
    let http_path = format!("/browser/tabs/{id}/live");
    let (code, session) = d
        .send(Via::Tailnet, M::POST, &http_path, Some(&phone), None)
        .await;
    assert_eq!(code, 200, "{session}");
    let socket_request = |origin: &str| {
        let mut request = format!("{}/ws/browser/{id}/live", d.ws_base)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert("host", TS_HOST.parse().unwrap());
        headers.insert("x-forwarded-for", PHONE_IP.parse().unwrap());
        headers.insert("origin", origin.parse().unwrap());
        headers.insert(
            "sec-websocket-protocol",
            format!("otto-bearer, {phone}").parse().unwrap(),
        );
        request
    };
    let invalid = tokio_tungstenite::connect_async(socket_request("https://example.invalid"))
        .await
        .unwrap_err();
    assert!(
        matches!(invalid, tokio_tungstenite::tungstenite::Error::Http(response) if response.status() == 403)
    );
    let (mut ws, response) =
        tokio_tungstenite::connect_async(socket_request(&format!("https://{TS_HOST}")))
            .await
            .unwrap();
    assert_eq!(response.headers()["sec-websocket-protocol"], "otto-bearer");
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut page_loaded = false;
        let mut saw_frame = false;
        while let Some(frame) = ws.next().await {
            match frame.unwrap() {
                Message::Text(text) => {
                    let msg: Value = serde_json::from_str(&text).unwrap();
                    page_loaded |=
                        msg["session"]["url"] == url && msg["session"]["loading"] == false;
                }
                Message::Binary(bytes) => {
                    let end = 5 + u32::from_be_bytes(bytes[1..5].try_into().unwrap()) as usize;
                    assert_eq!(&bytes[end..end + 2], &[0xff, 0xd8]);
                    let header: Value = serde_json::from_slice(&bytes[5..end]).unwrap();
                    ws.send(Message::Text(
                        json!({"type": "ack", "seq": header["seq"]})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .unwrap();
                    saw_frame = true;
                }
                _ => {}
            }
            if page_loaded && saw_frame {
                return;
            }
        }
        panic!("connection closed before the development page streamed");
    })
    .await
    .unwrap();
    let (code, body) = d
        .send(Via::Tailnet, M::DELETE, &http_path, Some(&phone), None)
        .await;
    assert_eq!(code, 204, "{body}");
    fixture.abort();
}

/// What Cloudflare adds to a request it hands to cloudflared.
fn cloudflare(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    req.header("cf-ray", "8f2a-TLV")
        .header("cf-connecting-ip", "203.0.113.7")
        .header("x-forwarded-for", "203.0.113.7")
        .header("x-forwarded-proto", "https")
}

impl Daemon {
    pub(crate) async fn send(
        &self,
        via: Via,
        method: reqwest::Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut req = self
            .http
            .request(method, format!("{}/api/v1{path}", self.base));
        req = match via {
            Via::Mac => req,
            Via::Tailnet => req
                .header("host", TS_HOST)
                .header("x-forwarded-for", PHONE_IP),
            Via::Public => req
                .header("host", TS_HOST)
                .header("x-forwarded-for", "203.0.113.7"),
            Via::Funnel => req
                .header("host", TS_HOST)
                .header("x-forwarded-for", PHONE_IP)
                .header("tailscale-funnel-request", "?1"),
            Via::Tunnel => cloudflare(req).header("host", TUNNEL_HOST),
            Via::TunnelAsLocalhost => cloudflare(req).header("host", "localhost:7700"),
        };
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let v = resp.json().await.unwrap_or(Value::Null);
        (status, v)
    }

    /// Pair a phone through the repo (the tailscale half is otto-phone's own
    /// suite); returns (device token, device id).
    pub(crate) async fn paired_phone(&self) -> (String, String) {
        let repo = DevicesRepo::new(self.pool.clone());
        let user = "alice".to_string();
        let (id, code, _) = repo.create_pairing(&user, None).await.unwrap();
        let c = repo
            .claim(&code, "iPhone · Safari", None, PHONE_IP)
            .await
            .unwrap();
        repo.decide(&user, &id, true).await.unwrap();
        match repo.poll(&id, &c.poll_secret).await.unwrap() {
            PollOutcome::Approved { token, device, .. } => (token, device.id),
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn device_token_does_normal_app_work_but_not_credentials_or_admin() {
    let d = boot().await;
    let (token, _) = d.paired_phone().await;
    use reqwest::Method as M;
    for path in [
        "/auth/me",
        "/workspaces",
        "/workspaces/ws1/sessions",
        "/phone/device/me",
    ] {
        let (s, v) = d.send(Via::Tailnet, M::GET, path, Some(&token), None).await;
        assert_eq!(s, 200, "GET {path}: {v}");
    }
    let (_, me) = d
        .send(Via::Tailnet, M::GET, "/phone/device/me", Some(&token), None)
        .await;
    assert_eq!(me["device"]["current"], true);
    for (m, path, body) in [
        (M::GET, "/auth/tokens", None),
        (M::POST, "/auth/tokens", Some(json!({"label": "x"}))),
        (M::GET, "/mcp/tokens", None),
        (M::POST, "/phone/pairings", Some(json!({}))),
        (M::POST, "/phone/pairings/P1/approve", None),
        (M::POST, "/phone/serve", Some(json!({"enabled": false}))),
        (M::GET, "/phone/devices", None),
        (
            M::POST,
            "/users",
            Some(json!({"username": "eve", "password": "x"})),
        ),
        (M::PATCH, "/settings", Some(json!({}))),
        // A sign-in opens a browser and answers on this Mac's loopback.
        (M::POST, "/mcp/servers/s1/oauth/start", Some(json!({}))),
        (M::DELETE, "/mcp/servers/s1/oauth", None),
    ] {
        let (s, v) = d
            .send(Via::Tailnet, m.clone(), path, Some(&token), body)
            .await;
        assert_eq!(s, 403, "{m} {path} must be refused for a phone: {v}");
    }
}

#[tokio::test]
async fn an_mcp_sign_in_starts_only_on_the_mac_itself() {
    let d = boot().await;
    use reqwest::Method as M;
    let (s, server) = d
        .send(
            Via::Mac,
            M::POST,
            "/workspaces/ws1/mcp/servers",
            Some(&d.human),
            Some(json!({"name": "lan", "transport": "http", "url": "http://10.1.2.3/mcp"})),
        )
        .await;
    assert_eq!(s, 200, "{server}");
    let path = format!(
        "/mcp/servers/{}/oauth/start",
        server["id"].as_str().unwrap()
    );
    let path = path.as_str();
    let (s, v) = d
        .send(Via::Tailnet, M::POST, path, Some(&d.human), Some(json!({})))
        .await;
    assert_eq!(s, 403, "{v}");
    assert!(v.to_string().contains("Sign in on the Mac"), "{v}");
    // From the Mac it gets past the peer check (and stops at https).
    let (s, v) = d
        .send(Via::Mac, M::POST, path, Some(&d.human), Some(json!({})))
        .await;
    assert!(s != 403 && v.to_string().contains("https"), "{s} {v}");
    // Its status reads without a sign-in started.
    let status = format!("/mcp/servers/{}/oauth", server["id"].as_str().unwrap());
    let (s, v) = d
        .send(Via::Mac, M::GET, &status, Some(&d.human), None)
        .await;
    assert_eq!((s, v["signed_in"].as_bool()), (200, Some(false)), "{v}");
}

#[tokio::test]
async fn device_token_only_works_from_the_tailnet_or_this_mac() {
    let d = boot().await;
    let (token, _) = d.paired_phone().await;
    use reqwest::Method as M;
    assert_eq!(
        d.send(Via::Mac, M::GET, "/auth/me", Some(&token), None)
            .await
            .0,
        200
    );
    assert_eq!(
        d.send(Via::Tailnet, M::GET, "/auth/me", Some(&token), None)
            .await
            .0,
        200
    );
    assert_eq!(
        d.send(Via::Public, M::GET, "/auth/me", Some(&token), None)
            .await
            .0,
        401
    );
    assert_eq!(
        d.send(Via::Funnel, M::GET, "/auth/me", Some(&token), None)
            .await
            .0,
        401
    );
    // The owner's normal token is not peer-restricted (unchanged behaviour).
    assert_eq!(
        d.send(Via::Public, M::GET, "/auth/me", Some(&d.human), None)
            .await
            .0,
        200
    );
    // last_ip records the tailnet address.
    let ip: Option<String> = sqlx::query_scalar("SELECT last_ip FROM phone_devices")
        .fetch_one(&d.pool)
        .await
        .unwrap();
    assert_eq!(ip.as_deref(), Some(PHONE_IP));
}

#[tokio::test]
async fn claim_route_refuses_non_tailnet_peers() {
    let d = boot().await;
    let repo = DevicesRepo::new(d.pool.clone());
    let (_, code, _) = repo
        .create_pairing(&"alice".to_string(), None)
        .await
        .unwrap();
    use reqwest::Method as M;
    for via in [Via::Mac, Via::Public, Via::Funnel] {
        let (s, _) = d
            .send(
                via,
                M::POST,
                "/phone/pair/claim",
                None,
                Some(json!({"code": code})),
            )
            .await;
        assert_eq!(s, 403);
    }
    let (s, v) = d
        .send(
            Via::Tailnet,
            M::POST,
            "/phone/pair/claim",
            None,
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["confirm_code"].as_str().unwrap().len(), 6);
    // Single use.
    let (s, _) = d
        .send(
            Via::Tailnet,
            M::POST,
            "/phone/pair/claim",
            None,
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn agent_credentials_cannot_create_or_approve_pairings() {
    let d = boot().await;
    use reqwest::Method as M;
    let (s, _) = d
        .send(
            Via::Mac,
            M::POST,
            "/phone/pairings",
            Some(&d.agent),
            Some(json!({})),
        )
        .await;
    assert_eq!(s, 403);
    let (s, _) = d
        .send(
            Via::Mac,
            M::POST,
            "/phone/pairings/P1/approve",
            Some(&d.agent),
            None,
        )
        .await;
    assert_eq!(s, 403);
    let (s, _) = d
        .send(Via::Mac, M::GET, "/phone/devices", Some(&d.agent), None)
        .await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn revoking_a_device_closes_its_event_socket() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let d = boot().await;
    let (token, device_id) = d.paired_phone().await;
    let mut req = format!("{}/ws/events", d.ws_base)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "sec-websocket-protocol",
        format!("otto-bearer, {token}").parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("a paired phone opens the event socket");
    let (s, _) = d
        .send(
            Via::Mac,
            reqwest::Method::DELETE,
            &format!("/phone/devices/{device_id}"),
            Some(&d.human),
            None,
        )
        .await;
    assert_eq!(s, 204);
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(msg) = ws.next().await {
            match msg {
                Ok(Message::Close(frame)) => return frame.map(|f| u16::from(f.code)),
                Ok(_) => continue,
                Err(_) => return None,
            }
        }
        None
    })
    .await
    .expect("the revoked phone's socket must close within seconds");
    assert_eq!(closed, Some(4401));
    let (s, _) = d
        .send(
            Via::Tailnet,
            reqwest::Method::GET,
            "/auth/me",
            Some(&token),
            None,
        )
        .await;
    assert_eq!(s, 401, "the revoked device token is dead");
}

// ---- the phones' Cloudflare tunnel --------------------------------------------

/// Every route the daemon has, as someone on the internet would ask for it.
/// Only what a phone needs before it is paired may answer without one.
#[test]
fn through_the_tunnel_every_route_wants_a_paired_phone() {
    use axum::http::Method;
    use otto_phone::tunnel::{may_enter, Entry};

    const OPEN: &[(&str, &str)] = &[
        ("GET", "/api/v1/health"),
        ("GET", "/api/v1/meta"),
        ("POST", "/api/v1/phone/pair/claim"),
        ("POST", "/api/v1/phone/pair/poll"),
    ];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let routes = super::policy_coverage::registered_routes(&root);
    assert!(routes.len() > 500, "scanner likely broke: {}", routes.len());
    let mut open = Vec::new();
    for template in &routes {
        let at_root = ["/ws/", "/browser/proxy", "/browser/file/", "/plugins/"]
            .iter()
            .any(|p| template.starts_with(p));
        let path = template.replace(['{', '}', '*'], "");
        let mut asked = vec![format!("/api/v1{path}")];
        if at_root {
            asked.push(path);
        }
        for path in asked {
            for m in [
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ] {
                if may_enter(&m, &path) == Entry::Open
                    && !OPEN.contains(&(m.as_str(), path.as_str()))
                {
                    open.push(format!("{m} {path}"));
                }
            }
        }
    }
    assert!(open.is_empty(), "open to the internet: {open:#?}");
}

#[tokio::test]
async fn through_the_tunnel_only_a_paired_phone_gets_in() {
    use reqwest::Method as M;
    let d = boot().await;
    let (phone, device_id) = d.paired_phone().await;

    // Off: the name means nothing, whatever the token.
    let (s, _) = d
        .send(Via::Tunnel, M::GET, "/auth/me", Some(&phone), None)
        .await;
    assert_ne!(s, 200, "the tunnel is off");

    d.door.open(TUNNEL_HOST);
    let (s, v) = d.send(Via::Tunnel, M::GET, "/health", None, None).await;
    assert_eq!(s, 200, "{v}");
    let (s, me) = d
        .send(Via::Tunnel, M::GET, "/auth/me", Some(&phone), None)
        .await;
    assert_eq!(s, 200, "{me}");

    let login = json!({"username": "alice", "password": "x"});
    for (m, path, body) in [
        (M::POST, "/auth/login", Some(login)),
        (M::GET, "/auth/me", None),
        (M::GET, "/workspaces", None),
        (M::POST, "/share/x/join", Some(json!({}))),
        (M::POST, "/remote-work/worker/pair/start", Some(json!({}))),
        (M::GET, "/remote-work/worker/status", None),
        (M::POST, "/phone/pairings", Some(json!({}))),
    ] {
        // Not even the owner's own sign-in or an agent's token opens it.
        for token in [None, Some(&d.human), Some(&d.agent)] {
            let (s, v) = d
                .send(
                    Via::Tunnel,
                    m.clone(),
                    path,
                    token.map(String::as_str),
                    body.clone(),
                )
                .await;
            assert_eq!(s, 401, "{m} {path}: {v}");
            assert_eq!(v["code"], "paired_phones_only", "{m} {path}: {v}");
        }
    }
    // A phone keeps its own limits here.
    let (s, _) = d
        .send(
            Via::Tunnel,
            M::POST,
            "/auth/tokens",
            Some(&phone),
            Some(json!({"label": "x"})),
        )
        .await;
    assert_eq!(s, 403);

    // A rewritten Host does not turn the internet into this Mac.
    let (s, _) = d
        .send(
            Via::TunnelAsLocalhost,
            M::POST,
            "/phone/pairings",
            Some(&d.human),
            Some(json!({})),
        )
        .await;
    assert!((400..500).contains(&s), "{s}");

    let (s, _) = d
        .send(
            Via::Mac,
            M::DELETE,
            &format!("/phone/devices/{device_id}"),
            Some(&d.human),
            None,
        )
        .await;
    assert_eq!(s, 204);
    let (s, _) = d
        .send(Via::Tunnel, M::GET, "/auth/me", Some(&phone), None)
        .await;
    assert_eq!(s, 401, "a revoked phone is a stranger");
}

/// A local page on a phone: its frame sends no token, only the ticket.
#[tokio::test]
async fn a_local_page_opens_through_the_tunnel_for_the_phone_that_asked() {
    use reqwest::Method as M;
    let d = boot().await;
    let (phone, device_id) = d.paired_phone().await;
    d.door.open(TUNNEL_HOST);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("page.html"), "<h1>hello</h1>").unwrap();
    std::fs::write(dir.path().join("a.css"), "h1{}").unwrap();
    let body = json!({ "path": dir.path().join("page.html") });
    let ask = |via: Via, token: &str| {
        let (d, body, token) = (&d, body.clone(), token.to_string());
        async move {
            let (s, v) = d
                .send(
                    via,
                    M::POST,
                    "/browser/file-ticket",
                    Some(&token),
                    Some(body),
                )
                .await;
            assert_eq!(s, 200, "{v}");
            v["url"].as_str().unwrap().to_string()
        }
    };
    let get = |method: M, path: String| {
        let req = d.http.request(method, format!("{}{path}", d.base));
        async move {
            let r = cloudflare(req)
                .header("host", TUNNEL_HOST)
                .send()
                .await
                .unwrap();
            (r.status().as_u16(), r.text().await.unwrap())
        }
    };
    let url = ask(Via::Tunnel, &phone).await;
    let beside = url.replace("page.html", "a.css");
    assert_eq!(
        get(M::GET, url.clone()).await,
        (200, "<h1>hello</h1>".into())
    );
    assert_eq!(get(M::GET, beside).await, (200, "h1{}".into()));

    // A ticket opens a file for reading and nothing else.
    assert_eq!(get(M::POST, url.clone()).await.0, 401);
    let ticket = url.split('/').nth(3).unwrap().to_string();
    for no in [
        format!("/browser/file/{ticket}"),
        format!("/browser/proxy?url=http://x&ticket={ticket}"),
        format!("/api/v1/browser/file/{ticket}/page.html"),
        format!("/browser/file/{}/page.html", "0".repeat(64)),
        format!("/browser/file/{}/page.html", &ticket[1..]),
    ] {
        assert_eq!(get(M::GET, no.clone()).await.0, 401, "{no}");
    }
    // One given to the person at this Mac works here and not from outside.
    let home = ask(Via::Mac, &d.human).await;
    assert_ne!(home, url);
    let here = d
        .http
        .get(format!("{}{home}", d.base))
        .send()
        .await
        .unwrap();
    assert_eq!(here.status(), 200);
    let (s, said) = get(M::GET, home).await;
    assert_eq!(s, 401);
    assert!(said.contains("paired_phones_only"), "{said}");

    // The phone is removed: its open page loads nothing more, from anywhere.
    let (s, _) = d
        .send(
            Via::Mac,
            M::DELETE,
            &format!("/phone/devices/{device_id}"),
            Some(&d.human),
            None,
        )
        .await;
    assert_eq!(s, 204);
    assert_eq!(get(M::GET, url.clone()).await.0, 401);
    let here = d.http.get(format!("{}{url}", d.base)).send().await.unwrap();
    assert_eq!(here.status(), 401);
}

#[tokio::test]
async fn sockets_through_the_tunnel_want_a_paired_phone_too() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let d = boot().await;
    let (phone, _) = d.paired_phone().await;
    d.door.open(TUNNEL_HOST);
    let ask = |token: &str| {
        let mut req = format!("{}/ws/events", d.ws_base)
            .into_client_request()
            .unwrap();
        for (k, v) in [
            ("host", TUNNEL_HOST),
            ("cf-ray", "8f2a-TLV"),
            ("cf-connecting-ip", "203.0.113.7"),
            ("origin", "https://otto.example.com"),
            (
                "sec-websocket-protocol",
                format!("otto-bearer, {token}").as_str(),
            ),
        ] {
            req.headers_mut().insert(k, v.parse().unwrap());
        }
        req
    };
    tokio_tungstenite::connect_async(ask(&phone))
        .await
        .expect("a paired phone opens the event socket");
    for token in [&d.human, &d.agent, &"nothing".to_string()] {
        let refused = tokio_tungstenite::connect_async(ask(token))
            .await
            .unwrap_err();
        assert!(
            matches!(&refused, tokio_tungstenite::tungstenite::Error::Http(r) if r.status() == 401),
            "{refused:?}"
        );
    }
}
