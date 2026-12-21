//! Disposable dev fixture only. Tests never use an application profile.
use super::{gated, query, Driver, PostgresDriver};
use otto_dbviewer::export::{ExportFormat, ExportWriter};
use otto_dbviewer::types::{PgWorkspaceAction as Action, PgWorkspaceRequest};
use serde_json::Value;

/// Separate opt-in from the normal driver suite: no accidental fallback to
/// another process listening on the default developer port.
fn workspace_gated() -> bool {
    gated()
        || std::env::var("OTTO_DBV_WORKSPACE_PORT").is_err()
        || std::env::var("OTTO_DBV_WORKSPACE_PASSWORD").is_err()
}

fn cfg() -> otto_dbviewer::types::ResolvedConfig {
    let mut conf = super::cfg();
    conf.port = std::env::var("OTTO_DBV_WORKSPACE_PORT")
        .expect("isolated fixture port")
        .parse()
        .unwrap();
    assert!(conf.port > 1024 && conf.port != 15432);
    conf.password =
        Some(std::env::var("OTTO_DBV_WORKSPACE_PASSWORD").expect("throwaway fixture credential"));
    conf
}

fn req(action: Action) -> PgWorkspaceRequest {
    PgWorkspaceRequest {
        node: Some("public".into()),
        action,
    }
}

async fn begin(driver: &PostgresDriver) -> String {
    let reply = driver
        .pg_workspace(&cfg(), "fixture", &req(Action::Begin))
        .await
        .unwrap();
    assert_eq!(reply["ttl_seconds"], 120);
    reply["transaction"].as_str().unwrap().to_owned()
}

async fn run(driver: &PostgresDriver, tx: &str, statement: String) -> Value {
    driver
        .pg_workspace(
            &cfg(),
            "fixture",
            &req(Action::Run {
                transaction: tx.to_owned(),
                statement,
            }),
        )
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires OTTO_DBV_E2E disposable PostgreSQL fixture"]
async fn explicit_workspace_holds_isolated_edits_until_rollback() {
    if workspace_gated() {
        return;
    }
    let driver = PostgresDriver::default();
    let tx = begin(&driver).await;
    let sku = otto_core::new_id();
    // A negative id leaves the seed's serial sequence unchanged. The insert
    // and update only exist inside the transaction that is rolled back.
    run(
        &driver,
        &tx,
        format!(
            "INSERT INTO products (id,sku,name,price_cents) VALUES (-19026,'{sku}','fixture',1)"
        ),
    )
    .await;
    run(
        &driver,
        &tx,
        format!("UPDATE products SET price_cents=2 WHERE sku='{sku}'"),
    )
    .await;
    let sql = format!("SELECT price_cents FROM products WHERE sku='{sku}'");
    let value = run(&driver, &tx, sql.clone()).await;
    assert_eq!(value["result"]["rows"][0][0], 2);
    assert!(driver
        .run(&cfg(), &query(&sql))
        .await
        .unwrap()
        .rows
        .is_empty());
    let close = req(Action::Rollback { transaction: tx });
    assert!(driver
        .pg_workspace(&cfg(), "another", &close)
        .await
        .is_err());
    driver
        .pg_workspace(&cfg(), "fixture", &close)
        .await
        .unwrap();
    assert!(driver
        .pg_workspace(&cfg(), "fixture", &close)
        .await
        .is_err());
    assert!(driver
        .run(&cfg(), &query(&sql))
        .await
        .unwrap()
        .rows
        .is_empty());
}

#[tokio::test]
#[ignore = "requires OTTO_DBV_E2E disposable PostgreSQL fixture and 122 seconds"]
async fn expired_workspace_cannot_commit_unfinished_edits() {
    if workspace_gated() {
        return;
    }
    let driver = PostgresDriver::default();
    let tx = begin(&driver).await;
    let sku = otto_core::new_id();
    run(
        &driver,
        &tx,
        format!(
            "INSERT INTO products (id,sku,name,price_cents) VALUES (-19027,'{sku}','fixture',1)"
        ),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_secs(122)).await;
    assert!(driver
        .pg_workspace(&cfg(), "fixture", &req(Action::Commit { transaction: tx }))
        .await
        .is_err());
    let sql = format!("SELECT id FROM products WHERE sku='{sku}'");
    assert!(driver
        .run(&cfg(), &query(&sql))
        .await
        .unwrap()
        .rows
        .is_empty());
}

#[tokio::test]
#[ignore = "requires OTTO_DBV_E2E disposable PostgreSQL fixture"]
async fn measured_plan_uses_identical_filter_and_reports_observed_rows() {
    if workspace_gated() {
        return;
    }
    let d = PostgresDriver::default();
    let measurement = req(Action::Measure {
        statement: "SELECT * FROM orders WHERE status='paid'".into(),
    });
    let result = d
        .pg_workspace(&cfg(), "fixture", &measurement)
        .await
        .unwrap();
    let estimate = &result["estimated"]["raw"][0]["Plan"];
    let actual = &result["observed"]["raw"][0]["Plan"];
    assert!(estimate["Plan Rows"].is_number());
    assert!(estimate.get("Actual Rows").is_none());
    assert_eq!(actual["Actual Rows"], 2);
    assert_ne!(
        estimate["Plan Rows"], actual["Actual Rows"],
        "seed must include stale statistics"
    );
    eprintln!(
        "order estimate {} vs observed {}",
        estimate["Plan Rows"], actual["Actual Rows"]
    );
    assert_eq!(estimate["Plan Rows"], actual["Plan Rows"]);
}

#[tokio::test]
#[ignore = "requires OTTO_DBV_E2E disposable PostgreSQL fixture"]
async fn export_uses_one_snapshot_across_concurrent_inserts_and_deletes() {
    if workspace_gated() {
        return;
    }
    let driver = PostgresDriver::default();
    let old = otto_core::new_id();
    let new = otto_core::new_id();
    // Only touch unique rows inserted by this fixture.
    let insert = |id: i32, sku: &str| {
        format!("INSERT INTO products (id,sku,name,price_cents) VALUES ({id},'{sku}','fixture',1)")
    };
    let remove = |id: i32, sku: &str| format!("DELETE FROM products WHERE id={id} AND sku='{sku}'");
    driver
        .run(&cfg(), &query(&insert(-19003, &old)))
        .await
        .unwrap();
    let statement = format!("SELECT seq,sku FROM generate_series(1,50000) seq CROSS JOIN products WHERE sku IN ('{old}','{new}') ORDER BY seq");
    let (writer, mut rx) = ExportWriter::channel();
    let export = tokio::spawn(async move {
        PostgresDriver::default()
            .export_to_writer(&cfg(), &statement, None, ExportFormat::Csv, None, writer)
            .await
    });
    let mut bytes = rx.recv().await.expect("first chunk before concurrent edit");
    assert!(
        !export.is_finished(),
        "fixture must exceed channel capacity"
    );
    driver
        .run(&cfg(), &query(&insert(-19004, &new)))
        .await
        .unwrap();
    driver
        .run(&cfg(), &query(&remove(-19003, &old)))
        .await
        .unwrap();
    while let Some(chunk) = rx.recv().await {
        bytes.extend_from_slice(&chunk);
    }
    driver
        .run(&cfg(), &query(&remove(-19004, &new)))
        .await
        .unwrap();
    export.await.unwrap().unwrap();
    let csv = String::from_utf8(bytes).unwrap();
    assert_eq!(csv.lines().count(), 50_000);
    for (i, row) in csv.lines().enumerate() {
        assert_eq!(row, format!("{},{old}", i + 1));
    }
}
