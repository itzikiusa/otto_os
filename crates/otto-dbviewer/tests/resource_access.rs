//! Resource/credential boundaries. Native cases use only explicitly provided
//! disposable loopback fixture ports; no developer or production profile is read.
use otto_core::access::*;
use otto_core::domain::{Capability, ConnectionKind, Environment, Feature, User};
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_dbviewer::{DbViewerService, QueryRequest};
use otto_state::resource_access::ResourceAccessRepo;
use otto_state::{ConnectionsRepo, DbExplorerRepo, DbPool, GrantsRepo, NewConnection, UsersRepo};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::sync::Arc;

struct FixtureSecrets;
impl SecretStore for FixtureSecrets {
    fn put(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
    fn get(&self, _: &str) -> Result<Option<String>> {
        Ok(Some("otto_fixture_only".into()))
    }
    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

struct Fixture {
    pool: DbPool,
    service: DbViewerService,
    root: User,
    reader: User,
    conn: Id,
    profile: Id,
    group: Id,
}
impl Fixture {
    async fn new(kind: ConnectionKind, port: u16) -> Self {
        let pool = otto_state::DbPool::from(
            SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(
                    SqliteConnectOptions::new()
                        .in_memory(true)
                        .foreign_keys(true),
                )
                .await
                .unwrap(),
        );
        otto_state::migrator().run(&pool).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "fixture", "Root", true).await.unwrap();
        let reader = users
            .create("reader", "fixture", "Reader", false)
            .await
            .unwrap();
        GrantsRepo::new(pool.clone())
            .set_grants(&reader.id, &[(Feature::Database, Capability::View)])
            .await
            .unwrap();
        let db = if kind == ConnectionKind::Postgres {
            "resourcefixture"
        } else {
            "shop"
        };
        let native_root = if kind == ConnectionKind::Postgres {
            "postgres"
        } else {
            "root"
        };
        let conns = ConnectionsRepo::new(pool.clone());
        let mut ids = Vec::new();
        for native_user in [native_root, "otto_reader"] {
            ids.push(conns.create(NewConnection {
                workspace_id: None, name: native_user.into(), kind,
                params: serde_json::json!({"host":"127.0.0.1", "port":port, "user":native_user, "db":db}),
                secret_ref: Some("fixture-secret".into()), first_command: None, section_id: None,
                environment: Environment::Dev, read_only: false, created_by: root.id.clone(),
            }).await.unwrap().id);
        }
        let conn = ids.remove(0);
        let profile = ids.remove(0);
        let repo = ResourceAccessRepo::new(pool.clone());
        let actor = AccessActor {
            real_user_id: root.id.clone(),
            effective_user_id: None,
        };
        let group = repo.create_group("readers", None, &actor).await.unwrap();
        repo.add_group_member(&group.id, &reader.id, &actor)
            .await
            .unwrap();
        let current = repo
            .get_policy(ResourceKind::Connection, &conn)
            .await
            .unwrap();
        repo.put_policy(
            &AccessPolicy {
                kind: ResourceKind::Connection,
                resource_id: conn.clone(),
                mode: AccessMode::Enforced,
                revision: current.revision,
                rules: vec![AccessRule {
                    id: "reader-grant".into(),
                    subject_kind: SubjectKind::Group,
                    subject_id: group.id.clone(),
                    effect: RuleEffect::Allow,
                    operations: ["discover", "db_browse", "db_query", "db_export"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    children: Some(vec!["shop".into()]),
                    grantable_operations: vec![],
                    credential_connection_id: Some(profile.clone()),
                    metadata: None,
                }],
            },
            current.revision,
            &actor,
        )
        .await
        .unwrap();
        let service = DbViewerService::new(
            conns,
            Arc::new(FixtureSecrets),
            DbExplorerRepo::new(pool.clone()),
        );
        Self {
            pool,
            service,
            root,
            reader,
            conn,
            profile,
            group: group.id,
        }
    }
    fn req(&self, sql: &str) -> QueryRequest {
        QueryRequest {
            statement: sql.into(),
            node: Some("shop".into()),
            confirm_write: true,
            ..Default::default()
        }
    }
    async fn revoke(&self) {
        ResourceAccessRepo::new(self.pool.clone())
            .remove_group_member(
                &self.group,
                &self.reader.id,
                &AccessActor {
                    real_user_id: self.root.id.clone(),
                    effective_user_id: None,
                },
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn grants_block_writes_exports_and_hidden_ids_before_network_and_revocation_is_live() {
    let f = Fixture::new(ConnectionKind::Mysql, 1).await;
    f.service
        .authorize(&f.conn, &f.reader.id, Some("shop"), "db_query")
        .await
        .unwrap();
    for sql in [
        "UPDATE shop.orders SET total=0",
        "SELECT 1; DROP TABLE shop.orders",
        "WITH gone AS (DELETE FROM shop.orders RETURNING *) SELECT * FROM gone",
        "SELECT lo_create(0)",
    ] {
        let error = f
            .service
            .run(&f.conn, &f.reader.id, &f.req(sql))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Forbidden(_)), "{sql}: {error:?}");
    }
    assert!(f
        .service
        .schema_children(&f.conn, &f.reader.id, "db:hidden", None)
        .await
        .is_err());
    // Source credential profiles are not visible resources through the logical grant.
    assert!(matches!(
        f.service
            .authorize(&f.profile, &f.reader.id, None, "discover")
            .await
            .unwrap_err(),
        Error::NotFound(_)
    ));
    let repo = ResourceAccessRepo::new(f.pool.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &f.conn)
        .await
        .unwrap();
    let revision = policy.revision;
    policy.rules.push(AccessRule {
        id: "deny-export".into(),
        subject_kind: SubjectKind::User,
        subject_id: f.reader.id.clone(),
        effect: RuleEffect::Deny,
        operations: vec!["db_export".into()],
        children: None,
        grantable_operations: vec![],
        credential_connection_id: None,
        metadata: None,
    });
    repo.put_policy(
        &policy,
        revision,
        &AccessActor {
            real_user_id: f.root.id.clone(),
            effective_user_id: None,
        },
    )
    .await
    .unwrap();
    assert!(f
        .service
        .guard_export(&f.conn, &f.reader.id, "SELECT 1", Some("db:shop"))
        .await
        .is_err());
    f.revoke().await;
    assert!(matches!(
        f.service
            .authorize(&f.conn, &f.reader.id, Some("shop"), "db_query")
            .await
            .unwrap_err(),
        Error::NotFound(_)
    ));
}

async fn native_fixture(kind: ConnectionKind, env: &str) {
    let port: u16 = std::env::var(env)
        .expect("explicit disposable fixture port required")
        .parse()
        .unwrap();
    let f = Fixture::new(kind, port).await;
    let candidate = ResourceAccessRepo::new(f.pool.clone())
        .get_policy(ResourceKind::Connection, &f.conn)
        .await
        .unwrap();
    f.service
        .validate_access_policy(&candidate, &f.root.id)
        .await
        .unwrap();
    let mut broad = candidate.clone();
    broad.rules[0].credential_connection_id = None;
    assert!(
        f.service
            .validate_access_policy(&broad, &f.root.id)
            .await
            .is_err(),
        "overprivileged primary credential must fail activation readiness"
    );
    let result = f
        .service
        .run(
            &f.conn,
            &f.reader.id,
            &f.req("SELECT total FROM shop.orders WHERE id=1"),
        )
        .await
        .unwrap();
    assert_eq!(result.rows[0][0], serde_json::json!(42));
    let nodes = f.service.schema_root(&f.conn, &f.reader.id).await.unwrap();
    assert_eq!(
        nodes.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(),
        vec!["shop"]
    );
    assert!(f
        .service
        .run(
            &f.conn,
            &f.reader.id,
            &f.req("SELECT * FROM hidden.secrets")
        )
        .await
        .is_err());
    // Native direct driver query also fails: Otto's parser is not the boundary.
    let config = otto_dbviewer::ResolvedConfig {
        lifecycle: None,
        engine: if kind == ConnectionKind::Mysql {
            otto_dbviewer::Engine::Mysql
        } else {
            otto_dbviewer::Engine::Postgres
        },
        host: "127.0.0.1".into(),
        port,
        user: Some("otto_reader".into()),
        password: Some("otto_fixture_only".into()),
        database: Some(
            if kind == ConnectionKind::Mysql {
                "shop"
            } else {
                "resourcefixture"
            }
            .into(),
        ),
        tls: Default::default(),
        params: serde_json::json!({}),
    };
    let driver = otto_dbviewer::Registry::new().get(config.engine);
    assert!(driver
        .run(&config, &f.req("UPDATE shop.orders SET total=0"))
        .await
        .is_err());
    assert!(driver
        .run(&config, &f.req("SELECT * FROM hidden.secrets"))
        .await
        .is_err());
    // Warm pooled credentials cannot continue after membership revocation.
    f.revoke().await;
    assert!(f
        .service
        .run(
            &f.conn,
            &f.reader.id,
            &f.req("SELECT total FROM shop.orders")
        )
        .await
        .is_err());
}

#[tokio::test]
#[ignore = "requires explicitly provisioned disposable MySQL fixture"]
async fn mysql_native_credentials_isolate_database_and_writes() {
    native_fixture(ConnectionKind::Mysql, "OTTO_RESOURCE_MYSQL_PORT").await;
}
#[tokio::test]
#[ignore = "requires explicitly provisioned disposable PostgreSQL fixture"]
async fn postgres_native_credentials_isolate_schema_and_writes() {
    native_fixture(ConnectionKind::Postgres, "OTTO_RESOURCE_PG_PORT").await;
}

/// The reviewed-change executor gate (`approved_attempt`) refuses every
/// tampered or stale claim BEFORE any driver call, so it runs on the
/// never-reached port-1 fixture in every CI run (test-quality-3-02): a
/// tampered script, a stale content hash, another executor, a requested
/// cancellation, a policy edited after the claim, and a finished attempt.
#[tokio::test]
async fn executor_gate_refuses_tampered_or_stale_claims_before_any_network() {
    use otto_state::database_changes::{
        ChangeInput, ChangeTarget, DatabaseChangesRepo, TargetSnapshot,
    };
    let f = Fixture::new(ConnectionKind::Mysql, 1).await;
    let repo = DatabaseChangesRepo::new(f.pool.clone());
    let script = "CREATE TABLE shop.gate_probe (id INT)".to_string();
    let target = ChangeTarget {
        connection_id: f.conn.clone(),
        node: "shop".into(),
    };
    let fingerprint = f
        .service
        .change_target_fingerprint(&f.conn, &f.root.id, Some("shop"))
        .await
        .unwrap();
    let access = ResourceAccessRepo::new(f.pool.clone());
    let policy = access
        .get_policy(ResourceKind::Connection, &f.conn)
        .await
        .unwrap();
    let snapshots = vec![TargetSnapshot {
        target: target.clone(),
        environment: "dev".into(),
        policy_revision: policy.revision,
        connection_fingerprint: fingerprint,
    }];
    let change = repo
        .create(
            &ChangeInput {
                title: "Gate probe".into(),
                description: String::new(),
                script: script.clone(),
                targets: vec![target],
            },
            &f.reader.id,
            &f.reader.id,
        )
        .await
        .unwrap();
    let change = repo
        .validate(&change, &f.root.id, &snapshots, &f.reader.id, &f.reader.id)
        .await
        .unwrap();
    let change = repo
        .transition(&change, "awaiting_review", &f.reader.id, &f.reader.id, "")
        .await
        .unwrap();
    let change = repo
        .transition(&change, "approved", &f.root.id, &f.root.id, "gate probe")
        .await
        .unwrap();
    let attempts = repo
        .claim(&change, &snapshots, &f.root.id, &f.root.id)
        .await
        .unwrap();
    let attempt = attempts[0].id.clone();
    repo.start_attempt(&attempt).await.unwrap();
    let refused = |e: &Error| matches!(e, Error::Forbidden(_) | Error::Conflict(_));
    let exec = |user: Id| {
        let (svc, change_id, attempt) = (&f.service, change.id.clone(), attempt.clone());
        async move {
            svc.execute_approved_change(&change_id, &attempt, &user)
                .await
        }
    };
    let set = |sql: &'static str, value: String| {
        let (pool, attempt, change_id) = (f.pool.clone(), attempt.clone(), change.id.clone());
        async move {
            let id = if sql.contains("database_changes SET") {
                change_id
            } else {
                attempt
            };
            sqlx::query(sql)
                .bind(value)
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
        }
    };

    // 1. Another executor than the one that claimed it.
    let e = exec(f.reader.id.clone()).await.unwrap_err();
    assert!(refused(&e), "other executor: {e:?}");
    // 2. A tampered script.
    let attempt_script = "UPDATE database_change_attempts SET script=? WHERE id=?";
    set(attempt_script, "DROP TABLE shop.orders".into()).await;
    let e = exec(f.root.id.clone()).await.unwrap_err();
    assert!(refused(&e), "tampered script: {e:?}");
    set(attempt_script, script.clone()).await;
    // 3. A stale content hash.
    let attempt_hash = "UPDATE database_change_attempts SET content_hash=? WHERE id=?";
    set(attempt_hash, "stale".into()).await;
    let e = exec(f.root.id.clone()).await.unwrap_err();
    assert!(refused(&e), "stale hash: {e:?}");
    set(attempt_hash, change.content_hash.clone()).await;
    // 4. A requested cancellation.
    let cancel = "UPDATE database_changes SET cancellation_requested=? WHERE id=?";
    set(cancel, "1".into()).await;
    let e = exec(f.root.id.clone()).await.unwrap_err();
    assert!(refused(&e), "cancellation requested: {e:?}");
    set(cancel, "0".into()).await;
    // 4b. The connection itself changed after the claim (test-quality-4-05):
    // same policy revision, but the target fingerprint no longer matches.
    let params: String = sqlx::query_scalar("SELECT params_json FROM connections WHERE id=?")
        .bind(&f.conn)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    let mut edited: serde_json::Value = serde_json::from_str(&params).unwrap();
    edited["host"] = serde_json::json!("10.9.9.9");
    let set_params = |value: String| {
        let (pool, conn) = (f.pool.clone(), f.conn.clone());
        async move {
            sqlx::query("UPDATE connections SET params_json=? WHERE id=?")
                .bind(value)
                .bind(conn)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    set_params(edited.to_string()).await;
    let e = exec(f.root.id.clone()).await.unwrap_err();
    assert!(
        matches!(e, Error::Conflict(_)),
        "connection edited after claim: {e:?}"
    );
    set_params(params).await;
    // 5. The access policy was edited after the claim (revision bump).
    let current = access
        .get_policy(ResourceKind::Connection, &f.conn)
        .await
        .unwrap();
    let actor = AccessActor {
        real_user_id: f.root.id.clone(),
        effective_user_id: None,
    };
    access
        .put_policy(&current, current.revision, &actor)
        .await
        .unwrap();
    let e = exec(f.root.id.clone()).await.unwrap_err();
    assert!(
        matches!(e, Error::Conflict(_)),
        "policy edited after claim: {e:?}"
    );
    // 6. A finished attempt never replays.
    repo.finish_attempt(&attempt, true).await.unwrap();
    let e = exec(f.root.id.clone()).await.unwrap_err();
    assert!(refused(&e), "finished attempt: {e:?}");
}

/// Author (reader) → validate → review → approve (root) → claim, through the
/// production persistence API, for `script` on the fixture's `shop` node.
/// Returns the repo, the approved running change and its claimed attempts.
async fn claimed_change(
    f: &Fixture,
    script: &str,
) -> (
    otto_state::database_changes::DatabaseChangesRepo,
    otto_state::database_changes::DatabaseChange,
    Vec<otto_state::database_changes::ChangeAttempt>,
) {
    use otto_state::database_changes::{
        ChangeInput, ChangeTarget, DatabaseChangesRepo, TargetSnapshot,
    };
    let repo = DatabaseChangesRepo::new(f.pool.clone());
    let target = ChangeTarget {
        connection_id: f.conn.clone(),
        node: "shop".into(),
    };
    f.service
        .preflight_approved_change(&f.conn, &f.root.id, Some("shop"), script)
        .await
        .unwrap();
    let fingerprint = f
        .service
        .change_target_fingerprint(&f.conn, &f.root.id, Some("shop"))
        .await
        .unwrap();
    let policy = ResourceAccessRepo::new(f.pool.clone())
        .get_policy(ResourceKind::Connection, &f.conn)
        .await
        .unwrap();
    let snapshots = vec![TargetSnapshot {
        target: target.clone(),
        environment: "dev".into(),
        policy_revision: policy.revision,
        connection_fingerprint: fingerprint,
    }];
    // Different real author and approver through the production persistence API.
    let change = repo
        .create(
            &ChangeInput {
                title: "Fixture schema change".into(),
                description: String::new(),
                script: script.to_owned(),
                targets: vec![target],
            },
            &f.reader.id,
            &f.reader.id,
        )
        .await
        .unwrap();
    let change = repo
        .validate(&change, &f.root.id, &snapshots, &f.reader.id, &f.reader.id)
        .await
        .unwrap();
    let change = repo
        .transition(&change, "awaiting_review", &f.reader.id, &f.reader.id, "")
        .await
        .unwrap();
    let change = repo
        .transition(
            &change,
            "approved",
            &f.root.id,
            &f.root.id,
            "fixture reviewed",
        )
        .await
        .unwrap();
    let attempts = repo
        .claim(&change, &snapshots, &f.root.id, &f.root.id)
        .await
        .unwrap();
    (repo, change, attempts)
}

async fn approved_native_fixture(kind: ConnectionKind, env: &str, partial: bool) {
    let port = std::env::var(env)
        .expect("explicit fixture port")
        .parse()
        .unwrap();
    let f = Fixture::new(kind, port).await;
    let table = format!("change_{}", otto_core::new_id().replace('-', ""));
    let create = format!("CREATE TABLE shop.{table} (id INT)");
    let script = if partial {
        format!("{create}; {create}")
    } else {
        create
    };
    let (repo, change, attempts) = claimed_change(&f, &script).await;
    repo.start_attempt(&attempts[0].id).await.unwrap();
    // A stale/tampered artifact cannot execute even though it is marked running.
    sqlx::query("UPDATE database_change_attempts SET script='DROP TABLE shop.orders' WHERE id=?")
        .bind(&attempts[0].id)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f
        .service
        .execute_approved_change(&change.id, &attempts[0].id, &f.root.id)
        .await
        .is_err());
    sqlx::query("UPDATE database_change_attempts SET script=? WHERE id=?")
        .bind(&script)
        .bind(&attempts[0].id)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE database_change_attempts SET content_hash='stale' WHERE id=?")
        .bind(&attempts[0].id)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(f
        .service
        .execute_approved_change(&change.id, &attempts[0].id, &f.root.id)
        .await
        .is_err());
    sqlx::query("UPDATE database_change_attempts SET content_hash=? WHERE id=?")
        .bind(&change.content_hash)
        .bind(&attempts[0].id)
        .execute(&f.pool)
        .await
        .unwrap();
    let result = f
        .service
        .execute_approved_change(&change.id, &attempts[0].id, &f.root.id)
        .await
        .unwrap();
    if partial {
        assert!(!result.errored, "first DDL succeeded");
        assert_eq!(result.more_results.len(), 1);
        assert!(
            result.more_results[0].errored,
            "second duplicate DDL must surface an error inside Ok(batch)"
        );
        repo.finish_attempt_progress(&attempts[0].id, false, Some(1))
            .await
            .unwrap();
        assert_eq!(
            repo.finish(&change.id, &f.root.id, &f.root.id)
                .await
                .unwrap()
                .status,
            "outcome_unknown"
        );
        let locked:i64=sqlx::query_scalar("SELECT count(*) FROM database_change_attempts WHERE connection_id=? AND state='outcome_unknown'").bind(&f.conn).fetch_one(&f.pool).await.unwrap();
        assert_eq!(locked, 1);
        let native = f
            .service
            .run(
                &f.conn,
                &f.root.id,
                &f.req(&format!("SELECT count(*) FROM shop.{table}")),
            )
            .await
            .unwrap();
        assert_eq!(
            native.rows[0][0],
            serde_json::json!(0),
            "first CREATE actually committed"
        );
        assert!(
            f.service
                .execute_approved_change(&change.id, &attempts[0].id, &f.root.id)
                .await
                .is_err(),
            "unknown attempts never replay"
        );
        return;
    }
    repo.finish_attempt(&attempts[0].id, true).await.unwrap();
    assert_eq!(
        repo.finish(&change.id, &f.root.id, &f.root.id)
            .await
            .unwrap()
            .status,
        "succeeded"
    );
    assert!(
        f.service
            .execute_approved_change(&change.id, &attempts[0].id, &f.root.id)
            .await
            .is_err(),
        "finished attempts cannot replay"
    );
    let result = f
        .service
        .run(
            &f.conn,
            &f.root.id,
            &f.req(&format!("SELECT count(*) FROM shop.{table}")),
        )
        .await
        .unwrap();
    assert_eq!(result.rows[0][0], serde_json::json!(0));
}

/// The in-flight recheck in `execute_approved_change` (service/changes.rs):
/// while the reviewed SQL runs, the claim is re-read every 500 ms, and a
/// cancellation written mid-run must stop the wait with `Forbidden` (after a
/// native cancel attempt) — not let the statement run on unsupervised.
#[tokio::test]
#[ignore = "requires explicitly provisioned disposable MySQL fixture"]
async fn mysql_cancellation_mid_run_revokes_the_executing_claim() {
    let port: u16 = std::env::var("OTTO_RESOURCE_MYSQL_PORT")
        .expect("explicit fixture port")
        .parse()
        .unwrap();
    let f = Fixture::new(ConnectionKind::Mysql, port).await;
    let table = format!("slow_{}", otto_core::new_id().replace('-', ""));
    // A real write (so it is a reviewable change) that holds the session for
    // longer than several recheck ticks. Restricted SQL refuses SLEEP(), so the
    // delay is a 10^9-row cross join of a 1000-row recursive CTE (MySQL's
    // default recursion cap).
    let script = format!(
        "CREATE TABLE shop.{table} AS WITH RECURSIVE n (i) AS \
         (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000) \
         SELECT COUNT(*) AS s FROM n a, n b, n c"
    );
    let (repo, change, attempts) = claimed_change(&f, &script).await;
    repo.start_attempt(&attempts[0].id).await.unwrap();
    let native = sqlx::MySqlPool::connect(&format!(
        "mysql://root:otto_fixture_only@127.0.0.1:{port}/shop"
    ))
    .await
    .unwrap();
    let pool = f.pool.clone();
    let change_id = change.id.clone();
    let probe = format!("%{table}%");
    // Write the cancellation only once the statement is visibly running on
    // the server, so the refusal can only come from the in-flight recheck
    // (not the pre-run claim checks).
    let canceller = tokio::spawn(async move {
        let mut seen = false;
        for _ in 0..100 {
            let running: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM information_schema.processlist \
                 WHERE info LIKE ? AND info NOT LIKE '%processlist%'",
            )
            .bind(&probe)
            .fetch_one(&native)
            .await
            .unwrap();
            if running > 0 {
                sqlx::query("UPDATE database_changes SET cancellation_requested=1 WHERE id=?")
                    .bind(&change_id)
                    .execute(&pool)
                    .await
                    .unwrap();
                seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        native.close().await;
        seen
    });
    let started = std::time::Instant::now();
    let result = f
        .service
        .execute_approved_change(&change.id, &attempts[0].id, &f.root.id)
        .await;
    assert!(
        canceller.await.unwrap(),
        "the reviewed statement never appeared in the processlist"
    );
    assert!(
        matches!(result, Err(Error::Forbidden(ref reason)) if reason.contains("revoked during execution")),
        "a mid-run cancellation must revoke the executing claim, got: {result:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the recheck must stop waiting before the statement finishes"
    );
}

#[tokio::test]
#[ignore = "requires explicitly provisioned disposable MySQL fixture"]
async fn mysql_reviewed_artifact_executes_once_and_rejects_mismatch() {
    approved_native_fixture(ConnectionKind::Mysql, "OTTO_RESOURCE_MYSQL_PORT", false).await;
}
#[tokio::test]
#[ignore = "requires explicitly provisioned disposable PostgreSQL fixture"]
async fn postgres_reviewed_artifact_executes_once_and_rejects_mismatch() {
    approved_native_fixture(ConnectionKind::Postgres, "OTTO_RESOURCE_PG_PORT", false).await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned disposable PostgreSQL fixture"]
async fn governed_root_reads_cannot_call_a_mutating_builtin_overload() {
    let port: u16 = std::env::var("OTTO_RESOURCE_PG_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let f = Fixture::new(ConnectionKind::Postgres, port).await;
    let native = sqlx::PgPool::connect(&format!(
        "postgres://postgres:otto_fixture_only@127.0.0.1:{port}/resourcefixture"
    ))
    .await
    .unwrap();
    // Fixture-only schema keeps this malicious overload away from other tests.
    let schema = format!("readonly_{}", otto_core::new_id().to_ascii_lowercase());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}; CREATE TABLE {schema}.effects (n integer); CREATE FUNCTION {schema}.lower(integer) RETURNS integer LANGUAGE plpgsql AS $$ BEGIN INSERT INTO {schema}.effects VALUES ($1); RETURN $1; END $$; REVOKE ALL ON FUNCTION {schema}.lower(integer) FROM PUBLIC;"))).execute(&native).await.unwrap();
    sqlx::query("UPDATE connections SET environment='prod',params_json=json_set(params_json,'$.__read_only_execution',0) WHERE id=?").bind(&f.conn).execute(&f.pool).await.unwrap();
    for statement in ["SELECT lower(1)", "SELECT 1; SELECT lower(1)"] {
        let req = QueryRequest {
            statement: statement.into(),
            node: Some(schema.clone()),
            confirm_write: true,
            ..Default::default()
        };
        let result = f.service.run(&f.conn, &f.root.id, &req).await;
        let error = result
            .expect_err("native read-only must reject hidden writes for root")
            .to_string();
        assert!(
            error.contains("read-only transaction"),
            "must reach the native readonly gate, got: {error}"
        );
    }
    // Streaming exports use the same native protection, including early errors.
    let export_error = f
        .service
        .export_to_writer(
            &f.conn,
            &f.root.id,
            "SELECT lower(1)",
            Some(&schema),
            otto_dbviewer::export::ExportFormat::Csv,
            None,
            otto_dbviewer::export::ExportWriter::Direct(Box::new(Vec::<u8>::new())),
        )
        .await
        .expect_err("export must refuse hidden writes")
        .to_string();
    assert!(
        export_error.contains("read-only transaction"),
        "export must reach native readonly gate, got: {export_error}"
    );
    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM {schema}.effects"
    )))
    .fetch_one(&native)
    .await
    .unwrap();
    assert_eq!(count, 0);
    // Failed read-only execution returns a clean connection for another read.
    let result = f
        .service
        .run(
            &f.conn,
            &f.root.id,
            &QueryRequest {
                statement: "SELECT 1".into(),
                node: Some(schema.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.rows[0][0], serde_json::json!(1));
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&native)
        .await
        .unwrap();
    native.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned disposable MySQL fixture"]
async fn mysql_partial_reviewed_batch_retains_unknown_lock() {
    approved_native_fixture(ConnectionKind::Mysql, "OTTO_RESOURCE_MYSQL_PORT", true).await;
}
#[tokio::test]
#[ignore = "requires explicitly provisioned disposable PostgreSQL fixture"]
async fn postgres_partial_reviewed_batch_retains_unknown_lock() {
    approved_native_fixture(ConnectionKind::Postgres, "OTTO_RESOURCE_PG_PORT", true).await;
}

#[tokio::test]
async fn governed_readonly_profile_rejects_confirmed_root_write_before_network() {
    let f = Fixture::new(ConnectionKind::Mysql, 9).await;
    sqlx::query("UPDATE connections SET read_only=1 WHERE id=?")
        .bind(&f.conn)
        .execute(&f.pool)
        .await
        .unwrap();
    let result = f
        .service
        .run(
            &f.conn,
            &f.root.id,
            &QueryRequest {
                statement: "UPDATE shop.orders SET total=0".into(),
                node: Some("shop".into()),
                confirm_write: true,
                ..Default::default()
            },
        )
        .await;
    assert!(
        matches!(result,Err(Error::Forbidden(ref reason)) if reason.contains("read-only connection"))
    );
    // The refusal names the connection and the setting that lifts it.
    let reason = result.unwrap_err().to_string();
    assert!(
        reason.contains("'root'")
            && reason.contains("turn off Read-only in the connection's settings"),
        "{reason}"
    );
}

#[tokio::test]
async fn proposed_edits_use_saved_secret_without_persisting_and_reject_delegated_forwarding() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let fixture = Fixture::new(ConnectionKind::Redis, port).await;
    let params = serde_json::json!({"host":"127.0.0.1", "port":port, "db":0});
    assert!(fixture
        .service
        .test_saved_config(
            &fixture.conn,
            &fixture.reader.id,
            ConnectionKind::Redis,
            params.clone(),
            None
        )
        .await
        .is_err());
    let before = fixture.service.get_connection(&fixture.conn).await.unwrap();
    let peer = tokio::spawn(async move {
        let mut passwords = Vec::new();
        for _ in 0..2 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let count: usize = line.trim().strip_prefix('*').unwrap().parse().unwrap();
                let mut args = Vec::new();
                for _ in 0..count {
                    line.clear();
                    socket.read_line(&mut line).await.unwrap();
                    let len: usize = line.trim().strip_prefix('$').unwrap().parse().unwrap();
                    let mut bytes = vec![0; len + 2];
                    socket.read_exact(&mut bytes).await.unwrap();
                    args.push(String::from_utf8(bytes[..len].to_vec()).unwrap());
                }
                let reply: &[u8] = match args[0].as_str() {
                    "AUTH" => {
                        passwords.push(args.last().unwrap().clone());
                        b"+OK\r\n"
                    }
                    "PING" => b"+PONG\r\n",
                    "INFO" => b"$21\r\nredis_version:7.0.0\r\n\r\n",
                    _ => b"+OK\r\n",
                };
                socket.get_mut().write_all(reply).await.unwrap();
                if args[0] == "INFO" {
                    break;
                }
            }
        }
        passwords
    });
    for secret in [None, Some("edited_fixture_password".to_string())] {
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            fixture.service.test_saved_config(
                &fixture.conn,
                &fixture.root.id,
                ConnectionKind::Redis,
                params.clone(),
                secret,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(result.ok, "{}", result.message);
        assert!(!serde_json::to_string(&result)
            .unwrap()
            .contains("fixture_password"));
    }
    assert_eq!(
        peer.await.unwrap(),
        ["otto_fixture_only", "edited_fixture_password"]
    );
    let after = fixture.service.get_connection(&fixture.conn).await.unwrap();
    assert_eq!(before.params, after.params);
    assert_eq!(before.secret_ref, after.secret_ref);
}

/// S6-302: export-to-path / import-from-path name a file on the daemon host,
/// so they are root-only on a LEGACY (default, unenforced) connection too — a
/// non-root Editor could otherwise plant `~/.zshenv` or read `~/.ssh` keys.
#[tokio::test]
async fn daemon_host_paths_are_root_only_even_for_legacy_connections() {
    let f = Fixture::new(ConnectionKind::Mysql, 9).await;
    // New connections are created Enforced (migration 0119's insert trigger);
    // drop `profile`'s policy row so it is Legacy, like a pre-0119 connection.
    sqlx::query(
        "DELETE FROM resource_access_policies WHERE resource_kind='connection' AND resource_id=?",
    )
    .bind(&f.profile)
    .execute(&f.pool)
    .await
    .unwrap();
    let policy = ResourceAccessRepo::new(f.pool.clone())
        .get_policy(ResourceKind::Connection, &f.profile)
        .await
        .unwrap();
    assert_eq!(policy.mode, AccessMode::Legacy);
    for conn in [&f.profile, &f.conn] {
        let err = f
            .service
            .require_local_path_access(conn, &f.reader.id)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Forbidden(_)), "{err:?}");
        f.service
            .require_local_path_access(conn, &f.root.id)
            .await
            .expect("root keeps host-path export/import");
    }
    let dest = std::env::temp_dir().join(format!("otto-s6-302-{}.csv", std::process::id()));
    let err = f
        .service
        .export_to_path(
            &f.profile,
            &f.reader.id,
            "SELECT 1",
            None,
            otto_dbviewer::export::ExportFormat::Csv,
            None,
            &dest,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Forbidden(_)), "{err:?}");
    assert!(!dest.exists(), "nothing written");
}

/// S16-303: "Export all rows…" re-runs the grid's statement, so an export of
/// a write would apply it twice. Exports are read-only on EVERY connection —
/// here a plain Legacy dev connection with no write-guard, as root — refused
/// before any network I/O.
#[tokio::test]
async fn export_refuses_a_write_on_an_unguarded_connection() {
    let f = Fixture::new(ConnectionKind::Postgres, 1).await;
    let repo = ResourceAccessRepo::new(f.pool.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &f.profile)
        .await
        .unwrap();
    let revision = policy.revision;
    policy.mode = AccessMode::Legacy;
    policy.rules.clear();
    repo.put_policy(
        &policy,
        revision,
        &AccessActor {
            real_user_id: f.root.id.clone(),
            effective_user_id: None,
        },
    )
    .await
    .unwrap();
    for sql in [
        "UPDATE counters SET n = n + 1 RETURNING *",
        "INSERT INTO t (a) VALUES (1) RETURNING *",
        "WITH gone AS (DELETE FROM t RETURNING *) SELECT * FROM gone",
        "SELECT pg_terminate_backend(1)",
        "SELECT query_to_xml('DELETE FROM t RETURNING 1', true, false, '')",
    ] {
        let error = f
            .service
            .guard_export(&f.profile, &f.root.id, sql, None)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("export re-runs the statement"),
            "{sql}: {error:?}"
        );
    }
    f.service
        .guard_export(&f.profile, &f.root.id, "SELECT * FROM counters", None)
        .await
        .unwrap();
}
