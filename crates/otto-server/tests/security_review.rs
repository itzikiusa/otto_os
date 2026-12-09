//! A Security Review end to end over the daemon's host (`SecurityReviewHost`):
//! one run over the two fixture origins with a scripted agent that declines
//! every turn. Otto's own checks still confirm the IDOR (with request ids),
//! the Coverage names each declined lane, and no password or token reaches
//! the SQLite file, the data dir, the event stream or the transcripts.

use std::path::Path;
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
use otto_security::review::fixture::{Fixture, ALICE, BOB, CBO_TOKEN};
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
    // Two repositories the route discovery reads: the api's and the cbo's.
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
            "cbo",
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
            name: "jwt-auth".into(),
        },
        ..ProfileSpec::default()
    };
    let (cbo, cbo_accounts) = target(
        &pool,
        &secrets,
        owner,
        ("cbo", fixture.cbo_url(), &root.join("cbo")),
        vec![(
            operator,
            Secret::Static {
                value: CBO_TOKEN.into(),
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
        prompt: "Review the api and the cbo\nOTTO_FAKE: reply {\"declined\":{\"reason\":\"not allowed here\"}}"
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
                    {"target_id": cbo, "primary": cbo_accounts[0]},
                ],
                "fix": false,
            },
        })),
        attachments: vec![],
    };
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
    for target in ["api", "cbo"] {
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
        CBO_TOKEN.into(),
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
