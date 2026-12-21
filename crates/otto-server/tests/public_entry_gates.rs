//! The unauthenticated entry points refuse a missing or wrong credential
//! (test-quality-6-01). These routes sit in `public_routes()`, outside the
//! bearer chokepoint, and each validates its own credential in the handler —
//! the helpers were unit-tested, but deleting the check that wires one in
//! passed every test. Each case here sends the real request and asserts both
//! the status and that nothing was created.
//!
//! A request with the right credential is shown to PASS the gate by reaching
//! the handler's next check (a body/onboarding refusal), not by a 202: a
//! fixture with a channel bridge would spawn a real agent CLI.
//!
//! The `/ingest/*` hook routes are driven with a real swarm agent session and
//! its minted token, so the token check is the only thing between a forged
//! post and a write (test-quality-6w1-02).
//!
//! The Telegram sender allow-list is pinned in `otto-channels`
//! (`a_strangers_text_starts_no_session_and_is_listed_rejected`), and
//! `verify_ingest_token` by its own unit test in `otto-sessions`.
use otto_core::domain::{Channel, ConnectionKind, Environment};
use otto_server::ServerCtx;
use otto_state::{NewConnection, NewPlugin, UsersRepo};
use serde_json::json;

const KEY: &str = "right-webhook-key";

struct Fixture {
    ctx: ServerCtx,
    origin: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
    _tmp: tempfile::TempDir,
}

async fn fixture() -> (Fixture, otto_core::domain::User) {
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = otto_server::test_support::mem_pool().await;
    let mut ctx = ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
    let root = UsersRepo::new(pool.clone())
        .create("root", "unused", "Root", true)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/api/v1", listener.local_addr().unwrap());
    // Spawned fixtures must call this isolated host, never the installed daemon.
    ctx.plugins = std::sync::Arc::new(otto_server::plugins::PluginManager::new(
        otto_state::PluginsRepo::new(pool.clone()),
        tmp.path().join("plugins"),
        tmp.path().join("data"),
        format!("{origin}/plugin-host"),
    ));
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx.clone(), api_extras, root_extras);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        Fixture {
            ctx,
            origin,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            server,
            _tmp: tmp,
        },
        root,
    )
}

/// A workspace whose webhook integration is `enabled` with [`KEY`] configured.
async fn webhook_workspace(
    f: &Fixture,
    owner: &otto_core::Id,
    name: &str,
    enabled: bool,
) -> String {
    let root = f._tmp.path().to_str().unwrap();
    let ws = f.ctx.workspaces.create(name, root, owner).await.unwrap();
    f.ctx
        .integrations_store
        .upsert(
            &ws.id,
            Channel::Webhook,
            enabled,
            None,
            None,
            "",
            false,
            "",
            "",
            "claude",
        )
        .await
        .unwrap();
    f.ctx
        .secrets
        .put(&format!("chan-bot-{}-webhook", ws.id), KEY)
        .unwrap();
    ws.id
}

/// The three key variants every webhook route must refuse, then the right key.
fn keyed(rb: reqwest::RequestBuilder, key: Option<&str>) -> reqwest::RequestBuilder {
    match key {
        Some(k) => rb.header("x-otto-webhook-key", k),
        None => rb,
    }
}

#[tokio::test]
async fn webhook_routes_refuse_a_missing_or_wrong_key_and_a_disabled_integration() {
    let (f, root) = fixture().await;
    let ws = webhook_workspace(&f, &root.id, "A", true).await;
    let off = webhook_workspace(&f, &root.id, "Off", false).await;

    let channel = |ws: &str| format!("{}/webhooks/{ws}", f.origin);
    let body = json!({"text": "do it"});

    for (label, url_on, url_off) in [("channel", channel(&ws), channel(&off))] {
        for key in [None, Some("wrong-key"), Some("")] {
            let r = keyed(f.client.post(&url_on), key)
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 401, "{label} with key {key:?}");
        }
        // `Authorization: Bearer <wrong>` is the second credential slot.
        let r = f
            .client
            .post(&url_on)
            .bearer_auth("wrong-key")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "{label} with a wrong bearer");
        // Disabling the integration stops the key, though it is still stored.
        let r = keyed(f.client.post(&url_off), Some(KEY))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404, "{label} on a disabled integration");
    }

    // The right key passes the gate: the route reaches its next check.
    let r = keyed(f.client.post(channel(&ws)), Some(KEY))
        .json(&json!({"text": "  "}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        400,
        "channel: past the key, the body is checked"
    );
    let r = f
        .client
        .post(channel(&ws))
        .bearer_auth(KEY)
        .json(&json!({"text": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 503, "channel: the bearer slot works too");

    // Nothing was started anywhere.
    for w in [&ws, &off] {
        assert!(f.ctx.manager.list_by_workspace(w).await.unwrap().is_empty());
    }
    f.server.abort();
}

#[tokio::test]
async fn db_assist_query_needs_the_assist_key_and_stays_read_only() {
    let (f, root) = fixture().await;
    let conn = otto_state::ConnectionsRepo::new(f.ctx.pool.clone())
        .create(NewConnection {
            workspace_id: None,
            name: "DB".into(),
            kind: ConnectionKind::Mysql,
            // Port 1: a driver call would fail loudly, never reach a server.
            params: json!({"host": "127.0.0.1", "port": 1}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: Environment::Dev,
            read_only: false,
            created_by: root.id.clone(),
        })
        .await
        .unwrap();
    f.ctx.db_assist.lock().unwrap().insert(
        "aid-1".into(),
        otto_server::db_assist::DbAssistEntry {
            dir: f._tmp.path().join("assist"),
            key: "assist-key".into(),
            session_id: "s".into(),
            connection_id: conn.id.clone(),
            workspace_id: "w".into(),
            provider: "claude".into(),
            user_id: root.id.clone(),
            node: None,
            poll: None,
        },
    );
    let url = format!("{}/db-assist/aid-1/query", f.origin);
    let select = json!({"sql": "SELECT 1"});
    for key in [None, Some(""), Some("wrong")] {
        let mut rb = f.client.post(&url).json(&select);
        if let Some(k) = key {
            rb = rb.header("x-assist-key", k);
        }
        assert_eq!(rb.send().await.unwrap().status(), 401, "key {key:?}");
    }
    let r = f
        .client
        .post(format!("{}/db-assist/no-such/query", f.origin))
        .header("x-assist-key", "assist-key")
        .json(&select)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "an unknown assist");
    // The right key: a write gets the agent read path's refusal (C-604)
    // before any driver call.
    let r = f
        .client
        .post(&url)
        .header("x-assist-key", "assist-key")
        .json(&json!({"sql": "UPDATE users SET admin = 1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("mcp_read_only: "),
        "{body}"
    );
    f.server.abort();
}

/// What the ingest routes can write, read straight from the stores: the
/// session's activity trail and whether usage was recorded at all.
#[derive(Debug, PartialEq)]
struct Written {
    trail: usize,
    usage_recorded: bool,
}

async fn written(f: &Fixture, sid: &otto_core::Id) -> Written {
    Written {
        trail: otto_state::ActivityRepo::new(f.ctx.pool.clone())
            .list_trail(sid, 50)
            .await
            .unwrap()
            .len(),
        // Nothing else records usage in this fixture; `record` stamps the
        // freshness clock even with the ClickHouse writer off.
        usage_recorded: f.ctx.usage.sampler_wanted(0),
    }
}

/// test-quality-6w1-01/-02: every `/ingest/*` route that takes a session's
/// hook token. Each route is refused with no token, an empty token and ANOTHER
/// live session's token, then accepted with the session's own token: the
/// positive case is what makes the negatives count.
#[tokio::test]
async fn ingest_routes_write_only_with_the_sessions_own_token() {
    let (f, root) = fixture().await;
    let ws = f
        .ctx
        .workspaces
        .create("A", f._tmp.path().to_str().unwrap(), &root.id)
        .await
        .unwrap();
    let sessions = otto_state::SessionsRepo::new(f.ctx.pool.clone());
    let session = |title: &str, meta: serde_json::Value| otto_state::NewSession {
        workspace_id: ws.id.clone(),
        kind: otto_core::domain::SessionKind::Agent,
        provider: "claude".into(),
        title: title.into(),
        cwd: f._tmp.path().to_string_lossy().to_string(),
        provider_session_id: None,
        connection_id: None,
        created_by: root.id.clone(),
        meta,
    };
    let own = sessions
        .create(session("po", json!({"workspace_id": ws.id})))
        .await
        .unwrap();
    let other = sessions.create(session("other", json!({}))).await.unwrap();
    // Minted the way a spawn mints them (the `OTTO_INGEST_TOKEN` env).
    let own_token = f.ctx.manager.mint_ingest_token(&own.id);
    let other_token = f.ctx.manager.mint_ingest_token(&other.id);
    assert_ne!(own_token, other_token);

    let routes = [
        (
            "usage",
            json!({"model": "claude-sonnet-4", "input_tokens": 10}),
        ),
        ("claude", json!({"hook_event_name": "SessionStart"})),
        ("codex", json!({"type": "agent-turn-complete"})),
    ];
    let post = |route: &str, body: &serde_json::Value, token: Option<&str>| {
        let mut rb = f
            .client
            .post(format!("{}/ingest/{route}", f.origin))
            .header("x-otto-session", own.id.as_str())
            .json(body);
        if let Some(t) = token {
            rb = rb.header("x-otto-token", t);
        }
        rb.send()
    };
    let before = written(&f, &own.id).await;
    assert_eq!(
        before,
        Written {
            trail: 0,
            usage_recorded: false,
        }
    );
    for (route, body) in &routes {
        for (label, token) in [
            ("no token", None),
            ("an empty token", Some("")),
            ("another session's token", Some(other_token.as_str())),
        ] {
            let status = post(route, body, token).await.unwrap().status();
            assert_eq!(status, 204, "{route} with {label}");
            assert_eq!(
                written(&f, &own.id).await,
                before,
                "{route} with {label} wrote something"
            );
        }
    }

    // The session's own token: every route writes. The two hook routes both
    // write only to the trail, so each is pinned on its own: the trail grows
    // by exactly one line per accepted post (test-quality-6w2-01). A shared
    // `trail > 0` would be met by either route alone.
    for (route, body) in &routes {
        let trail_before = written(&f, &own.id).await.trail;
        let status = post(route, body, Some(own_token.as_str()))
            .await
            .unwrap()
            .status();
        assert_eq!(status, 204, "{route} with the session's own token");
        if matches!(*route, "claude" | "codex") {
            assert_eq!(
                written(&f, &own.id).await.trail,
                trail_before + 1,
                "{route} with the session's own token appends one trail line"
            );
        }
    }
    let after = written(&f, &own.id).await;
    assert_eq!(after.trail, 2, "one trail line per hook route");
    assert!(after.usage_recorded, "usage was recorded");
    f.server.abort();
}

/// test-quality-6-01/6w1-01: every `/plugin-host/*` route authenticates
/// the sidecar with `auth_plugin` before doing anything. `/agents/run` is the
/// dangerous one (a headless agent CLI with the caller's prompt and cwd); its
/// body points at a missing cwd, so a request that slipped past the gate would
/// fail at the spawn (a 500), never run an agent, and still fail this test.
#[tokio::test]
async fn plugin_host_routes_need_an_enabled_plugins_bearer_token() {
    let (f, _root) = fixture().await;
    let repo = f.ctx.plugins.repo();
    repo.upsert(NewPlugin {
        slug: "fixture".into(),
        name: "Fixture".into(),
        icon: "box".into(),
        version: "1".into(),
        description: String::new(),
        source: f._tmp.path().to_string_lossy().into(),
        exec: vec!["/bin/false".into()],
        ui_dir: None,
        health: "/health".into(),
        token: "plugin-token".into(),
    })
    .await
    .unwrap();
    let missing_cwd = f._tmp.path().join("no-such-dir");
    let run_body = json!({"prompt": "x", "cwd": missing_cwd.to_string_lossy()});
    let routes = [
        "repos",
        "jira/accounts",
        "jira/credentials?account=nope",
        // Read-only PRs re-served as the root user (no forge call: unknown repo).
        "repos/no-such-repo/prs?state=all",
        "repos/no-such-repo/prs/1",
        "repos/no-such-repo/prs/1/commits",
        "repos/no-such-repo/prs/1/diff?summary=true",
        "agents/run",
    ];
    let send = |route: &'static str, auth: Option<&'static str>| {
        let url = format!("{}/plugin-host/{route}", f.origin);
        let mut rb = if route == "agents/run" {
            f.client.post(url).json(&run_body)
        } else {
            f.client.get(url)
        };
        if let Some(a) = auth {
            rb = rb.header("authorization", a);
        }
        rb.send()
    };
    for route in routes {
        for (label, auth) in [
            ("no Authorization", None),
            ("an empty bearer", Some("Bearer ")),
            ("a disabled plugin's token", Some("Bearer plugin-token")),
            ("an unknown token", Some("Bearer other")),
        ] {
            let status = send(route, auth).await.unwrap().status();
            assert_eq!(status, 401, "{route} with {label}");
        }
    }
    assert!(
        otto_state::SessionsRepo::new(f.ctx.pool.clone())
            .list_all()
            .await
            .unwrap()
            .is_empty(),
        "no session was created"
    );
    // This case checks the next gate (unknown repo) after authentication.
    // An absent manifest would correctly stop earlier at the capability gate.
    std::fs::write(
        f._tmp.path().join("otto-plugin.json"),
        json!({"slug":"fixture","name":"Fixture","exec":["/bin/false"],
               "capabilities":["repos:prs:read"]})
        .to_string(),
    )
    .unwrap();
    repo.set_enabled("fixture", true).await.unwrap();
    // The enabled plugin's token passes the gate on the read routes (the
    // agent route is not run for real).
    for route in routes.iter().filter(|r| **r != "agents/run").copied() {
        let status = send(route, Some("Bearer plugin-token"))
            .await
            .unwrap()
            .status();
        assert_ne!(
            status, 401,
            "{route}: the enabled plugin's token passes the gate"
        );
        // The PR routes reach the git handlers (unknown repo → 404), not a
        // 500 from a mis-extracted path.
        if route.starts_with("repos/") {
            assert_eq!(status, 404, "{route}: reaches the git handler");
        }
    }
    f.server.abort();
}

#[tokio::test]
async fn ide_collab_guest_routes_require_room_tokens_and_enforce_viewer_role() {
    use otto_ide::types::{IdeCollabRole, IdeCreateCollabRoomReq, IdeTargetSpec};

    let (f, root) = fixture().await;
    let created = f
        .ctx
        .ide
        .collab
        .create_room(
            &root,
            IdeCreateCollabRoomReq {
                target: IdeTargetSpec::local(f._tmp.path().to_string_lossy()),
                title: Some("Pair".into()),
                default_role: IdeCollabRole::Viewer,
            },
        )
        .unwrap();
    let rid = &created.room.id;
    let base = format!("{}/ide/collab/guest/{rid}", f.origin);

    for bad in ["", "wrong-token"] {
        let r = f
            .client
            .post(format!("{base}/join"))
            .json(&json!({"display_name": "Guest", "token": bad}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "join with {bad:?}");

        let r = f
            .client
            .get(format!("{base}/state?token={bad}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "state with {bad:?}");
    }

    let joined: serde_json::Value = f
        .client
        .post(format!("{base}/join"))
        .json(&json!({"display_name": "Guest", "token": created.invite_token}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let peer_id = joined["peer_id"].as_str().expect("peer_id");
    let peer_secret = joined["peer_secret"].as_str().expect("peer_secret");

    let edit_status = f
        .client
        .post(format!("{base}/edit"))
        .json(&json!({
            "peer_id": peer_id,
            "peer_secret": peer_secret,
            "path": "main.rs",
            "content": "fn main() {}",
            "save": false
        }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(edit_status, 403, "viewer peer must not edit");

    let forged_status = f
        .client
        .post(format!("{base}/cursor"))
        .json(&json!({
            "peer_id": peer_id,
            "peer_secret": "wrong-secret",
            "path": "main.rs",
            "selections": [],
            "active_line": 1
        }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(forged_status, 401, "forged peer_secret must 401");

    f.server.abort();
}

const BROKER_SLUG: &str = "fixture-one-jira-read";
const JIRA_CANARY: &str = "fixture-only-jira-canary";

/// The sample sidecar receives an account id and its ephemeral plugin bearer.
/// Reuse this test executable so the fixture needs no interpreter or package install.
async fn serve_jira_sample() {
    use axum::http::{HeaderMap, StatusCode, Uri};

    let port: u16 = std::env::var("OTTO_PLUGIN_PORT").unwrap().parse().unwrap();
    let host = std::env::var("OTTO_HOST_API").unwrap();
    assert!(host.starts_with("http://127.0.0.1:") && host.ends_with("/api/v1/plugin-host"));
    let account = std::fs::read_to_string("account-id").unwrap();
    let token = std::env::var("OTTO_PLUGIN_TOKEN").unwrap();
    assert!(!token.is_empty());
    assert!(!std::env::vars_os().any(|(_, v)| v.to_string_lossy().contains(JIRA_CANARY)));
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let app = axum::Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let token = token.clone();
        let host = host.clone();
        let account = account.clone();
        let http = http.clone();
        async move {
            assert!(
                headers
                    .get("x-otto-plugin-token")
                    .and_then(|v| v.to_str().ok())
                    == Some(token.as_str())
            );
            assert!(!headers.contains_key("authorization"));
            let request = match uri.path() {
                "/health" => return (StatusCode::OK, String::new()),
                "/read" | "/write" => {
                    let read = uri.path() == "/read";
                    http.post(format!("{host}/jira/proxy")).json(&json!({
                        "account":account, "method":if read { "GET" } else { "POST" },
                        "path":if read { "/rest/api/3/issue/ENG-1" } else { "/rest/api/3/issue" }
                    }))
                }
                "/credentials" => http.get(format!("{host}/jira/credentials?account={account}")),
                "/repos" => http.get(format!("{host}/repos")),
                _ => return (StatusCode::NOT_FOUND, String::new()),
            };
            let response = request.bearer_auth(token).send().await.unwrap();
            assert!(!response.headers().contains_key("set-cookie"));
            assert!(!response.headers().contains_key("authorization"));
            (response.status(), response.text().await.unwrap())
        }
    });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    axum::serve(listener, app).await.unwrap();
}

#[tokio::test]
async fn single_operation_jira_plugin_revokes_live() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use wiremock::{
        matchers::{header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    if std::env::var("OTTO_PLUGIN_SLUG").as_deref() == Ok(BROKER_SLUG) {
        return serve_jira_sample().await;
    }
    let (f, root) = fixture().await;
    let jira = MockServer::start().await;
    let email = "read@example.invalid";
    let encoded = STANDARD.encode(format!("{email}:{JIRA_CANARY}"));
    Mock::given(method("GET"))
        .and(path("/rest/api/3/issue/ENG-1"))
        .and(header("authorization", format!("Basic {encoded}")))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", "fixture=private")
                .set_body_json(json!({"key":"ENG-1"})),
        )
        .expect(1)
        .mount(&jira)
        .await;
    f.ctx.secrets.put("jira-fixture-ref", JIRA_CANARY).unwrap();
    let account = f
        .ctx
        .issues_store
        .create_account(otto_state::NewIssueAccount {
            user_id: root.id.clone(),
            provider: otto_core::domain::IssueProviderKind::Jira,
            label: "Isolated Jira".into(),
            email: email.into(),
            token_ref: "jira-fixture-ref".into(),
            base_url: jira.uri(),
            token_expires_at: None,
        })
        .await
        .unwrap();

    let source = f._tmp.path().join(BROKER_SLUG);
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("account-id"), &account.id).unwrap();
    let exec = vec![
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        "--exact".into(),
        "public_entry_gates::single_operation_jira_plugin_revokes_live".into(),
    ];
    std::fs::write(source.join("otto-plugin.json"), json!({
        "slug":BROKER_SLUG, "name":"Jira fixture", "exec":exec, "capabilities":["jira:proxy:read"]
    }).to_string()).unwrap();
    let repo = f.ctx.plugins.repo();
    repo.upsert(NewPlugin {
        slug: BROKER_SLUG.into(),
        name: "Jira fixture".into(),
        icon: "box".into(),
        version: "1".into(),
        description: String::new(),
        source: source.to_string_lossy().into_owned(),
        exec,
        ui_dir: None,
        health: "/health".into(),
        token: "unused-install-token".into(),
    })
    .await
    .unwrap();
    repo.set_enabled(BROKER_SLUG, true).await.unwrap();
    let rec = repo.get(BROKER_SLUG).await.unwrap().unwrap();
    f.ctx.plugins.spawn(&rec).await.unwrap();
    let pid = f.ctx.plugins.snapshot_of(BROKER_SLUG, true).pid.unwrap();
    let (admin, _) = otto_rbac::AuthRepo::new(f.ctx.pool.clone())
        .issue_api_token(&root.id, Some("fixture"))
        .await
        .unwrap();
    let session: serde_json::Value = f
        .client
        .post(format!("{}/plugins/{BROKER_SLUG}/iframe-token", f.origin))
        .bearer_auth(&admin)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let iframe = session["token"].as_str().unwrap();
    let api = format!(
        "{}{}",
        f.origin.strip_suffix("/api/v1").unwrap(),
        session["api_base"].as_str().unwrap()
    );
    let call = |op: &str| {
        f.client
            .get(format!("{api}/{op}"))
            .bearer_auth(iframe)
            .send()
    };
    let direct = f
        .client
        .post(format!("{}/plugin-host/jira/proxy", f.origin))
        .bearer_auth(iframe)
        .json(&json!({"account":account.id,"path":"/rest/api/3/issue/ENG-1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        direct.status(),
        401,
        "iframe credentials cannot authenticate a sidecar"
    );
    let response = call("read").await.unwrap();
    assert_eq!(response.status(), 200);
    let body = response.text().await.unwrap();
    let envelope: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(envelope["status"], 200);
    assert_eq!(envelope["body"]["key"], "ENG-1");
    assert!(!body.contains(JIRA_CANARY) && !body.contains(&encoded));
    assert_eq!(jira.received_requests().await.unwrap().len(), 1);
    for forbidden in ["write", "credentials", "repos"] {
        assert_eq!(call(forbidden).await.unwrap().status(), 403, "{forbidden}");
    }
    // Keep the iframe alive to prove the host rechecks the sidecar's grant.
    f.client
        .post(format!("{}/plugin-admin/{BROKER_SLUG}/revoke", f.origin))
        .bearer_auth(&admin)
        .json(&json!({"capabilities":["jira:proxy:read"],"revoke_iframe_sessions":false}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let revoked = call("read").await.unwrap();
    assert_eq!(revoked.status(), 403);
    assert!(revoked.text().await.unwrap().contains("revoked"));
    assert_eq!(f.ctx.plugins.snapshot_of(BROKER_SLUG, true).pid, Some(pid));
    assert_eq!(jira.received_requests().await.unwrap().len(), 1);
    f.ctx.plugins.stop(BROKER_SLUG).await;
    f.server.abort();
}
