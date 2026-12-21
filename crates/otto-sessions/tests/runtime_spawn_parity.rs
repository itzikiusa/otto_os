//! Spawn parity: a structured runtime thread gets what its terminal would —
//! no MCP servers at all for an untrusted read-only thread (a PR's reviewer),
//! the extra folders it may read, and no web search on a read-only Codex.

#![allow(clippy::disallowed_methods)]

use chrono::Utc;
use otto_core::domain::{Session, SessionKind, SessionStatus, Workspace};
use otto_pty::CommandSpec;
use otto_sessions::manager::RuntimeMcpDelivery;
use otto_sessions::{ProviderRegistry, SessionManager};
use otto_state::SessionsRepo;
use serde_json::json;
use tokio::sync::broadcast;

fn session(provider: &str, cwd: &str, meta: serde_json::Value) -> Session {
    Session {
        id: format!("rt-{provider}"),
        workspace_id: "ws-1".into(),
        kind: SessionKind::Agent,
        provider: provider.into(),
        title: "T".into(),
        status: SessionStatus::Running,
        cwd: cwd.into(),
        provider_session_id: None,
        connection_id: None,
        created_by: "u1".into(),
        created_at: Utc::now(),
        last_active_at: Utc::now(),
        archived: false,
        meta,
    }
}

async fn rig() -> (tempfile::TempDir, SessionManager, Workspace, String) {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("project");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws_str = ws_dir.to_string_lossy().into_owned();
    let pool = otto_state::open(&dir.path().join("state.db"))
        .await
        .unwrap();
    let (events, _rx) = broadcast::channel(16);
    let mgr = SessionManager::new(SessionsRepo::new(pool), events, ProviderRegistry::new(None))
        .with_data_dir(dir.path().join("data"));
    let ws = Workspace {
        id: "ws-1".into(),
        name: "W".into(),
        root_path: ws_str.clone(),
        settings: json!({}),
        archived: false,
        created_at: Utc::now(),
    };
    (dir, mgr, ws, ws_str)
}

fn spec(program: &str, args: &[&str]) -> CommandSpec {
    CommandSpec {
        program: program.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        cwd: None,
        env: Vec::new(),
    }
}

#[tokio::test]
async fn custom_thread_resume_requires_the_registered_command_even_when_disabled() {
    let (_dir, mgr, ws, cwd) = rig().await;
    let alias = "team-agent";
    let providers = mgr.providers();
    providers.reload(Some(&json!({
        "team-agent": {"cmd": "/usr/bin/true", "model_family": "pi"}
    })));
    let mut s = session(
        alias,
        &cwd,
        json!({"runtime":"structured", "provider_slug":alias, "runtime_driver":"pi"}),
    );
    s.provider_session_id = Some("existing".into());

    // Disabling a provider hides it from new threads. Its original spec
    // remains available for an existing session, as it does for the PTY.
    providers.set_disabled(&[alias]);
    let mut cmd = spec("pi", &["--mode", "rpc"]);
    mgr.prepare_runtime_spawn(&ws, &s, &mut cmd, vec![], RuntimeMcpDelivery::Protocol)
        .await
        .unwrap();
    assert_eq!(cmd.program, "/usr/bin/true");

    providers.reload(None);
    assert!(providers.build_spec(alias, "existing", &cwd, true).is_err());
    let mut cmd = spec("pi", &["--mode", "rpc"]);
    let err = mgr
        .prepare_runtime_spawn(&ws, &s, &mut cmd, vec![], RuntimeMcpDelivery::Protocol)
        .await
        .expect_err("a deleted alias must never fall back to the default Pi login");
    assert!(err.to_string().contains(alias), "{err}");
}

#[tokio::test]
async fn custom_thread_resume_requires_the_original_driver() {
    let (_dir, mgr, ws, cwd) = rig().await;
    let alias = "team-agent";
    let mut s = session(
        alias,
        &cwd,
        json!({"runtime":"structured", "provider_slug":alias, "runtime_driver":"pi"}),
    );
    s.provider_session_id = Some("existing".into());
    mgr.providers().reload(Some(&json!({
        "team-agent": {"cmd": "/usr/bin/true", "model_family": "codex"}
    })));
    let mut cmd = spec("pi", &["--mode", "rpc"]);
    let err = mgr
        .prepare_runtime_spawn(&ws, &s, &mut cmd, vec![], RuntimeMcpDelivery::Protocol)
        .await
        .expect_err("a Pi conversation cannot resume on a replacement Codex command");
    assert!(err.to_string().contains(alias), "{err}");
}

#[tokio::test]
async fn explicit_codex_home_survives_workspace_context_on_terminal_and_thread_launch() {
    use otto_core::hooks::{PreSpawnHook, SessionSpawnContext, SpawnInjection};

    // The PTY trust and transcript helpers must never see the developer's
    // profile. Give this test its own HOME without mutating the test process.
    if std::env::var_os("OTTO_TEST_CUSTOM_CODEX_HOME").is_none() {
        let home = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "explicit_codex_home_survives_workspace_context_on_terminal_and_thread_launch",
            ])
            .env("OTTO_TEST_CUSTOM_CODEX_HOME", "1")
            .env("OTTO_E2E", "1")
            .env_remove("OTTO_E2E_AGENT_BIN")
            .env_remove("OTTO_TRANSCRIPT_ROOTS")
            .env("HOME", home.path())
            .env("CODEX_HOME", home.path().join("default"))
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    struct Context;
    impl PreSpawnHook for Context {
        fn before_spawn(&self, _: &Workspace, _: &str, _: &str) -> SpawnInjection {
            SpawnInjection {
                args: vec![],
                env: vec![("CODEX_HOME".into(), "default-login-shadow".into())],
            }
        }
        fn resume_injection(&self, _: &str, _: &str) -> SpawnInjection {
            SpawnInjection::default()
        }
        fn before_spawn_session(
            &self,
            _: &Workspace,
            _: &str,
            _: &str,
            context: &SessionSpawnContext,
        ) -> SpawnInjection {
            SpawnInjection {
                args: vec![
                    format!(
                        "--context-owner={}",
                        context.viewer.as_deref().unwrap_or_default()
                    ),
                    "--context-added".into(),
                    "-c".into(),
                    "developer_instructions=WORKSPACE".into(),
                ],
                env: vec![(
                    "CODEX_HOME".into(),
                    context
                        .provider_home
                        .as_ref()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                )],
            }
        }
    }
    let (dir, mgr, ws, cwd) = rig().await;
    let mgr = mgr.with_pre_spawn_hook(std::sync::Arc::new(Context));
    let pool = otto_state::open(&dir.path().join("state.db"))
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('u1', 'u', 'x', 'U', 0, ?)")
        .bind(Utc::now().to_rfc3339()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO workspaces (id, name, root_path, created_at) VALUES (?, 'W', ?, ?)")
        .bind(&ws.id)
        .bind(&cwd)
        .bind(Utc::now().to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    let home = dir.path().join("work").to_string_lossy().into_owned();
    mgr.providers().reload(Some(&json!({
        "codex-work": {
            "cmd": "/bin/sh", "model_family": "codex",
            "args": ["-c", "printf '%s\\000' \"$@\" > observed-args; printf '%s\\n' \"$CODEX_HOME\" >> observed; exec /bin/sleep 15",
                "codex-work", "--config=developer_instructions='CUSTOM'"],
            "env": {"CODEX_HOME": home},
        }
    })));
    let req = otto_core::api::CreateSessionReq {
        kind: SessionKind::Agent,
        provider: Some("codex-work".into()),
        title: Some("Profile".into()),
        cwd: Some(cwd.clone()),
        connection_id: None,
        model: None,
        meta: None,
    };
    let terminal = mgr.create(&ws, &"u1".into(), req, None).await.unwrap();
    let observed =
        || std::fs::read_to_string(dir.path().join("project/observed")).unwrap_or_default();
    for n in 1..=2 {
        if n == 2 {
            mgr.restart(&terminal.id, None).await.unwrap();
        }
        for _ in 0..100 {
            if observed().lines().count() == n {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let actual: Vec<_> = std::fs::read_to_string(dir.path().join("project/observed-args"))
            .unwrap()
            .split_terminator('\0')
            .map(str::to_string)
            .collect();
        assert!(actual.iter().any(|arg| arg == "--context-owner=u1"));
        assert!(actual
            .iter()
            .any(|a| a == "--config=developer_instructions='CUSTOM'"));
        assert_eq!(
            otto_sessions::manager::codex_developer_instructions("codex", &actual).as_deref(),
            Some("CUSTOM\n\nWORKSPACE"),
            "PTY launch {n}"
        );
    }
    mgr.remove(&terminal.id).await.unwrap();
    let mut cmd = spec("codex", &["app-server"]);
    let s = session("codex-work", &cwd, json!({"runtime_driver":"codex"}));
    mgr.prepare_runtime_spawn(&ws, &s, &mut cmd, vec![], RuntimeMcpDelivery::Protocol)
        .await
        .unwrap();
    let thread_home = cmd
        .env
        .iter()
        .rev()
        .find(|(k, _)| k == "CODEX_HOME")
        .unwrap()
        .1
        .clone();
    assert_eq!(
        (observed(), thread_home),
        (format!("{home}\n{home}\n"), home)
    );
    assert!(cmd.args.iter().any(|arg| arg == "--context-added"));
    assert!(cmd.args.iter().any(|arg| arg == "--context-owner=u1"));
    assert_eq!(
        otto_sessions::manager::codex_developer_instructions(&cmd.program, &cmd.args).as_deref(),
        Some("CUSTOM\n\nWORKSPACE")
    );
}

#[tokio::test]
async fn structured_project_context_is_checked_and_scoped_to_the_thread() {
    use otto_core::hooks::{PreSpawnHook, SessionSpawnContext, SpawnInjection};
    use otto_state::projects::{ProjectInput, ProjectsRepo};

    struct RecordContext;
    impl PreSpawnHook for RecordContext {
        fn before_spawn(&self, _: &Workspace, _: &str, _: &str) -> SpawnInjection {
            SpawnInjection::default()
        }
        fn resume_injection(&self, _: &str, _: &str) -> SpawnInjection {
            SpawnInjection::default()
        }
        fn before_spawn_session(
            &self,
            _: &Workspace,
            _: &str,
            _: &str,
            context: &SessionSpawnContext,
        ) -> SpawnInjection {
            SpawnInjection {
                args: vec![
                    context.namespace.clone(),
                    context.extra_context_md.clone(),
                    format!("viewer={}", context.viewer.as_deref().unwrap_or("shared")),
                ],
                env: Vec::new(),
            }
        }
    }
    let (dir, mgr, ws, cwd) = rig().await;
    let mgr = mgr.with_pre_spawn_hook(std::sync::Arc::new(RecordContext));
    let projects = ProjectsRepo::new(
        otto_state::open(&dir.path().join("state.db"))
            .await
            .unwrap(),
    );
    let project = projects
        .create(
            &ws.id,
            &"u1".into(),
            ProjectInput {
                name: "Draft".into(),
                instructions_md: "Check the test matrix first".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut s = session("pi", &cwd, json!({"project_id":project.id}));
    let mut cmd = spec("pi", &["--mode", "rpc"]);
    mgr.prepare_runtime_spawn(&ws, &s, &mut cmd, vec![], RuntimeMcpDelivery::Protocol)
        .await
        .unwrap();
    assert!(cmd.args.contains(&s.id));
    assert!(cmd.args.iter().any(|a| a == "viewer=u1"));
    assert!(cmd
        .args
        .iter()
        .any(|a| a.contains("Check the test matrix first")));

    // The ordinary launch path has no project, named account or custom home.
    // Metadata supplied by a client must never choose the viewer.
    for (owner, meta, expected) in [
        ("u2", json!({"viewer":"u1","created_by":"u1"}), "viewer=u2"),
        ("u1", json!({}), "viewer=u1"),
        ("", json!({}), "viewer=shared"),
        (" u1 ", json!({}), "viewer=shared"),
        ("root", json!({"source":"channel"}), "viewer=shared"),
    ] {
        let mut plain = session("pi", &cwd, meta);
        plain.created_by = owner.into();
        let mut cmd = spec("pi", &["--mode", "rpc"]);
        mgr.prepare_runtime_spawn(&ws, &plain, &mut cmd, vec![], RuntimeMcpDelivery::Protocol)
            .await
            .unwrap();
        assert!(cmd.args.iter().any(|arg| arg == expected), "{:?}", cmd.args);
    }

    // Reuse the same cwd for an untrusted reviewer and a different workspace.
    s.meta["read_only"] = json!(true);
    s.meta["project_settings"] = json!(false);
    let mut cmd = spec("pi", &["--mode", "rpc"]);
    mgr.prepare_runtime_spawn(&ws, &s, &mut cmd, vec![], RuntimeMcpDelivery::Protocol)
        .await
        .unwrap();
    assert!(cmd.args.iter().any(|a| a == "viewer=shared"));
    assert!(!cmd
        .args
        .iter()
        .any(|a| a.contains("Check the test matrix first")));
    s.workspace_id = "other".into();
    let other = Workspace {
        id: s.workspace_id.clone(),
        ..ws
    };
    let denied = mgr
        .prepare_runtime_spawn(&other, &s, &mut cmd, vec![], RuntimeMcpDelivery::Protocol)
        .await;
    assert!(matches!(denied, Err(otto_core::Error::Forbidden(_))));
}

/// DR-001: the browser server (opted in by meta) stands for every server a
/// thread may get; an untrusted read-only thread gets none, on either path.
#[tokio::test]
async fn an_untrusted_read_only_thread_gets_no_mcp_servers() {
    let (_dir, mgr, ws, cwd) = rig().await;
    let meta = |untrusted: bool| {
        let mut m = json!({"runtime": "structured", "read_only": true, "browser": true});
        if untrusted {
            m["project_settings"] = json!(false);
        }
        m
    };
    // Over the protocol (ACP): a trusted read-only thread keeps its servers.
    let trusted = mgr
        .prepare_runtime_spawn(
            &ws,
            &session("gemini", &cwd, meta(false)),
            &mut spec("gemini", &["--acp"]),
            Vec::new(),
            RuntimeMcpDelivery::Protocol,
        )
        .await
        .unwrap();
    assert!(
        !trusted.is_empty(),
        "the trusted thread keeps its browser server"
    );
    let untrusted = mgr
        .prepare_runtime_spawn(
            &ws,
            &session("gemini", &cwd, meta(true)),
            &mut spec("gemini", &["--acp"]),
            Vec::new(),
            RuntimeMcpDelivery::Protocol,
        )
        .await
        .unwrap();
    assert!(
        untrusted.is_empty(),
        "{:?}",
        untrusted.iter().map(|s| &s.name).collect::<Vec<_>>()
    );
    // Claude's launcher path: no --mcp-config document, only --strict-mcp-config.
    let mut claude = spec("claude", &["--output-format", "stream-json"]);
    mgr.prepare_runtime_spawn(
        &ws,
        &session("claude", &cwd, meta(true)),
        &mut claude,
        Vec::new(),
        RuntimeMcpDelivery::Launcher,
    )
    .await
    .unwrap();
    assert!(
        !claude.args.iter().any(|a| a == "--mcp-config"),
        "{:?}",
        claude.args
    );
    assert!(
        claude.args.iter().any(|a| a == "--strict-mcp-config"),
        "{:?}",
        claude.args
    );
}

/// DR-030: the extra folders reach a runtime Claude spawn as `--add-dir`, and
/// a read-only Codex thread loses `--search`.
#[tokio::test]
async fn extra_dirs_and_the_read_only_strip_reach_the_runtime_argv() {
    let (dir, mgr, ws, cwd) = rig().await;
    let extra = dir.path().join("docs").to_string_lossy().into_owned();
    let mut claude = spec("claude", &["--output-format", "stream-json"]);
    mgr.prepare_runtime_spawn(
        &ws,
        &session(
            "claude",
            &cwd,
            json!({"runtime": "structured", "extra_dirs": [extra]}),
        ),
        &mut claude,
        Vec::new(),
        RuntimeMcpDelivery::Launcher,
    )
    .await
    .unwrap();
    assert!(
        claude
            .args
            .windows(2)
            .any(|w| w == ["--add-dir".to_string(), extra.clone()]),
        "{:?}",
        claude.args
    );
    let mut codex = spec("codex", &["app-server", "--search"]);
    mgr.prepare_runtime_spawn(
        &ws,
        &session(
            "codex",
            &cwd,
            json!({"runtime": "structured", "read_only": true}),
        ),
        &mut codex,
        Vec::new(),
        RuntimeMcpDelivery::Launcher,
    )
    .await
    .unwrap();
    assert!(
        !codex.args.iter().any(|a| a == "--search"),
        "{:?}",
        codex.args
    );
}
