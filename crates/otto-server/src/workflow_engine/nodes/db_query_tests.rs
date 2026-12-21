//! The DB steps against a wiremock ClickHouse (HTTP transport): read-only
//! on every connection, masking, binds, timeout and database, cancellation,
//! Write SQL guards and the db_query migration (decision 1).
use super::super::script::tests::NodeFixture;
use super::*;
use otto_core::domain::{ConnectionKind, Environment};
use otto_core::workflows::{RunScope, RunStatus};
use wiremock::matchers::{body_string_contains, method, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ROW: &str = r#"{"meta":[{"name":"email","type":"String"}],"data":[["a.b@example.com"]]}"#;

/// A ClickHouse mock that answers the settings probe; tests mount the rest.
async fn clickhouse() -> MockServer {
    let ch = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_string_contains("system.settings"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0\n"))
        .mount(&ch)
        .await;
    ch
}

async fn connection(f: &NodeFixture, ch: &MockServer, env: Environment, read_only: bool) -> Id {
    otto_state::ConnectionsRepo::new(f.ctx.pool.clone())
        .create(otto_state::NewConnection {
            workspace_id: Some(f.ws.id.clone()),
            name: "CH".into(),
            kind: ConnectionKind::Clickhouse,
            params: json!({"host":"127.0.0.1","port":ch.address().port(),"user":"default","database":"default","protocol":"http"}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: env,
            read_only,
            created_by: f.user.id.clone(),
        })
        .await
        .unwrap()
        .id
}

fn step(kind: &str, params: Value) -> Value {
    json!({"id": "db", "kind": kind, "name": "DB", "params": params})
}

/// A step stored before 0.7.12 has no `mask` / `timeout_ms`: it keeps
/// raw rows and no statement deadline, as it ran then. A new step from the
/// editor carries `mask: true` and `timeout_ms: 60000` (C-504, C-507).
#[test]
fn request_keeps_stored_steps_raw_and_unbounded_and_new_steps_masked() {
    let q = request(
        Engine::Clickhouse,
        "db_query",
        &json!({"statement": "SELECT 1"}),
        &json!({}),
    )
    .unwrap();
    assert!(
        q.read_only,
        "db_query is read-only on every connection (C-505)"
    );
    assert_eq!(q.mask, None, "a stored step's rows stay raw");
    assert_eq!(
        q.timeout_ms, None,
        "a stored step has no statement deadline"
    );
    assert_eq!(q.node, None);
    let q = request(
        Engine::Clickhouse,
        "db_query",
        &json!({"statement": "SELECT 1", "mask": true, "timeout_ms": 60_000}),
        &json!({}),
    )
    .unwrap();
    assert_eq!(q.mask, Some(true), "a new step masks (C-504)");
    assert_eq!(q.timeout_ms, Some(60_000), "and is bounded (C-507)");
    assert!(!q.confirm_write);
    let q = request(
        Engine::Clickhouse,
        "db_execute",
        &json!({"statement": "SELECT 1", "database": "shop", "timeout_ms": 9_999_999, "mask": false}),
        &json!({}),
    )
    .unwrap();
    assert!(!q.read_only);
    assert_eq!(q.mask, Some(false));
    assert_eq!(q.node.as_deref(), Some("shop"));
    assert_eq!(q.timeout_ms, Some(MAX_TIMEOUT_MS));
}

/// C-506: a value with quotes and a backslash arrives as one escaped literal
/// on every engine, never as SQL text.
#[test]
fn binds_render_a_quoted_value_per_engine() {
    let root = json!({"input": {"who": "O'Brien \"x\" \\"}});
    let binds = json!({"who": {"expr": "input.who"}, "id": 7});
    for (engine, stmt, want) in [
        (
            Engine::Mysql,
            "SELECT * FROM t WHERE n = :who AND id = :id",
            r#"SELECT * FROM t WHERE n = 'O''Brien "x" \\' AND id = 7"#,
        ),
        (
            Engine::Clickhouse,
            "SELECT * FROM t WHERE n = {who} AND id = :id",
            r#"SELECT * FROM t WHERE n = 'O''Brien "x" \\' AND id = 7"#,
        ),
        (
            Engine::Postgres,
            "SELECT * FROM t WHERE n = :who AND id = :id",
            r#"SELECT * FROM t WHERE n = 'O''Brien "x" \' AND id = 7"#,
        ),
        (
            Engine::Mongodb,
            "db.t.find({n: :who, id: :id})",
            r#"db.t.find({n: "O'Brien \"x\" \\", id: 7})"#,
        ),
        (
            Engine::Redis,
            "HGET :who :id",
            r#"HGET "O'Brien \"x\" \\" 7"#,
        ),
    ] {
        assert_eq!(
            bind(engine, stmt, Some(&binds), &root).unwrap(),
            want,
            "{engine:?}"
        );
    }
    assert_eq!(
        bind(Engine::Postgres, "SELECT ':who', x::int", None, &root).unwrap(),
        "SELECT ':who', x::int",
        "no binds: the statement is sent as written"
    );
    let err = bind(Engine::Mysql, "SELECT :missing", Some(&binds), &root).unwrap_err();
    assert!(err.to_string().contains("no value for :missing"), "{err}");
    let err = bind(
        Engine::Mysql,
        "SELECT :id",
        Some(&json!({"id": [1]})),
        &root,
    )
    .unwrap_err();
    assert!(err.to_string().contains("cannot be bound"), "{err}");
}

/// C-505: an UPDATE on a dev, non-read-only connection is refused before the
/// driver runs, and the error names the Write SQL step.
#[tokio::test]
async fn db_query_refuses_a_write_on_a_dev_connection() {
    let f = NodeFixture::new().await;
    let ch = clickhouse().await;
    Mock::given(method("POST"))
        .and(body_string_contains("UPDATE"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&ch)
        .await;
    let conn = connection(&f, &ch, Environment::Dev, false).await;
    let err = f
        .run(
            step(
                "db_query",
                json!({"connection_id": conn, "statement": "ALTER TABLE t UPDATE a = 1 WHERE 1"}),
            ),
            json!({}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Write SQL"), "{err}");
}

/// C-504 + C-506 + C-507 end to end: the bound statement reaches the server in
/// read-only mode with its deadline, and the rows handed on are masked.
#[tokio::test]
async fn db_query_sends_binds_read_only_and_masks_rows() {
    let f = NodeFixture::new().await;
    let ch = clickhouse().await;
    Mock::given(method("POST"))
        .and(body_string_contains("WHERE n = 'O''Brien'"))
        .and(query_param("readonly", "2"))
        .and(query_param("max_execution_time", "60"))
        .respond_with(ResponseTemplate::new(200).set_body_string(ROW))
        .expect(2)
        .mount(&ch)
        .await;
    let conn = connection(&f, &ch, Environment::Dev, false).await;
    // A step as the editor creates it: masked, with a 60 s limit.
    let mut params = json!({"connection_id": conn, "statement": "SELECT email FROM t WHERE n = :n", "binds": {"n": {"expr": "input.name"}}, "mask": true, "timeout_ms": 60_000});
    let input = json!({"name": "O'Brien"});
    let (masked, _) = f
        .run(step("db_query", params.clone()), input.clone())
        .await
        .unwrap();
    assert!(
        !masked.to_string().contains("a.b@example.com"),
        "masked: {masked}"
    );
    assert_eq!(masked["rows_returned"], 1);
    params["mask"] = json!(false);
    let (raw, _) = f.run(step("db_query", params), input).await.unwrap();
    assert_eq!(
        raw["rows"],
        json!([["a.b@example.com"]]),
        "mask: false keeps raw values"
    );
}

/// C-507: a run that stops mid-statement (cancel, deadline) kills the query
/// on the server instead of leaving it running.
#[tokio::test]
async fn a_dropped_step_kills_its_statement() {
    let f = NodeFixture::new().await;
    let ch = clickhouse().await;
    Mock::given(method("POST"))
        .and(body_string_contains("SELECT sleep"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(20))
                .set_body_string(ROW),
        )
        .mount(&ch)
        .await;
    Mock::given(method("POST"))
        .and(body_string_contains("KILL QUERY"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&ch)
        .await;
    let conn = connection(&f, &ch, Environment::Dev, false).await;
    let seen = |what: &'static str| {
        let ch = &ch;
        async move {
            for _ in 0..100 {
                let got = ch.received_requests().await.unwrap_or_default();
                if got
                    .iter()
                    .any(|r| String::from_utf8_lossy(&r.body).contains(what))
                {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        }
    };
    let run = f.run(
        step(
            "db_query",
            json!({"connection_id": conn, "statement": "SELECT sleep(3)"}),
        ),
        json!({}),
    );
    tokio::select! {
        _ = run => panic!("the statement returned before the run stopped"),
        started = seen("SELECT sleep") => assert!(started, "the statement never reached the server"),
    }
    assert!(seen("KILL QUERY").await, "no KILL QUERY reached the server");
}

/// C-509 at run: read-only and production connections refuse a Write SQL step.
#[tokio::test]
async fn write_sql_is_refused_on_read_only_and_production_connections() {
    let f = NodeFixture::new().await;
    let ch = clickhouse().await;
    Mock::given(method("POST"))
        .and(body_string_contains("INSERT"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&ch)
        .await;
    let write = |conn: &Id| {
        step(
            "db_execute",
            json!({"connection_id": conn, "statement": "INSERT INTO t VALUES (1)", "allow_write": {"by": "root", "at": "2026-12-08"}}),
        )
    };
    let ro = connection(&f, &ch, Environment::Dev, true).await;
    let err = f.run(write(&ro), json!({})).await.unwrap_err();
    assert!(err.to_string().contains("read-only connection"), "{err}");
    let prod = connection(&f, &ch, Environment::Prod, false).await;
    let err = f.run(write(&prod), json!({})).await.unwrap_err();
    assert!(err.to_string().contains("Production"), "{err}");
}

/// A stored Redis `KEYS` read is a read: the migration leaves it a
/// db_query (the read-only gate refuses KEYS, but not as a write).
#[tokio::test]
async fn a_stored_redis_keys_read_stays_a_db_query() {
    let f = NodeFixture::new().await;
    let conn = otto_state::ConnectionsRepo::new(f.ctx.pool.clone())
        .create(otto_state::NewConnection {
            workspace_id: Some(f.ws.id.clone()),
            name: "Cache".into(),
            kind: ConnectionKind::Redis,
            params: json!({"host": "127.0.0.1", "port": 6379}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: Environment::Dev,
            read_only: false,
            created_by: f.user.id.clone(),
        })
        .await
        .unwrap()
        .id;
    let mut graph: WorkflowGraph = serde_json::from_value(json!({"nodes": [
        {"id": "keys", "kind": "db_query", "name": "Keys", "params": {"connection_id": conn, "statement": "KEYS session:*"}},
        {"id": "del", "kind": "db_query", "name": "Del", "params": {"connection_id": conn, "statement": "DEL session:1"}}
    ], "edges": []}))
    .unwrap();
    legacy_writes(&f.ctx, &mut graph, Some("2026-12-01")).await;
    assert_eq!(graph.nodes[0].kind, "db_query", "KEYS reads");
    assert_eq!(graph.nodes[1].kind, "db_execute", "DEL writes");
}

/// Decision 1: a workflow stored before the change, whose db_query writes,
/// loads as an allowed Write SQL step and still runs its write; a read stays
/// a read. A step saved after the change gets no allow_write.
#[tokio::test]
async fn a_stored_db_query_write_migrates_and_still_runs() {
    let f = NodeFixture::new().await;
    let ch = clickhouse().await;
    Mock::given(method("POST"))
        .and(body_string_contains("INSERT INTO t VALUES (1)"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&ch)
        .await;
    Mock::given(method("POST"))
        .and(body_string_contains("SELECT 42"))
        .respond_with(ResponseTemplate::new(200).set_body_string(ROW))
        .expect(1)
        .mount(&ch)
        .await;
    let conn = connection(&f, &ch, Environment::Dev, false).await;
    let edge = |id: &str, from: &str, to: &str| json!({"id": id, "source": from, "target": to});
    let stored: WorkflowGraph = serde_json::from_value(json!({"nodes": [
        {"id": "start", "kind": "manual_trigger", "name": "Start"},
        {"id": "write", "kind": "db_query", "name": "Write", "params": {"connection_id": conn, "statement": "INSERT INTO t VALUES (1)"}},
        {"id": "read", "kind": "db_query", "name": "Read", "params": {"connection_id": conn, "statement": "SELECT 42"}}
    ], "edges": [edge("e1", "start", "write"), edge("e2", "write", "read")]}))
    .unwrap();
    let repo = WorkflowsRepo::new(f.ctx.pool.clone());
    let wf = repo
        .create(&f.ws.id, "Legacy", "", "", &stored, &f.user.id)
        .await
        .unwrap();

    let mut loaded = repo.get(&wf.id).await.unwrap().graph;
    legacy_writes(&f.ctx, &mut loaded, Some("2026-12-01")).await;
    assert_eq!(loaded.nodes[1].kind, "db_execute");
    assert_eq!(
        loaded.nodes[1].params["allow_write"],
        json!({"by": MIGRATED, "at": "2026-12-01"})
    );
    assert_eq!(loaded.nodes[2].kind, "db_query", "a read stays a read");
    otto_workflows::validation::ensure_valid(&loaded).expect("the migrated graph runs");

    let mut saved = stored.clone();
    legacy_writes(&f.ctx, &mut saved, None).await;
    assert_eq!(saved.nodes[1].kind, "db_execute");
    assert!(saved.nodes[1].params.get("allow_write").is_none());
    assert!(
        otto_workflows::validation::ensure_valid(&saved).is_err(),
        "a new write needs approval or allow_write"
    );

    let run = repo
        .create_run(&wf.id, &f.ws.id, &json!({}), Some(&f.user.id))
        .await
        .unwrap();
    let wf = repo.get(&wf.id).await.unwrap();
    run_workflow(
        f.ctx.clone(),
        f.ws.clone(),
        wf,
        run.id.clone(),
        json!({}),
        RunScope::default(),
        None,
    )
    .await;
    let run = repo.get_run(&run.id).await.unwrap();
    assert_eq!(run.status, RunStatus::Success, "{:?}", run.error);
}

#[tokio::test]
async fn db_and_broker_steps_enforce_database_feature_grant() {
    use otto_core::domain::{Capability, Feature};

    let mut f = NodeFixture::new().await;
    let ch = clickhouse().await;
    let conn = connection(&f, &ch, Environment::Dev, false).await;

    let editor = otto_state::UsersRepo::new(f.ctx.pool.clone())
        .create("wf_ed", "x", "WF Editor", false)
        .await
        .unwrap();
    let grants = otto_state::GrantsRepo::new(f.ctx.pool.clone())
        .with_opt_cache(f.ctx.auth_cache.grant_cache());
    grants
        .set_grants(
            &editor.id,
            &[
                (Feature::Workflows, Capability::Edit),
                (Feature::Database, Capability::None),
            ],
        )
        .await
        .unwrap();
    f.user = editor.clone();

    let err = f
        .run(
            step(
                "db_query",
                json!({"connection_id": conn, "statement": "SELECT 1"}),
            ),
            json!({}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Forbidden(_)), "{err:?}");

    let err = f
        .run(
            step(
                "db_execute",
                json!({"connection_id": conn, "statement": "INSERT INTO t VALUES (1)", "allow_write": {"by": "root", "at": "2026-12-08"}}),
            ),
            json!({}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Forbidden(_)), "{err:?}");

    let err = f
        .run(
            step(
                "broker_peek",
                json!({"cluster_id": "c1", "topic": "orders"}),
            ),
            json!({}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Forbidden(_)), "{err:?}");

    // Upgrading Database to View still forbids db_execute (requires Edit).
    grants
        .set_grants(
            &editor.id,
            &[
                (Feature::Workflows, Capability::Edit),
                (Feature::Database, Capability::View),
            ],
        )
        .await
        .unwrap();
    let err = f
        .run(
            step(
                "db_execute",
                json!({"connection_id": conn, "statement": "INSERT INTO t VALUES (1)", "allow_write": {"by": "root", "at": "2026-12-08"}}),
            ),
            json!({}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, otto_core::Error::Forbidden(_)), "{err:?}");
}

/// A trigger armed while an editor has access must run as that editor and
/// re-check the grant when the due occurrence is actually dispatched.
#[tokio::test]
async fn scheduled_query_rechecks_expiry_after_the_trigger_was_armed() {
    use chrono::{TimeDelta, Utc};
    use otto_core::access::{
        AccessActor, AccessMode, AccessRule, ResourceKind, RuleEffect, RuleMetadata, SubjectKind,
    };
    use otto_core::domain::{Capability, Feature, WorkspaceRole};

    let mut f = NodeFixture::new().await;
    let ch = clickhouse().await;
    Mock::given(method("POST"))
        .and(body_string_contains("SELECT 42"))
        .respond_with(ResponseTemplate::new(200).set_body_string(ROW))
        .expect(1)
        .mount(&ch)
        .await;
    let conn = connection(&f, &ch, Environment::Dev, false).await;
    let owner = f.user.clone();
    f.user = otto_state::UsersRepo::new(f.ctx.pool.clone())
        .create("scheduled", "x", "Scheduled editor", false)
        .await
        .unwrap();
    otto_state::WorkspacesRepo::new(f.ctx.pool.clone())
        .set_member(&f.ws.id, &f.user.id, WorkspaceRole::Editor)
        .await
        .unwrap();
    otto_state::GrantsRepo::new(f.ctx.pool.clone())
        .set_grants(
            &f.user.id,
            &[
                (Feature::Workflows, Capability::Edit),
                (Feature::Database, Capability::Edit),
            ],
        )
        .await
        .unwrap();
    let params = json!({"connection_id":conn,"statement":"SELECT 42"});
    let graph: WorkflowGraph = serde_json::from_value(json!({"nodes":[
        {"id":"start","kind":"manual_trigger","name":"Start"},
        step("db_query",params.clone())
    ],"edges":[{"id":"e","source":"start","target":"db"}]}))
    .unwrap();
    let workflows = WorkflowsRepo::new(f.ctx.pool.clone());
    let workflow = workflows
        .create(&f.ws.id, "Maintenance", "", "", &graph, &f.user.id)
        .await
        .unwrap();
    let repo = otto_state::ResourceAccessRepo::new(f.ctx.pool.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &conn)
        .await
        .unwrap();
    policy.mode = AccessMode::Enforced;
    let end = Utc::now() + TimeDelta::seconds(2);
    let navigation = AccessRule {
        id: "navigate".into(),
        subject_kind: SubjectKind::User,
        subject_id: f.user.id.clone(),
        effect: RuleEffect::Allow,
        operations: vec!["discover".into()],
        children: None,
        grantable_operations: vec![],
        credential_connection_id: None,
        metadata: None,
    };
    policy.rules = vec![
        AccessRule {
            id: "maintenance".into(),
            operations: vec!["db_query".into(), "db_data".into()],
            metadata: Some(RuleMetadata {
                expires_at: Some(end),
                ..Default::default()
            }),
            ..navigation.clone()
        },
        navigation,
    ];
    repo.put_policy(
        &policy,
        policy.revision,
        &AccessActor {
            real_user_id: owner.id.clone(),
            effective_user_id: None,
        },
    )
    .await
    .unwrap();
    otto_state::TriggersRepo::new(f.ctx.pool.clone())
        .create(otto_state::NewWorkflowTrigger {
            workflow_id: workflow.id.clone(),
            kind: "schedule".into(),
            enabled: true,
            spec: json!({"cadence":"once","run_at":end.to_rfc3339()}),
        })
        .await
        .unwrap();
    f.ctx
        .db_explorer
        .authorize(&conn, &f.user.id, None, "db_query")
        .await
        .unwrap();
    tokio::time::sleep((end - Utc::now()).to_std().unwrap_or_default()).await;

    otto_workflows::triggers::schedule::tick(&f.ctx, &|| false)
        .await
        .unwrap();
    let run_id = workflows
        .list_runs(&workflow.id)
        .await
        .unwrap()
        .remove(0)
        .id;
    let run = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let run = workflows.get_run(&run_id).await.unwrap();
            if !matches!(run.status, RunStatus::Running | RunStatus::Pending) {
                break run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("scheduled query settles");
    assert_eq!(run.status, RunStatus::Error, "{:?}", run.error);
    assert!(
        run.nodes.iter().any(|node| node
            .error
            .as_deref()
            .is_some_and(|e| e.contains("no_matching_allow"))),
        "{:?}",
        run.nodes
    );
    let denied = f
        .run(step("db_query", params.clone()), json!({}))
        .await
        .unwrap_err();
    assert!(
        matches!(denied, otto_core::Error::Forbidden(_)),
        "{denied:?}"
    );
    f.user = owner;
    f.run(step("db_query", params), json!({})).await.unwrap();
}
