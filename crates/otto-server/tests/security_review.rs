//! A Security Review end to end over the daemon's host (`SecurityReviewHost`):
//! one run over the two fixture origins with a scripted agent that declines
//! every turn. Otto's own checks still confirm the IDOR (with request ids),
//! the Coverage names each declined lane, and no password or token reaches
//! the SQLite file, the data dir, the event stream or the transcripts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_agent_protocol::{scripted, AgentRuntime, RuntimeConfig, SessionManagerHost};
use otto_core::agent_runtime::RuntimeReplay;
use otto_core::cancel_signal::CancelSignal;
use otto_core::secrets::SecretStore;
use otto_flows::security::Verdict;
use otto_flows::types::{RunStatus, StartThreadFlowReq};
use otto_flows::{FlowsService, RuntimeFlowExecutor, SecurityHost};
use otto_ide::http::security_targets::{review_job, review_targets};
use otto_security::review::fixture::{Fixture, ALICE, BOB, PARTNER_TOKEN};
use otto_security::review::profiles::{
    self, Extract, Inject, InjectAs, Kind, LoginSpec, ProfileSpec, Role, Secret, Source,
};
use otto_security::review::targets::{self, ConfirmTarget, Environment, TargetSpec};
use otto_server::modules::SecurityReviewHost;
use otto_server::test_support::MemorySecrets;
use serde_json::{json, Value};

/// Every file under `dir`, as bytes (the database, its WAL, transcripts…).
fn files(dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.push((path.display().to_string(), bytes));
        }
    }
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// A confirmed local target over `repo`, with its accounts.
async fn target(
    pool: &otto_state::DbPool,
    secrets: &Arc<dyn SecretStore>,
    (ws, user): (&str, &str),
    (name, url, repo): (&str, String, &Path),
    accounts: Vec<(ProfileSpec, Secret)>,
) -> (String, Vec<String>) {
    let spec = TargetSpec {
        name: name.into(),
        base_url: url,
        repo_path: repo.to_string_lossy().into_owned(),
        environment: Environment::Local,
        allow_private: true,
        ..TargetSpec::default()
    };
    let t = targets::create(pool, ws, user, spec).await.unwrap();
    let seen = targets::resolve(&t.spec).await.unwrap();
    let confirm = ConfirmTarget {
        addresses: seen.addresses,
        allow_private: true,
        acknowledged: true,
        typed_host: None,
    };
    targets::confirm(pool, &t.id, user, confirm).await.unwrap();
    let mut ids = Vec::new();
    for (spec, secret) in accounts {
        ids.push(
            profiles::create(pool, secrets, &t.id, spec, secret)
                .await
                .unwrap()
                .id,
        );
    }
    (t.id, ids)
}

fn login(name: &str, role: Role, (username, password): (&str, &str)) -> (ProfileSpec, Secret) {
    let spec = ProfileSpec {
        name: name.into(),
        role,
        kind: Kind::Login,
        login: Some(LoginSpec {
            path: "/api/login".into(),
            body_template: r#"{"username":"{{username}}","password":"{{password}}"}"#.into(),
            extract: Extract {
                from: Source::Json,
                name: "$.data.token".into(),
            },
            ..LoginSpec::default()
        }),
        inject: Inject {
            as_: InjectAs::Bearer,
            name: String::new(),
        },
        ..ProfileSpec::default()
    };
    let secret = Secret::Login {
        username: username.into(),
        password: password.into(),
    };
    (spec, secret)
}

/// A role-primary account the runs below never pick.
const UNPICKED: &str = "unpicked-admin-4d2c";

fn unpicked_admin() -> (ProfileSpec, Secret) {
    let spec = ProfileSpec {
        name: "admin".into(),
        role: Role::Primary,
        kind: Kind::Static,
        inject: Inject {
            as_: InjectAs::Header,
            name: "x-otto-probe".into(),
        },
        ..ProfileSpec::default()
    };
    let secret = Secret::Static {
        value: UNPICKED.into(),
    };
    (spec, secret)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_targets_every_agent_declining_otto_confirms_the_idor_and_keeps_no_secret() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let pool = otto_state::open(&temp.path().join("otto.db"))
        .await
        .unwrap();
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("sec-review", "unused", "Reviewer", true)
        .await
        .unwrap();
    // Two repositories the route discovery reads: the api's and the partner's.
    let root = temp.path().join("ws");
    for (repo, code) in [
        (
            "api",
            "const router = express.Router();\n\
             router.get('/api/public/orders', listOrders);\n\
             router.get('/api/my/orders', requireAuth, myOrders);\n\
             router.get('/api/orders/:id', requireAuth, getOrder);\n\
             router.get('/api/legacy/me', requireAuth, legacyMe);\n",
        ),
        (
            "partner",
            "const router = express.Router();\nrouter.get('/v1/me', requireAuth, me);\n",
        ),
    ] {
        std::fs::create_dir_all(root.join(repo)).unwrap();
        std::fs::write(root.join(repo).join("server.js"), code).unwrap();
    }
    let workspaces = otto_state::WorkspacesRepo::new(pool.clone());
    let ws = workspaces
        .create("Security review", root.to_str().unwrap(), &user.id)
        .await
        .unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::default());
    let fixture = Fixture::start().await;
    let owner = (ws.id.as_str(), user.id.as_str());
    let (api, api_accounts) = target(
        &pool,
        &secrets,
        owner,
        ("api", fixture.api_url(), &root.join("api")),
        vec![
            login("alice", Role::Primary, ALICE),
            login("bob", Role::Secondary, BOB),
            unpicked_admin(),
        ],
    )
    .await;
    let operator = ProfileSpec {
        name: "operator".into(),
        kind: Kind::Static,
        inject: Inject {
            as_: InjectAs::Header,
            name: "x-partner-key".into(),
        },
        ..ProfileSpec::default()
    };
    let (partner, partner_accounts) = target(
        &pool,
        &secrets,
        owner,
        ("partner", fixture.partner_url(), &root.join("partner")),
        vec![(
            operator,
            Secret::Static {
                value: PARTNER_TOKEN.into(),
            },
        )],
    )
    .await;

    // The daemon's flow service on the scripted fake Claude.
    let (events, mut rx) = tokio::sync::broadcast::channel(4096);
    let seen_events = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = seen_events.clone();
    tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            sink.lock()
                .unwrap()
                .push(serde_json::to_string(&event).unwrap());
        }
    });
    let manager = Arc::new(otto_sessions::SessionManager::new(
        otto_state::SessionsRepo::new(pool.clone()),
        events.clone(),
        otto_sessions::ProviderRegistry::new(None),
    ));
    let host = SessionManagerHost {
        manager: manager.clone(),
        workspaces,
        publish: Box::new(|_| {}),
        notices: otto_agent_protocol::attention::AttentionNotices::new(
            otto_state::NotificationsRepo::new(pool.clone()),
            Arc::new(|_| {}),
        ),
    };
    let fake_state = temp.path().join("native-state");
    let runtime = AgentRuntime::new(
        otto_state::AgentRuntimeRepo::new(pool.clone()),
        Arc::new(host),
        scripted::drivers(),
        RuntimeConfig {
            attachments_dir: data_dir.join("attachments"),
            transport: Some(scripted::transport(vec![(
                "OTTO_FAKE_STATE_DIR".into(),
                fake_state.to_string_lossy().into_owned(),
            )])),
            ..RuntimeConfig::default()
        },
    );
    let svc = FlowsService::with_executor(
        pool.clone(),
        events.clone(),
        Arc::new(RuntimeFlowExecutor::new(
            runtime.clone(),
            manager,
            pool.clone(),
            events,
        )),
        data_dir.join("flow-worktrees"),
    );
    let host = Arc::new(SecurityReviewHost {
        pool: pool.clone(),
        data_dir: data_dir.clone(),
        ide: Arc::new(otto_ide::IdeEngine::new(data_dir.clone())),
        secrets: secrets.clone(),
    });
    svc.set_security_host(host.clone());

    let roles: serde_json::Map<_, _> = [
        "planner",
        "plan_reviewer",
        "implementer",
        "task_reviewer",
        "lens_reviewer",
        "skeptic",
        "fixer",
        "summarizer",
        "scanner",
    ]
    .into_iter()
    .map(|role| (role.to_string(), json!({"provider": "claude"})))
    .collect();
    let req = StartThreadFlowReq {
        preset_id: "/security".into(),
        root_session_id: None,
        title: Some("Review the gateways".into()),
        prompt: "Review the api and the partner\nOTTO_FAKE: reply {\"declined\":{\"reason\":\"not allowed here\"}}"
            .into(),
        cwd: ws.root_path.clone(),
        skills: vec![],
        external_links: vec![],
        instructions: String::new(),
        config_override: Some(json!({
            "roles": roles, "min_free_disk_gb": 0, "max_ram_percent": 100,
            "security": {
                "checks": ["dast"],
                "lanes": ["access_control", "exposure"],
                "targets": [
                    {"target_id": api, "primary": api_accounts[0], "secondary": api_accounts[1]},
                    {"target_id": partner, "primary": partner_accounts[0]},
                ],
                "fix": false,
            },
        })),
        attachments: vec![],
     branch: None, base: None, };
    let run = svc
        .start_by(ws.id.clone(), user.id.clone(), req, true)
        .await
        .unwrap();
    let id = run.run.id.clone();
    let snap = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let snap = svc.snapshot(&id).await.unwrap();
            assert_ne!(
                snap.run.status,
                RunStatus::Failed,
                "{:?}",
                snap.run.error_message
            );
            if snap.run.status == RunStatus::Completed {
                return snap;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the review completes though every agent declines");

    // The run's picks, not the targets' roles: the unpicked role-primary
    // account never logged in.
    assert!(
        !(fixture.header_values().iter()).any(|v| v.contains(UNPICKED)),
        "a request carried the unpicked admin's credential"
    );

    // Otto's checks reported on both targets; the IDOR stands confirmed with
    // the two requests that show it, each in the run's log.
    let on = |target: &str| -> Vec<_> {
        (snap.findings.iter())
            .filter(|f| f.meta.get("target").and_then(Value::as_str) == Some(target))
            .collect()
    };
    for target in ["api", "partner"] {
        assert!(
            !on(target).is_empty(),
            "no daemon finding on {target}: {:#?}",
            snap.findings
        );
    }
    let lens = |l: &str| on("api").into_iter().find(|f| f.lens == l);
    let idor = lens("security:d6").expect("D6 recorded the IDOR");
    assert_eq!(idor.verdict, Some(Verdict::Confirmed), "{idor:#?}");
    let ids: Vec<&str> = (idor.meta["request_ids"].as_array().unwrap().iter())
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(ids.len(), 2, "{idor:#?}");
    for rid in &ids {
        let record = host.request(&id, rid).await.unwrap();
        assert!(
            record["path"]
                .as_str()
                .unwrap_or_default()
                .contains("/api/orders/"),
            "{record}"
        );
    }
    let open = lens("security:d5").expect("D5 recorded the unauthenticated route");
    assert_eq!(open.verdict, Some(Verdict::Confirmed), "{open:#?}");

    // The Coverage names each declined lane.
    let summary = snap.run.summary_markdown.clone().unwrap_or_default();
    let coverage = summary
        .split("## Coverage")
        .nth(1)
        .unwrap_or_else(|| panic!("{summary}"));
    for lane in ["L1 Access control", "L5 Exposure"] {
        let line = coverage
            .lines()
            .find(|l| l.contains(lane))
            .unwrap_or_else(|| panic!("{coverage}"));
        assert!(line.contains("declined by claude"), "{line}");
    }

    // No credential anywhere: the SQLite file (and WAL), the data dir, the
    // fake agents' state, the events, the transcripts.
    let mut secrets_seen: Vec<String> = fixture.issued_tokens();
    assert!(!secrets_seen.is_empty(), "the checks logged in");
    secrets_seen.extend([
        ALICE.1.into(),
        BOB.1.into(),
        PARTNER_TOKEN.into(),
        UNPICKED.into(),
    ]);
    let mut transcripts = String::new();
    for agent in &snap.agents {
        if let Some(thread) = &agent.session_id {
            if let Ok(replay) = runtime.replay(thread, 0).await {
                let text = match replay {
                    RuntimeReplay::Snapshot { snapshot, .. } => serde_json::to_string(&snapshot),
                    RuntimeReplay::Events { events, .. } => serde_json::to_string(&events),
                };
                transcripts.push_str(&text.unwrap());
            }
        }
    }
    assert!(
        !transcripts.is_empty(),
        "the agents' threads have transcripts"
    );
    runtime.shutdown().await;
    pool.close().await;
    let mut all = Vec::new();
    files(temp.path(), &mut all);
    let events = seen_events.lock().unwrap().join("\n");
    for secret in &secrets_seen {
        for (path, bytes) in &all {
            assert!(!contains(bytes, secret), "a credential is stored in {path}");
        }
        assert!(
            !events.contains(secret.as_str()),
            "a credential went out as an event"
        );
        assert!(
            !transcripts.contains(secret.as_str()),
            "a credential is in a transcript"
        );
    }
}

/// A cancelled run's job sends nothing more: no target is reached.
#[tokio::test]
async fn a_cancelled_review_job_sends_no_request() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("otto.db"))
        .await
        .unwrap();
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("sec-cancel", "unused", "Reviewer", true)
        .await
        .unwrap();
    let root = temp.path().join("ws");
    std::fs::create_dir_all(root.join("api")).unwrap();
    std::fs::write(
        root.join("api/server.js"),
        "const router = express.Router();\nrouter.get('/api/public/orders', listOrders);\n",
    )
    .unwrap();
    let ws = otto_state::WorkspacesRepo::new(pool.clone())
        .create("Cancel", root.to_str().unwrap(), &user.id)
        .await
        .unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::default());
    let fixture = Fixture::start().await;
    let (api, accounts) = target(
        &pool,
        &secrets,
        (ws.id.as_str(), user.id.as_str()),
        ("api", fixture.api_url(), &root.join("api")),
        vec![login("alice", Role::Primary, ALICE)],
    )
    .await;
    let picks = [(api, Some(accounts[0].clone()), None)];
    let loaded = review_targets(&pool, &ws.id, &picks).await.unwrap();
    let ide = otto_ide::IdeEngine::new(temp.path().join("data"));
    let client = ide.review_client(&pool, &secrets);
    let cancel = CancelSignal::new();
    cancel.cancel();
    let checks = ["dast".to_string(), "nuclei".into(), "zap".into()];
    let job = review_job(
        &ide.security,
        &client,
        "run-cancelled",
        &loaded,
        &checks,
        &[root.join("api")],
        &cancel,
    )
    .await;
    assert!(fixture.arrivals().is_empty(), "{job}");
    assert!(job["notes"].to_string().contains("cancelled"), "{job}");
}

/// POST `body` to `uri` on the IDE router as `user` (the auth middleware's extension).
async fn post_as(
    app: &axum::Router,
    user: &otto_core::domain::User,
    uri: &str,
    body: Value,
) -> (axum::http::StatusCode, Value) {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let mut req = axum::http::Request::post(uri)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    req.extensions_mut()
        .insert(otto_core::auth::AuthUser(user.clone()));
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// The set-up wizard's "Add target" exactly as it sends it for a Production
/// target: an https staging URL, the disabled rate field's forced 1 req/s, no
/// excludes or expected notes, an absolute repository picked with Browse….
/// It is saved safe and unconfirmed; a repository outside the workspace is
/// refused with the folder it must be in, a missing one says so.
#[tokio::test]
async fn the_wizard_s_production_target_is_saved_and_a_refusal_says_what_to_pick() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_server::test_support::mem_pool().await;
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("sec-setup", "unused", "Reviewer", true)
        .await
        .unwrap();
    let root = temp.path().join("ws");
    std::fs::create_dir_all(root.join("shop")).unwrap();
    std::fs::create_dir_all(temp.path().join("elsewhere")).unwrap();
    let ws = otto_state::WorkspacesRepo::new(pool.clone())
        .create("Shop", root.to_str().unwrap(), &user.id)
        .await
        .unwrap();
    let ctx = otto_server::ServerCtx::for_tests(&pool, temp.path().join("data")).await;
    let app = otto_ide::api_router(Arc::new(ctx));
    let uri = format!("/workspaces/{}/security-targets", ws.id);
    let body = |name: &str, repo: &Path| {
        json!({"name": name, "base_url": "https://staging.example.com", "repo_path": repo,
            "environment": "production", "unsafe_methods_ok": false, "path_excludes": [],
            "expected": [], "rate_rps": 1})
    };

    let (status, saved) = post_as(&app, &user, &uri, body("shop", &root.join("shop"))).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["environment"], "production");
    assert_eq!(saved["base_url"], "https://staging.example.com");
    assert_eq!(saved["rate_rps"], 1.0);
    assert_eq!(saved["allowed_methods"], json!(["GET", "HEAD", "OPTIONS"]));
    assert_eq!(saved["path_excludes"], json!([]));
    assert_eq!(
        saved["confirmation"],
        Value::Null,
        "a new target is unconfirmed"
    );
    assert_eq!(saved["profiles"], json!([]));

    let outside = temp.path().join("elsewhere");
    let (status, refused) = post_as(&app, &user, &uri, body("other", &outside)).await;
    assert_eq!(status, 400, "{refused}");
    let text = refused.to_string();
    assert!(
        text.contains(root.to_str().unwrap()),
        "names the workspace folder: {text}"
    );

    let (status, missing) = post_as(&app, &user, &uri, body("gone", &root.join("nope"))).await;
    assert_eq!(status, 400, "{missing}");
    assert!(
        missing.to_string().contains("There is no folder at"),
        "{missing}"
    );
}

/// A target's repository may be in any workspace the person may open, or
/// inside a repository registered in one; a workspace they are not a member
/// of, or a folder of no workspace, is refused with what is allowed, and a
/// missing folder says so.
#[tokio::test]
async fn a_target_s_repository_may_be_in_any_of_the_person_s_workspaces() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_server::test_support::mem_pool().await;
    let users = otto_state::UsersRepo::new(pool.clone());
    let owner = users
        .create("owner", "unused", "Owner", true)
        .await
        .unwrap();
    let person = users
        .create("person", "unused", "Person", false)
        .await
        .unwrap();
    let dir = |rel: &str| {
        let path = temp.path().join(rel);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let workspaces = otto_state::WorkspacesRepo::new(pool.clone());
    let mut made = Vec::new();
    for (name, root, creator) in [
        ("Shop", "shop-ws", &person.id),
        ("Billing", "billing-ws", &owner.id),
        ("Payroll", "payroll-ws", &owner.id),
    ] {
        dir(&format!("{root}/api"));
        let root = temp.path().join(root);
        made.push(
            workspaces
                .create(name, root.to_str().unwrap(), creator)
                .await
                .unwrap(),
        );
    }
    let [shop, billing, payroll] = <[_; 3]>::try_from(made).unwrap();
    workspaces
        .set_member(
            &billing.id,
            &person.id,
            otto_core::domain::WorkspaceRole::Viewer,
        )
        .await
        .unwrap();
    let git = otto_state::GitStore::new(pool.clone());
    for (ws, path) in [
        (&billing, dir("vendor/ledger")),
        (&payroll, dir("vendor/salaries")),
    ] {
        git.create_repo(otto_state::NewRepo {
            workspace_id: ws.id.clone(),
            name: "vendored".into(),
            path: path.to_string_lossy().into_owned(),
            remote_url: None,
            provider: None,
            git_account_id: None,
        })
        .await
        .unwrap();
    }
    let ctx = otto_server::ServerCtx::for_tests(&pool, temp.path().join("data")).await;
    let app = otto_ide::api_router(Arc::new(ctx));
    let uri = format!("/workspaces/{}/security-targets", shop.id);
    let save = |name: &str, repo: PathBuf| {
        let body = json!({"name": name, "base_url": "https://staging.example.com",
            "repo_path": repo, "environment": "staging"});
        let (app, person, uri) = (app.clone(), person.clone(), uri.clone());
        async move { post_as(&app, &person, &uri, body).await }
    };

    for (name, allowed, repo) in [
        ("shop", "this workspace", "shop-ws/api"),
        (
            "billing",
            "another workspace of the person",
            "billing-ws/api",
        ),
        ("ledger", "a repository registered in one", "vendor/ledger"),
    ] {
        let repo = temp.path().join(repo);
        let (status, saved) = save(name, repo.clone()).await;
        assert_eq!(status, 200, "{allowed}: {saved}");
        assert_eq!(saved["repo_path"], json!(repo), "{allowed}");
    }
    for (refused, repo) in [
        (
            "a workspace the person is not in",
            temp.path().join("payroll-ws/api"),
        ),
        (
            "a repository of that workspace",
            temp.path().join("vendor/salaries"),
        ),
        ("no workspace at all", dir("elsewhere")),
    ] {
        let (status, body) = save("refused", repo).await;
        assert_eq!(status, 400, "{refused}: {body}");
        let text = body.to_string();
        assert!(text.contains("one of your workspaces"), "{refused}: {text}");
        assert!(
            text.contains(&shop.root_path),
            "{refused} names this workspace's folder: {text}"
        );
    }
    let (status, missing) = save("gone", temp.path().join("billing-ws/gone")).await;
    assert_eq!(status, 400, "{missing}");
    assert!(
        missing.to_string().contains("There is no folder at"),
        "{missing}"
    );
}
