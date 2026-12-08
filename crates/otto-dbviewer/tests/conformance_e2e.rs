//! Conformance run (C-731): every driver method that carries per-engine
//! catalog SQL of its own is executed against the seeded live servers, so a
//! misspelled column in a search query or a method left at the trait default
//! fails here instead of on first use. Per engine: `search_objects` finds a
//! seed table, `schema_graph_bulk` returns a graph (with the seed foreign key
//! where the seed declares one), and `explain = true` means
//! `query_plan` answers a seed SELECT. Native grants are exercised through the
//! service in resource_access.rs.
//!
//! Needs the dev/dbviewer stack; `#[ignore]` + `OTTO_DBV_E2E` like the suites:
//!   OTTO_DBV_E2E=1 cargo test -p otto-dbviewer --test it -- --ignored conformance_e2e

use otto_dbviewer::driver::Driver;
use otto_dbviewer::drivers::clickhouse::ClickhouseDriver;
use otto_dbviewer::drivers::mongodb::MongoDriver;
use otto_dbviewer::drivers::mysql::MysqlDriver;
use otto_dbviewer::drivers::postgres::PostgresDriver;
use otto_dbviewer::types::{Engine, ObjectSearchReq, ResolvedConfig, TlsConfig};
use serde_json::json;

/// One seeded engine: its driver and config, the schema the seed lives in, a
/// search term and the table it must find, and a SELECT to explain.
struct Case {
    driver: Box<dyn Driver>,
    cfg: ResolvedConfig,
    schema: &'static str,
    search: (&'static str, &'static str),
    select: &'static str,
}

fn cfg(engine: Engine, port: u16, database: &str, params: serde_json::Value) -> ResolvedConfig {
    ResolvedConfig {
        lifecycle: None,
        engine,
        host: "127.0.0.1".into(),
        port,
        user: Some("otto".into()),
        password: Some("ottopw".into()),
        database: Some(database.into()),
        tls: TlsConfig::default(),
        params,
    }
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            driver: Box::new(MysqlDriver::default()),
            cfg: cfg(Engine::Mysql, 13306, "shopdb", json!({})),
            schema: "shopdb",
            search: ("order", "orders"),
            select: "SELECT * FROM orders",
        },
        Case {
            driver: Box::new(PostgresDriver::default()),
            cfg: cfg(Engine::Postgres, 15432, "shopdb", json!({})),
            schema: "public",
            search: ("order", "orders"),
            select: "SELECT * FROM orders",
        },
        Case {
            driver: Box::new(ClickhouseDriver::default()),
            cfg: cfg(Engine::Clickhouse, 18123, "analytics", json!({})),
            schema: "analytics",
            search: ("sales", "daily_sales"),
            select: "SELECT * FROM analytics.daily_sales",
        },
        Case {
            driver: Box::new(MongoDriver::default()),
            cfg: cfg(
                Engine::Mongodb,
                17017,
                "shopdb",
                json!({ "auth_source": "admin" }),
            ),
            schema: "shopdb",
            search: ("order", "orders"),
            select: "db.orders.find({})",
        },
    ]
}

#[tokio::test]
#[ignore = "requires the seeded dev/dbviewer stack (OTTO_DBV_E2E)"]
async fn every_catalog_method_runs_against_a_real_server() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    for case in cases() {
        let engine = case.cfg.engine.as_str();
        let (q, table) = case.search;
        let found = case
            .driver
            .search_objects(
                &case.cfg,
                &ObjectSearchReq {
                    q: q.into(),
                    schema: Some(case.schema.into()),
                    scope: "schema".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_or_else(|e| panic!("{engine} search_objects: {e}"));
        assert!(
            found.hits.iter().any(|h| h.name == table),
            "{engine} search_objects({q:?}) missed {table}: {:?}",
            found.hits
        );

        let graph = case
            .driver
            .schema_graph_bulk(&case.cfg, case.schema, 50)
            .await
            .unwrap_or_else(|e| panic!("{engine} schema_graph_bulk: {e}"))
            .unwrap_or_else(|| panic!("{engine} schema_graph_bulk is left at the trait default"));
        assert!(
            graph.tables.iter().any(|t| t.name == table),
            "{engine} graph has no {table}"
        );
        // Only the MySQL and Postgres seeds declare foreign keys.
        if matches!(case.cfg.engine, Engine::Mysql | Engine::Postgres) {
            assert!(
                graph
                    .edges
                    .iter()
                    .any(|e| e.from_table == "orders" && e.to_table == "customers"),
                "{engine} graph misses the seed orders -> customers key: {:?}",
                graph.edges
            );
        }

        if case.driver.capabilities().explain {
            let plan = case
                .driver
                .query_plan(&case.cfg, case.select, Some(case.schema))
                .await
                .unwrap_or_else(|e| panic!("{engine} query_plan: {e}"));
            assert!(!plan.root.op.is_empty(), "{engine} plan has no root op");
        }
    }
}
