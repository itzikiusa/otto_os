//! otto-dbviewer's integration tests, linked as ONE test binary.
//!
//! Adding a suite: create `tests/<name>.rs` and add a `#[path]` line below —
//! `every_integration_test_file_is_linked` fails until you do (`Cargo.toml` has
//! `autotests = false`, so an unlisted file would otherwise never run).
#![allow(clippy::disallowed_methods)] // integration tests: plain sync fs is fine

#[path = "builder_golden_oracle.rs"]
mod builder_golden_oracle;
#[path = "clickhouse_e2e.rs"]
mod clickhouse_e2e;
#[path = "conformance_e2e.rs"]
mod conformance_e2e;
#[path = "hard_schema_e2e.rs"]
mod hard_schema_e2e;
#[path = "mcp_query.rs"]
mod mcp_query;
#[path = "mongodb_e2e.rs"]
mod mongodb_e2e;
#[path = "mysql_e2e.rs"]
mod mysql_e2e;
#[path = "mysql_local_infile.rs"]
mod mysql_local_infile;
#[path = "postgres_e2e.rs"]
mod postgres_e2e;
#[path = "redis_e2e.rs"]
mod redis_e2e;
#[path = "resource_access.rs"]
mod resource_access;
#[path = "tls_e2e.rs"]
mod tls_e2e;

/// Guard: every `tests/*.rs` file is linked above so no suite silently stops running.
#[test]
fn every_integration_test_file_is_linked() {
    let this = include_str!("it.rs");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("read tests/") {
        let name = entry.expect("dir entry").file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".rs") || name == "it.rs" {
            continue;
        }
        if !this.contains(&format!("#[path = \"{name}\"]")) {
            missing.push(name.into_owned());
        }
    }
    assert!(
        missing.is_empty(),
        "tests/{missing:?} not linked into tests/it.rs — add `#[path = \"<file>\"] mod <name>;`"
    );
}
