//! The "hard schema" walk (C-732): dev/dbviewer/seed/{mysql,postgres}/02_hard.sql
//! hold the shapes the toy seed lacks — a name with a space, a reserved word,
//! a quote inside a name, composite primary and foreign keys, a table with no
//! key, a self-reference, generated columns, a partitioned table, a view and
//! a 300-column table. Every object is walked the way the explorer does:
//! tree children → object detail (with DDL) → `SELECT * … LIMIT 1`, and each
//! name must come back byte for byte.
//!
//! Needs the dev/dbviewer stack; `#[ignore]` + `OTTO_DBV_E2E` like the suites:
//!   OTTO_DBV_E2E=1 cargo test -p otto-dbviewer --test it -- --ignored hard_schema_e2e

use otto_dbviewer::driver::Driver;
use otto_dbviewer::drivers::mysql::MysqlDriver;
use otto_dbviewer::drivers::postgres::PostgresDriver;
use otto_dbviewer::types::{Engine, NodePath, QueryRequest, ResolvedConfig, TlsConfig};
use serde_json::json;

const TABLES: [&str; 8] = [
    "order items",
    "shipments",
    "select",
    "it's \"quoted\"",
    "employees",
    "priced",
    "events_by_year",
    "wide",
];
const VIEWS: [&str; 1] = ["open items"];

fn cfg(engine: Engine, port: u16, database: &str) -> ResolvedConfig {
    ResolvedConfig {
        lifecycle: None,
        engine,
        host: "127.0.0.1".into(),
        port,
        user: Some("otto".into()),
        password: Some("ottopw".into()),
        database: Some(database.into()),
        tls: TlsConfig::default(),
        params: json!({}),
    }
}

async fn walk(d: &dyn Driver, cfg: &ResolvedConfig, quote: fn(&str) -> String) {
    let engine = cfg.engine.as_str();
    let folders = d
        .schema_children(cfg, &NodePath::parse("db:hard"), None)
        .await
        .unwrap_or_else(|e| panic!("{engine} children(db:hard): {e}"));
    for (folder, names) in [("Tables", &TABLES[..]), ("Views", &VIEWS[..])] {
        let folder = folders
            .iter()
            .find(|n| n.label == folder)
            .unwrap_or_else(|| panic!("{engine} has no {folder} folder"));
        let nodes = d
            .schema_children(cfg, &NodePath::parse(&folder.id), None)
            .await
            .unwrap_or_else(|e| panic!("{engine} children({}): {e}", folder.id));
        for name in names {
            let node = nodes.iter().find(|n| n.label == *name).unwrap_or_else(|| {
                let labels: Vec<_> = nodes.iter().map(|n| &n.label).collect();
                panic!("{engine} lists no {name:?}: {labels:?}")
            });
            let path = NodePath::parse(&node.id);
            d.schema_children(cfg, &path, None)
                .await
                .unwrap_or_else(|e| panic!("{engine} children({name:?}): {e}"));
            let detail = d
                .object_detail(cfg, &path)
                .await
                .unwrap_or_else(|e| panic!("{engine} object_detail({name:?}): {e}"));
            assert_eq!(detail.name, *name, "{engine}");
            let want = if *name == "wide" { 300 } else { 1 };
            assert!(detail.columns.len() >= want, "{engine} {name:?} columns");
            assert!(
                detail.ddl.as_deref().is_some_and(|ddl| !ddl.is_empty()),
                "{engine} {name:?} has no DDL"
            );
            let statement = format!("SELECT * FROM {}.{} LIMIT 1", quote("hard"), quote(name));
            let result = d
                .run(
                    cfg,
                    &QueryRequest {
                        statement,
                        ..Default::default()
                    },
                )
                .await
                .unwrap_or_else(|e| panic!("{engine} SELECT {name:?}: {e}"));
            assert_eq!(result.rows.len(), 1, "{engine} {name:?}");
        }
    }
}

#[tokio::test]
#[ignore = "requires the seeded dev/dbviewer stack (OTTO_DBV_E2E)"]
async fn mysql_walks_the_hard_schema() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let quote = |s: &str| format!("`{}`", s.replace('`', "``"));
    walk(
        &MysqlDriver::default(),
        &cfg(Engine::Mysql, 13306, "hard"),
        quote,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires the seeded dev/dbviewer stack (OTTO_DBV_E2E)"]
async fn postgres_walks_the_hard_schema() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    walk(
        &PostgresDriver::default(),
        &cfg(Engine::Postgres, 15432, "shopdb"),
        quote,
    )
    .await;
}
