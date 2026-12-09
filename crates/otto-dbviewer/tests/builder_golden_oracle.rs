//! The visual query builder's golden SQL (ui/unit/fixtures/builder-golden, see
//! docs/design/connections/visual-builder.md 3.3) must parse with sqlparser for
//! its engine: a fast, server-free check that the generator writes valid SQL.

use sqlparser::dialect::{ClickHouseDialect, Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;
use std::path::Path;

#[test]
fn builder_goldens_parse_with_sqlparser() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/unit/fixtures/builder-golden");
    let dialects: [(&str, &dyn Dialect); 3] = [
        ("mysql", &MySqlDialect {}),
        ("postgres", &PostgreSqlDialect {}),
        ("clickhouse", &ClickHouseDialect {}),
    ];
    let mut checked = 0;
    for entry in std::fs::read_dir(&dir).expect("builder-golden directory") {
        let path = entry.expect("directory entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("golden file");
        let case: serde_json::Value = serde_json::from_str(&text).expect("golden JSON");
        for (name, dialect) in dialects {
            let sql = case[name]
                .as_str()
                .unwrap_or_else(|| panic!("{}: no {name} string", path.display()));
            if sql.starts_with("unsupported:") {
                continue;
            }
            if let Err(e) = Parser::parse_sql(dialect, sql) {
                panic!("{} ({name}) does not parse: {e}\n{sql}", path.display());
            }
            checked += 1;
        }
    }
    assert!(
        checked >= 50,
        "only {checked} golden statements found in {}",
        dir.display()
    );
}
